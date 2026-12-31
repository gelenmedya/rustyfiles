//! Windows document search. Nothing is indexed until the user chooses Search.
use super::{
    index::{self, Control, Hit, Results},
    providers::{self, Chat, Encoder, OllamaEncoder},
};
use crate::prompt::{self, Body, Button, Kind};
use crate::select_box::{Choice, select_box_fill};
use crate::{t, theme::Palette};
use gpui::*;
use rf_ui::{
    FluentBuilder,
    input::{InputEvent, InputState},
    v_flex,
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use zeroize::Zeroizing;

fn title() -> &'static str {
    t!("Belgelerde yapay zekâ ile ara")
}

// Button callbacks run before the old dialog releases its keyboard focus.
fn next(window: &Window, cx: &mut App, action: impl FnOnce(&mut Window, &mut App) + 'static) {
    let owner = window.window_handle();
    cx.defer(move |cx| {
        let _ = owner.update(cx, |_, w, cx| {
            if !prompt::is_open(cx) {
                action(w, cx);
            }
        });
    });
}

struct Running(Arc<Control>);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.stopped.store(true, Ordering::Relaxed);
    }
}

fn work<T: Send + 'static>(
    message: &'static str,
    indexing: bool,
    window: &mut Window,
    cx: &mut App,
    task: impl FnOnce(Arc<Control>) -> T + Send + 'static,
    done: impl FnOnce(T, &mut Window, &mut App) + 'static,
) {
    let running = Running(Arc::default());
    let pause = Rc::new(Cell::new(false));
    let mut buttons = Vec::new();
    if indexing {
        let paused = pause.clone();
        buttons.push(Button::new(t!("Duraklat / Sürdür"), Kind::Normal, move |_, _, _| {
            paused.set(!paused.get());
            Err(if paused.get() { t!("Duraklatıldı.").into() } else { String::new() })
        }));
    }
    buttons.push(Button::cancel());
    prompt::show(title(), Some(message.into()), None, buttons, window, cx);
    let id = prompt::active_id(cx);
    let owner = window.window_handle();
    let token = running.0.clone();
    let busy = |cx: &App| cx.try_global::<crate::status_center::OpsGlobal>().is_some_and(|g| g.0.read(cx).running() != 0);
    token.paused.store(indexing && busy(cx), Ordering::Relaxed);
    let (tx, mut rx) = futures::channel::oneshot::channel();
    cx.background_spawn(async move {
        let _ = tx.send(task(token));
    })
    .detach();
    cx.spawn(async move |cx| {
        let guard = running;
        loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let Ok(Some(transferring)) =
                owner.update(cx, |_, _, cx| (id.is_some() && prompt::active_id(cx) == id).then(|| indexing && busy(cx)))
            else {
                return;
            };
            guard.0.paused.store(transferring || pause.get(), Ordering::Relaxed);
            let value = match rx.try_recv() {
                Ok(None) => continue,
                Ok(Some(value)) => value,
                Err(_) => return,
            };
            let _ = owner.update(cx, |_, w, cx| {
                prompt::close(w, cx);
                done(value, w, cx);
            });
            break;
        }
    })
    .detach();
}

struct Form {
    input: Entity<InputState>,
    providers: Vec<Chat>,
    chat: usize,
    models: Vec<String>,
    embedding: usize,
    _sub: Subscription,
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let form = cx.entity().downgrade();
        let labels = self
            .providers
            .iter()
            .map(|c| match c {
                Chat::Ollama(name) => format!("Ollama · {name}"),
                _ => c.name().to_owned(),
            })
            .collect::<Vec<_>>();
        let chat = self.chat;
        let models = self.models.clone();
        let embedding = self.embedding;
        let other = form.clone();
        v_flex()
            .w_full()
            .gap_2()
            .child(prompt::text_box(&self.input, false, None, p.accent, &p))
            .child(div().text_sm().child(t!("İlgili sözcükleri öner")))
            .child(select_box_fill("related", &p, labels[chat].clone(), 32., move |_| {
                labels
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let view = form.clone();
                        Choice::new(s.clone(), i == chat, move |_, cx| {
                            let _ = view.update(cx, |f, cx| {
                                f.chat = i;
                                cx.notify();
                            });
                        })
                    })
                    .collect()
            }))
            .child(div().text_sm().child(t!("Anlama göre eşleştir · Ollama")))
            .child(select_box_fill("vectors", &p, models[embedding].clone(), 32., move |_| {
                models
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let view = other.clone();
                        Choice::new(s.clone(), i == embedding, move |_, cx| {
                            let _ = view.update(cx, |f, cx| {
                                f.embedding = i;
                                cx.notify();
                            });
                        })
                    })
                    .collect()
            }))
            .when(embedding != 0, |d| {
                d.child(
                    div().text_sm().child(t!("Sorgu ve belge metni bu bilgisayardaki Ollama'ya gönderilir. Bir gömme modeli seçin.")),
                )
            })
    }
}

struct Request {
    root: PathBuf,
    text: String,
    provider: Chat,
    embedding: Option<String>,
}

pub(crate) fn show(root: PathBuf, initial: String, window: &mut Window, cx: &mut App) {
    work(
        t!("Ollama modelleri okunuyor…"),
        false,
        window,
        cx,
        |_| providers::catalog(),
        move |(providers, mut models), w, cx| {
            let name = root.file_name().unwrap_or(root.as_os_str()).to_string_lossy();
            let message = format!(
                "«{name}»\n{}",
                t!("Bu klasör ve alt klasörler aranır. Belge ve resim metni bu Windows hesabı için şifrelenerek saklanır.")
            );
            let state: Rc<RefCell<Option<Entity<Form>>>> = Rc::default();
            let made = state.clone();
            let body: prompt::MakeBody = Box::new(move |submit, w, cx| {
                let input = cx.new(|cx| InputState::new(w, cx).default_value(initial).placeholder(t!("Örneğin, erken iptal ücreti")));
                let view = cx.new(|cx| {
                    let sub = cx.subscribe_in(&input, w, move |_: &mut Form, _, e: &InputEvent, w, cx| {
                        if matches!(e, InputEvent::PressEnter { .. }) {
                            submit(w, cx);
                        }
                    });
                    let label = if models.is_empty() { t!("Yerel gömme modeli bulunamadı") } else { t!("Kapalı") };
                    models.insert(0, label.into());
                    Form { input: input.clone(), providers, chat: 0, models, embedding: 0, _sub: sub }
                });
                *made.borrow_mut() = Some(view.clone());
                let keys = input.clone();
                Body {
                    view: view.into(),
                    has_keys: Rc::new(move |w, cx| keys.read(cx).focus_handle(cx).is_focused(w)),
                    enter: Rc::new(move |_, w, cx| w.focus(&input.read(cx).focus_handle(cx), cx)),
                }
            });
            let folder = root.clone();
            let search = Button::new(t!("Ara"), Kind::Primary, move |_, w, cx| {
                let state = state.borrow();
                let Some(view) = state.as_ref() else { return Ok(()) };
                let f = view.read(cx);
                let text = f.input.read(cx).value().trim().to_string();
                if text.is_empty() || text.chars().count() > 500 {
                    return Err(t!("1 ile 500 karakter arasında bir açıklama yazın.").into());
                }
                let req = Request {
                    root: folder.clone(),
                    text,
                    provider: f.providers[f.chat].clone(),
                    embedding: (f.embedding != 0).then(|| f.models[f.embedding].clone()),
                };
                next(w, cx, move |w, cx| authorize(req, w, cx));
                Ok(())
            });
            let forget = Button::new(t!("Dizini sil"), Kind::Normal, move |_, w, cx| {
                let dir = root.clone();
                next(w, cx, move |w, cx| {
                    let clear = |label: &'static str, all: bool| {
                        let dir = dir.clone();
                        Button::new(label, Kind::Danger, move |_, w, cx| {
                            let dir = dir.clone();
                            next(w, cx, move |w, cx| {
                                work(
                                    t!("Dizin siliniyor…"),
                                    false,
                                    w,
                                    cx,
                                    move |_| {
                                        index::cache(&dir).and_then(|p| if all { index::clear_all(&p) } else { index::clear(&p) })
                                    },
                                    |r, w, cx| {
                                        prompt::notice(
                                            title(),
                                            if r.is_ok() { t!("Dizin silindi.") } else { t!("Dizin silinemedi.") }.into(),
                                            w,
                                            cx,
                                        )
                                    },
                                )
                            });
                            Ok(())
                        })
                    };
                    prompt::show(
                        title(),
                        Some(t!("Yalnızca bu klasörün dizinini veya tüm belge dizinlerini silin. Dosyalarınız korunur.").into()),
                        None,
                        vec![Button::cancel(), clear(t!("Bu klasör"), false), clear(t!("Tüm dizinleri sil"), true)],
                        w,
                        cx,
                    );
                });
                Ok(())
            });
            prompt::show_form(title(), Some(message), body, vec![search, forget, Button::cancel()], w, cx);
        },
    );
}

fn authorize(req: Request, w: &mut Window, cx: &mut App) {
    if !req.provider.hosted() {
        return run(req, Zeroizing::new(String::new()), w, cx);
    }
    let message = format!(
        "{}\n{}\n\n{}",
        req.provider.name(),
        t!("Bu sorgu ve sabit yönergeler gönderilir. Dosyalarınız gönderilmez. Anahtar bu istekten sonra saklanmaz."),
        req.text
    );
    let request = RefCell::new(Some(req));
    let send = Button::new(t!("Bir kez gönder"), Kind::Primary, move |key, w, cx| {
        let key = Zeroizing::new(key.unwrap_or_default());
        if key.trim().is_empty() {
            return Err(t!("API anahtarınızı girin.").into());
        }
        if let Some(req) = request.borrow_mut().take() {
            next(w, cx, move |w, cx| run(req, key, w, cx));
        }
        Ok(())
    });
    prompt::show_secret(title(), Some(message), t!("API anahtarı").into(), vec![send, Button::cancel()], w, cx);
}

fn run(req: Request, key: Zeroizing<String>, w: &mut Window, cx: &mut App) {
    let root = req.root.clone();
    work(
        t!("Dizin yenileniyor. Dosya aktarımı sırasında aramaya ara verilir."),
        true,
        w,
        cx,
        move |control| {
            if !control.ready() {
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            let terms = req.provider.expand(&req.text, key.trim());
            drop(key);
            let encoder = req.embedding.as_deref().and_then(OllamaEncoder::open);
            let failed = terms.is_none() || (req.embedding.is_some() && encoder.is_none());
            let mut result = index::search(
                &req.root,
                &index::cache(&req.root)?,
                &req.text,
                terms.unwrap_or_default(),
                encoder.as_ref().map(|e| e as &dyn Encoder),
                &control,
            )?;
            result.offline |= failed;
            Ok::<_, std::io::Error>(result)
        },
        move |result, w, cx| match result {
            Ok(results) => present(root, results, w, cx),
            Err(_) => {
                prompt::notice(title(), t!("Yerel bir klasör seçin ve diğer dizin işlemlerinin bitmesini bekleyin.").into(), w, cx)
            }
        },
    );
}

struct Matches {
    hits: Rc<Vec<Hit>>,
    selected: Rc<Cell<usize>>,
    root: PathBuf,
}

// Read-only views have no text field to take focus. Keep Esc and Enter in the dialog.
struct Panel(AnyView, FocusHandle);
impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().track_focus(&self.1).w_full().child(self.0.clone())
    }
}

fn panel(content: AnyView, cx: &mut App) -> Body {
    let focus = cx.focus_handle();
    let view = cx.new(|_| Panel(content, focus.clone()));
    Body { view: view.into(), has_keys: Rc::new(|_, _| false), enter: Rc::new(move |_, w, cx| w.focus(&focus, cx)) }
}

struct Page(Arc<RenderImage>);
impl Render for Page {
    fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        img(self.0.clone()).w_full().h((w.viewport_size().height * 0.60).min(px(520.))).object_fit(ObjectFit::Contain)
    }
}

fn preview(hit: Hit, w: &mut Window, cx: &mut App) {
    let number = hit.page.unwrap_or(1);
    work(
        t!("Sayfa yükleniyor…"),
        false,
        w,
        cx,
        move |_| {
            if !hit.accessible() {
                return None;
            }
            let pdf = rf_win::look::pdf::Pdf::open(&hit.path, None).ok()?;
            let page = super::extract::render(&pdf, number)?;
            crate::image_cache::to_render_image(&page)
        },
        move |page, w, cx| {
            let Some(image) = page else { return prompt::notice(title(), t!("Sayfa gösterilemedi.").into(), w, cx) };
            let body: prompt::MakeBody = Box::new(move |_, _, cx| panel(cx.new(|_| Page(image)).into(), cx));
            prompt::show_form(format!("{} {number}", t!("Eşleşen sayfa")), None, body, vec![Button::cancel()], w, cx);
        },
    );
}

impl Render for Matches {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let i = self.selected.get();
        let hit = &self.hits[i];
        let labels: Vec<String> = self
            .hits
            .iter()
            .enumerate()
            .map(|(n, h)| format!("{}. {}", n + 1, h.path.strip_prefix(&self.root).unwrap_or(&h.path).display()))
            .collect();
        let view = cx.entity().downgrade();
        v_flex()
            .gap_2()
            .w_full()
            .child(select_box_fill("doc-results", &p, labels[i].clone(), 34., move |_| {
                labels
                    .iter()
                    .enumerate()
                    .map(|(n, s)| {
                        let view = view.clone();
                        Choice::new(s.clone(), n == i, move |_, cx| {
                            let _ = view.update(cx, |f, cx| {
                                f.selected.set(n);
                                cx.notify();
                            });
                        })
                    })
                    .collect()
            }))
            .when_some(hit.page, |d, page| {
                d.child(div().text_sm().text_color(p.accent).child(format!("OCR · {} {page}", t!("Eşleşen sayfa"))))
            })
            .child(div().text_sm().child(hit.excerpt.clone()))
            .when(hit.page.is_some() && hit.path.extension().is_some_and(|s| s.eq_ignore_ascii_case("pdf")), |d| {
                let hit = hit.clone();
                d.child(div().id("view-matching-page").text_color(p.accent).cursor_pointer().child(t!("Sayfayı göster")).on_click(
                    move |_, w, cx| {
                        let hit = hit.clone();
                        prompt::close(w, cx);
                        next(w, cx, move |w, cx| preview(hit, w, cx));
                    },
                ))
            })
    }
}

fn present(root: PathBuf, results: Results, w: &mut Window, cx: &mut App) {
    let mut message = format!(
        "{} {} · {} {} · {} {}",
        t!("Eşleşme sayısı"),
        results.hits.len(),
        t!("Dizindeki belge sayısı"),
        results.count,
        t!("Atlanan dosya sayısı"),
        results.skipped
    );
    if results.offline {
        message.push(' ');
        message.push_str(t!("Model yanıt vermedi. Yerel sonuçlar gösteriliyor."));
    }
    if results.limited {
        message.push(' ');
        message.push_str(t!("Sınıra ulaşıldı. Daha küçük bir klasör seçin."));
    }
    if results.hits.is_empty() {
        return prompt::notice(title(), message, w, cx);
    }
    let selected = Rc::new(Cell::new(0));
    let hits = Rc::new(results.hits);
    let list = Matches { hits: hits.clone(), selected: selected.clone(), root };
    let body: prompt::MakeBody = Box::new(move |_, _, cx| panel(cx.new(|_| list).into(), cx));
    let show = Button::new(t!("Klasörde göster"), Kind::Primary, move |_, w, cx| {
        let hit = hits[selected.get()].clone();
        next(w, cx, move |w, cx| {
            work(
                t!("Dosya denetleniyor…"),
                false,
                w,
                cx,
                move |_| hit.accessible().then_some(hit.path),
                |file, w, cx| {
                    if let Some(path) = file {
                        let owner = w.window_handle();
                        cx.defer(move |cx| crate::workspace::show_in_folder_from(owner, &path, cx));
                    } else {
                        prompt::notice(title(), t!("Dosya değişti. Aramayı yeniden başlatın.").into(), w, cx);
                    }
                },
            )
        });
        Ok(())
    });
    prompt::show_form(title(), Some(message), body, vec![show, Button::cancel()], w, cx);
}
