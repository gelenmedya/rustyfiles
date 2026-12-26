//! The screen time's readout (`dock_screen_time`): how long the PC was used today, and in the tip the programs that were in front the
//! longest. The rules are `rf_core::screen_time`'s.
//!
//! WHAT IS READ, every few seconds and only while the switch is on: which program the window in front belongs to, and when the last key
//! or mouse input was. WHAT IS KEPT, in `screen-time.json` beside the settings: the program's name and its seconds for each of the last
//! seven days. No window title, no file, no address; nothing leaves the PC. Switched off, the file goes.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Context, Task};
use rf_core::screen_time::{self, Log};
use rf_win::dock::status_order::Readout;

use super::readout::Shown;
use super::right::RightIsland;
use crate::t;

const EVERY: Duration = Duration::from_secs(5);
/// Without a key or the mouse for this long nobody is there. (Long enough for reading a page; a film counts with this much of it.)
const AWAY: Duration = Duration::from_secs(5 * 60);
/// How often the file is written while there is something new.
const SAVE: Duration = Duration::from_secs(60);
const TOP: usize = 5;

fn file() -> Option<PathBuf> {
    Some(crate::settings::app_dir()?.join("screen-time.json"))
}

fn save(log: &Log) {
    let Some(path) = file() else { return };
    // (written beside it and put in its place: a PC switched off in the middle leaves the old one)
    let new = path.with_extension("new");
    if let Err(e) = std::fs::write(&new, log.write()).and_then(|()| std::fs::rename(&new, &path)) {
        log::warn!("screen time: not saved: {e}");
    }
}

/// Reads, counts and saves on the background threads; made there and handed back and forth.
struct Counter {
    log: Log,
    names: HashMap<PathBuf, String>,
    last: Option<Instant>,
    saved: Instant,
    new: bool,
}

impl Counter {
    fn load() -> Counter {
        let log = file().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| Log::read(&t)).unwrap_or_default();
        Counter { log, names: HashMap::new(), last: None, saved: Instant::now(), new: false }
    }

    /// The name people know the program in front by. `None`: nothing is in front (the lock screen, the desktop between two windows).
    fn in_front(&mut self) -> Option<String> {
        let path = rf_win::switcher::program_in_front()?;
        if let Some(n) = self.names.get(&path) {
            return Some(n.clone());
        }
        let stem = path.file_stem()?.to_string_lossy().into_owned();
        let name = rf_win::pe::info(&path).and_then(|i| i.description).filter(|d| !d.trim().is_empty()).unwrap_or(stem);
        self.names.insert(path, name.clone());
        Some(name)
    }

    fn step(&mut self) {
        let since = self.last.replace(Instant::now()).map_or(0, |t| t.elapsed().as_millis() as u64);
        let seconds = screen_time::sample(since, EVERY.as_millis() as u64);
        if seconds > 0
            && rf_win::indexer::idle_for() < AWAY
            && let Some(name) = self.in_front()
        {
            self.log.add(chrono::Local::now().date_naive(), &name, seconds);
            self.new = true;
        }
        if self.new && self.saved.elapsed() >= SAVE {
            save(&self.log);
            (self.new, self.saved) = (false, Instant::now());
        }
    }
}

pub fn follow(cx: &mut Context<RightIsland>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut counter = cx.background_executor().spawn(async { Counter::load() }).await;
        loop {
            // (counted also while the dock is away: a full-screen program is screen time too)
            counter = cx
                .background_executor()
                .spawn(async move {
                    counter.step();
                    counter
                })
                .await;
            let shown = shown(&counter.log, chrono::Local::now().date_naive());
            if this.update(cx, |me, cx| me.set_readout(Readout::ScreenTime, Some(shown), cx)).is_err() {
                break;
            }
            cx.background_executor().timer(EVERY).await;
        }
    })
}

/// The switch was turned off: what was kept goes.
pub fn forget() {
    if let Some(f) = file() {
        let _ = std::fs::remove_file(f);
    }
}

/// "3:05": hours and minutes.
fn time(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 3600, seconds / 60 % 60)
}

fn shown(log: &Log, today: chrono::NaiveDate) -> Shown {
    let total = time(log.total(today));
    let mut tip = vec![t!("Bugün: {t}").replace("{t}", &total)];
    tip.extend(log.top(today, TOP).into_iter().filter(|(_, s)| *s >= 60).map(|(n, s)| format!("{}  {n}", time(s))));
    tip.extend(log.average_before(today).map(|a| t!("Önceki günlerin ortalaması: {t}").replace("{t}", &time(a))));
    Shown { lines: vec![total], tip: tip.join("\n") }
}

#[cfg(test)]
mod tests {
    // Explicit imports keep GPUI's test attribute from shadowing #[test].
    use super::{Log, shown};

    #[test]
    fn the_button_has_the_day_and_the_tip_its_programs() {
        let day = |d| chrono::NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let mut log = Log::default();
        log.add(day(25), "Code", 7200);
        log.add(day(26), "Code", 3 * 3600);
        log.add(day(26), "Firefox", 300);
        log.add(day(26), "Blink", 5);
        let s = shown(&log, day(26));
        assert_eq!(s.lines, ["3:05"]);
        assert_eq!(s.tip.lines().count(), 4, "less than a minute is left out");
        assert_eq!(shown(&Log::default(), day(26)).lines, ["0:00"]);
    }
}
