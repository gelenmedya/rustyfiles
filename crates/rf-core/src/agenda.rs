//! The user's own to-dos and events in the clock's panel (`dock_agenda`): what a typed line means ("Team lunch Friday at 1 pm"), and
//! the list as it is kept. Pure: the text and the time come in.
//!
//! A line with a day or a time in it is an event; any other is a to-do. The words for days and times are read in English and Turkish,
//! and dates and clock times as numbers in every language. Only what is surely a date is taken out of the text: "Call May" and "sat
//! down" stay as they are, "May 5" and "on sat" do not.

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};
use serde::{Deserialize, Serialize};

/// What a typed line says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// `None`: a to-do.
    pub day: Option<NaiveDate>,
    /// `None` with a day: the whole day.
    pub time: Option<NaiveTime>,
}

/// The longest text kept, letters.
pub const MAX_TEXT: usize = 200;

const DAYS: [(&str, &str, &str, Weekday); 7] = [
    ("monday", "mon", "pazartesi", Weekday::Mon),
    ("tuesday", "tue", "salı", Weekday::Tue),
    ("wednesday", "wed", "çarşamba", Weekday::Wed),
    ("thursday", "thu", "perşembe", Weekday::Thu),
    ("friday", "fri", "cuma", Weekday::Fri),
    ("saturday", "sat", "cumartesi", Weekday::Sat),
    ("sunday", "sun", "pazar", Weekday::Sun),
];

const MONTHS: [(&str, &str); 12] = [
    ("january", "ocak"),
    ("february", "şubat"),
    ("march", "mart"),
    ("april", "nisan"),
    ("may", "mayıs"),
    ("june", "haziran"),
    ("july", "temmuz"),
    ("august", "ağustos"),
    ("september", "eylül"),
    ("october", "ekim"),
    ("november", "kasım"),
    ("december", "aralık"),
];

/// A day as it was said, before the time is known.
enum Said {
    On(NaiveDate),
    /// A weekday's name: today counts only with a time still to come.
    Next(Weekday),
    /// A day and a month without a year: the next one.
    Yearly(u32, u32),
    /// Exactly this moment.
    At(NaiveDateTime),
}

fn month_of(w: &str) -> Option<u32> {
    let w = w.trim_end_matches('.');
    MONTHS.iter().position(|(en, tr)| w == *en || w == *tr || (w.len() == 3 && en.starts_with(w)) || w == "sept" && *en == "september").map(|i| i as u32 + 1)
}

/// "5", "5th", "21st".
fn day_number(w: &str) -> Option<u32> {
    let digits = ["st", "nd", "rd", "th"].iter().find_map(|s| w.strip_suffix(s)).unwrap_or(w).trim_end_matches('.');
    digits.parse().ok().filter(|d| (1..=31).contains(d))
}

/// "15:30", "9.45" is not one (a date in many countries), "3pm", "3:30pm".
fn clock(w: &str) -> Option<NaiveTime> {
    let (body, half) = match (w.strip_suffix("am"), w.strip_suffix("pm")) {
        (Some(b), _) => (b, Some(0)),
        (_, Some(b)) => (b, Some(12)),
        _ => (w, None),
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
        None if half.is_some() => (body.parse().ok()?, 0),
        _ => return None,
    };
    let h = match half {
        Some(add) if (1..=12).contains(&h) => h % 12 + add,
        Some(_) => return None,
        None => h,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

/// `2027-01-05`, `5.1.`, `05.01.2027`: a date in numbers.
fn numeric_date(w: &str) -> Option<Said> {
    if let Ok(d) = NaiveDate::parse_from_str(w, "%Y-%m-%d") {
        return Some(Said::On(d));
    }
    let mut parts = w.split('.');
    let (d, m) = (parts.next()?.parse::<u32>().ok()?, parts.next()?.parse::<u32>().ok()?);
    let (year, None) = (parts.next()?, parts.next()) else { return None };
    if year.is_empty() {
        return ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some(Said::Yearly(m, d));
    }
    (year.len() == 4).then(|| NaiveDate::from_ymd_opt(year.parse().ok()?, m, d)).flatten().map(Said::On)
}

/// Reads a typed line. `None` for a line with nothing in it.
pub fn parse(typed: &str, now: NaiveDateTime) -> Option<Line> {
    let words: Vec<&str> = typed.split_whitespace().collect();
    // (a comma after a word belongs to the sentence: "Tomorrow, call Ada")
    let low: Vec<String> = words.iter().map(|w| w.to_lowercase().replace('\u{307}', "").trim_end_matches([',', ';']).to_string()).collect();
    let at = |i: usize| low.get(i).map_or("", String::as_str);
    let mut used = vec![false; words.len()];
    let (mut said, mut time): (Option<Said>, Option<NaiveTime>) = (None, None);
    let mut i = 0;
    while i < low.len() {
        let before = if i > 0 { at(i - 1) } else { "" };
        // how many words it takes, and what it says
        let day = if said.is_some() { None } else { day_at(&at, i, before, now) };
        if let Some((n, s)) = day {
            said = Some(s);
            used[i..i + n].fill(true);
            if i > 0 && matches!(before, "on" | "next" | "this" | "gelecek" | "bu") {
                used[i - 1] = true;
            }
            i += n;
            continue;
        }
        if at(i) == "tonight" || at(i) == "akşam" && before == "bu" {
            if said.is_none() && time.is_none() {
                (said, time) = (Some(Said::On(now.date())), NaiveTime::from_hms_opt(20, 0, 0));
                used[i] = true;
                if at(i) == "akşam" {
                    used[i - 1] = true;
                }
            }
            i += 1;
            continue;
        }
        if time.is_none()
            && let Some((n, t)) = time_at(&at, i, before)
        {
            time = Some(t);
            used[i..i + n].fill(true);
            if i > 0 && matches!(before, "at" | "saat") {
                used[i - 1] = true;
            }
            i += n;
            continue;
        }
        i += 1;
    }
    let text = words.iter().zip(&used).filter(|(_, u)| !**u).map(|(w, _)| *w).collect::<Vec<_>>().join(" ");
    let text: String = text.trim_matches([',', ';', ' ']).chars().take(MAX_TEXT).collect();
    // nothing but a date: it is the text
    if text.is_empty() {
        let whole: String = words.join(" ").chars().take(MAX_TEXT).collect();
        return (!whole.is_empty()).then_some(Line { text: whole, day: None, time: None });
    }
    let today = now.date();
    let (day, time) = match said {
        Some(Said::At(moment)) => (Some(moment.date()), Some(moment.time())),
        Some(Said::On(d)) => (Some(d), time),
        Some(Said::Next(w)) => {
            let ahead = i64::from((7 + w.num_days_from_monday() - today.weekday().num_days_from_monday()) % 7);
            let ahead = if ahead == 0 && time.is_none_or(|t| t <= now.time()) { 7 } else { ahead };
            (today.checked_add_signed(Duration::days(ahead)), time)
        }
        Some(Said::Yearly(m, d)) => {
            // (29 February: the next year that has one)
            let next = (0..=8).filter_map(|y| NaiveDate::from_ymd_opt(today.year() + y, m, d)).find(|d| *d >= today);
            if next.is_none() {
                return Some(Line { text: words.join(" ").chars().take(MAX_TEXT).collect(), day: None, time: None });
            }
            (next, time)
        }
        // a time alone: today, or tomorrow when it is past
        None => (time.map(|t| if t > now.time() { today } else { today + Duration::days(1) }), time),
    };
    Some(Line { text, day, time })
}

fn day_at<'a>(at: &impl Fn(usize) -> &'a str, i: usize, before: &str, now: NaiveDateTime) -> Option<(usize, Said)> {
    let (w, today) = (at(i), now.date());
    let plus = |days: i64| today.checked_add_signed(Duration::days(days)).map(Said::On);
    match w {
        "today" | "bugün" => return Some((1, Said::On(today))),
        "tomorrow" | "yarın" => return Some((1, plus(1)?)),
        _ => {}
    }
    if let Some((.., day)) = DAYS.iter().find(|(en, short, tr, _)| w == *en || w == *tr || (w == *short && matches!(before, "on" | "next" | "this"))) {
        return Some((1, Said::Next(*day)));
    }
    if let Some(s) = numeric_date(w) {
        return Some((1, s));
    }
    // "in 3 days", "3 gün sonra"
    let (first, turkish) = if w == "in" { (i + 1, false) } else { (i, true) };
    if let Ok(n) = at(first).parse::<i64>()
        && (1..=999).contains(&n)
        && (!turkish || at(first + 2) == "sonra")
    {
        let moment = |d: Duration| now.checked_add_signed(d).map(|t| Said::At(t.with_second(0).unwrap_or(t).with_nanosecond(0).unwrap_or(t)));
        let s = match at(first + 1) {
            "day" | "days" | "gün" => plus(n),
            "week" | "weeks" | "hafta" => plus(n * 7),
            "hour" | "hours" | "saat" => moment(Duration::hours(n)),
            "minute" | "minutes" | "min" | "dakika" | "dk" => moment(Duration::minutes(n)),
            _ => None,
        };
        if let Some(s) = s {
            return Some((3, s));
        }
    }
    // "May 5", "5 May", and a year after them
    let (month, day) = match (month_of(w), day_number(w)) {
        (Some(m), _) => (m, day_number(at(i + 1))?),
        (_, Some(d)) => (month_of(at(i + 1))?, d),
        _ => return None,
    };
    if let Some(year) = Some(at(i + 2)).filter(|y| y.len() == 4).and_then(|y| y.parse::<i32>().ok()).filter(|y| (2000..2200).contains(y)) {
        return Some((3, Said::On(NaiveDate::from_ymd_opt(year, month, day)?)));
    }
    Some((2, Said::Yearly(month, day)))
}

fn time_at<'a>(at: &impl Fn(usize) -> &'a str, i: usize, before: &str) -> Option<(usize, NaiveTime)> {
    let w = at(i);
    // "3 pm", "3:30 pm"
    if matches!(at(i + 1), "am" | "pm")
        && let Some(t) = clock(&format!("{w}{}", at(i + 1)))
    {
        return Some((2, t));
    }
    if let Some(t) = clock(w) {
        return Some((1, t));
    }
    if matches!(w, "noon" | "öğlen") {
        return Some((1, NaiveTime::from_hms_opt(12, 0, 0)?));
    }
    // "at 3": the afternoon for the hours few people mean by night
    if matches!(before, "at" | "saat")
        && let Ok(h) = w.parse::<u32>()
    {
        return Some((1, NaiveTime::from_hms_opt(if (1..=6).contains(&h) { h + 12 } else { h }, 0, 0)?));
    }
    None
}

// ------------------------------------------------------------------ the list

/// One to-do or event. The day and the time are kept as text (`2026-12-26`, `15:00`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    time: Option<String>,
    /// A to-do that was ticked: it stays, struck through, until the panel closes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done: bool,
}

impl Item {
    pub fn day(&self) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(self.day.as_deref()?, "%Y-%m-%d").ok()
    }

    pub fn time(&self) -> Option<NaiveTime> {
        NaiveTime::parse_from_str(self.time.as_deref()?, "%H:%M").ok()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    items: Vec<Item>,
}

/// Events older than this are let go, days.
const KEEP_PAST_DAYS: i64 = 366;

impl List {
    /// The kept file. `None` for a text that is not one: the caller must not write over it then.
    pub fn read(json: &str) -> Option<List> {
        serde_json::from_str(json).ok()
    }

    pub fn write(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn add(&mut self, line: Line, today: NaiveDate) {
        let id = self.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        self.items.push(Item { id, text: line.text, day: line.day.map(|d| d.format("%Y-%m-%d").to_string()), time: line.time.map(|t| t.format("%H:%M").to_string()), done: false });
        self.items.retain(|i| i.day().is_none_or(|d| (today - d).num_days() <= KEEP_PAST_DAYS));
    }

    pub fn toggle(&mut self, id: u64) {
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id) {
            i.done = !i.done;
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|i| i.id != id);
    }

    /// The ticked to-dos go. True when there were any.
    pub fn sweep(&mut self) -> bool {
        let before = self.items.len();
        self.items.retain(|i| !i.done);
        self.items.len() != before
    }

    /// The to-dos, in the order they were written.
    pub fn todos(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.day.is_none())
    }

    pub fn events(&self, from: NaiveDate, to: NaiveDate) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |i| i.day().is_some_and(|d| d >= from && d <= to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Saturday, 11:03.
    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 26).unwrap().and_hms_opt(11, 3, 20).unwrap()
    }

    fn read(typed: &str) -> (String, String) {
        let l = parse(typed, now()).unwrap();
        let day = l.day.map(|d| d.format("%m-%d").to_string()).unwrap_or_default();
        (l.text, format!("{day}{}", l.time.map(|t| t.format(" %H:%M").to_string()).unwrap_or_default()))
    }

    #[test]
    fn a_line_with_a_day_or_a_time_is_an_event() {
        for (typed, text, when) in [
            ("Pick up Ada at 3 pm tomorrow", "Pick up Ada", "12-27 15:00"),
            ("Team lunch Friday at 1 pm", "Team lunch", "01-01 13:00"),
            ("Parcel tomorrow 3:30pm", "Parcel", "12-27 15:30"),
            ("Tomorrow, call Ada", "call Ada", "12-27"),
            ("Lunch with Bo at 1", "Lunch with Bo", "12-26 13:00"),
            ("Standup 9:15", "Standup", "12-27 09:15"),
            ("Gym on sat", "Gym", "01-02"),
            ("Gym saturday 18:00", "Gym", "12-26 18:00"),
            ("Review next Monday at 10", "Review", "12-28 10:00"),
            ("Flight Jan 5 7:40 am", "Flight", "01-05 07:40"),
            ("Pay rent 1st january", "Pay rent", "01-01"),
            ("Party 5.1. 20:00", "Party", "01-05 20:00"),
            ("Renew passport 2027-03-09", "Renew passport", "03-09"),
            ("Water plants in 3 days", "Water plants", "12-29"),
            ("Tea in 20 minutes", "Tea", "12-26 11:23"),
            ("Movie tonight", "Movie", "12-26 20:00"),
            ("Yarın saat 15 kargo", "kargo", "12-27 15:00"),
            ("Cuma 13:00 ekip yemeği", "ekip yemeği", "01-01 13:00"),
            ("Toplantı pazartesi 14:30", "Toplantı", "12-28 14:30"),
            ("Fatura 2 gün sonra", "Fatura", "12-28"),
        ] {
            assert_eq!(read(typed), (text.to_string(), when.to_string()), "{typed}");
        }
    }

    #[test]
    fn any_other_line_is_a_to_do_and_keeps_its_words() {
        for typed in ["Buy milk", "Call May", "sat down with the plan", "Buy 3 lamps", "Version 1.2.3", "Look at 25 houses", "Read chapter 5", "march on", "Pay 30 february"] {
            assert_eq!(read(typed), (typed.to_string(), String::new()), "{typed}");
        }
        assert_eq!(read("tomorrow"), ("tomorrow".into(), String::new()), "nothing but a date: it is the text");
        assert_eq!(parse("  \t ", now()), None);
        assert_eq!(parse(&"x".repeat(900), now()).unwrap().text.len(), MAX_TEXT);
    }

    #[test]
    fn any_text_is_read_without_a_panic() {
        for typed in ["at", "in", "in 5", "on", "İ at 3", "99:99", "13pm", "0pm", "31 feb", "29 feb", "5.13.", "1.1.1.1", "in 999 weeks x", "bu akşam", "akşam yemeği", "9999-12-31 x"] {
            let _ = parse(typed, now());
        }
    }

    #[test]
    fn the_list_keeps_what_was_written_and_a_broken_file_is_told_apart() {
        let today = now().date();
        let mut list = List::default();
        for t in ["Buy milk", "Team lunch Friday at 1 pm", "Call Ada"] {
            list.add(parse(t, now()).unwrap(), today);
        }
        assert_eq!(list.todos().map(|i| (i.id, i.text.as_str())).collect::<Vec<_>>(), [(1, "Buy milk"), (3, "Call Ada")]);
        let friday = today + Duration::days(6);
        assert_eq!(list.events(today, friday - Duration::days(1)).count(), 0);
        let event = list.events(today, friday).next().unwrap();
        assert_eq!((event.day(), event.time().map(|t| t.hour())), (Some(friday), Some(13)));
        list.toggle(1);
        assert_eq!(List::read(&list.write()).as_ref(), Some(&list));
        assert!(list.sweep() && !list.sweep());
        list.remove(3);
        assert_eq!(list.todos().count(), 0);
        assert_eq!(List::read("{"), None);
    }
}
