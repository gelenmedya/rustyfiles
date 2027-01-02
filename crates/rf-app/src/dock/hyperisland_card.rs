//! Settings' card for what HyperIsland shows: one chip per event category (and separate chips for track changes,
//! playback resumed, and playback paused — discussion 7484), lit while that event is shown; a click hides it or
//! brings it back. The names and list rules live in `rf_win::dock::hyperisland::events`; this file only draws the
//! chips and writes `dock_hyperisland_hidden`.
//!
//! A card of its own and not entries of `dock_page::entries` for the same reason as `cc_card.rs` and `menu_card.rs`:
//! an entry is one control on one scalar field, while this is a list placed right under HyperIsland's switch.

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, tokens::icon, v_flex};
use rf_win::dock::hyperisland::events::{self, EventItem};

use crate::settings::{self, Settings};
use crate::settings_view::{card_body, note_choices, shell};
use crate::t;
use crate::theme::Palette;

fn desc() -> &'static str {
    t!("İşaretli olanlar HyperIsland'da görünür; gizlemek ya da geri getirmek için üzerine tıklayın.")
}

fn name(item: EventItem) -> &'static str {
    match item {
        EventItem::Volume => t!("Ses düzeyi"),
        EventItem::Brightness => t!("Parlaklık"),
        EventItem::MusicTrack => t!("Şarkı değişimi"),
        EventItem::MusicPlay => t!("Oynatma ve devam"),
        EventItem::MusicPause => t!("Duraklatma"),
        EventItem::Headset => t!("Bluetooth kulaklık"),
        EventItem::Power => t!("Şarj ve düşük pil"),
        EventItem::Language => t!("Klavye dili"),
        EventItem::SafeToRemove => t!("Güvenli kaldırma"),
        EventItem::Transfer => t!("Kopyalama ve indirmeler"),
        EventItem::AddOn => t!("Eklenti bildirimleri"),
    }
}

pub(crate) fn card(p: &Palette, s: &Settings, live: bool) -> Div {
    let (accent, border, hover, pressed, secondary) = (p.accent, p.border, p.hover, p.pressed, p.text_secondary);
    let chip = |item: EventItem| -> AnyElement {
        let shown = !events::is_hidden(&s.dock_hyperisland_hidden, item);
        let label = name(item);
        rf_ui::a11y::checkbox(h_flex().id(SharedString::from(format!("dock-hi-ev-{}", item.key()))), label, shown)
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
            .child(label)
            .when(live, |d| {
                d.cursor_pointer().hover(move |d| d.bg(pressed)).on_click(move |_, _, cx| {
                    settings::update(cx, move |s| s.dock_hyperisland_hidden = events::with_hidden(&s.dock_hyperisland_hidden, item, shown))
                })
            })
            .into_any_element()
    };
    let group = |title: &'static str, items: &[EventItem]| {
        let chips: Vec<AnyElement> = items.iter().copied().map(chip).collect();
        v_flex()
            .pl(px(50.))
            .pr_4()
            .pb_3()
            .gap_2()
            .child(div().text_xs().text_color(secondary).child(title))
            .child(h_flex().flex_wrap().gap_2().children(chips))
    };
    note_choices(EventItem::ALL.into_iter().map(name));
    let inner = v_flex()
        .child(card_body(p, L::SlidersHorizontal, t!("HyperIsland'da gösterilenler").into(), Some(desc().into()), None))
        .child(group(t!("Ses ve ekran"), &[EventItem::Volume, EventItem::Brightness]))
        .child(group(t!("Medya"), &[EventItem::MusicTrack, EventItem::MusicPlay, EventItem::MusicPause]))
        .child(group(
            t!("Aygıtlar ve sistem"),
            &[EventItem::Headset, EventItem::Power, EventItem::Language, EventItem::SafeToRemove, EventItem::Transfer, EventItem::AddOn],
        ));
    shell(p).child(if live { inner } else { inner.opacity(0.55) })
}

#[cfg(test)]
mod tests {
    use super::{EventItem, name};
    use std::collections::HashSet;

    #[test]
    fn every_hyperisland_event_has_a_distinct_name() {
        crate::dock_page::while_turkish(|| {
            let names: HashSet<&str> = EventItem::ALL.into_iter().map(name).collect();
            assert_eq!(names.len(), EventItem::ALL.len());
            assert!(names.iter().all(|n| !n.trim().is_empty()));
        });
    }
}
