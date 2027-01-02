//! A DXF file as its groups: a code that says what the value is, and the value. In a text file they are two lines each; in a
//! binary one the code is a number of one or two bytes and the value's type follows from it.

const BINARY: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\0";

#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    /// As written in the file: every value of a text file, the texts of a binary one.
    Text(&'a [u8]),
    Number(f64),
}

#[derive(Clone, Copy, Debug)]
pub struct Group<'a> {
    pub code: i32,
    value: Value<'a>,
}

impl<'a> Group<'a> {
    /// The number, or 0 for what is none; never infinite or "not a number".
    pub fn number(&self) -> f64 {
        let v = match self.value {
            Value::Number(v) => v,
            Value::Text(t) => std::str::from_utf8(t).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0.0),
        };
        if v.is_finite() { v } else { 0.0 }
    }

    pub fn whole(&self) -> i64 {
        self.number() as i64
    }

    pub fn text(&self) -> &'a [u8] {
        match self.value {
            Value::Text(t) => t,
            Value::Number(_) => b"",
        }
    }

    /// A name (of an entity, a layer, a block): without the spaces some programs leave around it, and no longer than a name is
    /// (it is looked up for every copy of a block).
    pub fn name(&self) -> &'a [u8] {
        let text = self.text();
        text[..text.len().min(1024)].trim_ascii()
    }
}

/// Whether a file that begins like this is a DXF: the binary kind's mark, or a first line that is a group code.
pub fn is_dxf(head: &[u8]) -> bool {
    if head.starts_with(BINARY) {
        return true;
    }
    let mut r = Reader::new(head);
    matches!(r.next(), Some(g) if g.code == 999 || (g.code == 0 && g.name() == b"SECTION"))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    /// Codes of one byte (up to R12), or of two.
    Binary { wide: bool },
}

pub struct Reader<'a> {
    rest: &'a [u8],
    kind: Kind,
    /// The name in the 0 group that ended the record before.
    next_name: Option<&'a [u8]>,
}

/// The most groups kept of one record (an outline of two million points). A group takes 32 bytes here and can be 4 in the file.
const GROUPS_MAX: usize = 4 << 20;

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Reader<'a> {
        if let Some(rest) = bytes.strip_prefix(BINARY) {
            // the first group is (0, SECTION): a second zero byte belongs to a code of two bytes
            return Reader { rest, kind: Kind::Binary { wide: rest.get(1) == Some(&0) }, next_name: None };
        }
        Reader { rest: bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes), kind: Kind::Text, next_name: None }
    }

    fn line(&mut self) -> Option<&'a [u8]> {
        if self.rest.is_empty() {
            return None;
        }
        let end = self.rest.iter().position(|&b| b == b'\n').unwrap_or(self.rest.len());
        let line = &self.rest[..end];
        self.rest = self.rest.get(end + 1..).unwrap_or(&[]);
        Some(line.strip_suffix(b"\r").unwrap_or(line))
    }

    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.rest.split_first_chunk::<N>()?;
        self.rest = rest;
        Some(*head)
    }

    /// The next group; `None` at the end of the file and at what is no group.
    pub fn next(&mut self) -> Option<Group<'a>> {
        let Kind::Binary { wide } = self.kind else {
            let code = std::str::from_utf8(self.line()?).ok()?.trim().parse().ok()?;
            return Some(Group { code, value: Value::Text(self.line()?) });
        };
        let code = if wide {
            i16::from_le_bytes(self.take()?) as i32
        } else {
            match self.take::<1>()?[0] {
                255 => i16::from_le_bytes(self.take()?) as i32,
                b => b as i32,
            }
        };
        let value = match code {
            // bytes with their number in front
            310..=319 | 1004 => {
                let n = self.take::<1>()?[0] as usize;
                self.rest = self.rest.get(n..)?;
                Value::Text(b"")
            }
            10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => Value::Number(f64::from_le_bytes(self.take()?)),
            60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => Value::Number(i16::from_le_bytes(self.take()?) as f64),
            90..=99 | 420..=429 | 440..=459 | 1071 => Value::Number(i32::from_le_bytes(self.take()?) as f64),
            160..=169 => Value::Number(i64::from_le_bytes(self.take()?) as f64),
            290..=299 => Value::Number(self.take::<1>()?[0] as f64),
            0..=9 | 100..=109 | 300..=309 | 320..=369 | 390..=399 | 410..=419 | 430..=439 | 470..=481 | 999..=1009 => {
                let end = self.rest.iter().position(|&b| b == 0)?;
                let text = &self.rest[..end];
                self.rest = &self.rest[end + 1..];
                Value::Text(text)
            }
            _ => return None,
        };
        Some(Group { code, value })
    }

    /// The next record: its name (the value of its 0 group), and into `groups` everything up to the next 0 group.
    pub fn record(&mut self, groups: &mut Vec<Group<'a>>) -> Option<&'a [u8]> {
        groups.clear();
        let name = loop {
            match self.next_name.take() {
                Some(name) => break name,
                None => {
                    let g = self.next()?;
                    if g.code == 0 {
                        break g.name();
                    }
                }
            }
        };
        while let Some(g) = self.next() {
            if g.code == 0 {
                self.next_name = Some(g.name());
                break;
            }
            if groups.len() < GROUPS_MAX {
                groups.push(g);
            }
        }
        Some(name)
    }
}
