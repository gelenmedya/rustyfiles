//! AsciiDoc turned into Markdown the previewer can draw.
//! The reader follows a preview-sized head of the file. A file it cannot follow is
//! shown as its own source, so Space and the preview pane still open it.

const OUT_MAX: usize = 1 << 20;
const DEPTH_MAX: usize = 32;

/// Extensions DirectLook and the preview pane treat as AsciiDoc.
pub const EXTENSIONS: &[&str] = &["adoc", "asciidoc"];

pub fn is_ext(ext: &str) -> bool {
    EXTENSIONS.contains(&ext)
}

/// Markdown for a preview. Never fails: a file that yields nothing becomes a fenced copy of the source.
pub fn to_markdown(source: &str) -> String {
    let source = source.trim_start_matches('\u{feff}');
    let md = render(source);
    if md.trim().is_empty() {
        fallback(source)
    } else {
        cap(md)
    }
}

fn cap(mut s: String) -> String {
    if s.len() > OUT_MAX {
        // A byte cut can land inside a letter and panic.
        let mut n = OUT_MAX;
        while n > 0 && !s.is_char_boundary(n) {
            n -= 1;
        }
        s.truncate(n);
        s.push_str("\n\n…\n");
    }
    s
}

fn fallback(source: &str) -> String {
    let mut out = String::from("```adoc\n");
    out.push_str(source.trim_end());
    out.push_str("\n```\n");
    cap(out)
}

fn render(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let mut i = 0;
    let mut out = String::new();
    let mut para: Vec<String> = Vec::new();
    let mut list_open = false;
    let mut pending_title: Option<String> = None;
    let mut pending_lang: Option<String> = None;
    let mut pending_admonition: Option<&'static str> = None;
    let mut in_comment = false;

    let flush_para = |para: &mut Vec<String>, out: &mut String, list_open: &mut bool| {
        if para.is_empty() {
            return;
        }
        if *list_open {
            out.push('\n');
            *list_open = false;
        }
        out.push_str(&inline(&para.join(" ")));
        out.push_str("\n\n");
        para.clear();
    };

    while i < lines.len() {
        let raw = lines[i];
        let line = raw.trim_end();
        let trimmed = line.trim();

        if in_comment {
            if is_fence(trimmed, '/') {
                in_comment = false;
            }
            i += 1;
            continue;
        }

        if is_fence(trimmed, '/') {
            flush_para(&mut para, &mut out, &mut list_open);
            in_comment = true;
            i += 1;
            continue;
        }

        if trimmed.starts_with("//") && !trimmed.starts_with("///") {
            i += 1;
            continue;
        }

        if trimmed.is_empty() {
            flush_para(&mut para, &mut out, &mut list_open);
            if list_open {
                out.push('\n');
                list_open = false;
            }
            i += 1;
            continue;
        }

        if let Some(rest) = attribute_line(trimmed) {
            let _ = rest;
            i += 1;
            continue;
        }

        if trimmed.starts_with("[[") && trimmed.ends_with("]]") {
            i += 1;
            continue;
        }

        if let Some(kind) = block_attr(trimmed) {
            flush_para(&mut para, &mut out, &mut list_open);
            match kind {
                BlockAttr::Source(lang) => pending_lang = Some(lang),
                BlockAttr::Admonition(name) => pending_admonition = Some(name),
                BlockAttr::Other => {}
            }
            i += 1;
            continue;
        }

        if let Some(title) = block_title(trimmed) {
            flush_para(&mut para, &mut out, &mut list_open);
            pending_title = Some(title);
            i += 1;
            continue;
        }

        if let Some(level) = heading_level(trimmed) {
            flush_para(&mut para, &mut out, &mut list_open);
            let text = trimmed[level..].trim();
            out.push_str(&"#".repeat(level));
            out.push(' ');
            out.push_str(&inline(text));
            out.push_str("\n\n");
            i += 1;
            continue;
        }

        if is_fence(trimmed, '=') || is_fence(trimmed, '_') || is_fence(trimmed, '*') || is_fence(trimmed, '+') {
            flush_para(&mut para, &mut out, &mut list_open);
            let mark = trimmed.chars().next().unwrap_or('=');
            let (body, next) = take_until_fence(&lines, i + 1, mark);
            if let Some(name) = pending_admonition.take() {
                write_admonition(&mut out, name, body.trim());
            } else if mark == '+' {
                out.push_str("```\n");
                out.push_str(&body);
                if !body.ends_with('\n') && !body.is_empty() {
                    out.push('\n');
                }
                out.push_str("```\n\n");
            } else {
                for line in body.lines() {
                    out.push_str("> ");
                    out.push_str(&inline(line));
                    out.push('\n');
                }
                out.push('\n');
            }
            pending_lang = None;
            pending_title = None;
            i = next;
            continue;
        }

        if is_fence(trimmed, '-') {
            flush_para(&mut para, &mut out, &mut list_open);
            let lang = pending_lang.take().unwrap_or_default();
            if let Some(title) = pending_title.take() {
                out.push_str("**");
                out.push_str(&inline(&title));
                out.push_str("**\n\n");
            }
            let (body, next) = take_until_fence(&lines, i + 1, '-');
            out.push_str("```");
            out.push_str(&lang);
            out.push('\n');
            out.push_str(&body);
            if !body.ends_with('\n') && !body.is_empty() {
                out.push('\n');
            }
            out.push_str("```\n\n");
            i = next;
            continue;
        }

        if is_fence(trimmed, '.') {
            flush_para(&mut para, &mut out, &mut list_open);
            pending_lang = None;
            let (body, next) = take_until_fence(&lines, i + 1, '.');
            out.push_str("```\n");
            out.push_str(&body);
            if !body.ends_with('\n') && !body.is_empty() {
                out.push('\n');
            }
            out.push_str("```\n\n");
            i = next;
            continue;
        }

        if trimmed == "|===" || trimmed.starts_with("|===") && trimmed.chars().all(|c| c == '|' || c == '=') {
            flush_para(&mut para, &mut out, &mut list_open);
            if let Some(title) = pending_title.take() {
                out.push_str("**");
                out.push_str(&inline(&title));
                out.push_str("**\n\n");
            }
            let (table, next) = take_table(&lines, i + 1);
            out.push_str(&table);
            i = next;
            continue;
        }

        if trimmed == "'''" || trimmed == "---" || trimmed == "***" {
            flush_para(&mut para, &mut out, &mut list_open);
            out.push_str("---\n\n");
            i += 1;
            continue;
        }

        if let Some((name, rest)) = admonition_line(trimmed) {
            flush_para(&mut para, &mut out, &mut list_open);
            let (body, next) = take_admonition_body(&lines, i + 1, rest);
            write_admonition(&mut out, name, &body);
            i = next;
            continue;
        }

        if let Some((depth, ordered, text)) = list_item(line) {
            flush_para(&mut para, &mut out, &mut list_open);
            if depth <= DEPTH_MAX {
                for _ in 1..depth {
                    out.push_str("  ");
                }
                if ordered {
                    out.push_str("1. ");
                } else {
                    out.push_str("- ");
                }
                out.push_str(&inline(text));
                out.push('\n');
                list_open = true;
            }
            i += 1;
            continue;
        }

        if let Some(name) = pending_admonition.take() {
            flush_para(&mut para, &mut out, &mut list_open);
            let (body, next) = take_admonition_body(&lines, i, "");
            write_admonition(&mut out, name, &body);
            i = next;
            continue;
        }

        para.push(trimmed.to_string());
        i += 1;
    }

    flush_para(&mut para, &mut out, &mut list_open);
    out
}

enum BlockAttr {
    Source(String),
    Admonition(&'static str),
    Other,
}

fn attribute_line(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(':')?;
    let (name, value) = rest.split_once(':')?;
    if name.is_empty() || name.contains(' ') {
        return None;
    }
    Some(value)
}

fn block_attr(line: &str) -> Option<BlockAttr> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    let inner = inner.trim();
    if inner.is_empty() {
        return Some(BlockAttr::Other);
    }
    let lower = inner.to_ascii_lowercase();
    if let Some(name) = admonition_name(&lower) {
        return Some(BlockAttr::Admonition(name));
    }
    if lower == "source" || lower.starts_with("source,") || lower.starts_with("source ") {
        let lang = inner.split([',', ' ']).nth(1).unwrap_or("").trim().to_string();
        return Some(BlockAttr::Source(lang));
    }
    Some(BlockAttr::Other)
}

fn block_title(line: &str) -> Option<String> {
    let rest = line.strip_prefix('.')?;
    if rest.is_empty() || rest.starts_with('.') || rest.starts_with(' ') {
        return None;
    }
    if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(rest.to_string())
}

fn heading_level(line: &str) -> Option<usize> {
    let n = line.chars().take_while(|c| *c == '=').count();
    if (1..=6).contains(&n) && line.chars().nth(n) == Some(' ') {
        Some(n)
    } else {
        None
    }
}

fn is_fence(line: &str, mark: char) -> bool {
    let n = line.chars().count();
    n >= 4 && line.chars().all(|c| c == mark)
}

fn take_until_fence(lines: &[&str], start: usize, mark: char) -> (String, usize) {
    let mut body = String::new();
    let mut i = start;
    while i < lines.len() {
        if is_fence(lines[i].trim(), mark) {
            return (body, i + 1);
        }
        body.push_str(lines[i]);
        body.push('\n');
        i += 1;
    }
    (body, i)
}

fn take_table(lines: &[&str], start: usize) -> (String, usize) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed == "|===" || (trimmed.starts_with("|===") && trimmed.chars().all(|c| c == '|' || c == '=')) {
            i += 1;
            break;
        }
        if trimmed.starts_with('|') {
            let cells: Vec<String> = trimmed
                .trim_start_matches('|')
                .split('|')
                .map(|c| inline(c.trim()))
                .collect();
            if !cells.is_empty() {
                rows.push(cells);
            }
        }
        i += 1;
    }
    if rows.is_empty() {
        return (String::new(), i);
    }
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1);
    let mut out = String::new();
    write_table_row(&mut out, &rows[0], cols);
    out.push('|');
    for _ in 0..cols {
        out.push_str(" --- |");
    }
    out.push('\n');
    for row in rows.iter().skip(1) {
        write_table_row(&mut out, row, cols);
    }
    out.push('\n');
    (out, i)
}

fn write_table_row(out: &mut String, row: &[String], cols: usize) {
    out.push('|');
    for c in 0..cols {
        out.push(' ');
        out.push_str(row.get(c).map(String::as_str).unwrap_or(""));
        out.push_str(" |");
    }
    out.push('\n');
}

fn admonition_name(lower: &str) -> Option<&'static str> {
    match lower {
        "note" => Some("Note"),
        "tip" => Some("Tip"),
        "important" => Some("Important"),
        "warning" => Some("Warning"),
        "caution" => Some("Caution"),
        _ => None,
    }
}

fn admonition_line(line: &str) -> Option<(&'static str, &str)> {
    let (head, rest) = line.split_once(':')?;
    let name = admonition_name(&head.trim().to_ascii_lowercase())?;
    Some((name, rest.trim()))
}

fn write_admonition(out: &mut String, name: &str, text: &str) {
    out.push_str("> **");
    out.push_str(name);
    out.push_str("**");
    let text = text.trim();
    if !text.is_empty() {
        out.push_str(": ");
        let mut first = true;
        for line in text.lines() {
            if !first {
                out.push_str("\n> ");
            }
            out.push_str(&inline(line.trim()));
            first = false;
        }
    }
    out.push_str("\n\n");
}

fn take_admonition_body(lines: &[&str], start: usize, first: &str) -> (String, usize) {
    let mut body = String::new();
    if !first.is_empty() {
        body.push_str(first);
    }
    let mut i = start;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty()
            || heading_level(trimmed).is_some()
            || is_fence(trimmed, '-')
            || is_fence(trimmed, '.')
            || is_fence(trimmed, '=')
            || is_fence(trimmed, '/')
            || trimmed.starts_with("|===")
            || list_item(lines[i]).is_some()
            || admonition_line(trimmed).is_some()
            || block_attr(trimmed).is_some()
        {
            break;
        }
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(trimmed);
        i += 1;
    }
    (body, i)
}

fn list_item(line: &str) -> Option<(usize, bool, &str)> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if let Some(rest) = trimmed.strip_prefix("* ") {
        return Some((1 + indent / 2, false, rest));
    }
    if trimmed.starts_with('*') {
        let n = trimmed.chars().take_while(|c| *c == '*').count();
        if n >= 1 && trimmed.chars().nth(n) == Some(' ') {
            return Some((n, false, trimmed[n..].trim_start()));
        }
    }
    if let Some(rest) = trimmed.strip_prefix(". ") {
        return Some((1 + indent / 2, true, rest));
    }
    if trimmed.starts_with('.') {
        let n = trimmed.chars().take_while(|c| *c == '.').count();
        if n >= 1 && trimmed.chars().nth(n) == Some(' ') && !trimmed[n..].trim_start().chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Some((n, true, trimmed[n..].trim_start()));
        }
    }
    if let Some(rest) = trimmed.strip_prefix("- ") {
        return Some((1 + indent / 2, false, rest));
    }
    None
}

fn inline(text: &str) -> String {
    inline_at(text, 0)
}

fn inline_at(text: &str, depth: u32) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut out = String::new();
    while i < chars.len() {
        if chars[i] == '`' {
            if let Some(end) = find_close(&chars, i + 1, '`') {
                out.push('`');
                out.extend(chars[i + 1..end].iter());
                out.push('`');
                i = end + 1;
                continue;
            }
        }
        if chars[i] == '+' {
            if let Some(end) = find_close(&chars, i + 1, '+') {
                out.extend(chars[i + 1..end].iter());
                i = end + 1;
                continue;
            }
        }
        if let Some((label, url, next)) = link_at(&chars, i) {
            out.push('[');
            if depth < 8 {
                out.push_str(&inline_at(&label, depth + 1));
            } else {
                out.push_str(&label);
            }
            out.push_str("](");
            out.push_str(&url);
            out.push(')');
            i = next;
            continue;
        }
        if chars[i] == '<' && i + 1 < chars.len() && chars[i + 1] == '<' {
            if let Some(end) = find_seq(&chars, i + 2, &['>', '>']) {
                let inner: String = chars[i + 2..end].iter().collect();
                let label = inner.split_once(',').map(|(_, t)| t.trim()).unwrap_or(inner.trim());
                if depth < 8 {
                    out.push_str(&inline_at(label, depth + 1));
                } else {
                    out.push_str(label);
                }
                i = end + 2;
                continue;
            }
        }
        if chars[i] == '*' {
            if let Some(end) = styled_close(&chars, i, '*') {
                out.push_str("**");
                let inner: String = chars[i + 1..end].iter().collect();
                if depth < 8 {
                    out.push_str(&inline_at(&inner, depth + 1));
                } else {
                    out.push_str(&inner);
                }
                out.push_str("**");
                i = end + 1;
                continue;
            }
        }
        if chars[i] == '_' {
            if let Some(end) = styled_close(&chars, i, '_') {
                out.push('_');
                let inner: String = chars[i + 1..end].iter().collect();
                if depth < 8 {
                    out.push_str(&inline_at(&inner, depth + 1));
                } else {
                    out.push_str(&inner);
                }
                out.push('_');
                i = end + 1;
                continue;
            }
        }
        if chars[i] == '\\' && i + 1 < chars.len() {
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn find_close(chars: &[char], start: usize, mark: char) -> Option<usize> {
    (start..chars.len()).find(|&i| chars[i] == mark)
}

fn find_seq(chars: &[char], start: usize, seq: &[char]) -> Option<usize> {
    if seq.is_empty() || start + seq.len() > chars.len() {
        return None;
    }
    (start..=chars.len() - seq.len()).find(|&i| chars[i..i + seq.len()] == *seq)
}

fn styled_close(chars: &[char], start: usize, mark: char) -> Option<usize> {
    if start + 1 >= chars.len() || chars[start + 1].is_whitespace() {
        return None;
    }
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == mark && !chars[i - 1].is_whitespace() {
            let after_ok = i + 1 == chars.len() || !chars[i + 1].is_alphanumeric();
            if after_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn starts_with_chars(chars: &[char], start: usize, prefix: &str) -> bool {
    let mut i = start;
    for p in prefix.chars() {
        if i >= chars.len() || chars[i] != p {
            return false;
        }
        i += 1;
    }
    true
}

fn link_at(chars: &[char], start: usize) -> Option<(String, String, usize)> {
    let prefixes = ["https://", "http://", "mailto:", "link:"];
    let prefix = prefixes.iter().copied().find(|p| starts_with_chars(chars, start, p))?;
    let mut i = start + prefix.chars().count();
    let target_start = i;
    while i < chars.len() && chars[i] != '[' {
        if chars[i].is_whitespace() {
            return None;
        }
        i += 1;
    }
    if i >= chars.len() || i == target_start {
        return None;
    }
    let target: String = chars[target_start..i].iter().collect();
    i += 1;
    let label_start = i;
    while i < chars.len() && chars[i] != ']' {
        i += 1;
    }
    if i >= chars.len() {
        return None;
    }
    let label: String = chars[label_start..i].iter().collect();
    let url = if prefix == "link:" {
        target
    } else {
        format!("{prefix}{target}")
    };
    let label = if label.is_empty() { url.clone() } else { label };
    Some((label, url, i + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_and_a_paragraph_become_markdown() {
        let md = to_markdown("= Notes\n\nA short page.\n\n== Next\n\nMore text.\n");
        assert!(md.contains("# Notes"), "{md}");
        assert!(md.contains("A short page."), "{md}");
        assert!(md.contains("## Next"), "{md}");
    }

    #[test]
    fn a_source_block_keeps_its_language_and_its_lines() {
        let md = to_markdown("[source,rust]\n----\nfn main() {}\n----\nAfter.\n");
        assert!(md.contains("```rust\nfn main() {}\n```"), "{md}");
        assert!(md.contains("After."), "{md}");
    }

    #[test]
    fn a_note_and_a_list_become_a_quote_and_bullets() {
        let md = to_markdown("NOTE: Read this first.\nAnd this too.\n\n* one\n* two\n");
        assert!(md.contains("> **Note**: Read this first."), "{md}");
        assert!(md.contains("> And this too."), "{md}");
        assert!(md.contains("- one"), "{md}");
        assert!(md.contains("- two"), "{md}");
    }

    #[test]
    fn a_labelled_note_block_keeps_every_line() {
        let md = to_markdown("[NOTE]\n====\nKeep the cables labelled.\nThe spare is in the drawer.\n====\n");
        assert!(md.contains("> **Note**: Keep the cables labelled."), "{md}");
        assert!(md.contains("> The spare is in the drawer."), "{md}");
    }

    #[test]
    fn a_table_keeps_its_header_and_its_cells() {
        let md = to_markdown("|===\n| Name | Kind\n| adoc | text\n|===\n");
        assert!(md.contains("| Name | Kind |"), "{md}");
        assert!(md.contains("| adoc | text |"), "{md}");
    }

    #[test]
    fn a_link_keeps_its_address_and_its_label() {
        let md = to_markdown("See https://example.com/docs[the docs].\n");
        assert!(md.contains("[the docs](https://example.com/docs)"), "{md}");
    }

    #[test]
    fn an_unclosed_source_block_still_shows_the_rest_of_the_file() {
        let md = to_markdown("----\nstill open\nand more\n");
        assert!(md.contains("still open"), "{md}");
        assert!(md.contains("and more"), "{md}");
    }

    #[test]
    fn a_cut_preview_keeps_a_whole_letter() {
        let mut src = "a".repeat(OUT_MAX - 1);
        src.push('ç');
        src.push_str(&"b".repeat(32));
        let md = to_markdown(&src);
        assert!(md.is_char_boundary(md.len()));
        assert!(!md.contains('\u{FFFD}'), "{md}");
        assert!(md.contains('…'), "the preview should say it was cut");
    }
}
