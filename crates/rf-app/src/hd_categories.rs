//! Categories of downloads: a web download that fits one goes to that category's folder instead of the usual one, by the site it comes
//! from or by its file ending (Settings > Add-ons > hyperdownload). A site says more than an ending, so sites are looked at first.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::*;
use rf_ui::input::{InputEvent, InputState};
use rf_ui::{IconName as L, h_flex, v_flex};

use crate::prompt::{Body, Button, Kind, text_box};
use crate::settings::HdCategory;
use crate::settings_view::{button, card};
use crate::t;
use crate::theme::Palette;

/// The folder for a download called `name` from `addresses` (its link, the page it was on). Pure.
pub fn folder_for<'a>(categories: &'a [HdCategory], name: &str, addresses: &[&str]) -> Option<&'a Path> {
    let hosts: Vec<String> = addresses.iter().filter_map(|a| host(a)).collect();
    let from = |c: &&HdCategory| c.sites.iter().any(|s| hosts.iter().any(|h| h == s || h.strip_suffix(s.as_str()).is_some_and(|rest| rest.ends_with('.'))));
    let ending = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    let kind = |c: &&HdCategory| c.endings.contains(&ending);
    categories.iter().find(from).or_else(|| categories.iter().find(kind)).map(|c| c.folder.as_path())
}

/// The site of an address, or of what was typed as one ("https://www.Example.com/x" and "example.com" are the same). Pure.
fn host(address: &str) -> Option<String> {
    let rest = address.trim().split_once("://").map_or(address.trim(), |(_, r)| r);
    let place = rest.split(['/', '?', '#']).next()?;
    let place = place.rsplit_once('@').map_or(place, |(_, p)| p);
    let place = place.split_once(':').map_or(place, |(h, _)| h).trim_end_matches('.').to_lowercase();
    let place = place.strip_prefix("www.").unwrap_or(&place).to_string();
    (!place.is_empty() && !place.contains(char::is_whitespace)).then_some(place)
}

/// "mp4, .MKV" as endings, and "a.com, https://b.org/x" as sites. Pure.
fn listed(text: &str, one: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split([',', ';', ' ', '\n']).filter(|p| !p.trim().is_empty()) {
        if let Some(v) = one(part).filter(|v| !out.contains(v)) {
            out.push(v);
        }
    }
    out
}

fn ending(text: &str) -> Option<String> {
    let e = text.trim().trim_start_matches(['*', '.']).to_lowercase();
    (!e.is_empty() && !e.contains(['/', '\\', '.'])).then_some(e)
}

/// What was typed, or what is wrong with it. Pure.
fn read(typed: &[String]) -> Result<HdCategory, &'static str> {
    let [name, folder, endings, sites] = typed else { return Err(t!("Bir ad girin")) };
    let (name, folder) = (name.trim().to_string(), PathBuf::from(folder.trim().trim_matches('"')));
    if name.is_empty() {
        return Err(t!("Bir ad girin"));
    }
    if !folder.is_absolute() {
        return Err(t!("Klasörün tam yolunu girin, örneğin D:\\Videolar"));
    }
    let (endings, sites) = (listed(endings, ending), listed(sites, host));
    if endings.is_empty() && sites.is_empty() {
        return Err(t!("En az bir uzantı ya da site girin"));
    }
    Ok(HdCategory { name, folder, endings, sites })
}

/// The categories in Settings: one card each, and one that adds another.
pub fn cards(p: &Palette, cx: &mut App) -> Vec<AnyElement> {
    let mut out = vec![card(
        p,
        L::FolderTree,
        t!("İndirme kategorileri"),
        Some(t!("İnternetten inenler türüne ya da geldiği siteye göre kendi klasörüne gider. Bir klasöre yapıştırılan bağlantı o klasöre iner")),
        button("hd-category-add", p, t!("Ekle"), |window, cx| edit(None, window, cx)),
    )];
    for (i, c) in cx.global::<crate::settings::Settings>().hd_categories.clone().into_iter().enumerate() {
        let rules = c.endings.iter().chain(&c.sites).cloned().collect::<Vec<_>>().join(", ");
        let text = format!("{} · {rules}", c.folder.display());
        let (name, whole) = (c.name.clone(), c);
        let (change, remove) = (whole.clone(), whole);
        out.push(card(
            p,
            L::Folder,
            &name,
            Some(&text),
            h_flex()
                .gap_2()
                .child(button(("hd-category-edit", i), p, t!("Düzenle"), move |window, cx| edit(Some(change.clone()), window, cx)))
                .child(button(("hd-category-remove", i), p, t!("Kaldır"), move |_, cx| put(Some(&remove), None, cx)))
                .into_any_element(),
        ));
    }
    out
}

/// Puts `new` in the place of `old` (or at the end), or takes `old` out. The add-on is told whether the browsers' downloads wait.
fn put(old: Option<&HdCategory>, new: Option<HdCategory>, cx: &mut App) {
    crate::settings::update(cx, |s| {
        let at = old.and_then(|o| s.hd_categories.iter().position(|c| c == o));
        match (at, new) {
            (Some(at), Some(new)) => s.hd_categories[at] = new,
            (Some(at), None) => {
                s.hd_categories.remove(at);
            }
            (None, Some(new)) => s.hd_categories.push(new),
            (None, None) => {}
        }
    });
    let now = cx.global::<crate::settings::Settings>().clone();
    cx.background_spawn(async move { crate::hyperdownload::register_host_with(&now) }).detach();
}

/// The dialog's fields, in Tab's order: name, folder, endings, sites.
struct Form {
    fields: Vec<Entity<InputState>>,
    _subs: Vec<Subscription>,
}

impl Form {
    fn new(c: HdCategory, submit: Rc<dyn Fn(&mut Window, &mut App)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = [
            (c.name, t!("Videolar")),
            (c.folder.display().to_string(), "D:\\Videos"),
            (c.endings.join(", "), "mp4, mkv, avi"),
            (c.sites.join(", "), "example.com"),
        ];
        let fields: Vec<_> = rows
            .into_iter()
            .map(|(value, hint)| {
                cx.new(|cx| {
                    let mut s = InputState::new(window, cx).placeholder(hint);
                    s.set_value(value, window, cx);
                    s
                })
            })
            .collect();
        let subs = fields
            .iter()
            .map(|i| {
                let submit = submit.clone();
                cx.subscribe_in(i, window, move |_: &mut Form, _, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        submit(window, cx);
                    }
                })
            })
            .collect();
        Self { fields, _subs: subs }
    }

    fn at(&self, window: &Window, cx: &App) -> Option<usize> {
        self.fields.iter().position(|i| i.read(cx).focus_handle(cx).is_focused(window))
    }

    fn tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        match self.at(window, cx).and_then(|i| i.checked_add_signed(step)).and_then(|i| self.fields.get(i)) {
            Some(i) => i.update(cx, |s, cx| s.focus(window, cx)),
            None => cx.propagate(),
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.fields[1].clone();
        let (tx, rx) = futures::channel::oneshot::channel::<Option<PathBuf>>();
        rf_win::sta::run(move |owner| {
            let _ = tx.send(rf_win::dialogs::pick(owner, t!("Klasör seç…"), rf_win::dialogs::Pick::Folder));
        });
        cx.spawn_in(window, async move |_, cx| {
            if let Ok(Some(picked)) = rx.await {
                let _ = cx.update(|window, cx| folder.update(cx, |s, cx| s.set_value(picked.display().to_string(), window, cx)));
            }
        })
        .detach();
    }
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let at = self.at(window, cx);
        let names = [t!("Ad"), t!("Klasör"), t!("Dosya uzantıları"), t!("Siteler")];
        let me = cx.entity();
        let mut choose = Some(button("hd-category-browse", &p, t!("Değiştir…"), move |window, cx| me.update(cx, |f, cx| f.browse(window, cx))));
        v_flex()
            .id("hd-category")
            .gap_2()
            .on_action(cx.listener(|this, _: &crate::actions::DialogNext, window, cx| this.tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::DialogPrev, window, cx| this.tab(-1, window, cx)))
            .children(self.fields.iter().enumerate().map(|(i, f)| {
                let field = div().flex_1().min_w_0().child(text_box(f, false, None, if at == Some(i) { p.accent } else { p.border }, &p));
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(p.text_secondary).child(names[i]))
                    .child(h_flex().gap_2().child(field).children(if i == 1 { choose.take() } else { None }))
            }))
    }
}

fn edit(old: Option<HdCategory>, window: &mut Window, cx: &mut App) {
    let form: Rc<RefCell<Option<Entity<Form>>>> = Rc::default();
    let (made, first) = (form.clone(), old.clone().unwrap_or_default());
    let body: crate::prompt::MakeBody = Box::new(move |submit, window, cx| {
        let view = cx.new(|cx| Form::new(first, submit, window, cx));
        *made.borrow_mut() = Some(view.clone());
        let (keys, enter) = (view.clone(), view.clone());
        Body {
            view: view.into(),
            has_keys: Rc::new(move |window: &Window, cx: &App| keys.read(cx).at(window, cx).is_some()),
            enter: Rc::new(move |first: bool, window: &mut Window, cx: &mut App| {
                let field = enter.read(cx).fields[if first { 0 } else { 3 }].clone();
                field.update(cx, |s, cx| s.focus(window, cx));
            }),
        }
    });
    let title = if old.is_some() { t!("Kategoriyi düzenle") } else { t!("Kategori ekle") };
    let ok = Button::new(t!("Kaydet"), Kind::Primary, move |_, _, cx| {
        let typed: Vec<String> = form.borrow().iter().flat_map(|f| f.read(cx).fields.iter().map(|i| i.read(cx).value().to_string()).collect::<Vec<_>>()).collect();
        let new = read(&typed).map_err(str::to_string)?;
        put(old.as_ref(), Some(new), cx);
        Ok(())
    });
    crate::prompt::show_form(title, None, body, vec![ok, Button::cancel()], window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    // (gpui has a `test` of its own)
    use core::prelude::v1::test;

    fn typed(name: &str, folder: &str, endings: &str, sites: &str) -> Result<HdCategory, &'static str> {
        read(&[name, folder, endings, sites].map(str::to_string))
    }

    #[test]
    fn a_site_is_looked_at_before_an_ending() {
        let root = std::env::temp_dir();
        let at = |n: &str| root.join(n).display().to_string();
        let list = [typed("Videos", &at("v"), "mp4, .MKV;avi", "").unwrap(), typed("Work", &at("w"), "", "https://www.Example.com/files").unwrap()];
        assert_eq!((list[0].endings.join(" "), list[1].sites.join(" ")), ("mp4 mkv avi".to_string(), "example.com".to_string()));
        let goes = |name: &str, from: &[&str]| folder_for(&list, name, from).and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned());
        assert_eq!(goes("a.MP4", &["https://cdn.other.org/a.mp4"]).as_deref(), Some("v"));
        assert_eq!(goes("a.mp4", &["https://files.example.com:8443/a.mp4?x=1"]).as_deref(), Some("w"));
        // (the page the link was on counts too)
        assert_eq!(goes("a.pdf", &["https://cdn.other.org/a", "https://example.com/list"]).as_deref(), Some("w"));
        assert_eq!(goes("a.pdf", &["https://notexample.com/a", "https://x.org/example.com"]), None);
        assert_eq!(goes("mp4", &[]), None);
    }

    #[test]
    fn a_category_needs_a_name_a_whole_path_and_a_rule() {
        let root = std::env::temp_dir().display().to_string();
        assert!(typed("a", &root, "mp4", "").is_ok() && typed("a", &format!("\"{root}\""), "", "x.com").is_ok());
        assert!(typed(" ", &root, "mp4", "").is_err() && typed("a", "Videos", "mp4", "").is_err() && typed("a", &root, " , ", "").is_err());
    }
}
