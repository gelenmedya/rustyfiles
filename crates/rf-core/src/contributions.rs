//! The public contributions of a GitHub user, read from the fragment GitHub's own profile page loads
//! (`github.com/users/<name>/contributions`): one cell a day with its date, and a tooltip a cell with the number in words
//! ("3 contributions on January 7th."). It is a page and not an interface with a promise, so what is not understood is left out.
//! Pure: the text comes in, the days go out.

use std::collections::HashMap;

use chrono::{Days, NaiveDate};

/// The contributions of each day the page has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Oldest first.
    days: Vec<(NaiveDate, u32)>,
}

/// Whether `name` can be a GitHub user name (it becomes a part of an address): letters, digits and single dashes inside, at most 39.
pub fn valid_name(name: &str) -> bool {
    (1..=39).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !name.starts_with('-') && !name.ends_with('-') && !name.contains("--")
}

/// The value of an attribute in one opening tag.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let at = tag.match_indices(name).map(|(i, _)| i).find(|&i| tag[..i].ends_with(char::is_whitespace) && tag[i + name.len()..].starts_with("=\""))?;
    let value = &tag[at + name.len() + 2..];
    value.split_once('"').map(|(v, _)| v)
}

/// Reads the page. `None` when it has no day in it (an error page, another format).
pub fn parse(html: &str) -> Option<Activity> {
    let mut dates: HashMap<&str, NaiveDate> = HashMap::new();
    let mut counts: HashMap<&str, u32> = HashMap::new();
    for piece in html.split('<').skip(1) {
        let Some((tag, text)) = piece.split_once('>') else { continue };
        if let Some(id) = attribute(tag, "id")
            && let Some(date) = attribute(tag, "data-date").and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        {
            dates.insert(id, date);
        } else if tag.starts_with("tool-tip")
            && let Some(id) = attribute(tag, "for")
        {
            // ("No contributions on ...": none)
            let number: String = text.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == ',').filter(char::is_ascii_digit).collect();
            counts.insert(id, number.parse().unwrap_or(0));
        }
    }
    // (cells without a single tooltip: the format changed, and a row of noughts would be a lie)
    if dates.is_empty() || !dates.keys().any(|id| counts.contains_key(id)) {
        return None;
    }
    let mut days: Vec<_> = dates.into_iter().map(|(id, d)| (d, counts.get(id).copied().unwrap_or(0))).collect();
    days.sort_unstable();
    days.dedup_by_key(|d| d.0);
    Some(Activity { days })
}

impl Activity {
    fn on(&self, day: NaiveDate) -> u32 {
        self.days.binary_search_by_key(&day, |d| d.0).map_or(0, |i| self.days[i].1)
    }

    pub fn today(&self, today: NaiveDate) -> u32 {
        self.on(today)
    }

    /// The last seven days, today among them.
    pub fn week(&self, today: NaiveDate) -> u32 {
        (0..7).filter_map(|n| today.checked_sub_days(Days::new(n))).map(|d| self.on(d)).sum()
    }

    pub fn total(&self) -> u32 {
        self.days.iter().map(|d| d.1).sum()
    }

    /// How many days in a row have a contribution, up to today. A today without one yet does not end it.
    pub fn streak(&self, today: NaiveDate) -> u32 {
        let from = if self.on(today) > 0 { Some(today) } else { today.pred_opt() };
        std::iter::successors(from, |d| d.pred_opt()).take_while(|d| self.on(*d) > 0).count() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(days: &[(&str, &str)]) -> String {
        let cells: String = days.iter().enumerate().map(|(i, (d, _))| format!("<td tabindex=\"0\" data-ix=\"{i}\" data-date=\"{d}\" id=\"day-{i}\" data-level=\"1\" role=\"gridcell\" class=\"Day\"></td>\n")).collect();
        let tips: String = days.iter().enumerate().map(|(i, (_, t))| format!("<tool-tip id=\"tip-{i}\" for=\"day-{i}\" popover=\"manual\">{t}</tool-tip>\n")).collect();
        format!("<div><h2>1,204 contributions in the last year</h2><table>{cells}</table>{tips}</div>")
    }

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }

    #[test]
    fn the_days_and_their_numbers_are_read_and_added_up() {
        let a = parse(&page(&[
            ("2026-12-10", "4 contributions on December 10th."),
            ("2026-12-22", "No contributions on December 22nd."),
            ("2026-12-23", "1,002 contributions on December 23rd."),
            ("2026-12-24", "1 contribution on December 24th."),
            ("2026-12-25", "3 contributions on December 25th."),
        ]))
        .unwrap();
        assert_eq!((a.today(d(25)), a.week(d(25)), a.total(), a.streak(d(25))), (3, 1006, 1010, 3));
        assert_eq!((a.today(d(26)), a.streak(d(26))), (0, 3), "today has none yet: the row goes on");
        assert_eq!(a.streak(d(27)), 0, "a whole day without one ends it");
    }

    #[test]
    fn a_page_that_is_not_understood_gives_nothing() {
        for html in ["", "<html><body>Not Found</body></html>", "<td data-date=\"2026-12-01\" id=\"day-0\"></td>", "<td data-date=\"x\" id=\"day-0\"></td><tool-tip for=\"day-0\">3", "<<<>>>\" id=\""] {
            assert_eq!(parse(html), None, "{html}");
        }
    }

    #[test]
    fn only_a_user_name_goes_into_the_address() {
        assert!(valid_name("octocat") && valid_name("a-b-1"));
        for bad in ["", "-a", "a-", "a--b", "a/b", "a b", "a?x=1", "é", &"x".repeat(40)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
