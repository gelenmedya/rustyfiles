//! Native Linux "Open with" chooser dialog: lists installed desktop applications
//! (recommended first via `rf_win::openwith::handlers`, then `other_apps`), with app
//! icons, instant search, double-click/Enter launch, and an "Always use this app"
//! checkbox backed by `rf_win::openwith::set_default`.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::*;
use rf_ui::input::{InputEvent, InputState};
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};

use crate::t;
use crate::theme::{self, Palette};

#[derive(Clone)]
struct AppEntry {
    id: String,
    name: String,
    icon: Option<Arc<RenderImage>>,
    recommended: bool,
    is_default: bool,
}

pub fn open(paths: Vec<PathBuf>, cx: &mut App) {
    if paths.is_empty() {
        return;
    }
    let display = cx
        .active_window()
        .and_then(|w| w.update(cx, |_, w, cx| w.display(cx).map(|d| d.id())).ok())
        .flatten();
    let options = gpui::WindowOptions {
        app_id: Some(crate::installer::window_app_id().into()),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(display, size(px(460.), px(560.)), cx))),
        display_id: display,
        window_min_size: Some(size(px(380.), px(420.))),
        window_background: WindowBackgroundAppearance::Opaque,
        ..rf_ui::title_bar::window_options()
    };
    let _ = rf_ui::root::open(options, cx, move |window, cx| {
        cx.new(|cx| OpenWithView::new(paths, window, cx))
    });
}

struct OpenWithView {
    paths: Vec<PathBuf>,
    ext: String,
    apps: Vec<AppEntry>,
    selected_id: Option<String>,
    set_as_default: bool,
    search: Entity<InputState>,
    query: String,
    error: Option<String>,
    _sub: Subscription,
}

impl OpenWithView {
    fn new(paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let first = paths[0].clone();
        let ext = rf_win::openwith::ext_for_items(&paths).unwrap_or_else(|| {
            first
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e.to_ascii_lowercase()))
                .unwrap_or_default()
        });
        let def_name = rf_win::openwith::default_app_name(&first);

        let mut apps: Vec<AppEntry> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for (idx, a) in rf_win::openwith::handlers(&ext).into_iter().enumerate() {
            if seen.insert(a.id.clone()) {
                let is_default = def_name.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(&a.name))
                    || (def_name.is_none() && idx == 0);
                let icon = a.icon.as_ref().and_then(|ic| {
                    let bgra = rf_win::thumbs::Bgra {
                        width: ic.width,
                        height: ic.height,
                        data: ic.bgra.clone(),
                    };
                    crate::image_cache::to_render_image(&bgra)
                });
                apps.push(AppEntry {
                    id: a.id,
                    name: a.name,
                    icon,
                    recommended: true,
                    is_default,
                });
            }
        }
        for a in rf_win::openwith::other_apps(&ext) {
            if seen.insert(a.id.clone()) {
                let icon = a.icon.as_ref().and_then(|ic| {
                    let bgra = rf_win::thumbs::Bgra {
                        width: ic.width,
                        height: ic.height,
                        data: ic.bgra.clone(),
                    };
                    crate::image_cache::to_render_image(&bgra)
                });
                apps.push(AppEntry {
                    id: a.id,
                    name: a.name,
                    icon,
                    recommended: false,
                    is_default: false,
                });
            }
        }

        let selected_id = apps.first().map(|a| a.id.clone());
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter apps…"));
        let _sub = cx.subscribe_in(&search, window, |this, state, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                this.query = state.read(cx).value().to_string();
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                this.confirm(window, cx);
            }
            _ => {}
        });

        Self {
            paths,
            ext,
            apps,
            selected_id,
            set_as_default: false,
            search,
            query: String::new(),
            error: None,
            _sub,
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel_id) = self.selected_id.clone() else {
            self.error = Some("Select an application from the list.".into());
            cx.notify();
            return;
        };
        let ext = self.ext.clone();
        let set_default = self.set_as_default;
        let paths = self.paths.clone();
        crate::archive_view::with_real_items(cx, paths, move |real| {
            std::thread::spawn(move || {
                if set_default && !ext.is_empty() {
                    if let Err(e) = rf_win::openwith::set_default(&ext, &sel_id) {
                        log::warn!("openwith set_default: {e:#}");
                    }
                }
                if let Err(e) = rf_win::openwith::invoke(&ext, &sel_id, &real) {
                    log::warn!("openwith invoke: {e:#}");
                }
            });
            Ok(())
        });
        window.remove_window();
    }

    fn filtered(&self) -> Vec<AppEntry> {
        let q = self.query.trim().to_ascii_lowercase();
        self.apps
            .iter()
            .filter(|a| q.is_empty() || a.name.to_ascii_lowercase().contains(&q) || a.id.to_ascii_lowercase().contains(&q))
            .cloned()
            .collect()
    }
}

impl Render for OpenWithView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let file_label = if self.paths.len() == 1 {
            self.paths[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            format!("{} items selected", self.paths.len())
        };
        let type_label = if self.ext.is_empty() {
            "this file type".to_string()
        } else {
            format!("{} files", self.ext)
        };

        let filtered = self.filtered();
        let recommended: Vec<AppEntry> = filtered.iter().filter(|a| a.recommended).cloned().collect();
        let others: Vec<AppEntry> = filtered.iter().filter(|a| !a.recommended).cloned().collect();

        let render_row = |app: AppEntry, p: &Palette, selected: bool, cx: &mut Context<Self>| -> AnyElement {
            let id_click = app.id.clone();
            let id_dbl = app.id.clone();
            let is_default = app.is_default;
            let icon_el: AnyElement = match app.icon {
                Some(pic) => img(pic).size(px(18.)).object_fit(ObjectFit::Contain).into_any_element(),
                None => Icon::new(L::AppWindow)
                    .size(px(16.))
                    .text_color(if selected { p.accent } else { p.text_secondary })
                    .into_any_element(),
            };
            h_flex()
                .id(SharedString::from(format!("ow-app-{}", app.id)))
                .w_full()
                .px_3()
                .py_2()
                .gap_2p5()
                .items_center()
                .rounded(theme::RADIUS_SM)
                .cursor_pointer()
                .when(selected, |d| d.bg(p.selection).border_1().border_color(p.selection_border))
                .when(!selected, |d| d.border_1().border_color(gpui::transparent_black()).hover(|s| s.bg(p.hover)))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    this.selected_id = Some(id_click.clone());
                    this.error = None;
                    if ev.click_count() >= 2 {
                        this.selected_id = Some(id_dbl.clone());
                        this.confirm(window, cx);
                    } else {
                        cx.notify();
                    }
                }))
                .child(icon_el)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).truncate().child(app.name))
                        .child(div().text_xs().text_color(p.text_tertiary).truncate().child(app.id)),
                )
                .when(is_default, |d| {
                    d.child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded(theme::RADIUS_SM)
                            .bg(p.selection)
                            .border_1()
                            .border_color(p.selection_border)
                            .text_xs()
                            .text_color(p.accent)
                            .child("Default"),
                    )
                })
                .into_any_element()
        };

        let mut list = v_flex().w_full().gap_1();
        if !recommended.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .pt_1()
                    .pb_0p5()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.accent)
                    .child("Recommended apps"),
            );
            for app in recommended {
                let sel = self.selected_id.as_deref() == Some(app.id.as_str());
                list = list.child(render_row(app, &p, sel, cx));
            }
        }
        if !others.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .pt_2()
                    .pb_0p5()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_secondary)
                    .child("Other apps"),
            );
            for app in others {
                let sel = self.selected_id.as_deref() == Some(app.id.as_str());
                list = list.child(render_row(app, &p, sel, cx));
            }
        }
        if filtered.is_empty() {
            list = list.child(div().p_4().text_sm().text_color(p.text_secondary).child("No matching apps found."));
        }

        let checked = self.set_as_default;

        v_flex()
            .size_full()
            .bg(p.window_bg)
            .text_color(p.text)
            .child(
                p.title_bar(
                    theme::TITLEBAR_H,
                    h_flex()
                        .h_full()
                        .px_3()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(L::AppWindow).size(px(14.)).text_color(p.accent))
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Şununla aç"))),
                ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .gap_3()
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(file_label))
                            .when(!self.ext.is_empty(), |d| {
                                d.child(div().text_xs().text_color(p.text_secondary).child(self.ext.clone()))
                            }),
                    )
                    .child(crate::text_menu::input(&self.search))
                    .child(
                        div()
                            .id("ow-list-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_1p5()
                            .rounded(theme::RADIUS)
                            .bg(p.content_bg)
                            .border_1()
                            .border_color(p.border)
                            .child(list),
                    )
                    .when_some(self.error.clone(), |d, err| d.child(div().text_xs().text_color(p.danger).child(err)))
                    .when(!self.ext.is_empty(), |d| {
                        d.child(
                            h_flex()
                                .id("ow-default-check")
                                .gap_2()
                                .items_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_as_default = !this.set_as_default;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .size(px(18.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(if checked { p.accent } else { p.border })
                                        .bg(if checked { p.accent } else { p.card_bg })
                                        .when(checked, |d| d.child(Icon::new(L::Check).size(px(12.)).text_color(p.accent_text))),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text)
                                        .child(format!("Always use this app for {type_label}")),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("ow-cancel")
                                    .px_4()
                                    .py_1p5()
                                    .rounded(theme::RADIUS_SM)
                                    .bg(p.tile_bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.tile_hover))
                                    .text_sm()
                                    .child(t!("İptal"))
                                    .on_click(|_, window, _| window.remove_window()),
                            )
                            .child(
                                div()
                                    .id("ow-confirm")
                                    .px_5()
                                    .py_1p5()
                                    .rounded(theme::RADIUS_SM)
                                    .bg(p.accent)
                                    .text_color(p.accent_text)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
                                    .text_sm()
                                    .child(t!("Aç"))
                                    .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                            ),
                    ),
            )
    }
}
