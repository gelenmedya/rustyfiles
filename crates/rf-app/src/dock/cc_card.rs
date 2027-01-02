//! Settings' card for what our control centre shows: one chip for each part of the panel (a tile, a card, the row of quick buttons)
//! and one for each quick button, lit while that thing is shown; a click hides it or shows it again. The names and the rule for the
//! list are `cc_model` (`PARTS`, `Quick`, `with_hidden`, tested there); add-ons have their own opt-in list (rfquickshare #1).
//!
//! WHY (the panel has everything Windows' quick settings and macOS's Control Centre have, and the rest can be hidden): a panel that has everything is too much for whoever wants the volume
//! and nothing else. Everything is shown until it is hidden here, and what a machine does not have (a battery, a Wi-Fi radio) is
//! never shown whatever this list says.
//!
//! A card of its own and not an entry of the Dock page for the reason `status_card.rs` gives: an entry is one control on one field,
//! and this is a list. The page puts it right under the switch that chooses our control centre.

use rf_ui::{Icon, IconName as L, tokens::icon};
use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, v_flex};

use super::cc_model::{self, Quick, Words};
use crate::settings::{self, Settings};
use crate::settings_view::{card_body, note_choices, shell};
use crate::t;
use crate::theme::Palette;

fn desc() -> &'static str {
    t!("İşaretli olanlar panelde görünür; gizlemek ya da geri getirmek için üzerine tıklayın. Bilgisayarda olmayan bir şey (pil, Wi-Fi) zaten gösterilmez.")
}

// The card and Settings search must offer the same buttons after an add-on is installed or removed (rfquickshare #1).
fn quick_choices(words: Words, share: bool) -> impl Iterator<Item = (&'static str, &'static str)> + Clone {
    Quick::ALL.into_iter().map(move |q| (q.key(), q.name(words))).chain(share.then_some((crate::quick_share::ID, "Quick Share")))
}

pub(crate) fn card(p: &Palette, s: &Settings, live: bool) -> Div {
    let words = Words::current();
    let (accent, border, hover, pressed, secondary) = (p.accent, p.border, p.hover, p.pressed, p.text_secondary);
    let chip = |key: &'static str, label: &'static str| -> AnyElement {
        let shown = if key == crate::quick_share::ID {
            s.dock_cc_addons.iter().any(|id| id == key)
        } else {
            !s.dock_cc_hidden.iter().any(|h| h == key)
        };
        rf_ui::a11y::checkbox(h_flex().id(SharedString::from(format!("dock-cc-part-{key}"))), label, shown)
            .h(px(28.))
            .px_2p5()
            .gap_1p5()
            .items_center()
            .rounded(crate::theme::RADIUS_SM)
            .border_1()
            .border_color(if shown { accent } else { border })
            .bg(hover)
            .text_sm()
            .when(!shown, |d| d.text_color(secondary))
            .child(Icon::new(if shown { L::Check } else { L::EyeOff }).size(icon::SM))
            .when(key == crate::quick_share::ID, |d| d.child(svg().data(crate::quick_share::GLYPH).size(px(16.)).text_color(if shown { p.text } else { secondary })))
            .child(label)
            .when(live, |d| {
                d.cursor_pointer().hover(move |d| d.bg(pressed)).on_click(move |_, _, cx| settings::update(cx, move |s| {
                    if key == crate::quick_share::ID {
                        s.set_cc_addon(key, !shown);
                    } else {
                        s.dock_cc_hidden = cc_model::with_hidden(&s.dock_cc_hidden, key, shown);
                    }
                }))
            })
            .into_any_element()
    };
    let group = |title: &'static str, chips: Vec<AnyElement>| {
        v_flex().pl(px(50.)).pr_4().pb_3().gap_2().child(div().text_xs().text_color(secondary).child(title)).child(h_flex().flex_wrap().gap_2().children(chips))
    };
    let parts: Vec<AnyElement> = cc_model::PARTS.into_iter().map(|key| chip(key, cc_model::part_name(key, words))).collect();
    let choices = quick_choices(words, crate::addons_page::has_page(crate::settings_nav::Sub::AddonQuickShare));
    note_choices(cc_model::PARTS.into_iter().map(|key| cc_model::part_name(key, words)).chain(choices.clone().map(|(_, label)| label)));
    let quick = choices.map(|(key, label)| chip(key, label)).collect();
    let inner = v_flex()
        .child(card_body(p, L::SlidersHorizontal, t!("Denetim merkezinde gösterilenler").into(), Some(desc().into()), None))
        .child(group(t!("Kartlar ve döşemeler"), parts))
        .child(group(t!("Hızlı düğmeler"), quick));
    shell(p).child(if live { inner } else { inner.opacity(0.55) })
}

#[cfg(test)]
mod tests {
    use super::{Quick, Settings, Words, quick_choices};

    #[test]
    fn resetting_the_control_centre_row_restores_both_button_lists() {
        crate::dock_page::while_turkish(|| {
            let mut s = Settings { dock_cc_hidden: vec![Quick::Cast.key().into()], dock_enabled: true, ..Default::default() };
            s.set_cc_addon(crate::quick_share::ID, true);
            let rows = crate::settings_changed::changed(&s);
            let row = rows.iter().find(|r| r.fields.contains(&"dock_cc_addons")).expect("Quick Share in Changed");
            assert_eq!(row.sub, crate::settings_nav::Sub::DockRight);
            assert!(row.title.is_some() && row.fields.contains(&"dock_cc_hidden"));
            let back = crate::settings_changed::reset_row(&s, &row.fields).unwrap();
            assert!(back.dock_cc_hidden.is_empty() && back.dock_cc_addons.is_empty() && back.dock_enabled);
        });
    }

    #[test]
    fn quick_share_appears_after_the_built_in_buttons_only_when_installed() {
        let words = Words { tr: |s| s, pct: |p| p.to_string() };
        let built_in = quick_choices(words, false).collect::<Vec<_>>();
        assert_eq!(built_in, Quick::ALL.map(|q| (q.key(), q.name(words))));
        let mut installed = quick_choices(words, true).collect::<Vec<_>>();
        assert_eq!(installed.pop(), Some((crate::quick_share::ID, "Quick Share")));
        assert_eq!(installed, built_in);
    }
}
