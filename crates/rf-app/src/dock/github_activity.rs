//! The GitHub activity's readout (`dock_github_user`): today's public contributions of a user and the last seven days', and in the tip
//! the row of days and the year. A click opens the profile. The page is read by `rf_core::contributions`; nothing but the user name
//! goes to GitHub, no sign-in and no key.

use std::time::Duration;

use gpui::{App, Context, Task};
use rf_core::contributions::{self, Activity};
use rf_win::dock::status_order::Readout;

use super::readout::Shown;
use super::right::RightIsland;
use crate::settings::Settings;
use crate::t;

/// How often GitHub is asked.
const EVERY: Duration = Duration::from_secs(30 * 60);
/// How soon it is asked again when it did not answer (after a sign-in the network is often not there yet).
const AGAIN: Duration = Duration::from_secs(3 * 60);
/// How often the settings and the date are looked at between two readings.
const LOOK: Duration = Duration::from_secs(5);
const TIMEOUT_MS: u32 = 20_000;
/// (a year's page is about 300 KB)
const MAX_BYTES: usize = 4 * 1024 * 1024;

fn user(cx: &App) -> String {
    cx.try_global::<Settings>().map(|s| s.dock_github_user.trim().to_string()).unwrap_or_default()
}

fn fetch(user: &str) -> Option<Activity> {
    let page = rf_win::weather::http_get_limited(&format!("https://github.com/users/{user}/contributions"), TIMEOUT_MS, MAX_BYTES);
    match page {
        Ok(html) => {
            let found = contributions::parse(&html);
            if found.is_none() {
                log::warn!("github activity: the page was not understood");
            }
            found
        }
        Err(e) => {
            log::info!("github activity: not read: {e:#}");
            None
        }
    }
}

pub fn follow(cx: &mut Context<RightIsland>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut asked: Option<(String, std::time::Instant, Duration)> = None;
        let mut last: Option<Activity> = None;
        loop {
            let Ok((name, seen)) = this.update(cx, |me, cx| (user(cx), me.seen(cx))) else { break };
            let another = asked.as_ref().is_none_or(|(n, ..)| *n != name);
            let due = another || asked.as_ref().is_some_and(|(_, at, wait)| at.elapsed() >= *wait);
            if another {
                last = None;
            }
            if seen && due && contributions::valid_name(&name) {
                let n = name.clone();
                let now = cx.background_executor().spawn(async move { fetch(&n) }).await;
                asked = Some((name.clone(), std::time::Instant::now(), if now.is_some() { EVERY } else { AGAIN }));
                // (without an answer the last figures stay)
                last = now.or(last);
            }
            let shown = shown(&name, last.as_ref(), chrono::Local::now().date_naive());
            if this.update(cx, |me, cx| me.set_readout(Readout::Github, Some(shown), cx)).is_err() {
                break;
            }
            cx.background_executor().timer(LOOK).await;
        }
    })
}

fn shown(name: &str, activity: Option<&Activity>, today: chrono::NaiveDate) -> Shown {
    let Some(a) = activity else {
        let why = if contributions::valid_name(name) { t!("GitHub'a ulaşılamadı") } else { t!("Bu bir GitHub kullanıcı adı değil") };
        return Shown { lines: vec!["–".into()], tip: format!("GitHub: {name}\n{why}") };
    };
    let (day, week) = (a.today(today), a.week(today));
    let say = |words: &str, n: u32| words.replace("{n}", &n.to_string());
    let tip = [
        format!("GitHub: {name}"),
        say(t!("Bugün {n} katkı"), day),
        say(t!("Son 7 günde {n}"), week),
        say(t!("Üst üste {n} gün"), a.streak(today)),
        say(t!("Son bir yılda {n}"), a.total()),
    ];
    Shown { lines: vec![format!("+{day}"), format!("7d {week}")], tip: tip.join("\n") }
}

/// The click: the user's profile in the browser.
pub fn open(cx: &mut App) {
    let name = user(cx);
    if !contributions::valid_name(&name) {
        return;
    }
    rf_win::look::win::allow_any_foreground();
    std::thread::spawn(move || {
        let url = format!("https://github.com/{name}");
        super::panel_parts::open_now("github activity: the profile could not be opened", move || rf_win::shell::open(std::path::Path::new(&url)));
    });
}

#[cfg(test)]
mod tests {
    // Explicit imports keep GPUI's test attribute from shadowing #[test].
    use super::{contributions, shown};

    #[test]
    fn the_button_has_today_and_the_week_and_a_dash_before_the_first_answer() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
        let html = r#"<td data-date="2026-12-26" id="a"></td><td data-date="2026-12-25" id="b"></td><tool-tip for="a">2 contributions</tool-tip><tool-tip for="b">3 contributions</tool-tip>"#;
        let s = shown("octocat", contributions::parse(html).as_ref(), today);
        assert_eq!(s.lines, ["+2", "7d 5"]);
        assert_eq!(s.tip.lines().count(), 5);
        assert_eq!(shown("octocat", None, today).lines, ["–"]);
    }
}
