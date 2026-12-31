//! Turn a description into a search the user can check before running it.
mod ollama;
#[cfg(windows)]
mod providers;
#[cfg(windows)]
mod extract;
#[cfg(windows)]
mod index;
#[cfg(windows)]
pub(crate) mod documents;

use crate::prompt::{self, Body, Button, Kind};
use crate::select_box::{Choice, select_box_fill};
use crate::t;
use crate::theme::Palette;
use gpui::*;
use rf_ui::input::{InputEvent, InputState};
use rf_ui::v_flex;
use std::cell::RefCell;
use std::rc::Rc;

type Search = Rc<dyn Fn(String, &mut Window, &mut App) -> Result<(), String>>;

fn title() -> &'static str {
    t!("Ollama ile yapay zekâ destekli arama")
}

// Closing the progress dialog or opening another one discards a late answer.
fn wait<T: Send + 'static>(
    message: &'static str, work: impl FnOnce() -> Result<T, ollama::Error> + Send + 'static,
    done: impl FnOnce(T, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App,
) {
    let owner = window.window_handle();
    prompt::show(title(), Some(message.into()), None, vec![Button::cancel()], window, cx);
    let loading = prompt::active_id(cx);
    cx.spawn(async move |cx| {
        let result = cx.background_spawn(async move { work() }).await;
        let _ = owner.update(cx, |_, window, cx| {
            if loading.is_none() || prompt::active_id(cx) != loading { return; }
            prompt::close(window, cx);
            match result {
                Ok(value) => done(value, window, cx),
                Err(error) => {
                    let message = match error {
                        ollama::Error::Connection => t!("Ollama yanıt vermedi. Bu bilgisayarda çalıştığını kontrol edin."),
                        ollama::Error::NoModel => t!("Ollama'da bu bilgisayara indirdiğiniz bir sohbet modeli seçin."),
                        ollama::Error::InvalidFilter => t!("Dosya adı veya türü bulunamadı. Aramayı başka sözcüklerle anlatın."),
                    };
                    prompt::notice(title(), message.into(), window, cx);
                }
            }
        });
    }).detach();
}

struct Form {
    models: Vec<String>,
    selected: usize,
    description: Entity<InputState>,
    _sub: Subscription,
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let form = cx.entity().downgrade();
        let models = self.models.clone();
        let selected = self.selected;
        v_flex().gap_2().w_full()
            .child(div().text_sm().child(t!("Bu bilgisayardaki model")))
            .child(select_box_fill("search-model", &p, models[selected].clone(), 32., move |_| {
                models.iter().enumerate().map(|(i, model)| {
                    let form = form.clone();
                    Choice::new(model.clone(), selected == i, move |_, cx| {
                        let _ = form.update(cx, |f, cx| { f.selected = i; cx.notify(); });
                    })
                }).collect()
            }))
            .child(div().text_sm().child(t!("Dosya adını veya türünü tarif edin")))
            .child(prompt::text_box(&self.description, false, None, p.accent, &p))
    }
}

pub(crate) fn show(initial: String, search: Search, window: &mut Window, cx: &mut App) {
    wait(t!("Ollama modelleri okunuyor…"), ollama::models, move |models, window, cx| {
        let form: Rc<RefCell<Option<Entity<Form>>>> = Rc::default();
        let made = form.clone();
        let body: prompt::MakeBody = Box::new(move |submit, window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(initial).placeholder(t!("Örneğin, adında fatura geçen PDF dosyaları")));
            let view = cx.new(|cx| {
                let sub = cx.subscribe_in(&input, window, move |_: &mut Form, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event { submit(window, cx); }
                });
                Form { models, selected: 0, description: input.clone(), _sub: sub }
            });
            *made.borrow_mut() = Some(view.clone());
            let keys = input.clone();
            Body {
                view: view.into(),
                has_keys: Rc::new(move |w, cx| keys.read(cx).focus_handle(cx).is_focused(w)),
                enter: Rc::new(move |_, w, cx| w.focus(&input.read(cx).focus_handle(cx), cx)),
            }
        });
        let suggest = Button::new(t!("Filtre öner"), Kind::Primary, move |_, window, cx| {
            let Some(view) = form.borrow().clone() else { return Ok(()) };
            let form = view.read(cx);
            let description = form.description.read(cx).value().trim().to_owned();
            if description.is_empty() || description.chars().count() > 500 {
                return Err(t!("1 ile 500 karakter arasında bir açıklama yazın.").into());
            }
            let model = form.models[form.selected].clone();
            let search = search.clone();
            let owner = window.window_handle();
            // The button closes this dialog after its callback returns.
            cx.defer(move |cx| {
                let _ = owner.update(cx, |_, window, cx| {
                    if prompt::is_open(cx) { return; }
                    wait(t!("Ollama bir filtre öneriyor…"), move || ollama::suggest(&model, &description),
                        move |query, window, cx| review(query, search, window, cx), window, cx);
                });
            });
            Ok(())
        });
        let message = t!("Ollama'ya yalnızca yazdığınız açıklama gönderilir. Dosyalarınız okunmaz. Aramadan önce filtreyi düzenleyebilirsiniz.");
        prompt::show_form(title(), Some(message.into()), body, vec![suggest, Button::cancel()], window, cx);
    }, window, cx);
}

fn review(query: String, search: Search, window: &mut Window, cx: &mut App) {
    let run = Button::new(t!("Ara"), Kind::Primary, move |text, window, cx| {
        let query = text.unwrap_or_default().trim().to_string();
        if query.is_empty() { return Err(t!("Aranacak metni yazın.").into()); }
        search(query, window, cx)
    });
    let message = t!("Önerilen filtreyi kontrol edin. Yalnızca dosya adları ve uzantıları aranır.");
    prompt::show(title(), Some(message.into()), Some((query, String::new())), vec![run, Button::cancel()], window, cx);
}
