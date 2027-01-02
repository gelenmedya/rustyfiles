//! KDL, SDL (sdlang) and CentrMark turned into Markdown the previewer can draw.
//! The parsers read a preview-sized head of the file. A file they cannot follow is
//! shown as its own source, so Space and the preview pane still open it.

const DEPTH_MAX: u32 = 64;
const NODES_MAX: u32 = 20_000;
const OUT_MAX: usize = 1 << 20;

/// Extensions DirectLook and the preview pane treat as these formats.
pub const EXTENSIONS: &[&str] = &["kdl", "sdl", "sdlang", "cmk", "centrmark"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Kdl,
    Sdl,
    CentrMark,
}

pub fn kind_of(ext: &str) -> Option<Kind> {
    match ext {
        "kdl" => Some(Kind::Kdl),
        "sdl" | "sdlang" => Some(Kind::Sdl),
        "cmk" | "centrmark" => Some(Kind::CentrMark),
        _ => None,
    }
}

pub fn is_ext(ext: &str) -> bool {
    kind_of(ext).is_some()
}

/// Markdown for a preview. Never fails: a parse error becomes a fenced copy of the source.
pub fn to_markdown(ext: &str, source: &str) -> String {
    let source = source.trim_start_matches('\u{feff}');
    match kind_of(ext) {
        Some(Kind::Kdl) => match parse_kdl(source) {
            Ok(nodes) => cap(render_nodes(&nodes, "kdl")),
            Err(_) => fallback("kdl", source),
        },
        Some(Kind::Sdl) => match parse_sdl(source) {
            Ok(nodes) => cap(render_nodes(&nodes, "sdl")),
            Err(_) => fallback("sdl", source),
        },
        Some(Kind::CentrMark) => cap(centrmark_to_markdown(source)),
        None => fallback("", source),
    }
}

fn cap(mut s: String) -> String {
    if s.len() > OUT_MAX {
        // A byte cut can land inside a letter and panic (a review of the format preview).
        let mut n = OUT_MAX;
        while n > 0 && !s.is_char_boundary(n) {
            n -= 1;
        }
        s.truncate(n);
        s.push_str("\n\n…\n");
    }
    s
}

fn fallback(lang: &str, source: &str) -> String {
    let mut out = String::from("```");
    out.push_str(lang);
    out.push('\n');
    out.push_str(source.trim_end());
    out.push_str("\n```\n");
    cap(out)
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '|' | '#' | '~') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn code(s: &str) -> String {
    if s.contains('`') {
        format!("`` {} ``", s.replace("``", "` `"))
    } else {
        format!("`{s}`")
    }
}

// ---------------------------------------------------------------- tree

#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    name: String,
    args: Vec<String>,
    props: Vec<(String, String)>,
    children: Vec<Node>,
}

fn render_nodes(nodes: &[Node], _lang: &str) -> String {
    if nodes.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    write_nodes(nodes, 0, &mut out);
    out
}

fn write_nodes(nodes: &[Node], depth: usize, out: &mut String) {
    for n in nodes {
        for _ in 0..depth {
            out.push_str("  ");
        }
        out.push_str("- **");
        out.push_str(&esc(&n.name));
        out.push_str("**");
        for a in &n.args {
            out.push(' ');
            out.push_str(&code(a));
        }
        for (k, v) in &n.props {
            out.push(' ');
            out.push_str(&esc(k));
            out.push('=');
            out.push_str(&code(v));
        }
        out.push('\n');
        write_nodes(&n.children, depth + 1, out);
    }
}

// ---------------------------------------------------------------- scan

struct Scan<'a> {
    s: &'a str,
    i: usize,
    depth: u32,
    nodes: u32,
}

impl<'a> Scan<'a> {
    fn new(s: &'a str) -> Self {
        Scan { s, i: 0, depth: 0, nodes: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn starts(&self, p: &str) -> bool {
        self.rest().starts_with(p)
    }

    fn skip_line(&mut self) {
        while let Some(c) = self.peek() {
            self.bump();
            if c == '\n' {
                break;
            }
        }
    }

    fn err(&self, msg: &str) -> String {
        format!("{msg} at byte {}", self.i)
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || matches!(c, '_' | '-' | '.' | '+' | '$' | ':' )
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '$' | ':' | '/')
}

// ---------------------------------------------------------------- KDL

fn parse_kdl(source: &str) -> Result<Vec<Node>, String> {
    let mut p = Scan::new(source);
    let nodes = parse_kdl_nodes(&mut p, false)?;
    skip_kdl_trivia(&mut p)?;
    if p.peek().is_some() {
        return Err(p.err("trailing text"));
    }
    Ok(nodes)
}

fn skip_kdl_trivia(p: &mut Scan) -> Result<(), String> {
    loop {
        match p.peek() {
            Some(c) if c.is_whitespace() || c == ';' => {
                p.bump();
            }
            Some('/') if p.starts("//") => p.skip_line(),
            Some('/') if p.starts("/*") => skip_kdl_block_comment(p)?,
            _ => return Ok(()),
        }
    }
}

fn skip_kdl_block_comment(p: &mut Scan) -> Result<(), String> {
    p.i += 2;
    let mut depth = 1;
    while depth > 0 {
        if p.starts("/*") {
            p.i += 2;
            depth += 1;
        } else if p.starts("*/") {
            p.i += 2;
            depth -= 1;
        } else if p.bump().is_none() {
            return Err(p.err("unclosed comment"));
        }
    }
    Ok(())
}

fn parse_kdl_nodes(p: &mut Scan, in_block: bool) -> Result<Vec<Node>, String> {
    let mut nodes = Vec::new();
    loop {
        skip_kdl_trivia(p)?;
        if p.peek().is_none() || (in_block && p.peek() == Some('}')) {
            return Ok(nodes);
        }
        if p.starts("/-") {
            p.i += 2;
            skip_kdl_trivia(p)?;
            let _ = parse_kdl_node(p)?;
            continue;
        }
        if let Some(n) = parse_kdl_node(p)? {
            nodes.push(n);
        }
    }
}

fn parse_kdl_node(p: &mut Scan) -> Result<Option<Node>, String> {
    p.nodes += 1;
    if p.nodes > NODES_MAX {
        return Err("too many nodes".into());
    }
    let mut name = String::new();
    if p.eat('(') {
        let ty = parse_kdl_ident_or_string(p)?;
        skip_kdl_inline(p)?;
        if !p.eat(')') {
            return Err(p.err("expected )"));
        }
        skip_kdl_inline(p)?;
        name.push('(');
        name.push_str(&ty);
        name.push(')');
    }
    let ident = parse_kdl_ident_or_string(p)?;
    name.push_str(&ident);
    let mut args = Vec::new();
    let mut props = Vec::new();
    let mut children = Vec::new();
    loop {
        skip_kdl_inline(p)?;
        if p.starts("/-") {
            p.i += 2;
            skip_kdl_inline(p)?;
            if p.peek() == Some('{') {
                let _ = parse_kdl_children(p)?;
            } else if looks_like_kdl_prop(p) {
                let _ = parse_kdl_prop(p)?;
            } else if kdl_value_starts(p) {
                let _ = parse_kdl_value(p, 0)?;
            }
            continue;
        }
        if p.peek() == Some('{') {
            children = parse_kdl_children(p)?;
            break;
        }
        if p.peek().is_none() || matches!(p.peek(), Some(';' | '\n' | '}')) {
            break;
        }
        if looks_like_kdl_prop(p) {
            props.push(parse_kdl_prop(p)?);
        } else if kdl_value_starts(p) {
            args.push(parse_kdl_value(p, 0)?);
        } else {
            break;
        }
    }
    Ok(Some(Node { name, args, props, children }))
}

fn skip_kdl_inline(p: &mut Scan) -> Result<(), String> {
    loop {
        match p.peek() {
            Some(' ' | '\t' | '\r') => {
                p.bump();
            }
            Some('\\') => {
                // line continuation
                let save = p.i;
                p.bump();
                while matches!(p.peek(), Some(' ' | '\t' | '\r')) {
                    p.bump();
                }
                if p.peek() == Some('\n') {
                    p.bump();
                } else {
                    p.i = save;
                    return Ok(());
                }
            }
            Some('/') if p.starts("//") => p.skip_line(),
            Some('/') if p.starts("/*") => skip_kdl_block_comment(p)?,
            _ => return Ok(()),
        }
    }
}

fn parse_kdl_children(p: &mut Scan) -> Result<Vec<Node>, String> {
    if !p.eat('{') {
        return Err(p.err("expected {"));
    }
    p.depth += 1;
    if p.depth > DEPTH_MAX {
        return Err("nested too deeply".into());
    }
    let nodes = parse_kdl_nodes(p, true)?;
    skip_kdl_trivia(p)?;
    if !p.eat('}') {
        return Err(p.err("expected }"));
    }
    p.depth -= 1;
    Ok(nodes)
}

fn looks_like_kdl_prop(p: &Scan) -> bool {
    let mut q = Scan { s: p.s, i: p.i, depth: p.depth, nodes: p.nodes };
    if parse_kdl_ident_or_string(&mut q).is_err() {
        return false;
    }
    let _ = skip_kdl_inline(&mut q);
    q.peek() == Some('=')
}

fn parse_kdl_prop(p: &mut Scan) -> Result<(String, String), String> {
    let k = parse_kdl_ident_or_string(p)?;
    skip_kdl_inline(p)?;
    if !p.eat('=') {
        return Err(p.err("expected ="));
    }
    skip_kdl_inline(p)?;
    let v = parse_kdl_value(p, 0)?;
    Ok((k, v))
}

fn kdl_value_starts(p: &Scan) -> bool {
    match p.peek() {
        Some('"' | '#' | '(' | '+' | '-' | '0'..='9') => true,
        Some(c) if is_ident_start(c) => true,
        _ => false,
    }
}

fn kdl_starts_string(p: &Scan) -> bool {
    if p.peek() == Some('"') {
        return true;
    }
    if p.peek() != Some('#') {
        return false;
    }
    p.rest().trim_start_matches('#').starts_with('"')
}

fn parse_kdl_ident_or_string(p: &mut Scan) -> Result<String, String> {
    if kdl_starts_string(p) {
        parse_kdl_string(p)
    } else {
        parse_ident(p)
    }
}

fn parse_ident(p: &mut Scan) -> Result<String, String> {
    let start = p.i;
    match p.peek() {
        Some(c) if is_ident_start(c) || c.is_ascii_digit() => {
            p.bump();
        }
        _ => return Err(p.err("expected a name")),
    }
    while let Some(c) = p.peek() {
        if is_ident_char(c) {
            p.bump();
        } else {
            break;
        }
    }
    Ok(p.s[start..p.i].to_string())
}

fn parse_kdl_string(p: &mut Scan) -> Result<String, String> {
    let mut hashes = 0;
    while p.eat('#') {
        hashes += 1;
    }
    if p.starts("\"\"\"") {
        p.i += 3;
        return parse_kdl_multiline(p, hashes);
    }
    if !p.eat('"') {
        return Err(p.err("expected a string"));
    }
    let mut out = String::new();
    loop {
        if hashes == 0 {
            match p.peek() {
                Some('"') => {
                    p.bump();
                    return Ok(out);
                }
                Some('\\') => {
                    p.bump();
                    out.push(kdl_escape(p)?);
                }
                Some(c) => {
                    p.bump();
                    out.push(c);
                }
                None => return Err(p.err("unclosed string")),
            }
        } else if p.peek() == Some('"') && p.rest()[1..].starts_with(&"#".repeat(hashes)) {
            p.bump();
            p.i += hashes;
            return Ok(out);
        } else if let Some(c) = p.bump() {
            out.push(c);
        } else {
            return Err(p.err("unclosed string"));
        }
    }
}

fn parse_kdl_multiline(p: &mut Scan, hashes: usize) -> Result<String, String> {
    let mut out = String::new();
    loop {
        if p.starts("\"\"\"") && p.rest()[3..].starts_with(&"#".repeat(hashes)) {
            p.i += 3 + hashes;
            return Ok(dedent_kdl(&out));
        }
        if hashes == 0 && p.peek() == Some('\\') {
            p.bump();
            if matches!(p.peek(), Some('\n' | '\r')) {
                while matches!(p.peek(), Some('\n' | '\r' | ' ' | '\t')) {
                    p.bump();
                }
                continue;
            }
            out.push(kdl_escape(p)?);
        } else if let Some(c) = p.bump() {
            out.push(c);
        } else {
            return Err(p.err("unclosed string"));
        }
    }
}

fn dedent_kdl(s: &str) -> String {
    let s = s.strip_prefix('\n').or_else(|| s.strip_prefix("\r\n")).unwrap_or(s);
    // Indent is counted in characters: a byte count can land inside a letter and panic (a review of the format preview).
    let indent = s.lines().rev().find(|l| !l.trim().is_empty()).map(|l| l.chars().take_while(|c| *c == ' ' || *c == '\t').count()).unwrap_or(0);
    s.lines().map(|l| {
        let mut seen = 0;
        let mut cut = 0;
        for (i, c) in l.char_indices() {
            if seen == indent || (c != ' ' && c != '\t') {
                cut = i;
                break;
            }
            seen += 1;
            cut = i + c.len_utf8();
        }
        &l[cut..]
    }).collect::<Vec<_>>().join("\n")
}

fn kdl_escape(p: &mut Scan) -> Result<char, String> {
    match p.bump() {
        Some('n') => Ok('\n'),
        Some('r') => Ok('\r'),
        Some('t') => Ok('\t'),
        Some('\\') => Ok('\\'),
        Some('"') => Ok('"'),
        Some('b') => Ok('\u{0008}'),
        Some('f') => Ok('\u{000c}'),
        Some('s') => Ok(' '),
        Some('u') => {
            if !p.eat('{') {
                return Err(p.err("expected {"));
            }
            let start = p.i;
            while matches!(p.peek(), Some('0'..='9' | 'a'..='f' | 'A'..='F')) {
                p.bump();
            }
            let hex = &p.s[start..p.i];
            if !p.eat('}') {
                return Err(p.err("expected }"));
            }
            let n = u32::from_str_radix(hex, 16).map_err(|_| p.err("bad unicode"))?;
            char::from_u32(n).ok_or_else(|| p.err("bad unicode"))
        }
        Some(c) => Ok(c),
        None => Err(p.err("unclosed escape")),
    }
}

fn parse_kdl_value(p: &mut Scan, depth: u32) -> Result<String, String> {
    if depth > DEPTH_MAX {
        return Err("nested too deeply".into());
    }
    if p.peek() == Some('(') {
        p.bump();
        let ty = parse_kdl_ident_or_string(p)?;
        skip_kdl_inline(p)?;
        if !p.eat(')') {
            return Err(p.err("expected )"));
        }
        skip_kdl_inline(p)?;
        let v = parse_kdl_value(p, depth + 1)?;
        return Ok(format!("({ty}){v}"));
    }
    if kdl_starts_string(p) {
        return parse_kdl_string(p);
    }
    if p.peek() == Some('#') {
        p.bump();
        let word = parse_ident(p)?;
        return Ok(format!("#{word}"));
    }
    let start = p.i;
    if matches!(p.peek(), Some('+' | '-')) {
        p.bump();
    }
    if p.peek().is_some_and(|c| c.is_ascii_digit()) || (p.rest().starts_with("0x") || p.rest().starts_with("0o") || p.rest().starts_with("0b")) {
        while let Some(c) = p.peek() {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-') {
                p.bump();
            } else {
                break;
            }
        }
        return Ok(p.s[start..p.i].to_string());
    }
    p.i = start;
    let id = parse_ident(p)?;
    Ok(id)
}

// ---------------------------------------------------------------- SDL

fn parse_sdl(source: &str) -> Result<Vec<Node>, String> {
    let mut p = Scan::new(source);
    let nodes = parse_sdl_nodes(&mut p, false)?;
    skip_sdl_trivia(&mut p);
    if p.peek().is_some() {
        return Err(p.err("trailing text"));
    }
    Ok(nodes)
}

fn skip_sdl_trivia(p: &mut Scan) {
    loop {
        match p.peek() {
            Some(c) if c.is_whitespace() || c == ',' => {
                p.bump();
            }
            Some('#') => p.skip_line(),
            Some('/') if p.starts("//") => p.skip_line(),
            Some('/') if p.starts("/*") => {
                p.i += 2;
                while p.peek().is_some() && !p.starts("*/") {
                    p.bump();
                }
                if p.starts("*/") {
                    p.i += 2;
                }
            }
            _ => return,
        }
    }
}

fn parse_sdl_nodes(p: &mut Scan, in_block: bool) -> Result<Vec<Node>, String> {
    let mut nodes = Vec::new();
    loop {
        skip_sdl_trivia(p);
        if p.peek().is_none() || (in_block && p.peek() == Some('}')) {
            return Ok(nodes);
        }
        nodes.push(parse_sdl_tag(p)?);
    }
}

fn parse_sdl_tag(p: &mut Scan) -> Result<Node, String> {
    p.nodes += 1;
    if p.nodes > NODES_MAX {
        return Err("too many nodes".into());
    }
    let name = if p.peek() == Some('"') {
        parse_sdl_string(p)?
    } else {
        parse_ident(p)?
    };
    let mut args = Vec::new();
    let mut props = Vec::new();
    let mut children = Vec::new();
    loop {
        skip_sdl_inline(p);
        if p.peek() == Some('{') {
            p.bump();
            p.depth += 1;
            if p.depth > DEPTH_MAX {
                return Err("nested too deeply".into());
            }
            children = parse_sdl_nodes(p, true)?;
            skip_sdl_trivia(p);
            if !p.eat('}') {
                return Err(p.err("expected }"));
            }
            p.depth -= 1;
            break;
        }
        if p.peek().is_none() || p.peek() == Some('}') {
            break;
        }
        // a new tag starts on a later line when this tag has no block
        if args.is_empty() && props.is_empty() && p.rest().starts_with('\n') {
            // values may still sit on the next line in some files; only stop when the next token looks like a tag
        }
        if looks_like_sdl_attr(p) {
            props.push(parse_sdl_attr(p)?);
        } else if sdl_value_starts(p) {
            args.push(parse_sdl_value(p)?);
        } else {
            break;
        }
        // SDL tags usually end at the line unless a block follows
        let mut q = Scan { s: p.s, i: p.i, depth: p.depth, nodes: p.nodes };
        skip_sdl_inline(&mut q);
        if q.peek() == Some('{') {
            continue;
        }
        if p.s[p.i..].contains('\n') {
            let line_end = p.rest().find('\n').unwrap_or(p.rest().len());
            let ahead = &p.rest()[..line_end];
            if ahead.trim().is_empty() || ahead.trim_start().starts_with('#') || ahead.trim_start().starts_with("//") {
                break;
            }
        }
    }
    Ok(Node { name, args, props, children })
}

fn skip_sdl_inline(p: &mut Scan) {
    loop {
        match p.peek() {
            Some(' ' | '\t' | '\r' | ',') => {
                p.bump();
            }
            Some('/') if p.starts("/*") => {
                p.i += 2;
                while p.peek().is_some() && !p.starts("*/") {
                    p.bump();
                }
                if p.starts("*/") {
                    p.i += 2;
                }
            }
            _ => return,
        }
    }
}

fn looks_like_sdl_attr(p: &Scan) -> bool {
    let mut q = Scan { s: p.s, i: p.i, depth: p.depth, nodes: p.nodes };
    if parse_ident(&mut q).is_err() {
        return false;
    }
    skip_sdl_inline(&mut q);
    q.peek() == Some('=')
}

fn parse_sdl_attr(p: &mut Scan) -> Result<(String, String), String> {
    let k = parse_ident(p)?;
    skip_sdl_inline(p);
    if !p.eat('=') {
        return Err(p.err("expected ="));
    }
    skip_sdl_inline(p);
    let v = parse_sdl_value(p)?;
    Ok((k, v))
}

fn sdl_value_starts(p: &Scan) -> bool {
    match p.peek() {
        Some('"' | '\'' | '`' | '+' | '-' | '.' | '0'..='9') => true,
        Some(c) if is_ident_start(c) => true,
        _ => false,
    }
}

fn parse_sdl_value(p: &mut Scan) -> Result<String, String> {
    if p.peek() == Some('"') {
        return parse_sdl_string(p);
    }
    if p.peek() == Some('\'') {
        p.bump();
        let mut out = String::new();
        loop {
            match p.bump() {
                Some('\'') => return Ok(out),
                Some('\\') => out.push(sdl_escape(p)?),
                Some(c) => out.push(c),
                None => return Err(p.err("unclosed string")),
            }
        }
    }
    if p.peek() == Some('`') {
        p.bump();
        let start = p.i;
        while p.peek().is_some() && p.peek() != Some('`') {
            p.bump();
        }
        let s = p.s[start..p.i].to_string();
        if !p.eat('`') {
            return Err(p.err("unclosed string"));
        }
        return Ok(s);
    }
    let start = p.i;
    if matches!(p.peek(), Some('+' | '-')) {
        p.bump();
    }
    if p.peek().is_some_and(|c| c.is_ascii_digit()) {
        while let Some(c) = p.peek() {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-' | '/' | ':') {
                p.bump();
            } else {
                break;
            }
        }
        // optional SDL number suffix such as `12f` or `3d`
        return Ok(p.s[start..p.i].to_string());
    }
    p.i = start;
    parse_ident(p)
}

fn parse_sdl_string(p: &mut Scan) -> Result<String, String> {
    if !p.eat('"') {
        return Err(p.err("expected a string"));
    }
    let mut out = String::new();
    loop {
        match p.bump() {
            Some('"') => return Ok(out),
            Some('\\') => out.push(sdl_escape(p)?),
            Some(c) => out.push(c),
            None => return Err(p.err("unclosed string")),
        }
    }
}

fn sdl_escape(p: &mut Scan) -> Result<char, String> {
    match p.bump() {
        Some('n') => Ok('\n'),
        Some('r') => Ok('\r'),
        Some('t') => Ok('\t'),
        Some('\\') => Ok('\\'),
        Some('"') => Ok('"'),
        Some('\'') => Ok('\''),
        Some(c) => Ok(c),
        None => Err(p.err("unclosed escape")),
    }
}

// ---------------------------------------------------------------- CentrMark

fn centrmark_to_markdown(source: &str) -> String {
    let (front, body) = split_frontmatter(source);
    let mut out = String::new();
    if let Some(fm) = front {
        match parse_sdl(fm) {
            Ok(nodes) if !nodes.is_empty() => {
                out.push_str("## Properties\n\n");
                out.push_str(&render_nodes(&nodes, "sdl"));
                out.push('\n');
            }
            _ if !fm.trim().is_empty() => {
                out.push_str("```sdl\n");
                out.push_str(fm.trim());
                out.push_str("\n```\n\n");
            }
            _ => {}
        }
    }
    out.push_str(&convert_centrmark_body(body));
    out
}

fn split_frontmatter(source: &str) -> (Option<&str>, &str) {
    let s = source.trim_start_matches('\u{feff}');
    let Some(rest) = s.strip_prefix("---") else { return (None, source) };
    let rest = rest.strip_prefix('\r').unwrap_or(rest);
    let Some(rest) = rest.strip_prefix('\n') else { return (None, source) };
    let mut offset = s.len() - rest.len();
    for line in rest.split_inclusive('\n') {
        let t = line.trim_end_matches(['\r', '\n']);
        if t == "---" {
            let fm = &s[s.len() - rest.len()..offset];
            let body = &s[offset + line.len()..];
            return (Some(fm), body);
        }
        offset += line.len();
    }
    (None, source)
}

fn convert_centrmark_body(body: &str) -> String {
    let mut out = String::new();
    let mut fence: Option<(char, usize)> = None;
    let mut quote = 0usize;
    let mut dirs: Vec<Dir> = Vec::new();
    for raw in body.lines() {
        let line = raw.trim_end_matches('\r');
        let t = line.trim_start();
        if let Some((sign, n)) = fence {
            emit_prefixed(&mut out, quote, line);
            let rest = t.trim_start_matches(sign);
            if t.len() - rest.len() >= n && rest.trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if let Some(lang_body) = dirs.last().filter(|d| d.raw) {
            if close_fence(t, lang_body.fence) {
                if let Some(d) = dirs.pop() {
                    close_dir(&mut out, quote, &d);
                }
            } else {
                emit_prefixed(&mut out, quote, line);
            }
            continue;
        }
        if let Some(f) = md_fence(t) {
            fence = Some(f);
            emit_prefixed(&mut out, quote, &inline_centrmark(line));
            continue;
        }
        if t == "((" {
            quote += 1;
            continue;
        }
        if t == "))" {
            quote = quote.saturating_sub(1);
            continue;
        }
        if let Some((n, name, props, void)) = open_directive(t) {
            if void {
                emit_void(&mut out, quote, name, props);
                continue;
            }
            if close_fence(t, n) && name.is_empty() {
                if let Some(d) = dirs.pop() {
                    close_dir(&mut out, quote, &d);
                }
                continue;
            }
            open_dir(&mut out, quote, name, props, n, &mut dirs);
            continue;
        }
        if t.chars().all(|c| c == ':') && t.len() >= 3 {
            if let Some(d) = dirs.pop() {
                close_dir(&mut out, quote, &d);
            }
            continue;
        }
        let converted = inline_centrmark(line);
        if dirs.last().is_some_and(|d| d.checklist) {
            emit_prefixed(&mut out, quote, &checklist_line(&converted));
        } else {
            emit_prefixed(&mut out, quote, &converted);
        }
    }
    while let Some(d) = dirs.pop() {
        close_dir(&mut out, quote, &d);
    }
    out
}

struct Dir {
    fence: usize,
    raw: bool,
    checklist: bool,
    alert: bool,
}

fn md_fence(t: &str) -> Option<(char, usize)> {
    let sign = t.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = t.chars().take_while(|c| *c == sign).count();
    (n >= 3).then_some((sign, n))
}

fn close_fence(t: &str, n: usize) -> bool {
    t.chars().all(|c| c == ':') && t.len() >= n
}

fn open_directive(t: &str) -> Option<(usize, &str, &str, bool)> {
    if t.starts_with(":::") {
        let n = t.chars().take_while(|c| *c == ':').count();
        let rest = t[n..].trim();
        if rest.is_empty() {
            return Some((n, "", "", false));
        }
        let (name, props) = split_name_props(rest);
        let void = matches!(name, "include" | "set" | "bibliography");
        Some((n, name, props, void))
    } else if let Some(rest) = t.strip_prefix(":: ") {
        let (name, props) = split_name_props(rest.trim());
        Some((2, name, props, true))
    } else {
        None
    }
}

fn split_name_props(rest: &str) -> (&str, &str) {
    let rest = rest.trim();
    if let Some(i) = rest.find('[') {
        (rest[..i].trim(), rest[i..].trim())
    } else {
        let mut parts = rest.splitn(2, char::is_whitespace);
        (parts.next().unwrap_or(""), parts.next().unwrap_or("").trim())
    }
}

fn open_dir(out: &mut String, quote: usize, name: &str, props: &str, fence: usize, dirs: &mut Vec<Dir>) {
    let lower = name.to_ascii_lowercase();
    let raw = lower == "lang" || lower == "diagram" || lower == "animation";
    let checklist = lower == "checklist";
    let alert = matches!(lower.as_str(), "note" | "tip" | "important" | "warning" | "caution" | "danger");
    if raw {
        let lang = if lower == "lang" {
            props.split_whitespace().next().unwrap_or("")
        } else if lower == "diagram" {
            prop_value(props, "format").unwrap_or("diagram")
        } else {
            ""
        };
        emit_prefixed(out, quote, &format!("```{lang}"));
    } else if alert {
        let kind = match lower.as_str() {
            "danger" | "caution" => "CAUTION",
            "warning" => "WARNING",
            "tip" => "TIP",
            "important" => "IMPORTANT",
            _ => "NOTE",
        };
        emit_prefixed(out, quote, &format!("> [!{kind}]"));
        if let Some(title) = prop_value(props, "title") {
            emit_prefixed(out, quote, &format!("> **{}**", esc(title)));
        }
    } else if lower == "tab" {
        let label = prop_value(props, "label").or_else(|| prop_value(props, "title")).unwrap_or(name);
        emit_prefixed(out, quote, &format!("### {}", esc(label)));
    } else if !name.is_empty() {
        let title = prop_value(props, "title").unwrap_or(name);
        emit_prefixed(out, quote, &format!("### {}", esc(title)));
    }
    dirs.push(Dir { fence, raw, checklist, alert });
}

fn close_dir(out: &mut String, quote: usize, d: &Dir) {
    if d.raw {
        emit_prefixed(out, quote, "```");
    } else if d.alert {
        emit_prefixed(out, quote, "");
    }
}

fn emit_void(out: &mut String, quote: usize, name: &str, props: &str) {
    let line = match name {
        "toc" => "_Contents_".to_string(),
        "include" => format!("_Includes {}_", code(prop_value(props, "file").unwrap_or(props))),
        _ => format!("_{}_ {}", esc(name), props),
    };
    emit_prefixed(out, quote, &line);
}

fn emit_prefixed(out: &mut String, quote: usize, line: &str) {
    for _ in 0..quote {
        out.push_str("> ");
    }
    if quote > 0 && line.starts_with("> ") {
        out.push_str(line.trim_start_matches("> ").trim_start_matches('>'));
    } else {
        out.push_str(line);
    }
    out.push('\n');
}

fn checklist_line(line: &str) -> String {
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix("[ ]") {
        format!("- [ ]{}", rest)
    } else if let Some(rest) = t.strip_prefix("[x]").or_else(|| t.strip_prefix("[X]") ) {
        format!("- [x]{}", rest)
    } else if let Some(rest) = t.strip_prefix("[-]") {
        format!("- [ ]{}", rest)
    } else {
        line.to_string()
    }
}

fn prop_value<'a>(props: &'a str, key: &str) -> Option<&'a str> {
    let mut s = props.trim();
    if let Some(inner) = s.strip_prefix('[') {
        s = inner.strip_suffix(']').unwrap_or(inner);
    }
    for part in split_props(s) {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=')
            && k.trim() == key
        {
            return Some(unquote(v.trim()));
        }
        // `lang kdl` form: the language id is the leftover word
        if key == "format" || key == "title" || key == "label" || key == "file" {
            continue;
        }
    }
    if !s.contains('=') && !s.is_empty() && matches!(key, "label" | "title") {
        return Some(unquote(s));
    }
    None
}

fn split_props(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() => {
                if i > start {
                    out.push(&s[start..i]);
                }
                start = i + c.len_utf8();
            }
            None => {}
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2) || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn inline_centrmark(line: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '`' {
            out.push('`');
            i += 1;
            while i < chars.len() {
                out.push(chars[i]);
                if chars[i] == '`' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if chars[i] == '[' && i + 1 < chars.len() && chars[i + 1] == '[' {
            if let Some((text, n)) = semantic_link(&chars[i..]) {
                out.push_str(&text);
                i += n;
                continue;
            }
        }
        // An address such as me@example.com is not a directive: the @ follows a letter (a review of the format preview).
        let email = i > 0 && (chars[i - 1].is_alphanumeric() || matches!(chars[i - 1], '.' | '_' | '-' | '+'));
        if !email && chars[i] == '@' && i + 1 < chars.len() && chars[i + 1].is_alphabetic() {
            if let Some((text, n)) = inline_directive(&chars[i..]) {
                out.push_str(&text);
                i += n;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn semantic_link(chars: &[char]) -> Option<(String, usize)> {
    // [[url | text]] or [[url]]
    if chars.len() < 4 {
        return None;
    }
    let mut i = 2;
    let mut inner = String::new();
    while i < chars.len() {
        if chars[i] == ']' && i + 1 < chars.len() && chars[i + 1] == ']' {
            let inner = inner.trim();
            let (url, text) = if let Some((u, t)) = inner.split_once('|') {
                (u.trim(), t.trim())
            } else {
                (inner, inner)
            };
            return Some((format!("[{}]({})", esc(text), url), i + 2));
        }
        inner.push(chars[i]);
        i += 1;
    }
    None
}

fn inline_directive(chars: &[char]) -> Option<(String, usize)> {
    // @name, @name[props], @name(content), @name[props](content)
    let mut i = 1;
    while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '-' || chars[i] == '_') {
        i += 1;
    }
    if i == 1 {
        return None;
    }
    if i < chars.len() && chars[i] == '[' {
        i += 1;
        let mut depth = 1;
        while i < chars.len() && depth > 0 {
            if chars[i] == '[' {
                depth += 1;
            } else if chars[i] == ']' {
                depth -= 1;
            }
            i += 1;
        }
    }
    if i < chars.len() && chars[i] == '(' {
        i += 1;
        let start = i;
        let mut depth = 1;
        while i < chars.len() && depth > 0 {
            if chars[i] == '(' {
                depth += 1;
            } else if chars[i] == ')' {
                depth -= 1;
            }
            i += 1;
        }
        let content: String = chars[start..i.saturating_sub(1)].iter().collect();
        return Some((content, i));
    }
    let name: String = chars[1..i].iter().collect();
    Some((format!("_{}_", esc(&name)), i))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kdl_nodes_become_a_nested_list() {
        let md = to_markdown("kdl", "package {\n  name \"rustyfiles\"\n  version 1\n  inline #true\n}\n");
        assert!(md.contains("**package**"), "{md}");
        assert!(md.contains("**name**"), "{md}");
        assert!(md.contains("`rustyfiles`"), "{md}");
        assert!(md.contains("**version**"), "{md}");
        assert!(md.contains("`#true`"), "{md}");
    }

    #[test]
    fn a_help_kdl_file_keeps_its_nested_topics() {
        let src = "command \"storage-migrator\" {\n    title \"Storage Migrator\"\n    topic \"start\" {\n        inline #true\n        example \"Launch\" \"storage-migrator\"\n    }\n}\n";
        let md = to_markdown("kdl", src);
        assert!(md.contains("**command**"), "{md}");
        assert!(md.contains("**topic**"), "{md}");
        assert!(md.contains("`#true`"), "{md}");
        assert!(!md.starts_with("```kdl"), "the file should parse, not fall back to source: {md}");
    }

    #[test]
    fn kdl_slashdash_hides_the_next_node() {
        let md = to_markdown("kdl", "/- skipped 1\nkept 2\n");
        assert!(!md.contains("skipped"), "{md}");
        assert!(md.contains("**kept**"), "{md}");
    }

    #[test]
    fn sdl_tags_and_attributes_become_a_list() {
        let md = to_markdown("sdl", "title \"Hello\"\nauthor {\n  name \"Jane\"\n}\ntags \"a\" \"b\"\n");
        assert!(md.contains("**title**"), "{md}");
        assert!(md.contains("`Hello`"), "{md}");
        assert!(md.contains("**author**"), "{md}");
        assert!(md.contains("**name**"), "{md}");
        assert!(md.contains("`Jane`"), "{md}");
        assert!(md.contains("`a`") && md.contains("`b`"), "{md}");
    }

    #[test]
    fn a_broken_kdl_file_is_shown_as_source() {
        let md = to_markdown("kdl", "node {\n");
        assert!(md.starts_with("```kdl"), "{md}");
        assert!(md.contains("node {"), "{md}");
    }

    #[test]
    fn centrmark_frontmatter_quotes_and_warnings_become_markdown() {
        let src = "---\ntitle \"Spec\"\nauthor {\n  name \"Jane Writer\"\n}\ntags \"spec\", \"draft\"\n---\n\n# Hello\n\n((\nQuoted\n))\n\n::: warning [title=\"Careful\"]\nWatch this.\n:::\n";
        let md = to_markdown("cmk", src);
        assert!(md.contains("## Properties"), "{md}");
        assert!(md.contains("**title**"), "{md}");
        assert!(md.contains("**author**"), "{md}");
        assert!(md.contains("`Jane Writer`"), "{md}");
        assert!(md.contains("`spec`") && md.contains("`draft`"), "{md}");
        assert!(md.contains("# Hello"), "{md}");
        assert!(md.contains("> Quoted"), "{md}");
        assert!(md.contains("[!WARNING]"), "{md}");
        assert!(md.contains("Watch this."), "{md}");
    }

    #[test]
    fn centrmark_keeps_a_language_island_as_code() {
        let md = to_markdown("cmk", "::: lang kdl\nnode 1\n:::\n");
        assert!(md.contains("```kdl"), "{md}");
        assert!(md.contains("node 1"), "{md}");
        assert!(md.matches("```").count() >= 2, "the language island closes: {md}");
    }

    #[test]
    fn a_preview_cut_keeps_a_whole_letter() {
        let mut s = "a".repeat(OUT_MAX - 1);
        s.push('ğ');
        s.push_str("tail");
        let out = cap(s);
        assert!(out.is_char_boundary(out.len()), "the cut stays on a letter boundary");
        assert!(!out.contains('\u{FFFD}'));
    }

    #[test]
    fn a_kdl_multiline_string_with_a_non_ascii_letter_still_dedents() {
        let out = dedent_kdl("\n    ğ\n    son\n");
        assert_eq!(out, "ğ\nson");
    }

    #[test]
    fn nested_kdl_type_annotations_stop_instead_of_overflowing() {
        let src = format!("n {}1\n", "(t)".repeat(200));
        let md = to_markdown("kdl", &src);
        assert!(md.starts_with("```kdl"), "too deep a type is shown as source: {md}");
    }

    #[test]
    fn an_email_in_centrmark_keeps_its_at_sign() {
        let md = to_markdown("cmk", "Write to me@example.com\n");
        assert!(md.contains("me@example.com"), "{md}");
    }

    #[test]
    fn only_the_known_extensions_count() {
        assert!(is_ext("kdl") && is_ext("sdl") && is_ext("cmk"));
        assert!(!is_ext("toml") && !is_ext("md"));
    }
}
