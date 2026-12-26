//! How much of an AI plan's limits is used, as the tools themselves leave it on this PC. Pure: their text comes in, the limits go out.
//!
//! * CODEX writes a `token_count` event into its session file after each answer, with `rate_limits`: a `primary` and a `secondary`
//!   window, each `used_percent`, `window_minutes` and `resets_at` (Unix seconds).
//! * CLAUDE CODE gives its status line command a JSON text with `rate_limits.five_hour` and `rate_limits.seven_day`, each
//!   `used_percentage` and `resets_at`; only on a subscription, and only after the first answer of a session.
//!
//! Nothing is asked of either service, and no key or sign-in is read.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One limit: how long its window is, how much of it is used, and when it starts over.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub minutes: u32,
    /// Percent; it can be over 100.
    pub used: f32,
    /// Unix seconds.
    pub resets_at: i64,
}

impl Window {
    /// What is left at `now`, percent. A window that has started over since is whole again.
    pub fn left(&self, now: i64) -> u8 {
        if self.resets_at <= now { 100 } else { (100.0 - self.used).clamp(0.0, 100.0).round() as u8 }
    }

    /// The window's length in words that need no translation: "5h", "7d".
    pub fn length(&self) -> String {
        match self.minutes {
            m if m >= 1440 && m % 1440 == 0 => format!("{}d", m / 1440),
            m if m >= 60 && m % 60 == 0 => format!("{}h", m / 60),
            m => format!("{m}m"),
        }
    }
}

/// The least that is left of any window: what stops the user first.
pub fn least(windows: &[Window], now: i64) -> Option<u8> {
    windows.iter().map(|w| w.left(now)).min()
}

fn window(v: &Value, used: &str, minutes: Option<u32>) -> Option<Window> {
    let minutes = minutes.or_else(|| v.get("window_minutes")?.as_u64()?.try_into().ok()).filter(|m| *m > 0)?;
    let used = v.get(used)?.as_f64().filter(|u| u.is_finite() && *u >= 0.0)? as f32;
    let resets_at = v.get("resets_at")?;
    let resets_at = resets_at.as_i64().or_else(|| resets_at.as_f64().map(|f| f as i64))?;
    Some(Window { minutes, used, resets_at })
}

/// The limits in the last `token_count` event of a Codex session's lines (`tail`: the end of its file, whose first line may be cut).
pub fn codex(tail: &str) -> Option<Vec<Window>> {
    tail.lines().rev().filter(|l| l.contains("\"rate_limits\"")).find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        let payload = v.get("payload").unwrap_or(&v);
        if payload.get("type")?.as_str()? != "token_count" {
            return None;
        }
        let limits = payload.get("rate_limits")?;
        let found: Vec<Window> = ["primary", "secondary"].iter().filter_map(|k| window(limits.get(k)?, "used_percent", None)).collect();
        (!found.is_empty()).then_some(found)
    })
}

/// The limits in the JSON Claude Code hands its status line command. `None` before the first answer, and without a subscription.
pub fn claude(json: &str) -> Option<Vec<Window>> {
    let v: Value = serde_json::from_str(json).ok()?;
    let limits = v.get("rate_limits")?;
    let found: Vec<Window> = [("five_hour", 300), ("seven_day", 10_080)].iter().filter_map(|(k, m)| window(limits.get(k)?, "used_percentage", Some(*m))).collect();
    (!found.is_empty()).then_some(found)
}

/// The short line shown in Claude Code's own status line: "5h 66% · 7d 80%", what is left of each.
pub fn line(windows: &[Window], now: i64) -> String {
    windows.iter().map(|w| format!("{} {}%", w.length(), w.left(now))).collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_s_last_event_with_limits_is_read_past_a_cut_first_line() {
        let event = |p: f32, s: f32| format!(r#"{{"timestamp":"2026-12-26T10:00:00Z","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"primary":{{"used_percent":{p},"window_minutes":300,"resets_at":1000}},"secondary":{{"used_percent":{s},"window_minutes":10080,"resets_at":9000}},"credits":null}}}}}}"#);
        let tail = format!("\"rate_limits\":cut}}\n{}\n{}\n{{\"type\":\"response_item\"}}\n", event(10.0, 1.0), event(34.4, 20.0));
        let w = codex(&tail).unwrap();
        assert_eq!(w, [Window { minutes: 300, used: 34.4, resets_at: 1000 }, Window { minutes: 10_080, used: 20.0, resets_at: 9000 }]);
        assert_eq!((least(&w, 0), line(&w, 0).as_str()), (Some(66), "5h 66% · 7d 80%"));
        assert_eq!(least(&w, 1000), Some(80), "the short window has started over");
    }

    #[test]
    fn a_message_that_only_speaks_of_limits_is_no_event() {
        let said = r#"{"type":"event_msg","payload":{"type":"agent_message","message":"the \"rate_limits\" field","rate_limits":{"primary":{"used_percent":99,"window_minutes":300,"resets_at":1}}}}"#;
        assert_eq!(codex(said), None);
        assert_eq!(codex(r#"{"payload":{"type":"token_count","rate_limits":null}}"#), None);
        assert_eq!(codex(""), None);
    }

    #[test]
    fn claude_s_windows_may_each_be_absent() {
        let both = r#"{"model":{"id":"x"},"rate_limits":{"five_hour":{"used_percentage":23.5,"resets_at":1738425600},"seven_day":{"used_percentage":41.2,"resets_at":1738857600}}}"#;
        assert_eq!(claude(both).unwrap().len(), 2);
        let one = r#"{"rate_limits":{"seven_day":{"used_percentage":120,"resets_at":50}}}"#;
        assert_eq!(claude(one).map(|w| (w[0].length(), w[0].left(0))), Some(("7d".into(), 0)), "over the limit: nothing left");
        for none in ["", "{}", r#"{"rate_limits":{}}"#, r#"{"rate_limits":{"five_hour":{"used_percentage":"x"}}}"#] {
            assert_eq!(claude(none), None, "{none}");
        }
    }
}
