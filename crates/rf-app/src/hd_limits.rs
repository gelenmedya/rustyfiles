//! The Downloads page's speed menu: the limits, slow mode with its hours, and the proxy. hyperdownload keeps them all (its own window
//! and the browser's popup change them too), so they are read from it when the menu opens and changed there: a second copy in
//! rustyfiles' settings would only drift apart. A row the installed hyperdownload has nothing for is left out.

use std::cell::Cell;
use std::rc::Rc;

use gpui::*;
use rf_ui::IconName as L;
use serde_json::{Value, json};

use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::hyperdownload::{Unavailable, connect};
use crate::prompt::{Button, Choice, Kind};
use crate::t;

const DOWN: &str = "max-overall-download-limit";
const UP: &str = "max-overall-upload-limit";
const SLOW: &str = "hd-slow-mode";
const SLOW_DOWN: &str = "hd-alt-download-limit";
const HOURS: &str = "hd-slow-schedule-enabled";
const FROM: &str = "hd-slow-schedule-start";
const TO: &str = "hd-slow-schedule-end";

/// hyperdownload answers with text, whatever the option is.
fn number(options: &Value, key: &str) -> u64 {
    options.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0)
}

fn is_on(options: &Value, key: &str) -> bool {
    options.get(key).is_some_and(|v| v == true || v == "true")
}

/// A limit in KB/s as it is typed; nothing typed is no limit. Pure.
fn kb_per_s(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() { Some(0) } else { text.parse().ok().filter(|n| *n <= 1_000_000) }
}

fn clock(minutes: u64) -> String {
    format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
}

/// "09:00 - 23:30" as minutes after midnight. Pure.
fn hours(text: &str) -> Option<(u64, u64)> {
    let minutes = |t: &str| {
        let (h, m) = t.trim().split_once([':', '.'])?;
        let (h, m) = (h.parse::<u64>().ok()?, m.parse::<u64>().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let (from, to) = text.split_once(['-', '–'])?;
    Some((minutes(from)?, minutes(to)?)).filter(|(from, to)| from != to)
}

/// What the row says after its name.
fn limit_text(kb: u64) -> String {
    if kb == 0 { t!("Sınırsız").to_string() } else { crate::transfer_view::speed_text(kb as f64 * 1024.) }
}

/// Sends one command (hyperdownload is started when it is not running) and shows why when it is refused.
fn send(method: &'static str, params: Value, title: &'static str, window: &mut Window, cx: &mut App) {
    let win = window.window_handle();
    cx.spawn(async move |cx| {
        let done = cx.background_executor().spawn(async move { connect().map_err(why_not)?.call(method, vec![params]).map(|_| ()) }).await;
        if let Err(why) = done {
            let _ = win.update(cx, |_, window, cx| crate::prompt::notice(title, why, window, cx));
        }
    })
    .detach();
}

fn why_not(e: Unavailable) -> String {
    match e {
        Unavailable::NotInstalled => t!("hyperdownload kurulu değil: Ayarlar › Eklentiler'den kurabilirsiniz").to_string(),
        Unavailable::NoAnswer(why) => why,
    }
}

/// Reads what is set now and opens the menu at the pointer.
pub fn open_menu(window: &mut Window, cx: &mut App) {
    let (win, at) = (window.window_handle(), window.mouse_position());
    cx.spawn(async move |cx| {
        let now = cx
            .background_executor()
            .spawn(async move {
                let rpc = connect().map_err(why_not)?;
                Ok::<_, String>((rpc.call("aria2.getGlobalOption", vec![])?, rpc.call("hd.getProxy", vec![]).ok()))
            })
            .await;
        let _ = win.update(cx, |_, window, cx| match now {
            Ok((options, proxy)) => {
                fluent_menu::show(Menu { quick: Vec::new(), items: items(&options, proxy) }, at, window, cx);
            }
            Err(why) => crate::prompt::notice(t!("Hız ve proxy"), why, window, cx),
        });
    })
    .detach();
}

fn items(options: &Value, proxy: Option<Value>) -> Vec<Item> {
    let limit = |name: &'static str, key: &'static str| {
        let kb = number(options, key).div_ceil(1024);
        Item::action(name, MenuIcon::None, move |window, cx| ask_limit(name, key, kb, window, cx)).hint(limit_text(kb))
    };
    let slow = is_on(options, SLOW);
    let mut items = vec![
        limit(t!("İndirme hızı sınırı…"), DOWN),
        limit(t!("Yükleme hızı sınırı…"), UP),
        Item::Separator,
        Item::action(t!("Yavaş mod"), MenuIcon::None, move |window, cx| {
            send("aria2.changeGlobalOption", json!({ SLOW: (!slow).to_string() }), t!("Yavaş mod"), window, cx)
        })
        .checked(slow),
        limit(t!("Yavaş modun indirme hızı…"), SLOW_DOWN),
    ];
    if options.get(HOURS).is_some() {
        let (on, from, to) = (is_on(options, HOURS), number(options, FROM), number(options, TO));
        let text = format!("{} - {}", clock(from), clock(to));
        let row = Item::action(t!("Yavaş modun saatleri…"), MenuIcon::None, {
            let text = text.clone();
            move |window, cx| ask_hours(if on { text.clone() } else { String::new() }, window, cx)
        });
        items.push(if on { row.hint(text) } else { row });
    }
    if let Some(proxy) = proxy {
        items.push(Item::Separator);
        items.push(Item::action(t!("Proxy…"), MenuIcon::Lucide(L::Globe), move |window, cx| ask_proxy(proxy.clone(), window, cx)));
    }
    items
}

fn ask_limit(name: &'static str, key: &'static str, kb: u64, window: &mut Window, cx: &mut App) {
    crate::prompt::show(
        name.trim_end_matches('…'),
        Some(t!("KB/sn olarak. Boş ya da 0: sınırsız.").to_string()),
        Some((if kb == 0 { String::new() } else { kb.to_string() }, "0".to_string())),
        vec![
            Button::new(t!("Uygula"), Kind::Primary, move |text, window, cx| {
                let Some(kb) = kb_per_s(&text.unwrap_or_default()) else { return Err(t!("0 ile 1.000.000 arasında bir sayı girin").to_string()) };
                send("aria2.changeGlobalOption", json!({ key: (kb * 1024).to_string() }), name, window, cx);
                Ok(())
            }),
            Button::cancel(),
        ],
        window,
        cx,
    );
}

fn ask_hours(now: String, window: &mut Window, cx: &mut App) {
    let title = t!("Yavaş modun saatleri…").trim_end_matches('…');
    crate::prompt::show(
        title,
        Some(t!("Yavaş mod bu saatlerde kendiliğinden açılır ve kapanır. Boş bırakırsanız zamanlama kapanır.").to_string()),
        Some((now, "09:00 - 23:00".to_string())),
        vec![
            Button::new(t!("Uygula"), Kind::Primary, move |text, window, cx| {
                let text = text.unwrap_or_default();
                let change = if text.trim().is_empty() {
                    json!({ HOURS: "false" })
                } else {
                    let Some((from, to)) = hours(&text) else { return Err(t!("09:00 - 23:00 gibi iki ayrı saat girin").to_string()) };
                    json!({ HOURS: "true", FROM: from.to_string(), TO: to.to_string() })
                };
                send("aria2.changeGlobalOption", change, title, window, cx);
                Ok(())
            }),
            Button::cancel(),
        ],
        window,
        cx,
    );
}

const MODES: [&str; 3] = ["system", "manual", "direct"];

/// The address in the field: with the user's name in front, as it is typed. Pure.
fn with_name(url: &str, name: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) if !name.is_empty() => format!("{scheme}://{name}@{rest}"),
        _ => url.to_string(),
    }
}

fn ask_proxy(now: Value, window: &mut Window, cx: &mut App) {
    let text = |key: &str| now[key].as_str().unwrap_or_default().to_string();
    let mode = Rc::new(Cell::new(MODES.iter().position(|m| *m == text("mode")).unwrap_or(0)));
    let mode_was = mode.get();
    let address = with_name(&text("url"), &text("username"));
    let choice = Choice {
        label: t!("İndirmeler için").into(),
        options: vec![t!("Windows'un proxy'si").into(), t!("Bu adres").into(), t!("Proxy yok").into()],
        selected: mode.clone(),
    };
    let (was, bypass, has_password) = (address.clone(), text("bypass"), now["hasPassword"] == true);
    crate::prompt::show_with(
        "Proxy",
        Some(t!("HTTP, HTTPS ya da SOCKS. Ad gerekiyorsa adresin başına yazın: http://ad@adres:8080. Parola sonra sorulur. Torrentler proxy kullanmaz.").to_string()),
        Some((address, "http://127.0.0.1:8080".to_string())),
        vec![choice],
        vec![
            Button::new(t!("Uygula"), Kind::Primary, move |text, window, cx| {
                let address = text.unwrap_or_default().trim().to_string();
                // (a new address is meant to be used, also when only the field was changed and not the choice under it)
                let mode = if address != was && !address.is_empty() && mode.get() == mode_was { "manual" } else { MODES[mode.get()] };
                if mode == "manual" && address.is_empty() {
                    return Err(t!("Bir proxy adresi girin").to_string());
                }
                let same = address == was;
                let asked = json!({ "mode": mode, "url": address, "bypass": bypass, "keepPassword": same });
                // a name without a word of its own: that is asked for next, hidden as it is typed
                if mode == "manual" && address.contains('@') && !(same && has_password) {
                    window.defer(cx, move |window, cx| ask_password(asked, window, cx));
                } else {
                    send("hd.setProxy", asked, "Proxy", window, cx);
                }
                Ok(())
            }),
            Button::cancel(),
        ],
        window,
        cx,
    );
}

fn ask_password(asked: Value, window: &mut Window, cx: &mut App) {
    crate::prompt::show_secret(
        t!("Proxy parolası"),
        None,
        String::new(),
        vec![
            Button::new(t!("Uygula"), Kind::Primary, move |text, window, cx| {
                let mut asked = asked.clone();
                asked["password"] = json!(text.unwrap_or_default());
                send("hd.setProxy", asked, "Proxy", window, cx);
                Ok(())
            }),
            Button::cancel(),
        ],
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    // (gpui has a `test` of its own)
    use core::prelude::v1::test;

    #[test]
    fn a_limit_is_a_number_or_nothing() {
        assert_eq!((kb_per_s(""), kb_per_s(" 500 "), kb_per_s("0")), (Some(0), Some(500), Some(0)));
        assert!(kb_per_s("fast").is_none() && kb_per_s("-1").is_none() && kb_per_s("1000001").is_none());
    }

    #[test]
    fn hours_are_read_as_they_are_shown() {
        assert_eq!(hours(&format!("{} - {}", clock(540), clock(1410))), Some((540, 1410)));
        // (over midnight, and with a point)
        assert_eq!(hours("22.00–6:30"), Some((1320, 390)));
        for bad in ["", "9", "09:00", "24:00 - 1:00", "9:60 - 10:00", "09:00 - 09:00"] {
            assert_eq!(hours(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_row_needs_an_add_on_that_has_it() {
        let old = json!({ DOWN: "0", UP: "0", SLOW: "false", SLOW_DOWN: "1048576" });
        assert_eq!(items(&old, None).len(), 5);
        let new = json!({ DOWN: "0", SLOW: "true", HOURS: "true", FROM: "540", TO: "1380" });
        assert_eq!(items(&new, Some(json!({ "mode": "system" }))).len(), 8);
        assert_eq!(with_name("http://127.0.0.1:8080", "me"), "http://me@127.0.0.1:8080");
        assert_eq!(with_name("http://127.0.0.1:8080", ""), "http://127.0.0.1:8080");
    }
}
