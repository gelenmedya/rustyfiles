//! Calendar words for the Dock on Linux (#2350, #4875). The interface language
//! can differ from the session locale. Never change the process-wide locale.
use super::calendar::{CalendarLocale, Date};
use std::ffi::{CStr, CString};

pub(crate) struct Names {
    months: [String; 12],
    in_dates: [String; 12],
    days: [String; 7],
    short: [String; 7],
    order: Order,
}

#[derive(Default)]
enum Order {
    #[default]
    DayFirst,
    DayDot,
    YearFirst,
    Korean,
}

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn locale_id(tag: &str) -> Option<String> {
    // A few translation tags are languages or scripts, not POSIX locale ids.
    let tag = match tag {
        "af" => "af-ZA", "ar" => "ar-SA", "ca" => "ca-ES", "da" => "da-DK",
        "el" => "el-GR", "ka" => "ka-GE", "sr-Cyrl" => "sr-RS", "ta" => "ta-IN",
        "vi" => "vi-VN", "zh-Hans" => "zh-CN", "zh-Hant" => "zh-TW",
        "es-ES" | "es-419" => return None, // The shared calendar already knows Spanish.
        _ => tag,
    };
    let (lang, region) = tag.split_once('-')?;
    if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|c| c.is_ascii_alphabetic())
        || region.len() != 2 || !region.bytes().all(|c| c.is_ascii_alphabetic())
    {
        return None;
    }
    Some(format!("{}_{}", lang.to_ascii_lowercase(), region.to_ascii_uppercase()))
}

impl Names {
    pub(crate) fn load(lang: CalendarLocale) -> Option<Self> {
        let CalendarLocale::Named(tag) = lang else { return None };
        let id = locale_id(tag)?;
        let mut names = compiled(&id).or_else(|| {
            // Ubuntu can ship the LC_TIME source without generating that
            // locale for the account. Only read a validated system locale.
            let src = std::fs::read_to_string(std::path::Path::new("/usr/share/i18n/locales").join(&id)).ok()?;
            source(&src)
        })?;
        names.order = match id.split('_').next()? {
            "ja" | "zh" => Order::YearFirst,
            "ko" => Order::Korean,
            "de" | "cs" | "da" | "fi" | "nb" | "sk" => Order::DayDot,
            _ => Order::DayFirst,
        };
        Some(names)
    }

    pub(crate) fn weekdays(&self) -> [String; 7] {
        // The locale starts on Sunday, the dock indexes from Monday.
        std::array::from_fn(|i| capital(self.short[(i + 1) % 7].trim_end_matches('.')))
    }

    pub(crate) fn title(&self, year: i32, month: u8) -> String {
        let month = capital(&self.months[usize::from(month.clamp(1, 12) - 1)]);
        match self.order {
            Order::YearFirst => format!("{year}年{month}"),
            Order::Korean => format!("{year}년 {month}"),
            _ => format!("{month} {year}"),
        }
    }

    pub(crate) fn date(&self, day: Date) -> String {
        let weekday = capital(&self.days[(usize::from(day.weekday()) + 1) % 7]);
        let month = &self.in_dates[usize::from(day.month.clamp(1, 12) - 1)];
        match self.order {
            Order::YearFirst => format!("{}年{month}{}日 {weekday}", day.year, day.day),
            Order::Korean => format!("{}년 {month} {}일 {weekday}", day.year, day.day),
            Order::DayDot => format!("{weekday}, {}. {month} {}", day.day, day.year),
            Order::DayFirst => format!("{weekday}, {} {month} {}", day.day, day.year),
        }
    }
}

fn compiled(id: &str) -> Option<Names> {
    let name = CString::new(format!("{id}.UTF-8")).ok()?;
    // SAFETY: the locale is private to this worker and freed after the words
    // are copied. The formats only read tm_mon or tm_wday, both in range.
    unsafe {
        let loc = libc::newlocale(libc::LC_TIME_MASK, name.as_ptr(), std::ptr::null_mut());
        if loc.is_null() { return None; }
        let word = |index: usize, format: &CStr| {
            let mut t: libc::tm = std::mem::zeroed();
            t.tm_mon = index as i32;
            t.tm_wday = (index % 7) as i32;
            let mut buf = [0u8; 128];
            let n = libc::strftime_l(buf.as_mut_ptr().cast(), buf.len(), format.as_ptr(), &t, loc);
            let s = std::str::from_utf8(buf.get(..n)?).ok()?.trim();
            (!s.is_empty() && !s.starts_with('%')).then(|| s.to_owned())
        };
        let months = |fmt: &CStr| (0..12).map(|i| word(i, fmt)).collect::<Option<Vec<_>>>()?.try_into().ok();
        let days = |fmt: &CStr| (0..7).map(|i| word(i, fmt)).collect::<Option<Vec<_>>>()?.try_into().ok();
        let names = (|| Some(Names {
            months: months(c"%OB").or_else(|| months(c"%B"))?, in_dates: months(c"%B")?,
            days: days(c"%A")?, short: days(c"%a")?, order: Order::default(),
        }))();
        libc::freelocale(loc);
        names
    }
}

fn source(src: &str) -> Option<Names> {
    let time = src.split_once("\nLC_TIME\n")?.1.split_once("\nEND LC_TIME")?.0.replace("/\n", "");
    fn words<const N: usize>(time: &str, key: &str) -> Option<[String; N]> {
        let line = time.lines().find(|line| line.split_whitespace().next() == Some(key))?;
        let mut fields = Vec::new();
        for word in line.trim().strip_prefix(key)?.split(';') {
            let s = word.trim().strip_prefix('"')?.strip_suffix('"')?.trim();
            if s.is_empty() || s.contains("<U") { return None; }
            fields.push(s.to_owned());
        }
        fields.try_into().ok()
    }
    let in_dates = words::<12>(&time, "mon")?;
    Some(Names {
        months: words(&time, "alt_mon").unwrap_or_else(|| in_dates.clone()), in_dates,
        days: words(&time, "day")?, short: words(&time, "abday")?, order: Order::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_locale_ids_can_name_a_system_language_file() {
        assert_eq!(locale_id("ru-RU").as_deref(), Some("ru_RU"));
        assert_eq!(locale_id("de-de").as_deref(), Some("de_DE"));
        assert_eq!(locale_id("zh-Hant").as_deref(), Some("zh_TW"));
        assert_eq!(locale_id("sr-Cyrl").as_deref(), Some("sr_RS"));
        for invalid in ["", "../../en", "ru-..", "en-/a", "en-US.UTF-8"] {
            assert_eq!(locale_id(invalid), None);
        }
    }

    #[test]
    fn russian_dates_use_the_genitive_and_weekdays_start_on_monday() {
        // Like glibc, the data can continue on a new line after a slash.
        let src = r#"
LC_TIME
day "Воскресенье";"Понедельник";"2";"3";"4";"5";"6"
abday "Вс";"Пн";"Вт";"Ср";"Чт";"Пт";"Сб"
mon "января";"2";"3";"4";"5";"6";"7";"8";"9";"10";"ноября";/
    "декабря"
alt_mon "Январь";"2";"3";"4";"5";"6";"7";"8";"9";"10";"Ноябрь";"Декабрь"
END LC_TIME
"#;
        let names = source(src).unwrap();
        assert_eq!(names.weekdays(), ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"]);
        assert_eq!(names.title(2026, 11), "Ноябрь 2026");
        assert_eq!(names.title(2026, 12), "Декабрь 2026");
        assert_eq!(names.date(Date { year: 2026, month: 12, day: 13 }), "Воскресенье, 13 декабря 2026");
        assert!(source(&src.replace("abday", "missing")).is_none());
    }
}
