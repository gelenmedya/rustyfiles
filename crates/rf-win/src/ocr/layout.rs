//! What stands between the words: the spaces a program's code begins its lines with, and the tabs between the cells of a table (so it
//! goes into a spreadsheet as a table). And the words the engine was not sure of.

use std::collections::BTreeMap;

use super::reading::{around, in_reading_order, is_right_to_left};
use super::{At, Text, Word};

/// Puts the lines of a table together row by row, and notes what stands between the words where that is not one space.
pub(super) fn laid_out(text: &mut Text) {
    text.gaps.clear();
    let lines = std::mem::take(&mut text.lines);
    if pitch(&lines).is_some() && !lines.iter().flatten().any(|w| is_right_to_left(&w.text)) {
        // (code: pieces that stand level are one line, however far apart)
        let cells: Vec<Cell> = lines.into_iter().enumerate().map(|(line, words)| Cell { line, at: around(&words), words }).collect();
        text.lines = rows_of(&cells).into_iter().map(|row| row.into_iter().flat_map(|c| cells[c].words.clone()).collect()).collect();
        text.gaps = code_gaps(&text.lines).unwrap_or_default();
        return;
    }
    let (lines, gaps) = with_tables(lines);
    text.lines = lines;
    text.gaps = gaps;
}

fn middle(mut v: Vec<f32>) -> Option<f32> {
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).copied()
}

/// The empty space between two words of a line, whichever stands left.
fn space(a: &Word, b: &Word) -> f32 {
    (b.x - (a.x + a.w)).max(a.x - (b.x + b.w))
}

/// How wide a character is when all of them are as wide as each other (a font for code): then the next word begins exactly the
/// characters of this one and a space further on.
pub(super) fn pitch(lines: &[Vec<Word>]) -> Option<f32> {
    // (a bracket is not as wide as its place, and the engine takes "read(" for two words)
    let proper = |w: &Word| w.text.is_ascii() && w.text.len() >= 2 && w.text.starts_with(|c: char| c.is_ascii_alphanumeric());
    if lines.iter().filter(|l| l.windows(2).any(|p| proper(&p[0]) && proper(&p[1]))).count() < 2 {
        return None;
    }
    let steps: Vec<(f32, f32)> =
        lines.iter().flat_map(|l| l.windows(2)).filter(|p| proper(&p[0]) && proper(&p[1])).map(|p| (p[1].x - p[0].x, p[0].text.len() as f32)).collect();
    let alike = |most: f32| steps.iter().filter(|(step, n)| (step / most - n - 1.0).abs() < 0.15).count();
    let most = steps.iter().map(|(step, n)| step / (n + 1.0)).max_by_key(|&p| alike(p))?;
    let near: Vec<f32> = steps.iter().map(|(step, n)| step / (n + 1.0)).filter(|p| (p - most).abs() < 0.04 * most).collect();
    let (most, alike) = (middle(near)?, alike(most));
    // (and every word is as wide as its characters: a short line in another font may have such steps by chance)
    let words: Vec<f32> = lines.iter().flatten().filter(|w| w.text.is_ascii() && w.text.len() >= 3).map(|w| w.w / most - w.text.len() as f32).collect();
    let wide = words.iter().filter(|over| (-0.85..0.15).contains(*over)).count();
    (steps.len() >= 3 && most > 0.0 && alike * 10 >= steps.len() * 8 && wide * 10 >= words.len() * 8).then_some(most)
}

/// Which bracket stands on a narrow piece of a line of code, by its shape: the engine leaves out a "}" that is a line of its own. `ink`:
/// the middle of what is on each of its rows, from the top (px).
pub(super) fn bracket(ink: &[f32]) -> Option<char> {
    let n = ink.len();
    if n < 8 {
        return None;
    }
    let of = |from: usize, to: usize| ink[from..to.max(from + 1)].iter().sum::<f32>() / (to.max(from + 1) - from) as f32;
    let tip = (n / 10).max(1);
    let ends = (of(0, tip) + of(n - tip, n)) / 2.0;
    let centre = of(n / 2 - n / 16, n / 2 + n / 16 + 1);
    let quarter = (of(n / 4, n / 4 + tip) + of(n - n / 4 - tip, n - n / 4)) / 2.0;
    let out = centre - ends;
    // (as good as upright: a line, an "I")
    if out.abs() < 0.08 * n as f32 {
        return None;
    }
    let closes = out > 0.0;
    Some(match (quarter - ends) / out {
        t if t < 0.66 => if closes { '}' } else { '{' },
        t if t < 0.97 => if closes { ')' } else { '(' },
        _ => if closes { ']' } else { '[' },
    })
}

/// The spaces of code: at the start of its lines, and where words are lined up with more than one. `None` when it is not written in a
/// font for code, or when nothing is indented.
fn code_gaps(lines: &[Vec<Word>]) -> Option<BTreeMap<At, String>> {
    let pitch = pitch(lines)?;
    let left = lines.iter().flatten().map(|w| w.x).fold(f32::INFINITY, f32::min);
    let mut gaps = BTreeMap::new();
    for (l, line) in lines.iter().enumerate() {
        let start = line.first().map_or(0, |w| ((w.x - left) / pitch).round() as usize);
        if start > 0 {
            gaps.insert((l, 0), " ".repeat(start.min(200)));
        }
        for (i, p) in line.windows(2).enumerate() {
            let wide = (space(&p[0], &p[1]) / pitch).round() as usize;
            // (none: the engine takes "read(" for two words)
            if wide != 1 {
                gaps.insert((l, i + 1), " ".repeat(wide.min(200)));
            }
        }
    }
    (!gaps.is_empty()).then_some(gaps)
}

/// A piece of a line between two wide spaces.
struct Cell {
    line: usize,
    words: Vec<Word>,
    /// Left, top, right, bottom.
    at: (f32, f32, f32, f32),
}

/// The most words a cell of a table has, as a rule: more is the text of two columns of a page, which is read down and not across.
const CELL_WORDS: usize = 4;

fn with_tables(lines: Vec<Vec<Word>>) -> (Vec<Vec<Word>>, BTreeMap<At, String>) {
    let mut cells: Vec<Cell> = Vec::new();
    for (line, words) in lines.iter().enumerate() {
        let high = middle(words.iter().map(|w| w.h).collect()).unwrap_or(0.0);
        let mut piece: Vec<Word> = Vec::new();
        for w in words {
            if piece.last().is_some_and(|p| space(p, w) > 1.5 * high) {
                let words = std::mem::take(&mut piece);
                cells.push(Cell { line, at: around(&words), words });
            }
            piece.push(w.clone());
        }
        if !piece.is_empty() {
            cells.push(Cell { line, at: around(&piece), words: piece });
        }
    }
    let rows = rows_of(&cells);
    // the lines each table takes the place of, and its rows
    let mut tables: Vec<(Vec<usize>, Vec<(Vec<Word>, BTreeMap<usize, String>)>)> = Vec::new();
    let mut r = 0;
    while r < rows.len() {
        match table_at(&cells, &rows[r..]) {
            Some((n, columns)) => {
                let mine: Vec<&Vec<usize>> = rows[r..r + n].iter().collect();
                let used: Vec<usize> = mine.iter().flat_map(|row| row.iter().map(|&c| cells[c].line)).collect();
                // (a line with a piece outside the table stays as it is, and with it the table)
                let whole = cells.iter().enumerate().all(|(i, c)| !used.contains(&c.line) || mine.iter().any(|row| row.contains(&i)));
                if whole {
                    tables.push((used, mine.iter().map(|row| row_text(&cells, row, &columns)).collect()));
                }
                r += n;
            }
            None => r += 1,
        }
    }
    let mut out = Vec::new();
    let mut gaps = BTreeMap::new();
    let mut lines: Vec<Option<Vec<Word>>> = lines.into_iter().map(Some).collect();
    for l in 0..lines.len() {
        if let Some(t) = tables.iter().position(|(used, _)| used.contains(&l)) {
            let (used, rows) = tables.swap_remove(t);
            for (words, tabs) in rows {
                gaps.extend(tabs.into_iter().map(|(w, tabs)| ((out.len(), w), tabs)));
                out.push(words);
            }
            used.into_iter().for_each(|u| lines[u] = None);
        }
        out.extend(lines[l].take());
    }
    (out, gaps)
}

/// The cells that stand level with each other, from the top row down, each row from left to right.
fn rows_of(cells: &[Cell]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..cells.len()).collect();
    let centre = |i: usize| (cells[i].at.1 + cells[i].at.3) / 2.0;
    order.sort_by(|&a, &b| centre(a).total_cmp(&centre(b)));
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for i in order {
        let high = cells[i].at.3 - cells[i].at.1;
        match rows.last_mut() {
            Some(row) if (centre(i) - centre(row[0])).abs() < 0.5 * high.max(cells[row[0]].at.3 - cells[row[0]].at.1) => row.push(i),
            _ => rows.push(vec![i]),
        }
    }
    rows.iter_mut().for_each(|row| row.sort_by(|&a, &b| cells[a].at.0.total_cmp(&cells[b].at.0)));
    rows
}

/// The table that begins at the first of these rows: how many rows it has, and where its columns are.
fn table_at(cells: &[Cell], rows: &[Vec<usize>]) -> Option<(usize, Vec<(f32, f32)>)> {
    if rows.first()?.len() < 2 {
        return None;
    }
    let mut columns: Vec<(f32, f32)> = Vec::new();
    let mut n = 0;
    let mut below = f32::NEG_INFINITY;
    for (i, row) in rows.iter().enumerate() {
        let (top, bottom) = row.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |a, &c| (a.0.min(cells[c].at.1), a.1.max(cells[c].at.3)));
        // (far below the row before: something else)
        if i > 0 && top - below > 3.0 * (bottom - top) {
            break;
        }
        let mut with = columns.clone();
        row.iter().for_each(|&c| add_column(&mut with, (cells[c].at.0, cells[c].at.2)));
        let apart = |row: &Vec<usize>| {
            let mine: Vec<usize> = row.iter().map(|&c| column_of(&with, &cells[c])).collect();
            mine.windows(2).all(|p| p[0] < p[1])
        };
        // (a title across two columns would make one of them)
        if with.len() < columns.len() || !rows[..=i].iter().all(apart) {
            break;
        }
        columns = with;
        below = bottom;
        if row.len() >= 2 {
            n = i + 1;
        }
    }
    let table = &rows[..n];
    let full = table.iter().filter(|r| r.len() >= 2).count();
    let words = middle(table.iter().flatten().map(|&c| cells[c].words.len() as f32).collect())?;
    (full >= 2 && full * 3 >= n * 2 && words <= CELL_WORDS as f32).then_some((n, columns))
}

/// Adds a cell's place across to the columns: those it touches become one with it.
fn add_column(columns: &mut Vec<(f32, f32)>, mut cell: (f32, f32)) {
    columns.retain(|c| {
        let touches = c.0 <= cell.1 && cell.0 <= c.1;
        if touches {
            cell = (cell.0.min(c.0), cell.1.max(c.1));
        }
        !touches
    });
    columns.push(cell);
    columns.sort_by(|a, b| a.0.total_cmp(&b.0));
}

fn column_of(columns: &[(f32, f32)], cell: &Cell) -> usize {
    let x = (cell.at.0 + cell.at.2) / 2.0;
    columns.iter().position(|c| c.0 <= x && x <= c.1).unwrap_or(0)
}

/// A row's words, and the tabs before the first word of its cells: one for every column passed, also the empty ones. A table in
/// Arabic or Hebrew begins at the right.
fn row_text(cells: &[Cell], row: &[usize], columns: &[(f32, f32)]) -> (Vec<Word>, BTreeMap<usize, String>) {
    let words = || row.iter().flat_map(|&c| &cells[c].words);
    let from_right = words().filter(|w| is_right_to_left(&w.text)).count() * 2 > words().filter(|w| w.text.contains(char::is_alphabetic)).count();
    let mut row = row.to_vec();
    if from_right {
        row.reverse();
    }
    let (mut out, mut tabs, mut before) = (Vec::new(), BTreeMap::new(), 0);
    for c in row {
        let at = column_of(columns, &cells[c]);
        let at = if from_right { columns.len() - 1 - at } else { at };
        if at > before {
            tabs.insert(out.len(), "\t".repeat(at - before));
        }
        before = at;
        let mut words = cells[c].words.clone();
        in_reading_order(&mut words);
        out.extend(words);
    }
    (out, tabs)
}

/// Marks the words that are probably not what stands there: letters the engines do not know (Chinese, Greek, a tone mark) come out as signs
/// and capitals in the middle of a word ("*±htA+t"), the same ones at every size. Only when there are so many of them that it is not a
/// name or a password among good words. `english`: the only Latin language is English, which does not know an accent.
pub(super) fn mark_doubt(text: &mut Text, english: bool) {
    let code = pitch(&text.lines).is_some();
    let odd = |w: &Word| !code && w.text.split(['(', ')', '"', '\'', '=', '+', '/', '[', ']', '&', '?']).any(|p| is_odd(p, english));
    let (mut signs, mut all) = (0, 0);
    for w in text.lines.iter_mut().flatten() {
        w.doubt = odd(w);
        signs += usize::from(w.doubt);
        all += usize::from(w.text.contains(char::is_alphanumeric) || w.doubt);
    }
    let many = signs * 4 >= all && (signs >= 2 || all <= 2);
    if !many {
        text.lines.iter_mut().flatten().for_each(|w| w.doubt = false);
    }
}

/// Whether a word looks like letters of another script read as Latin ones.
fn is_odd(word: &str, english: bool) -> bool {
    let core = word.trim_matches(|c: char| !c.is_alphanumeric() && !"$#*{}<>€|~^±".contains(c));
    let letters = core.chars().filter(|c| c.is_alphabetic()).count();
    if letters == 0 || core.contains("://") || core.contains('@') || core.starts_with("0x") {
        // (signs alone: "$FT!:" has letters, a price has none)
        return core.chars().filter(|c| "$#*{}<>€|~^±".contains(*c)).count() >= 2;
    }
    if core.chars().any(|c| "$#*{}<>€|~^±".contains(c)) || (english && core.chars().any(|c| c.is_alphabetic() && !c.is_ascii() && (c as u32) < 0x250)) {
        return true;
    }
    let c: Vec<char> = core.chars().collect();
    // a digit between two letters, and a capital that no small letter follows after a small one ("nanKY", but "RustyFiles")
    let digit = c.windows(3).any(|w| w[0].is_alphabetic() && w[1].is_numeric() && w[2].is_alphabetic()) && letters > 3;
    let capital = c.windows(2).enumerate().any(|(i, w)| w[0].is_lowercase() && w[1].is_uppercase() && c.get(i + 2).is_none_or(|n| n.is_uppercase()) && !matches!(core, "macOS" | "iOS" | "iPadOS"));
    digit || capital
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A word `n` characters of 8 px wide in a font for code, `x` characters from the left, on line `l`.
    fn mono(text: &str, x: usize, l: usize) -> Word {
        Word { text: text.into(), x: 5.0 + 8.0 * x as f32, y: 20.0 * l as f32, w: 8.0 * text.chars().count() as f32 - 1.5, h: 12.0, doubt: false }
    }

    fn at(text: &str, x: f32, y: f32) -> Word {
        Word { text: text.into(), x, y, w: 9.0 * text.chars().count() as f32, h: 12.0, doubt: false }
    }

    fn all(lines: Vec<Vec<Word>>) -> String {
        let mut t = Text { lines, spaced: true, ..Text::default() };
        laid_out(&mut t);
        t.all().replace("\r\n", "|")
    }

    #[test]
    fn code_keeps_the_spaces_its_lines_begin_with() {
        let lines = vec![
            vec![mono("fn", 0, 0), mono("main()", 3, 0), mono("{", 10, 0)],
            vec![mono("let", 4, 1), mono("total", 8, 1), mono("=", 14, 1), mono("count(items);", 16, 1)],
            vec![mono("if", 4, 2), mono("total", 7, 2), mono(">", 13, 2), mono("10", 15, 2)],
            vec![mono("print", 8, 3), mono("(total)", 13, 3)],
            vec![mono("}", 0, 4)],
        ];
        assert_eq!(all(lines.clone()), "fn main() {|    let total = count(items);|    if total > 10|        print(total)|}");
        // a line that came in two pieces, far apart
        let mut two = lines;
        let end = two[1].split_off(2);
        two.push(end);
        assert_eq!(all(two), "fn main() {|    let total = count(items);|    if total > 10|        print(total)|}");
    }

    #[test]
    fn code_whose_brackets_came_as_words_of_their_own() {
        let lines = vec![
            vec![mono("def", 0, 0), mono("read", 4, 0), mono("(path)", 8, 0), mono(":", 14, 0)],
            vec![mono("with", 4, 1), mono("open", 9, 1), mono("(path)", 13, 1), mono("as", 20, 1), mono("file", 23, 1), mono(":", 27, 1)],
        ];
        assert_eq!(all(lines), "def read(path):|    with open(path) as file:");
    }

    #[test]
    fn a_bracket_by_its_shape() {
        let shape = |f: fn(f32) -> f32, side: f32| bracket(&(0..16).map(|y| side * f((y as f32 - 7.5).abs() / 7.5)).collect::<Vec<_>>());
        // (how far out it stands: from the middle row, 0, to the ends, 1)
        let curly = |d: f32| if d < 0.12 { 6.0 } else if d < 0.85 { 3.0 } else { 0.0 };
        let round = |d: f32| 5.0 * (1.0 - d * d);
        let square = |d: f32| if d < 0.85 { 4.0 } else { 2.0 };
        assert_eq!([shape(curly, 1.0), shape(curly, -1.0)], [Some('}'), Some('{')]);
        assert_eq!([shape(round, 1.0), shape(round, -1.0)], [Some(')'), Some('(')]);
        assert_eq!([shape(square, 1.0), shape(square, -1.0)], [Some(']'), Some('[')]);
        assert_eq!(shape(|_| 0.0, 1.0), None, "a line");
        assert_eq!(bracket(&[1.0, 2.0]), None);
    }

    #[test]
    fn a_paragraph_in_another_font_gets_no_spaces() {
        let lines = vec![vec![at("A", 40.0, 0.0), at("paragraph", 57.0, 0.0), at("begins", 151.0, 0.0)], vec![at("at", 5.0, 20.0), at("the", 35.0, 20.0), at("left", 60.0, 20.0)]];
        assert_eq!(all(lines), "A paragraph begins|at the left");
    }

    #[test]
    fn a_table_goes_row_by_row_with_tabs() {
        // (the engine gives the columns one after another)
        let lines = vec![
            vec![at("Name", 0.0, 0.0)],
            vec![at("my", 0.0, 20.0), at("file.txt", 22.0, 20.0)],
            vec![at("photo.png", 0.0, 40.0)],
            vec![at("Size", 200.0, 0.0)],
            vec![at("3", 200.0, 20.0), at("KB", 213.0, 20.0)],
            vec![at("Type", 300.0, 0.0)],
            vec![at("Text", 300.0, 20.0)],
            vec![at("Picture", 300.0, 40.0)],
        ];
        assert_eq!(all(lines.clone()), "Name\tSize\tType|my file.txt\t3 KB\tText|photo.png\t\tPicture");
        // a sentence over it and one under it stay by themselves
        let mut more = vec![vec![at("Every", 0.0, -20.0), at("file", 50.0, -20.0), at("of", 92.0, -20.0), at("this", 115.0, -20.0), at("folder", 157.0, -20.0), at("today", 217.0, -20.0)]];
        more.extend(lines);
        more.push(vec![at("End", 0.0, 200.0)]);
        assert_eq!(all(more), "Every file of this folder today|Name\tSize\tType|my file.txt\t3 KB\tText|photo.png\t\tPicture|End");
    }

    #[test]
    fn an_arabic_table_begins_at_the_right() {
        let lines = vec![vec![at("12", 0.0, 0.0)], vec![at("العدد", 0.0, -20.0)], vec![at("الاسم", 200.0, -20.0)], vec![at("تفاح", 200.0, 0.0)]];
        assert_eq!(all(lines), "الاسم\tالعدد|تفاح\t12");
    }

    #[test]
    fn two_columns_of_a_page_are_read_down() {
        let column = |x: f32| (0..3).map(move |l| (0..6).map(|i| at("word", x + 42.0 * i as f32, 20.0 * l as f32)).collect::<Vec<_>>());
        let lines: Vec<Vec<Word>> = column(0.0).chain(column(400.0)).collect();
        let mut t = Text { lines: lines.clone(), spaced: true, ..Text::default() };
        laid_out(&mut t);
        assert_eq!((t.lines, t.gaps.len()), (lines, 0));
        assert_eq!(all(vec![]), "");
        assert_eq!(all(vec![vec![at("One", 0.0, 0.0)], vec![at("Two", 200.0, 0.0)]]), "One|Two", "one row is no table");
    }

    #[test]
    fn a_part_of_a_table_keeps_its_tabs() {
        let mut t = Text { lines: vec![vec![at("a1", 0.0, 0.0), at("b1", 200.0, 0.0)], vec![at("b2", 200.0, 20.0)], vec![at("a3", 0.0, 40.0), at("b3", 200.0, 40.0)]], spaced: true, ..Text::default() };
        laid_out(&mut t);
        assert_eq!(t.all(), "a1\tb1\r\n\tb2\r\na3\tb3");
        assert_eq!(t.between((0, 1), (1, 0)), "b1\r\n\tb2");
        assert_eq!(t.between((1, 0), (1, 0)), "b2", "one word is that word");
        assert_eq!(t.between((2, 0), (2, 0)), "a3");
    }

    #[test]
    fn letters_of_an_unknown_script_are_doubtful_and_good_words_are_not() {
        let marked = |words: &[&str], english: bool| {
            let mut t = Text { lines: vec![words.iter().enumerate().map(|(i, w)| at(w, 200.0 * i as f32, 0.0)).collect()], spaced: true, ..Text::default() };
            mark_doubt(&mut t, english);
            t.doubtful().0
        };
        // (what the English engine made of Chinese, Greek, Russian, Japanese and pinyin)
        for bad in [&["#4fJtÅT-tÉ**ft5LE"][..], &["Avoi<T€", "TO", "apx€io"], &["OTKPOV1Te", "nanKY", "VI", "(#aVIJl"], &["DT4Jbä#OC<täO"], &["Ni", "häo", "ma?", "Wö", "hén", "häo"]] {
            assert!(marked(bad, true) > 0, "{bad:?}");
        }
        for good in [
            &["Open", "the", "settings", "page"][..],
            &["Price:", "$12.50", "(50%)", "#4", "a+b=c", "<b>", "x"],
            &["https://a.com/x?id=5&y=2", "me@example.com", "0x80070005", "C:\\Users\\Adel"],
            &["RustyFiles", "JavaScript", "macOS", "PDFs", "Ph.D.", "U.S.A."],
            &["Password:", "aB3$xY9z", "for", "the", "new", "account"],
            &["مرحبا", "بك", "في", "Windows", "11"],
            &[],
        ] {
            assert_eq!(marked(good, true), 0, "{good:?}");
        }
        assert_eq!(marked(&["Möchten", "löschen"], false), 0, "a German engine knows its letters");
    }
}
