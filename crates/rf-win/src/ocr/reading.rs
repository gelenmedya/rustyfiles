//! Which of several readings of one picture is the best, and the order of a line's words.
//!
//! WHY SEVERAL READINGS. An engine of Windows reads one language. It reads Latin letters beside its own, but nothing else: the English
//! one makes "EXO" or ".-u-i*Jl" of an Arabic line. Windows does not say how sure an engine is, so the readings are compared by what
//! they look like: how much of the picture's width was read as proper words.

use super::{Text, Word};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Script {
    Latin,
    /// Written without spaces: a character is a word to the engine.
    Dense,
    Rtl,
    Other,
}

fn script(c: char) -> Option<Script> {
    if !c.is_alphabetic() {
        return None;
    }
    Some(match c as u32 {
        0x0041..=0x024F | 0x1E00..=0x1EFF | 0xFF21..=0xFF5A => Script::Latin,
        // Hebrew, Arabic, Syriac, Thaana, N'Ko and the presentation forms
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF => Script::Rtl,
        // Thai, Lao, Burmese, Khmer, kana, bopomofo and the Chinese characters (Korean has spaces)
        0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x3005..=0x312F | 0x31F0..=0x31FF | 0x3400..=0x9FFF | 0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x3FFFF => Script::Dense,
        _ => Script::Other,
    })
}

/// How much a word looks like one: 1 for a proper word, 0 for a stray sign, less for what an engine makes of letters it does not know
/// (signs or a capital in the middle, letters of two scripts, a letter by itself).
pub(super) fn likeness(word: &str) -> f32 {
    let core = word.trim_matches(|c: char| !c.is_alphanumeric());
    if core.is_empty() {
        return 0.0;
    }
    let mut scripts = core.chars().filter_map(script);
    let Some(first) = scripts.next() else {
        // a number, a date, a time, a sum
        return if core.chars().all(|c| c.is_numeric() || ".,:/-+%\u{66B}\u{66C}".contains(c)) { 0.8 } else { 0.2 };
    };
    if scripts.any(|s| s != first) {
        return 0.2;
    }
    let letters = core.chars().filter(|c| c.is_alphabetic()).count();
    if first == Script::Latin {
        // (an address or a file's name has its signs too; an unknown script comes out as signs between single letters)
        let signs = core.chars().filter(|c| !c.is_alphanumeric() && !"'’-_./\\@:".contains(*c) && !is_mark(*c)).count();
        let mut turns = 0;
        let mut before = None;
        for c in core.chars() {
            if before.is_some_and(|b: char| b.is_lowercase()) && c.is_uppercase() {
                turns += 1;
            }
            before = Some(c);
        }
        if signs > 0 || turns > 1 || (letters == 1 && core.chars().count() > 1) {
            return 0.2;
        }
        return if letters == 1 { 0.5 } else { 1.0 };
    }
    // letters no other engine can make up: a little ahead of a Latin word in the same place
    if letters == 1 && first != Script::Dense { 0.6 } else { 1.2 }
}

/// The marks written over and under letters (harakat, points, accents that stand alone).
fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x0591..=0x05C7 | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06ED)
}

pub(super) fn score(t: &Text) -> f32 {
    t.words().map(|(_, w)| w.w.max(0.0) * likeness(&w.text)).sum()
}

/// Letters outside plain Latin: an accent ("ş", "é"), which the engine of another Latin language drops, or another script, of which it
/// makes a few Latin letters (one Arabic word in an English line). A word whose only such letter is a "ı" at its start counts against
/// the reading: the Turkish engine makes that of an English "I" ("ınvoice").
fn own_letters(t: &Text) -> isize {
    counted(t, char::is_alphabetic)
}

/// The accented Latin letters, with a "ı" at a word's start as in [`own_letters`].
fn accents(t: &Text) -> isize {
    counted(t, |c| script(c) == Some(Script::Latin))
}

fn counted(t: &Text, which: impl Fn(char) -> bool) -> isize {
    t.words().map(|(_, w)| if is_english_i(&w.text) { -1 } else { w.text.chars().filter(|c| !c.is_ascii() && which(*c)).count() as isize }).sum()
}

/// Whether the word's only letter outside plain Latin is a "ı" at its start: what the Turkish engine makes of an English "I".
fn is_english_i(word: &str) -> bool {
    word.chars().filter(|c| !c.is_ascii() && c.is_alphabetic()).count() == 1 && word.trim_start_matches(|c: char| !c.is_alphabetic()).starts_with('ı')
}

/// Whether a language (its tag) is written in Latin letters: Windows has text recognition for these others.
pub(super) fn latin_language(tag: &str) -> bool {
    let primary = tag.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    let others = ["ar", "fa", "ur", "he", "ja", "zh", "ko", "th", "lo", "km", "my", "ru", "uk", "be", "bg", "mk", "kk", "mn", "el", "hi", "mr", "ne", "bn", "ta", "te", "ka", "hy"];
    !others.contains(&primary.as_str()) && !tag.to_ascii_lowercase().contains("-cyrl")
}

/// The best of the readings, which come in the order of the user's languages, each with whether its language is a Latin one. Two as
/// good as each other: the one with more letters outside plain Latin, else the earlier one.
pub(super) fn best(readings: Vec<(Text, bool)>) -> Option<Text> {
    let i = best_of(&readings)?;
    readings.into_iter().nth(i).map(|(t, _)| t)
}

fn best_of(readings: &[(Text, bool)]) -> Option<usize> {
    let mut best: Option<(f32, isize, usize)> = None;
    for (i, (t, latin)) in readings.iter().enumerate() {
        // (only Latin letters: the engine of a Latin language reads them with fewer mistakes than the Arabic one does beside its own, which also puts
        // the dots and dashes on the wrong side of the words)
        // (one Arabic letter by itself is what that engine makes of a "{")
        let plain = t.words().filter(|(_, w)| w.text.chars().filter(|c| c.is_alphabetic()).count() > 1).flat_map(|(_, w)| w.text.chars()).filter_map(script).all(|s| s == Script::Latin);
        let (s, own) = (score(t) * if *latin || !plain { 1.0 } else { 0.6 }, if plain { accents(t) } else { own_letters(t) });
        let better = match &best {
            None => true,
            Some((bs, bo, _)) => s > bs * 1.04 || (s >= bs * 0.96 && own > *bo),
        };
        if better {
            best = Some((s, own, i));
        }
    }
    best.map(|(.., i)| i)
}

/// The best reading, with each of its lines from the engine that read that one best, and each word of a line from the engine that knows
/// its letters: in "افتح Downloads" the Arabic engine reads the name with more mistakes than the English one.
pub(super) fn mixed(mut readings: Vec<(Text, bool)>) -> Text {
    let Some(main) = best_of(&readings) else { return Text::default() };
    if readings.len() < 2 {
        return readings.swap_remove(main).0;
    }
    let mut out = readings[main].0.clone();
    let mut spaced = out.spaced;
    for line in &mut out.lines {
        let (l, t, r, b) = around(line);
        // (a vertical line of Japanese has its own order)
        if b - t > r - l {
            continue;
        }
        let here = |w: &Word| {
            let (x, y) = (w.x + w.w / 2.0, w.y + w.h / 2.0);
            x > l - (b - t) && x < r + (b - t) && y > t && y < b
        };
        let of_each: Vec<(Text, bool)> = readings
            .iter()
            .enumerate()
            .map(|(i, (text, latin))| {
                let mut words: Vec<Word> = if i == main { line.clone() } else { text.words().filter(|(_, w)| here(w)).map(|(_, w)| w.clone()).collect() };
                if i != main {
                    words.sort_by(|a, b| a.x.total_cmp(&b.x));
                    in_reading_order(&mut words);
                }
                (Text { lines: vec![words], spaced: text.spaced, ..Text::default() }, *latin)
            })
            .collect();
        let i = best_of(&of_each).unwrap_or(main);
        // (as good as the one of the whole picture's: that one)
        if i != main && score(&of_each[i].0) > score(&of_each[main].0) * 0.96 {
            *line = of_each[i].0.lines[0].clone();
            spaced |= of_each[i].0.spaced;
        }
        let mut turned = false;
        let mut words = Vec::new();
        for mut w in std::mem::take(line) {
            if let Some(parts) = parts_of(&w, &of_each) {
                words.extend(parts);
                continue;
            }
            if let Some(new) = better_word(&w, &of_each) {
                turned |= is_right_to_left(&new) != is_right_to_left(&w.text);
                w.text = new;
            }
            words.push(w);
        }
        *line = words;
        if turned {
            in_reading_order(line);
        }
    }
    out.spaced = spaced;
    out
}

/// The words of a Latin language's engine where another engine ran them together ("andcopy"): the same letters, in several words.
fn parts_of(w: &Word, of_each: &[(Text, bool)]) -> Option<Vec<Word>> {
    if !w.text.is_ascii() || w.text.len() < 4 {
        return None;
    }
    of_each.iter().filter(|(_, latin)| *latin).find_map(|(t, _)| {
        let inside = |o: &&Word| o.x + o.w / 2.0 > w.x && o.x + o.w / 2.0 < w.x + w.w && o.y < w.y + w.h && w.y < o.y + o.h;
        let mut parts: Vec<Word> = t.words().map(|(_, o)| o).filter(inside).cloned().collect();
        parts.sort_by(|a, b| a.x.total_cmp(&b.x));
        let all: String = parts.iter().map(|p| p.text.as_str()).collect();
        (parts.len() > 1 && all.is_ascii() && distance(&all, &w.text) * 5 <= w.text.len()).then_some(parts)
    })
}

/// What another engine read at a word's place, when that one knows its letters better: a Latin language for a Latin word, and any for one
/// that is no word.
fn better_word(w: &Word, of_each: &[(Text, bool)]) -> Option<String> {
    let mine = likeness(&w.text);
    let plain = w.text.is_ascii() && w.text.contains(|c: char| c.is_ascii_alphabetic());
    let from = |latin: bool| {
        of_each.iter().filter(move |(_, l)| *l == latin).filter_map(|(t, _)| {
            let mut there = t.words().map(|(_, o)| o).filter(|o| same_place(w, o));
            there.next().filter(|_| there.next().is_none()).map(|o| o.text.clone())
        })
    };
    if plain && let Some(new) = from(true).find(|n| likeness(n) >= mine && !is_english_i(n)) {
        return (new != w.text).then_some(new);
    }
    if mine <= 0.2 { from(false).find(|n| likeness(n) > 1.0) } else { None }
}

/// The letters that look the same large and small ("c" and "C"), read by themselves: only their height tells them apart.
const ALIKE: [char; 8] = ['c', 'o', 's', 'u', 'v', 'w', 'x', 'z'];

/// A letter by itself that has a twin ([`ALIKE`]), as large as it stands beside the others of its line.
pub(super) fn small_letters(lines: &mut [Vec<Word>]) {
    let middle = |mut v: Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied()
    };
    let is_tall = |c: char| c.is_ascii_digit() || matches!(c, 'b' | 'd' | 'f' | 'h' | 'k' | 'l') || (c.is_ascii_uppercase() && !ALIKE.contains(&c.to_ascii_lowercase()));
    for line in lines {
        // where the letters stand and how high a capital is, from the words that show it
        let feet = |w: &&Word| !w.text.contains(['g', 'j', 'p', 'q', 'y', 'Q', ',', ';', '(', ')', '/', '|', '-', '_', '@']);
        let Some(top) = middle(line.iter().filter(|w| w.text.chars().any(is_tall) && w.text.chars().next().is_some_and(char::is_alphanumeric)).map(|w| w.y).collect()) else { continue };
        let Some(ground) = middle(line.iter().filter(feet).map(|w| w.y + w.h).collect()) else { continue };
        for w in line.iter_mut() {
            let mut letters = w.text.chars().filter(|c| c.is_alphanumeric());
            let (Some(c), None) = (letters.next(), letters.next()) else { continue };
            // (a sign beside it that is higher would count as its height)
            if !ALIKE.contains(&c.to_ascii_lowercase()) || w.text.contains(|s: char| !s.is_alphanumeric() && !".,;".contains(s)) {
                continue;
            }
            let high = (ground - w.y) / (ground - top).max(1.0);
            let new = if high < 0.86 { c.to_ascii_lowercase() } else if high > 0.93 { c.to_ascii_uppercase() } else { c };
            w.text = w.text.replace(c, &new.to_string());
        }
    }
}

/// How many letters have to change to make `b` of `a`.
pub(super) fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let change = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = change.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// One reading out of several of the same picture by the same engine, at different sizes. WHY: at each size the engine makes other
/// mistakes (730 lines on the screen in 10 fonts and sizes: Arabic 2.9 % wrong letters at one size, 1.7 % together; one short word
/// 46 % and 8 %). The reading most like the others is taken, and each of its words is the one most of them read at that place.
pub(super) fn agreed(readings: Vec<Text>) -> Text {
    let mut readings: Vec<Text> = readings.into_iter().filter(|t| !t.is_empty()).collect();
    if readings.len() < 2 {
        return readings.pop().unwrap_or_default();
    }
    let all: Vec<String> = readings.iter().map(Text::all).collect();
    let far = |i: usize| all.iter().map(|t| distance(&all[i], t)).sum::<usize>();
    let middle = (0..readings.len()).min_by_key(|&i| far(i)).unwrap_or(0);
    let mut out = readings.swap_remove(middle);
    for w in out.lines.iter_mut().flatten() {
        // what the others read at this word's place, when it is one word there too
        let mut votes: Vec<(&str, usize)> = vec![(&w.text, 1)];
        for t in &readings {
            let mut there = t.words().map(|(_, o)| o).filter(|o| same_place(w, o));
            let (Some(o), None) = (there.next(), there.next()) else { continue };
            match votes.iter_mut().find(|(text, _)| *text == o.text) {
                Some(v) => v.1 += 1,
                None => votes.push((&o.text, 1)),
            }
        }
        // (its own reading wins a draw)
        let most = votes.iter().map(|v| v.1).max().unwrap_or(1);
        if votes[0].1 < most {
            let text = votes.iter().find(|v| v.1 == most).map(|v| v.0.to_string());
            let dotted = with_its_dots(text.as_deref().unwrap_or(""), &votes);
            w.text = dotted.or(text).unwrap_or_default();
        } else if let Some(dotted) = with_its_dots(votes[0].0, &votes) {
            w.text = dotted;
        }
    }
    out
}

/// The same word with a point or a comma in it that `text` has not ("1.2" for "12"): a small dot is often missed, and seldom seen where
/// there is none.
fn with_its_dots(text: &str, votes: &[(&str, usize)]) -> Option<String> {
    let dots = |s: &str| s.chars().filter(|c| ".,".contains(*c)).count();
    let bare = |s: &str| s.chars().filter(|c| !".,".contains(*c)).collect::<String>();
    let inside = |s: &str| s.trim_matches(['.', ',']).chars().any(|c| ".,".contains(c));
    votes.iter().filter(|v| dots(v.0) > dots(text) && inside(v.0) && bare(v.0) == bare(text)).max_by_key(|v| (v.1, dots(v.0))).map(|v| v.0.to_string())
}

/// Whether two words of two readings stand at the same place: most of the longer one's width, and on the same line.
pub(super) fn same_place(a: &Word, b: &Word) -> bool {
    let across = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let down = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    across > 0.6 * a.w.max(b.w) && down > 0.4 * a.h.min(b.h)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Ltr,
    Rtl,
    /// A number or a sign: goes with its neighbours.
    None,
}

fn dir(word: &Word) -> Dir {
    match word.text.chars().find_map(script) {
        Some(Script::Rtl) => Dir::Rtl,
        Some(_) => Dir::Ltr,
        None => Dir::None,
    }
}

/// The left, top, right and bottom of a line.
pub(super) fn around(line: &[Word]) -> (f32, f32, f32, f32) {
    line.iter().fold((f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY), |b, w| (b.0.min(w.x), b.1.min(w.y), b.2.max(w.x + w.w), b.3.max(w.y + w.h)))
}

/// Joins the pieces of a line that the engine gave as lines of their own: those of one with Arabic, Hebrew or Persian in it came out in
/// the wrong order, and an English one was broken in two after a dot ("Ph.D." and "- U.S.A."). Pieces of one line stand level and
/// closer than two columns do.
pub(super) fn joined(lines: Vec<Vec<Word>>) -> Vec<Vec<Word>> {
    let before = lines.len();
    let mut out: Vec<Vec<Word>> = Vec::new();
    for line in lines {
        let b = around(&line);
        let mine = |o: &Vec<Word>| {
            let a = around(o);
            let low = (a.3 - a.1).min(b.3 - b.1);
            // (the piece may be a sign by itself: "=")
            let high = (a.3 - a.1).max(b.3 - b.1);
            let gap = (a.0 - b.2).max(b.0 - a.2);
            let most = if o.iter().chain(&line).any(|w| dir(w) == Dir::Rtl) { 1.2 * low } else { 0.85 * high };
            a.3.min(b.3) - a.1.max(b.1) > 0.6 * low && gap < most
        };
        match out.iter().position(mine) {
            Some(i) => {
                out[i].extend(line);
                // (from left to right, as the engine gives a whole line)
                out[i].sort_by(|a, b| a.x.total_cmp(&b.x));
            }
            None => out.push(line),
        }
    }
    // (two pieces may be brought together by a third)
    if out.len() < before { joined(out) } else { out }
}

/// A measure or a currency: the number before it in a right-to-left line ("3.5 GB") stands where the one after a name does ("Windows
/// 11"), at its right.
fn is_unit(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
    let units = [
        "b", "kb", "mb", "gb", "tb", "pb", "kib", "mib", "gib", "bit", "bits", "bytes", "kbps", "mbps", "gbps", "hz", "khz", "mhz", "ghz", "fps", "dpi", "px", "mm", "cm", "km", "kg", "mg", "ml",
        "ms", "sec", "min", "am", "pm", "usd", "eur", "gbp", "sar", "aed", "egp", "kwd", "qar", "kw", "kwh", "mah",
    ];
    units.contains(&word.as_str())
}

/// Puts the words of a line that has Arabic, Hebrew or Persian in it in the order they are read. The engine gives them from left to
/// right as they stand on the picture, so such a line came out backwards. Latin words inside it keep their own order, with a number
/// that follows them ("Windows 11"). A line without such words is left as it is.
pub(super) fn in_reading_order(line: &mut [Word]) {
    if !line.iter().any(|w| dir(w) == Dir::Rtl) {
        return;
    }
    line.sort_by(|a, b| a.x.total_cmp(&b.x));
    let count = |d: Dir| line.iter().filter(|w| dir(w) == d).count();
    let (rtl, ltr) = (count(Dir::Rtl), count(Dir::Ltr));
    let ends = |d: Dir| [line.first(), line.last()].iter().flatten().filter(|w| dir(w) == d).count();
    // the line's own direction: what stands at both ends, else what there is more of
    let right_to_left = match (ends(Dir::Rtl), ends(Dir::Ltr)) {
        (2, _) => true,
        (_, 2) => rtl > ltr,
        _ => rtl >= ltr,
    };
    if right_to_left {
        line.reverse();
        // (now from right to left: a run of Latin words, with the numbers in and before it, is turned back)
        turn_runs(line, Dir::Ltr);
    } else {
        turn_runs(line, Dir::Rtl);
    }
}

/// Turns round every run of words of direction `d`, with the numbers and signs between two of them. In a right-to-left line (`d` is
/// [`Dir::Ltr`]) the numbers right of a Latin word belong to it, and they come just before it here.
fn turn_runs(line: &mut [Word], d: Dir) {
    let mut i = 0;
    while i < line.len() {
        if dir(&line[i]) != d {
            i += 1;
            continue;
        }
        let mut last = i;
        for (j, w) in line.iter().enumerate().skip(i + 1) {
            match dir(w) {
                x if x == d => last = j,
                Dir::None => {}
                _ => break,
            }
        }
        let mut first = i;
        if d == Dir::Ltr && !is_unit(&line[i].text) {
            while first > 0 && dir(&line[first - 1]) == Dir::None && line[first - 1].text.chars().any(char::is_numeric) {
                first -= 1;
            }
        }
        line[first..=last].reverse();
        i = last + 1;
    }
}

/// A word without Arabic or Hebrew letters as the engine of such a language gives it: the sign after it stands before it ("%25" for
/// "25%", ":Error"). Put back, but for the point, which some names begin with (".git").
pub(super) fn sign_at_its_end(word: String) -> String {
    let mut chars = word.chars();
    match (chars.next(), chars.next()) {
        (Some(sign @ ('%' | ':' | ',' | ';' | '!' | '?')), Some(next)) if next.is_ascii_alphanumeric() && !word.chars().any(|c| script(c) == Some(Script::Rtl)) => {
            format!("{}{sign}", &word[1..])
        }
        _ => word,
    }
}

/// Two mistakes the engines always make with O and 0: the button "OK" and the start of an error's number.
pub(super) fn known_mistake(word: String) -> String {
    if let Some(end) = word.strip_prefix("0K").or(word.strip_prefix("0k")).filter(|end| !end.contains(char::is_alphanumeric)) {
        return format!("{}{end}", if word.starts_with("0K") { "OK" } else { "ok" });
    }
    let Some(number) = ["Ox", "ox", "0x"].iter().find_map(|p| word.strip_prefix(p)) else { return word };
    let digits = number.replace('O', "0");
    let bare = digits.trim_end_matches([':', '.', ',', ')', ';']);
    if bare.len() < 4 || !bare.chars().all(|c| c.is_ascii_hexdigit()) || !bare.contains(|c: char| c.is_ascii_digit()) {
        return word;
    }
    format!("0x{digits}")
}

/// Whether a language (its tag) is written from right to left.
pub(super) fn right_to_left(tag: &str) -> bool {
    let primary = tag.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    matches!(primary.as_str(), "ar" | "fa" | "ur" | "he" | "ps" | "ug" | "dv")
}

pub(super) fn is_right_to_left(word: &str) -> bool {
    word.chars().find_map(script) == Some(Script::Rtl)
}

/// Whether `words` are `old`, the word at the right end of a line, with letters of its script before it: as a part of the word or as
/// words of their own.
pub(super) fn adds_a_start(old: &str, words: &[String]) -> bool {
    let all = words.concat();
    all.strip_suffix(old).is_some_and(|start| !start.is_empty() && start.chars().all(|c| script(c) == Some(Script::Rtl) || is_mark(c)))
}

/// The reading that gives `old` its dropped start back, out of many of that place. Most of them may drop it again, so it is not the
/// one most agree on, but one that came several times.
pub(super) fn start_read_again<'a>(old: &str, readings: &'a [Text]) -> Option<&'a Text> {
    let adds = |t: &&Text| t.lines.len() == 1 && adds_a_start(old, &t.lines[0].iter().map(|w| w.text.clone()).collect::<Vec<_>>());
    let good: Vec<(&Text, String)> = readings.iter().filter(adds).map(|t| (t, t.all())).collect();
    let times = |text: &str| good.iter().filter(|(_, t)| t == text).count();
    good.iter().map(|(t, text)| (*t, times(text))).filter(|(_, n)| *n >= 3).max_by_key(|(_, n)| *n).map(|(t, _)| t)
}

/// Whether the end of `a` and the start of `b` are both of a script written without spaces.
pub(super) fn both_dense(a: &str, b: &str) -> bool {
    let dense = |c: Option<char>| c.and_then(script) == Some(Script::Dense);
    dense(a.chars().last()) && dense(b.chars().next())
}

/// Whether a space goes between two words of a language written without them: between two Latin words or numbers in its text.
pub(super) fn space_between(a: &str, b: &str, spaced: bool) -> bool {
    let dense = |c: Option<char>| c.and_then(script) == Some(Script::Dense);
    let (left, right) = (dense(a.chars().last()), dense(b.chars().next()));
    if spaced {
        return !(left && right);
    }
    // (a line of another language among the ones without spaces)
    if !left && !right && a.chars().chain(b.chars()).filter_map(script).any(|s| s != Script::Latin) {
        return true;
    }
    let latin = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    latin(b.chars().next()) && a.chars().last().is_some_and(|c| c.is_ascii_alphanumeric() || ",.;:!?)".contains(c)) && (a.len() > 1 || b.len() > 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line as the engine gives it: from left to right, a word every 50 pixels.
    fn line(words: &[&str]) -> Vec<Word> {
        words.iter().enumerate().map(|(i, t)| Word { text: (*t).into(), x: i as f32 * 50.0, y: 0.0, w: 40.0, h: 12.0, doubt: false }).collect()
    }

    fn read(words: &[&str]) -> String {
        let mut l = line(words);
        in_reading_order(&mut l);
        l.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    fn text(words: &[&str]) -> Text {
        Text { lines: vec![line(words)], spaced: true, ..Text::default() }
    }

    #[test]
    fn an_arabic_line_reads_from_the_right() {
        assert_eq!(read(&["الجديد", "الملفات", "مدير", "في", "بك", "مرحبا"]), "مرحبا بك في مدير الملفات الجديد");
        assert_eq!(read(&["עולם", "שלום"]), "שלום עולם");
        assert_eq!(read(&["مرحبا"]), "مرحبا");
    }

    #[test]
    fn latin_words_in_an_arabic_line_keep_their_order() {
        assert_eq!(read(&["القائمة", "من", "Downloads", "اختر", "ثم", "RustyFiles", "برنامج", "افتح"]), "افتح برنامج RustyFiles ثم اختر Downloads من القائمة");
        assert_eq!(read(&["الآن", "Visual", "Studio", "Code", "افتح"]), "افتح Visual Studio Code الآن");
        assert_eq!(read(&["جديد", "Windows", "11", "نظام"]), "نظام Windows 11 جديد");
        assert_eq!(read(&["0501234567", "والهاتف", "2026/12/30", "والتاريخ", "ريال", "125", "السعر"]), "السعر 125 ريال والتاريخ 2026/12/30 والهاتف 0501234567");
        // it begins or ends with a Latin word
        assert_eq!(read(&["RustyFiles", "برنامج", "افتح"]), "افتح برنامج RustyFiles");
        assert_eq!(read(&["ممتاز", "برنامج", "RustyFiles"]), "RustyFiles برنامج ممتاز");
    }

    #[test]
    fn arabic_words_in_an_english_line_are_turned_and_the_line_is_not() {
        assert_eq!(read(&["The", "word", "العالم", "مرحبا", "means", "hello", "world"]), "The word مرحبا العالم means hello world");
    }

    #[test]
    fn a_line_of_another_language_is_not_touched() {
        // (not even sorted: a vertical Japanese line has its own order)
        let mut l = line(&["b", "a"]);
        l[0].x = 90.0;
        let before = l.clone();
        in_reading_order(&mut l);
        assert_eq!(l, before);
        in_reading_order(&mut []);
    }

    #[test]
    fn the_reading_that_looks_like_words_is_taken() {
        // (what the two engines made of the same pictures)
        let ar = ["الملف", "لتحميل", "هنا", "اضغط", "الجديد.", "الملفات"];
        for en in [&["EXO"][..], &[".-u-i*Jl", "N", "-k.0"], &["Downloads", "Sisl", "pj", "RustyFiles", "&oLiE"], &["0501234567", "GOJIS"]] {
            for both in [vec![(text(en), true), (text(&ar), false)], vec![(text(&ar), false), (text(en), true)]] {
                assert_eq!(best(both).unwrap(), text(&ar), "{en:?}");
            }
        }
        // an English picture: both read it, the user's first language is kept
        let (mut a, b) = (text(&["Open", "the", "settings"]), text(&["Open", "the", "settings"]));
        a.spaced = false;
        assert!(!best(vec![(a.clone(), true), (b.clone(), true)]).unwrap().spaced);
        // ... but a Latin language's engine reads it better than the Arabic one, wherever that stands
        assert!(best(vec![(a, false), (b, true)]).unwrap().spaced);
        assert_eq!(best(vec![(Text::default(), true), (text(&["Open"]), false)]).unwrap(), text(&["Open"]));
        assert_eq!(best(vec![]), None);
    }

    #[test]
    fn the_engine_that_knows_the_accents_wins_over_one_that_drops_them() {
        let (plain, own) = (text(&["Dosya", "yonetici", "degisti"]), text(&["Dosya", "yönetici", "değişti"]));
        assert_eq!(best(vec![(plain.clone(), true), (own.clone(), true)]).unwrap(), own);
        assert_eq!(best(vec![(own.clone(), true), (plain, true)]).unwrap(), own);
    }

    #[test]
    fn an_english_i_is_not_taken_for_a_turkish_letter() {
        let (en, tr) = (text(&["Invoice", "sum"]), text(&["ınvoice", "sum"]));
        assert_eq!(best(vec![(en.clone(), true), (tr.clone(), true)]).unwrap(), en);
        assert_eq!(best(vec![(tr, true), (en.clone(), true)]).unwrap(), en);
        // a Turkish word that begins with it has another one, or a letter of its own
        let (plain, own) = (text(&["isi", "isik"]), text(&["ısı", "ışık"]));
        assert_eq!(best(vec![(plain, true), (own.clone(), true)]).unwrap(), own);
    }

    #[test]
    fn an_english_i_stays_when_each_word_is_chosen() {
        // the second word is one only the Turkish engine knows, so its line is the better one as a whole
        let (en, tr) = (text(&["Invoice", "degisti"]), text(&["ınvoice", "değişti"]));
        for both in [vec![(en.clone(), true), (tr.clone(), true)], vec![(tr.clone(), true), (en.clone(), true)]] {
            let out = mixed(both);
            assert!(out.words().any(|(_, w)| w.text == "değişti"), "the Turkish word keeps its letters: {out:?}");
        }
        let (en, tr) = (text(&["Invoice", "sum", "total"]), text(&["ınvoice", "sum", "total"]));
        for both in [vec![(en.clone(), true), (tr.clone(), true)], vec![(tr.clone(), true), (en.clone(), true)]] {
            assert_eq!(mixed(both).lines[0][0].text, "Invoice", "whichever language comes first");
        }
    }

    #[test]
    fn one_arabic_word_in_an_english_line_is_read_by_the_arabic_engine() {
        let rest = |w: &str| text(&["The", "word", w, "means", "hello", "in", "English"]);
        assert_eq!(best(vec![(rest("I-pp"), true), (rest("مرحبا"), false)]).unwrap(), rest("مرحبا"));
        assert_eq!(best(vec![(rest("مرحبا"), false), (rest("I-pp"), true)]).unwrap(), rest("مرحبا"));
    }

    #[test]
    fn a_sign_goes_back_behind_its_word() {
        let put = |s: &str| sign_at_its_end(s.to_string());
        assert_eq!([put("%25"), put(":0x80070005"), put(",degisti")], ["25%", "0x80070005:", "degisti,"]);
        for same in [".git", "%", "", "،مرحبا", ":مرحبا", "25%", "::1"] {
            assert_eq!(put(same), same);
        }
        assert!(right_to_left("ar-SA") && right_to_left("he") && !right_to_left("en-US") && !right_to_left(""));
    }

    #[test]
    fn the_word_most_readings_agree_on_is_taken() {
        let a = text(&["Dowmloads", "folder"]);
        let b = text(&["Downloads", "folder"]);
        let c = text(&["Downloads", "fo1der"]);
        for order in [[&a, &b, &c], [&c, &a, &b], [&b, &c, &a]] {
            assert_eq!(agreed(order.into_iter().cloned().collect()).all(), "Downloads folder");
        }
        // a size at which nothing was read has no say, and one reading is itself
        assert_eq!(agreed(vec![Text::default(), a.clone(), Text::default()]), a);
        assert!(agreed(vec![]).is_empty() && agreed(vec![Text::default()]).is_empty());
        // two words where the others have one: not compared with it
        let split = text(&["Down", "loads", "folder"]);
        assert_eq!(agreed(vec![split, b.clone(), c]).all(), "Downloads folder");
        // the same place across is another word on another line
        let mut lower = b.clone();
        lower.lines[0].iter_mut().for_each(|w| w.y += 40.0);
        assert!(!same_place(&b.lines[0][0], &lower.lines[0][0]) && same_place(&b.lines[0][0], &a.lines[0][0]));
    }

    #[test]
    fn a_dropped_start_is_letters_before_the_same_word() {
        let adds = |old: &str, new: &[&str]| adds_a_start(old, &new.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert!(adds("حبا", &["مرحبا"]) && adds("فضلك", &["من", "فضلك"]));
        assert!(!adds("حبا", &["حبا"]) && !adds("حبا", &["مرحب"]) && !adds("حبا", &[]));
        assert!(!adds("فضلك", &["O", "فضلك"]) && !adds("فضلك", &["1", "فضلك"]) && !adds("فضلك", &["-فضلك"]), "an icon is not a letter");
        assert!(is_right_to_left("،مرحبا") && !is_right_to_left("Open") && !is_right_to_left("12"));
    }

    #[test]
    fn the_two_mistakes_with_an_o() {
        let fix = |s: &str| known_mistake(s.to_string());
        assert_eq!([fix("0k."), fix("0K,"), fix("0Km"), fix("10K")], ["ok.", "OK,", "0Km", "10K"]);
        assert_eq!([fix("0K"), fix("Ox80070005:"), fix("Ox8OO7OOO5")], ["OK", "0x80070005:", "0x80070005"]);
        for same in ["OK", "0", "10K", "Oxford", "Ox", "Oxbeefy", "ox12", "0x80070005"] {
            assert_eq!(fix(same), same);
        }
    }

    #[test]
    fn the_pieces_of_an_arabic_line_are_one_line() {
        let at = |text: &str, x: f32, y: f32| Word { text: text.into(), x, y, w: 40.0, h: 12.0, doubt: false };
        // (the engine gave the left piece first)
        let pieces = vec![vec![at("جديد", 10.0, 1.0), at("من", 55.0, 0.0)], vec![at("الجلسة،", 100.0, 0.0), at("انتهت", 145.0, 0.0)]];
        let mut one = joined(pieces);
        assert_eq!(one.len(), 1);
        in_reading_order(&mut one[0]);
        assert_eq!(one[0].iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["انتهت", "الجلسة،", "من", "جديد"]);
        // the middle piece last
        let three = vec![vec![at("جديد", 10.0, 0.0)], vec![at("انتهت", 100.0, 0.0)], vec![at("من", 55.0, 0.0)]];
        assert_eq!(joined(three).len(), 1);
        // an English line broken after a dot
        let one = joined(vec![vec![at("-", 57.0, 0.0), at("U.S.A.", 100.0, 0.0)], vec![at("Ph.D.", 10.0, 0.0)]]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0][0].text, "Ph.D.");
        // two columns and two lines stay
        assert_eq!(joined(vec![vec![at("جديد", 10.0, 0.0)], vec![at("انتهت", 145.0, 0.0)]]).len(), 2);
        assert_eq!(joined(vec![vec![at("جديد", 10.0, 0.0)], vec![at("انتهت", 10.0, 15.0)]]).len(), 2);
        assert_eq!(joined(vec![vec![at("Name", 10.0, 0.0)], vec![at("Size", 62.0, 0.0)]]).len(), 2);
    }

    #[test]
    fn a_number_stands_before_its_unit_and_after_a_name() {
        let read = |left_to_right: &[&str]| {
            let mut l = line(left_to_right);
            in_reading_order(&mut l);
            l.iter().map(|w| w.text.clone()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(read(&["MB", "120", "المتبقية", "والمساحة", "GB", "3.5", "الملف", "حجم"]), "حجم الملف 3.5 GB والمساحة المتبقية 120 MB");
        assert_eq!(read(&["الآن", "Windows", "11", "نظام", "على"]), "على نظام Windows 11 الآن");
    }

    #[test]
    fn a_start_that_came_several_times_is_taken_even_when_more_readings_dropped_it() {
        let mut all = vec![text(&["حبا"]); 8];
        assert!(start_read_again("حبا", &all).is_none());
        all.extend([text(&["مرحبا"]), text(&["مرحبا"]), text(&["هرحبا"])]);
        assert!(start_read_again("حبا", &all).is_none(), "twice is chance");
        all.push(text(&["مرحبا"]));
        assert_eq!(start_read_again("حبا", &all).unwrap().all(), "مرحبا");
    }

    #[test]
    fn each_line_and_each_word_comes_from_the_engine_that_knows_it() {
        let two = |a: &[&str], b: &[&str]| {
            let mut t = Text { lines: vec![line(a), line(b)], spaced: true, ..Text::default() };
            t.lines[1].iter_mut().for_each(|w| w.y += 30.0);
            t
        };
        let ar = two(&["Dowmloads", "folder"], &["الملفات", "RustyFi1es", "افتح"]);
        let en = two(&["Downloads", "folder"], &[".-u-i", "RustyFiles", "EXO"]);
        for both in [vec![(ar.clone(), false), (en.clone(), true)], vec![(en, true), (ar, false)]] {
            let mixed = mixed(both);
            let lines: Vec<Vec<&str>> = mixed.lines.iter().map(|l| l.iter().map(|w| w.text.as_str()).collect()).collect();
            assert_eq!(lines[0], ["Downloads", "folder"]);
            assert!(lines[1].contains(&"RustyFiles") && lines[1].contains(&"الملفات") && lines[1].contains(&"افتح"), "{lines:?}");
        }
        assert!(mixed(vec![]).is_empty());
    }

    #[test]
    fn words_run_together_are_taken_apart() {
        let long = Word { text: "andcopy".into(), x: 50.0, y: 0.0, w: 90.0, h: 12.0, doubt: false };
        let en = vec![(text(&["x", "and", "copy"]), true)];
        let parts = parts_of(&long, &en).unwrap();
        assert_eq!(parts.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["and", "copy"]);
        assert!(parts_of(&Word { text: "another".into(), ..long.clone() }, &en).is_none(), "other letters");
        assert!(parts_of(&long, &[(text(&["x", "andcopy"]), true)]).is_none() && parts_of(&long, &[]).is_none());
    }

    #[test]
    fn a_point_one_size_missed_is_kept() {
        let of = |t: &str, votes: &[(&str, usize)]| with_its_dots(t, votes);
        assert_eq!(of("12", &[("12", 2), ("1.2", 1)]).as_deref(), Some("1.2"));
        assert_eq!(of("Version", &[("Version", 2), ("Version.", 1)]), None, "one at the end may be a speck");
        assert_eq!(of("12", &[("12", 2), ("1.3", 1)]), None);
        assert_eq!(of("1.2", &[("1.2", 2), ("12", 1)]), None);
    }

    #[test]
    fn a_letter_by_itself_is_as_large_as_it_stands() {
        let w = |t: &str, x: f32, y: f32, h: f32| Word { text: t.into(), x, y, w: 8.0, h, doubt: false };
        // capitals and digits stand from 0 to 12, small letters from 4
        let mut l = vec![vec![w("Plan", 0.0, 0.0, 12.0), w("c", 40.0, 0.0, 12.0), w("b,", 60.0, 0.0, 14.0), w("C,", 80.0, 4.0, 10.0), w("X", 100.0, 4.0, 8.0), w("d.", 120.0, 0.0, 12.0)]];
        small_letters(&mut l);
        assert_eq!(l[0].iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["Plan", "C", "b,", "c,", "x", "d."]);
        // nothing to compare with: left
        let mut alone = vec![vec![w("C", 0.0, 4.0, 8.0)], vec![]];
        small_letters(&mut alone);
        assert_eq!(alone[0][0].text, "C");
    }

    #[test]
    fn spaces_between_two_scripts() {
        assert!(space_between("Open", "日本", true) && !space_between("日", "本", true), "a Chinese line among English ones");
        assert!(space_between("مرحبا", "بك", false), "an Arabic line among Chinese ones");
    }

    #[test]
    fn letters_to_change() {
        assert_eq!([distance("", ""), distance("ab", ""), distance("", "ab"), distance("kitten", "sitting"), distance("مرحبا", "حبا")], [0, 2, 2, 3, 2]);
    }

    #[test]
    fn the_languages_written_in_latin_letters() {
        assert!(["en-US", "tr", "de-DE", "vi-VN", "sr-Latn-RS", ""].into_iter().all(latin_language));
        assert!(!["ar-SA", "fa-IR", "ja", "zh-Hans-CN", "ru-RU", "sr-Cyrl-RS", "el-GR"].into_iter().any(latin_language));
    }

    #[test]
    fn latin_words_in_japanese_or_chinese_text_keep_their_space() {
        assert!(space_between("Visual", "Studio", false));
        assert!(space_between("Windows", "11", false));
        assert!(!space_between("日", "本", false));
        assert!(!space_between("は", "Windows", false));
        assert!(!space_between("2", "0", false), "single signs: the engine may have cut a word up");
        assert!(!space_between("", "", false));
    }
}
