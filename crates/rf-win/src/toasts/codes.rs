//! The login code in a notification ("123456 is your verification code"), for HyperIsland's copy button. Pure.
//!
//! A number is a code only when the text calls it one: near a word such as "code" or "OTP", in the languages below. A price, a time,
//! a date, a phone number and the number after "discount code" or "error code" are not. When in doubt nothing is offered: the
//! notification itself still shows everything.

/// Words that say a login code is in the text (lower case).
const SAYS_CODE: &[&str] = &[
    "code", "codes", "otp", "passcode", "2fa", "kod", "kodu", "kodunuz", "şifreniz", "şifre", "código", "codigo", "codice", "kode", "kód", "koodi", "κωδικός",
    "код", "коду", "رمز", "कोड", "কোড", "mã", "รหัส",
];

/// The same where words are not parted by spaces.
const SAYS_CODE_INSIDE: &[&str] = &["验证码", "驗證碼", "校验码", "动态码", "認証コード", "確認コード", "ワンタイム", "인증번호", "인증코드", "verifizierungscode", "bestätigungscode", "sicherheitscode", "verificatiecode"];

/// A word right before "code" that makes it another kind of code.
const OTHER_CODE: &[&str] = &[
    "promo", "promotion", "promotional", "discount", "coupon", "voucher", "gift", "referral", "invite", "zip", "postal", "post", "area", "country", "error", "exit", "status",
    "source", "qr", "bar", "product", "tracking", "claude", "vs", "visual", "open", "indirim", "kupon", "posta", "alan", "hata", "takip", "davet", "kampanya",
];

/// The farthest a code stands from the word that names it, in words.
const NEAR: usize = 12;

#[derive(Debug)]
struct Word<'a> {
    /// Without the punctuation around it.
    bare: &'a str,
    /// What stood before and after it.
    before: &'a str,
    after: &'a str,
}

fn words(text: &str) -> Vec<Word<'_>> {
    text.split_whitespace()
        .filter_map(|raw| {
            let start = raw.find(|c: char| c.is_alphanumeric())?;
            let end = raw.rfind(|c: char| c.is_alphanumeric()).map(|i| i + raw[i..].chars().next().map_or(1, char::len_utf8))?;
            Some(Word { bare: &raw[start..end], before: &raw[..start], after: &raw[end..] })
        })
        .collect()
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// The code a word is, as it is to be typed: 4 to 8 digits ("123456", "123-456", "G-123456"), or 5 to 8 capitals and digits mixed.
fn code_of(word: &Word) -> Option<String> {
    let money = |s: &str| s.contains(['$', '€', '£', '¥', '₺', '₹', '৳', '₽', '%', '+', '#', '*', '•', '/', '@']);
    if money(word.before) || money(word.after) {
        return None;
    }
    let bare = word.bare;
    if digits(bare) {
        return (4..=8).contains(&bare.len()).then(|| bare.to_string());
    }
    if let Some((a, b)) = bare.split_once('-') {
        // (Google's "G-" is not typed; "123-456" is typed without its dash)
        if a == "G" && digits(b) && b.len() == 6 {
            return Some(b.to_string());
        }
        return (digits(a) && digits(b) && a.len() == b.len() && (3..=4).contains(&a.len())).then(|| format!("{a}{b}"));
    }
    let mixed = bare.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase()) && bare.bytes().any(|b| b.is_ascii_digit()) && bare.bytes().any(|b| b.is_ascii_uppercase());
    // (one digit is a name, "WINDOWS11" and "ISO9001" aside: at least two, and not a lone letter before a number)
    (mixed && (5..=8).contains(&bare.len()) && bare.bytes().filter(|b| b.is_ascii_digit()).count() >= 2).then(|| bare.to_string())
}

fn looks_like_a_year(code: &str) -> bool {
    code.len() == 4 && (code.starts_with("19") || code.starts_with("20"))
}

/// The login code in a notification's texts.
pub fn find(title: &str, body: &str) -> Option<String> {
    let text = format!("{title}\n{body}");
    let lower = text.to_lowercase();
    // Chinese, Japanese and Korean write the number against the words: a space at each change parts them
    let inside = SAYS_CODE_INSIDE.iter().any(|w| lower.contains(w));
    let text = if inside { part_digits(&text) } else { text };
    let list = words(&text);
    let lowered: Vec<String> = list.iter().map(|w| w.bare.to_lowercase()).collect();
    let named: Vec<usize> = (0..list.len())
        .filter(|&i| {
            let w = lowered[i].as_str();
            let another = i > 0 && OTHER_CODE.contains(&lowered[i - 1].as_str());
            (SAYS_CODE.contains(&w) && !another) || SAYS_CODE_INSIDE.iter().any(|k| w.contains(k))
        })
        .collect();
    if named.is_empty() {
        return None;
    }
    let mut best: Option<((bool, bool, usize), usize, String)> = None;
    for (i, word) in list.iter().enumerate() {
        let Some((code, len)) = code_of(word).map(|c| (c, 1)).or_else(|| two_groups(&list, i).map(|c| (c, 2))) else { continue };
        // (a number that goes on is no code of its own: "1234 5678 9012 3456" is a card)
        if len == 1 && digits(word.bare) && (i > 0 && digits(list[i - 1].bare) && list[i - 1].after.is_empty() || list.get(i + 1).is_some_and(|n| digits(n.bare) && word.after.is_empty())) {
            continue;
        }
        let Some(far) = named.iter().map(|n| n.abs_diff(i)).min().filter(|d| *d <= NEAR) else { continue };
        // First the one the word leads to ("code: 5512", "code is 5512"), then the nearest one, six digits (what most services send)
        // counting as a little nearer than an amount in the same text. A year only when there is nothing else.
        let led_to = named.iter().any(|n| (1..=2).contains(&(i as isize - *n as isize)));
        let rank = (looks_like_a_year(&code), !led_to, far + if code.len() == 6 { 0 } else { 3 });
        if best.as_ref().is_none_or(|b| rank < b.0) {
            best = Some((rank, far, code));
        }
    }
    best.filter(|((year, ..), far, _)| !year || *far <= 2).map(|(_, _, code)| code)
}

/// "123 456": two groups of three digits and nothing numeric around them.
fn two_groups(list: &[Word], i: usize) -> Option<String> {
    let (a, b) = (&list[i], list.get(i + 1)?);
    let three = |w: &Word| digits(w.bare) && w.bare.len() == 3;
    let alone = |w: Option<&Word>| w.is_none_or(|w| !digits(w.bare));
    let fits = three(a) && three(b) && a.after.is_empty() && b.before.is_empty() && a.before.is_empty();
    (fits && alone(i.checked_sub(1).map(|p| &list[p])) && alone(list.get(i + 2))).then(|| format!("{}{}", a.bare, b.bare))
}

fn part_digits(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut last: Option<char> = None;
    for c in text.chars() {
        if let Some(l) = last
            && ((l.is_ascii_digit() && c.is_alphanumeric() && !c.is_ascii()) || (c.is_ascii_digit() && l.is_alphanumeric() && !l.is_ascii()))
        {
            out.push(' ');
        }
        // (their full stops and commas part words too, and stay punctuation: two numbers with one between them are not one long number)
        match c {
            '，' | '。' | '：' | '、' => out.push_str(", "),
            '【' | '】' | '（' | '）' => out.push(' '),
            _ => out.push(c),
        }
        last = Some(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::find;

    fn code(body: &str) -> Option<String> {
        find("", body)
    }

    #[test]
    fn the_code_is_found_the_ways_services_write_it() {
        for (text, want) in [
            ("123456 is your verification code", "123456"),
            ("Your code is: 4821.", "4821"),
            ("G-482913 is your Google verification code.", "482913"),
            ("Use 482 913 as your login code", "482913"),
            ("Your code: 482-913", "482913"),
            ("Your Steam Guard code is R4K7P", "R4K7P"),
            ("Enter code 55012 to sign in. It expires in 10 minutes. Call 18005551234 for help.", "55012"),
            ("Doğrulama kodunuz: 903214. Kimseyle paylaşmayın.", "903214"),
            ("Tu código de verificación es 7741", "7741"),
            ("Ihr Bestätigungscode lautet 663201", "663201"),
            ("Ваш код: 120934", "120934"),
            ("【服务】您的验证码是482913，5分钟内有效。", "482913"),
            ("認証コードは482913です", "482913"),
            ("Your OTP for the payment of 2500 is 771204", "771204"),
        ] {
            assert_eq!(code(text).as_deref(), Some(want), "{text}");
        }
        assert_eq!(code("Order 482913: code 5512").as_deref(), Some("5512"), "the one the word leads to");
        assert_eq!(find("Your login code", "718 204").as_deref(), Some("718204"), "named in the title");
    }

    #[test]
    fn other_numbers_are_no_codes() {
        for text in [
            "Your order 482913 has shipped",
            "Use promo code SAVE2024 today",
            "Discount code 482913 ends tonight",
            "The build failed with error code 1073",
            "Area code 90210",
            "Claude Code finished in 12345 steps",
            "Your code expires at 12:30",
            "Code review: 3 comments",
            "The code costs $4821",
            "Your card 1234 5678 9012 3456 needs a code",
            "New code of conduct for 2026 is out today for all",
            "",
        ] {
            assert_eq!(code(text), None, "{text}");
        }
    }

    #[test]
    fn a_year_is_a_code_only_right_beside_the_word() {
        assert_eq!(code("Your code is 2024").as_deref(), Some("2024"));
        assert_eq!(code("2026: your code is 5512").as_deref(), Some("5512"));
    }

    #[test]
    fn any_text_is_read_without_a_panic() {
        for text in ["code \u{0}\u{202e}12", "kodu İ1234İ", "код 🙂1234🙂", "验证码", "code -", "code 123- 456", "code １２３４"] {
            let _ = code(text);
        }
    }
}
