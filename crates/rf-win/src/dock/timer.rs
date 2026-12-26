//! The countdown HyperIsland shows: what is typed to start one ("timer 10", "focus 25", "timer 1h 30m") and how much is left. Pure:
//! the time is an argument.

/// The longest countdown, seconds. (A longer wait is a date in a calendar, not a timer.)
pub const LONGEST_S: u64 = 24 * 60 * 60;

/// What was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub seconds: u64,
    /// Windows' "Do not disturb" is on while it runs.
    pub focus: bool,
}

impl Request {
    /// The request as a line on the dock's pipe, and back.
    pub fn message(self) -> String {
        format!("timer {} {}", self.seconds, u8::from(self.focus))
    }

    pub fn from_message(line: &str) -> Option<Request> {
        let mut words = line.trim().strip_prefix("timer ")?.split(' ');
        let (seconds, focus, None) = (words.next()?.parse().ok()?, words.next()?, words.next()) else { return None };
        let focus = match focus {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        (1..=LONGEST_S).contains(&seconds).then_some(Request { seconds, focus })
    }
}

/// The countdown a search query asks for. The first word says which (`timer` or `focus`, or `words`: the same two in the interface's
/// language), the rest how long: a number alone is minutes, `1h 30m`, `90 s`, `1.5 hours` and `2:30` (minutes and seconds) are read
/// too. `None` for anything else, the word alone included: "timer" is then an app or a file.
pub fn parse(query: &str, words: (&str, &str)) -> Option<Request> {
    let query = query.trim().to_lowercase();
    let (word, rest) = query.split_once(char::is_whitespace)?;
    let focus = match word {
        "timer" => false,
        "focus" => true,
        w if w == words.0.to_lowercase() => false,
        w if w == words.1.to_lowercase() => true,
        _ => return None,
    };
    let seconds = duration(rest.trim())?;
    (1..=LONGEST_S).contains(&seconds).then_some(Request { seconds, focus })
}

fn duration(text: &str) -> Option<u64> {
    if let Some((m, s)) = text.split_once(':') {
        let digits = |t: &str| !t.is_empty() && t.len() <= 4 && t.bytes().all(|b| b.is_ascii_digit());
        let s = if digits(m) && s.len() == 2 && digits(s) { s.parse::<u64>().ok().filter(|s| *s < 60)? } else { return None };
        return Some(m.parse::<u64>().ok()? * 60 + s);
    }
    let mut total = 0.0;
    let mut rest = text;
    let mut smallest = f64::INFINITY;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(rest.len());
        let number: f64 = rest[..end].replace(',', ".").parse().ok()?;
        let after = rest[end..].trim_start();
        let unit_end = after.find(|c: char| !c.is_alphabetic()).unwrap_or(after.len());
        let unit = match &after[..unit_end] {
            // (no unit: minutes; "1h 30" is an hour and thirty minutes too, but "30 1h" is nothing)
            "" | "m" | "min" | "mins" | "minute" | "minutes" | "dk" | "dakika" => 60.0,
            "h" | "hr" | "hrs" | "hour" | "hours" | "sa" | "saat" => 3600.0,
            "s" | "sec" | "secs" | "second" | "seconds" | "sn" | "saniye" => 1.0,
            _ => return None,
        };
        if unit >= smallest {
            return None;
        }
        smallest = unit;
        total += number * unit;
        rest = after[unit_end..].trim_start();
    }
    (total.is_finite() && total <= LONGEST_S as f64).then_some(total.round() as u64)
}

/// A countdown. The times are ms of one clock that also counts while the PC sleeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timer {
    pub focus: bool,
    total_ms: u64,
    state: State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Until(u64),
    /// Paused with this much left.
    Paused(u64),
}

impl Timer {
    pub fn start(request: Request, now_ms: u64) -> Timer {
        let total_ms = request.seconds * 1000;
        Timer { focus: request.focus, total_ms, state: State::Until(now_ms + total_ms) }
    }

    pub fn left_ms(&self, now_ms: u64) -> u64 {
        match self.state {
            State::Until(end) => end.saturating_sub(now_ms),
            State::Paused(left) => left,
        }
    }

    pub fn paused(&self) -> bool {
        matches!(self.state, State::Paused(_))
    }

    pub fn over(&self, now_ms: u64) -> bool {
        self.left_ms(now_ms) == 0
    }

    pub fn toggle(&mut self, now_ms: u64) {
        let left = self.left_ms(now_ms);
        self.state = if self.paused() { State::Until(now_ms + left) } else { State::Paused(left) };
    }

    /// More time, up to the longest countdown.
    pub fn add(&mut self, ms: u64, now_ms: u64) {
        let left = (self.left_ms(now_ms) + ms).min(LONGEST_S * 1000);
        self.total_ms = self.total_ms.max(left);
        self.state = if self.paused() { State::Paused(left) } else { State::Until(now_ms + left) };
    }

    /// The share that is left, 1 to 0.
    pub fn share(&self, now_ms: u64) -> f32 {
        if self.total_ms == 0 { 0.0 } else { self.left_ms(now_ms) as f32 / self.total_ms as f32 }
    }

    /// How long until the seconds shown change (they are rounded up: a timer of 10 minutes starts at 10:00 and ends when 0:01 is over).
    pub fn next_change_ms(&self, now_ms: u64) -> u64 {
        match self.left_ms(now_ms) % 1000 {
            0 => 1000,
            part => part,
        }
    }

    /// The time left as it is shown.
    pub fn text(&self, now_ms: u64) -> String {
        crate::sysstatus::media::clock(self.left_ms(now_ms).div_ceil(1000) * 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(q: &str) -> Option<u64> {
        parse(q, ("zamanlayıcı", "odak")).map(|r| r.seconds)
    }

    #[test]
    fn a_countdown_is_read_the_way_people_type_it() {
        for (q, s) in [
            ("timer 10", 600),
            ("Timer 1h 30m", 5400),
            ("timer 1h30", 5400),
            ("timer 1.5 hours", 5400),
            ("timer 1,5 saat", 5400),
            ("timer 90 s", 90),
            ("timer 2:30", 150),
            ("focus 25 min", 1500),
            ("zamanlayıcı 5 dk", 300),
        ] {
            assert_eq!(seconds(q), Some(s), "{q}");
        }
        assert!(parse("focus 25", ("", "")).unwrap().focus);
        assert!(parse("odak 25", ("zamanlayıcı", "odak")).unwrap().focus);
        assert!(!parse("timer 25", ("", "")).unwrap().focus);
    }

    #[test]
    fn anything_else_is_an_ordinary_search() {
        for q in ["timer", "timer ", "timer app", "timers 10", "timer 0", "timer 25h", "timer 10 apples", "timer 5m 2h", "timer 1:75", "timer 1:5", "timer .", "timer -5", "10", "", "timer 99999999999999999999"] {
            assert_eq!(seconds(q), None, "{q}");
        }
    }

    #[test]
    fn a_request_survives_the_pipe_and_nothing_else_is_one() {
        for r in [Request { seconds: 600, focus: false }, Request { seconds: LONGEST_S, focus: true }] {
            assert_eq!(Request::from_message(&r.message()), Some(r));
        }
        for bad in ["timer", "timer 0 0", "timer 60", "timer 60 2", "timer 60 1 1", "timer x 1", "timer 86401 0", "size 60 1"] {
            assert_eq!(Request::from_message(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_pause_keeps_what_is_left_and_time_can_be_added() {
        let mut t = Timer::start(Request { seconds: 60, focus: false }, 1000);
        assert_eq!((t.text(1000), t.share(1000)), ("1:00".into(), 1.0));
        t.toggle(31_000);
        assert!(t.paused());
        assert_eq!(t.left_ms(500_000), 30_000);
        t.toggle(500_000);
        assert_eq!(t.left_ms(510_000), 20_000);
        t.add(60_000, 510_000);
        assert_eq!((t.left_ms(510_000), t.share(510_000)), (80_000, 1.0));
        assert!(!t.over(589_999));
        assert!(t.over(590_000));
        assert!(t.over(9_000_000), "the PC slept past the end");
    }

    #[test]
    fn the_shown_second_is_rounded_up_and_changes_when_it_is_said_to() {
        let t = Timer::start(Request { seconds: 10, focus: false }, 0);
        assert_eq!(t.next_change_ms(0), 1000);
        assert_eq!((t.text(400), t.next_change_ms(400)), ("0:10".into(), 600));
        assert_eq!(t.text(1000), "0:09");
        assert_eq!(t.text(9999), "0:01");
    }
}
