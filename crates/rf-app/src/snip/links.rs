//! What can be opened in the text that was picked: a web address or an e-mail address. Pure. Only these: a text from the screen or of a
//! QR code may say anything, and `file:` or a program's own scheme is not opened.

/// The endings an address without `https://` is known by. ("notes.txt" is a file, and so is "main.rs".)
const ENDINGS: [&str; 24] = ["com", "org", "net", "edu", "gov", "io", "dev", "app", "info", "tv", "co", "me", "ai", "gg", "de", "fr", "tr", "uk", "nl", "es", "it", "sa", "ae", "eu"];

/// The first address in a text, as it is opened.
pub fn link_in(text: &str) -> Option<String> {
    // (an address that goes on over several lines: put together when nothing else is there)
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() > 1 && is_web(lines[0]) && lines.iter().all(|l| !l.contains(char::is_whitespace)) && !lines[1..].iter().any(|l| is_web(l) || l.contains('@')) {
        return address(&lines.concat());
    }
    text.split(|c: char| c.is_whitespace() || "<>\"“”«»،".contains(c)).find_map(address)
}

fn is_web(word: &str) -> bool {
    let start = word.get(..8).unwrap_or(word).to_ascii_lowercase();
    start.starts_with("https://") || start.starts_with("http://") || start.starts_with("www.")
}

fn address(word: &str) -> Option<String> {
    // (the signs of the sentence around it; a bracket is its own when it was opened in it)
    let mut word = word.trim_start_matches(['(', '[', '{', '\'']).trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '}', '؛', '؟']);
    if word.ends_with(')') && !word.contains('(') {
        word = word.trim_end_matches(')').trim_end_matches(['.', ',']);
    }
    let word = word.trim_end_matches(']');
    if is_web(word) {
        return crate::quick_search::direct_web_url(word);
    }
    let mail = word.get(..7).filter(|s| s.eq_ignore_ascii_case("mailto:")).map_or(word, |_| &word[7..]);
    if let Some((name, host)) = mail.split_once('@') {
        let good = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c));
        let right = good(name) && good(host) && !host.contains('+') && host.rsplit_once('.').is_some_and(|(h, end)| !h.is_empty() && end.len() >= 2 && end.chars().all(|c| c.is_ascii_alphabetic()));
        return right.then(|| format!("mailto:{mail}"));
    }
    let host = word.split(['/', '?', '#']).next()?;
    let (name, end) = host.rsplit_once('.')?;
    let good = ENDINGS.contains(&end.to_ascii_lowercase().as_str()) && !name.is_empty() && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
    good.then(|| crate::quick_search::direct_web_url(&format!("https://{word}"))).flatten()
}

/// How an address is shown to the user before it is opened.
pub fn shown(link: &str) -> String {
    let link = link.strip_prefix("mailto:").unwrap_or(link);
    if link.chars().count() > 90 { link.chars().take(89).chain(['…']).collect() } else { link.to_string() }
}

#[cfg(test)]
mod tests {
    use super::{link_in, shown};

    #[test]
    fn an_address_is_found_in_a_sentence() {
        for (text, link) in [
            ("https://example.com/a?b=1&c=2#d", "https://example.com/a?b=1&c=2#d"),
            ("See https://example.com/page.", "https://example.com/page"),
            ("(www.example.com)", "https://www.example.com"),
            ("wiki https://en.wikipedia.org/wiki/Rust_(film) here", "https://en.wikipedia.org/wiki/Rust_(film)"),
            ("Open github.com/a/b now", "https://github.com/a/b"),
            ("write to me@example.co.uk, please", "mailto:me@example.co.uk"),
            ("MAILTO:me@example.com", "mailto:me@example.com"),
            ("زوروا https://example.com، شكرا", "https://example.com"),
            ("https://example.com/a-long-\r\npath/that-goes/on", "https://example.com/a-long-path/that-goes/on"),
            ("https://a.com\r\nhttps://b.com", "https://a.com"),
        ] {
            assert_eq!(link_in(text).as_deref(), Some(link), "{text}");
        }
    }

    #[test]
    fn what_is_no_address_or_must_not_be_opened_is_not() {
        for text in ["", "notes.txt and main.rs", "file:///C:/Windows/System32/cmd.exe", "javascript:alert(1)", "ms-settings:about", "C:\\a.com\\b", "1.5", "e.g. this", "a @ b", "@name", "x@y", "http://", "https://user:pw@example.com", ".com", "WIFI:S:home;T:WPA;P:x;;"] {
            assert_eq!(link_in(text), None, "{text}");
        }
    }

    #[test]
    fn a_long_address_is_cut_for_the_eye_only() {
        assert_eq!(shown("mailto:me@example.com"), "me@example.com");
        assert_eq!(shown(&format!("https://a.com/{}", "x".repeat(200))).chars().count(), 90);
    }
}
