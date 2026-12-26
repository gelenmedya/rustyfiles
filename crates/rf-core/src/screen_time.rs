//! How long each program was in front, day by day (`dock_screen_time`). Pure: the samples come in, the totals go out, and the text of
//! the file they are kept in. The names are programs' names only: no window title and no file is ever kept.

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};

/// How many days are kept, today among them.
pub const KEEP_DAYS: u64 = 7;

/// Seconds by program for each day.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Log {
    /// By the date as `2026-12-26`: in that form the order of the texts is the order of the days.
    days: BTreeMap<String, BTreeMap<String, u32>>,
}

fn key(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

impl Log {
    /// The kept file; an empty log for a text that is none.
    pub fn read(json: &str) -> Log {
        serde_json::from_str(json).unwrap_or_default()
    }

    pub fn write(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// `program` was in front for `seconds` more on `day`; days that are too old go.
    pub fn add(&mut self, day: NaiveDate, program: &str, seconds: u32) {
        let slot = self.days.entry(key(day)).or_default().entry(program.to_string()).or_default();
        *slot = slot.saturating_add(seconds);
        if let Some(first) = day.checked_sub_days(Days::new(KEEP_DAYS - 1)) {
            let first = key(first);
            self.days.retain(|d, _| *d >= first);
        }
    }

    pub fn total(&self, day: NaiveDate) -> u32 {
        self.days.get(&key(day)).map_or(0, |d| d.values().fold(0, |a, s| a.saturating_add(*s)))
    }

    /// The programs of a day, the longest first, at most `count`.
    pub fn top(&self, day: NaiveDate, count: usize) -> Vec<(&str, u32)> {
        let mut all: Vec<(&str, u32)> = self.days.get(&key(day)).into_iter().flatten().map(|(n, s)| (n.as_str(), *s)).collect();
        all.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        all.truncate(count);
        all
    }

    /// The average of the days before `today` that have any time in them.
    pub fn average_before(&self, today: NaiveDate) -> Option<u32> {
        let today = key(today);
        let days: Vec<u64> = self.days.iter().filter(|(d, _)| **d < today).map(|(_, apps)| apps.values().map(|s| u64::from(*s)).sum()).filter(|t| *t > 0).collect();
        (!days.is_empty()).then(|| (days.iter().sum::<u64>() / days.len() as u64) as u32)
    }
}

/// The seconds a sample stands for: the time since the last one, unless that is much longer than the pace of sampling (the PC slept, or
/// the Dock was away), when nobody can say what was in front.
pub fn sample(since_last_ms: u64, every_ms: u64) -> u32 {
    if since_last_ms > every_ms * 3 { 0 } else { (since_last_ms / 1000) as u32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }

    #[test]
    fn the_time_adds_up_by_program_and_day() {
        let mut log = Log::default();
        for (day, app, s) in [(24, "Code", 100), (25, "Code", 50), (25, "Firefox", 70), (25, "Code", 30)] {
            log.add(d(day), app, s);
        }
        assert_eq!((log.total(d(25)), log.total(d(26))), (150, 0));
        assert_eq!(log.top(d(25), 1), [("Code", 80)]);
        assert_eq!((log.average_before(d(25)), log.average_before(d(24))), (Some(100), None));
        assert_eq!(Log::read(&log.write()), log);
    }

    #[test]
    fn a_week_is_kept_and_a_broken_file_starts_anew() {
        let mut log = Log::default();
        log.add(d(1), "Old", 10);
        log.add(d(2), "Kept", 10);
        log.add(d(8), "New", 10);
        assert_eq!((log.total(d(1)), log.total(d(2))), (0, 10));
        for text in ["", "[]", "{\"x\":1}", "{\"2026-12-01\":{\"a\":-1}}"] {
            assert_eq!(Log::read(text), Log::default());
        }
    }

    #[test]
    fn a_sleep_between_two_samples_counts_for_nothing() {
        assert_eq!((sample(5_000, 5_000), sample(9_900, 5_000)), (5, 9));
        assert_eq!(sample(3_600_000, 5_000), 0);
    }
}
