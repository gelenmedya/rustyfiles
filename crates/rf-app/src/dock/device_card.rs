//! "My devices" under the device batteries' switch: every device seen connected, with its own switch and a bin that forgets it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use rf_ui::{Icon, IconName as L, tokens::icon};
use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, v_flex};

use crate::settings::{self, Settings};
use crate::settings_view::{card_body, icon_button, shell, switch};
use crate::t;
use crate::theme::Palette;

/// When a connected device was last asked to be forgotten: the note about it stays for [`NOTE_FOR`].
static REFUSED: Mutex<Option<Instant>> = Mutex::new(None);
const NOTE_FOR: Duration = Duration::from_secs(4);

fn forget(name: &str, cx: &mut App) {
    let mut list = super::device_battery::known();
    if !list.iter().any(|d| d.name == name && d.connected) {
        list.retain(|d| d.name != name);
        super::device_battery::save(&list);
        let name = name.to_string();
        settings::update(cx, move |s| s.dock_devices_hidden.retain(|n| *n != name));
        cx.refresh_windows();
        return;
    }
    if let Ok(mut at) = REFUSED.lock() {
        *at = Some(Instant::now());
    }
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(NOTE_FOR).await;
        let _ = cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

/// `live`: the switch above is on; otherwise the card is greyed and shows no list.
pub(crate) fn card(p: &Palette, s: &Settings, live: bool) -> Div {
    let refused = REFUSED.lock().ok().and_then(|at| *at).is_some_and(|at| at.elapsed() < NOTE_FOR);
    let known = if live { super::device_battery::known() } else { Vec::new() };
    let empty = live && known.is_empty();
    let rows = known.into_iter().enumerate().map(|(i, d)| {
        let (name, shown) = (d.name.clone(), !s.dock_devices_hidden.contains(&d.name));
        let flipped = d.name.clone();
        h_flex()
            .h(px(44.))
            .pl(px(50.))
            .pr_4()
            .gap_3()
            .items_center()
            .border_t_1()
            .border_color(p.border)
            .child(Icon::new(super::device_battery::icon(&d.kind)).size(icon::MD).text_color(p.text))
            .child(div().flex_1().min_w_0().truncate().text_sm().text_color(p.text).child(d.name.clone()))
            .child(icon_button(("dock-device-forget", i), p, L::Trash, t!("Cihazı listeden kaldır"), move |_, cx| forget(&name, cx)))
            .child(switch(("dock-device-shown", i), p, shown, move |_, cx| {
                let name = flipped.clone();
                settings::update(cx, move |s| {
                    s.dock_devices_hidden.retain(|n| *n != name);
                    if shown {
                        s.dock_devices_hidden.push(name);
                    }
                });
            }))
    });
    let note = |text: &'static str| div().px_4().py_2().text_sm().text_color(p.text_secondary).child(text);
    let inner = v_flex()
        .child(card_body(p, L::Battery, t!("Cihazlarım").into(), Some(t!("Bağlanmış cihazlar: her birini gösterin, gizleyin ya da unutturun.").into()), None))
        .children(rows)
        .when(empty, |d| d.child(note(t!("Henüz cihaz görülmedi"))))
        .when(live && refused, |d| d.child(note(t!("Bu cihaz hâlâ bağlı, bu yüzden listede kalıyor."))));
    shell(p).child(if live { inner } else { inner.opacity(0.55) })
}
