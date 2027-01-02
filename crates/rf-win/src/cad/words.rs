//! The words in a DXF file: their encoding, and the signs and the formatting written into them.

/// The most bytes read of one text: every line break in it, two bytes in the file, becomes a line of its own.
pub const WORDS_MAX: usize = 256 << 10;

pub struct Words {
    pub encoding: &'static encoding_rs::Encoding,
}

impl Words {
    fn read(&self, bytes: &[u8]) -> String {
        self.encoding.decode_without_bom_handling(&bytes[..bytes.len().min(WORDS_MAX)]).0.into_owned()
    }

    /// A TEXT's words: `%%c` and its like, and `\U+00D8`.
    pub fn line(&self, bytes: &[u8]) -> String {
        let s = self.read(bytes);
        let mut out = String::with_capacity(s.len());
        let mut rest = s.as_str();
        while let Some(c) = rest.chars().next() {
            if let Some((c, after)) = escaped(rest) {
                out.push(c);
                rest = after;
            } else if let Some((c, after)) = sign(rest) {
                out.push(c);
                rest = after;
            } else if let Some(after) = rest.strip_prefix("%%") {
                let Some(what) = after.chars().next() else { break };
                // (the others are a line over, under or through the text, on and off)
                if what == '%' {
                    out.push('%');
                }
                rest = &after[what.len_utf8()..];
            } else {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
        out
    }

    /// An MTEXT's lines, without the formatting written into them (`{\fArial|b0;…}`, `\H2.5x;`).
    pub fn lines(&self, bytes: &[u8]) -> Vec<String> {
        let s = self.read(bytes);
        let mut lines = Vec::new();
        let mut line = String::new();
        let mut rest = s.as_str();
        while let Some(c) = rest.chars().next() {
            if let Some((c, after)) = escaped(rest).or_else(|| sign(rest)) {
                line.push(c);
                rest = after;
                continue;
            }
            rest = &rest[c.len_utf8()..];
            match c {
                '{' | '}' | '\r' | '\n' => {}
                '\t' => line.push(' '),
                // (^I, ^J and ^M: a tab and the ends of lines)
                '^' => match rest.as_bytes().first() {
                    Some(b'I') => (line, rest) = (line + " ", &rest[1..]),
                    Some(b'J') => {
                        lines.push(std::mem::take(&mut line));
                        rest = &rest[1..];
                    }
                    Some(b'M') => rest = &rest[1..],
                    _ => line.push('^'),
                },
                '\\' => {
                    let Some(what) = rest.chars().next() else { break };
                    rest = &rest[what.len_utf8()..];
                    match what {
                        'P' | 'N' | 'X' => lines.push(std::mem::take(&mut line)),
                        '~' => line.push(' '),
                        'L' | 'l' | 'O' | 'o' | 'K' | 'k' => {}
                        // font, height, width, slant, tracking, alignment, colour, paragraph: up to a semicolon
                        'f' | 'F' | 'H' | 'W' | 'Q' | 'T' | 'A' | 'C' | 'c' | 'p' => rest = rest.split_once(';').map_or("", |(_, after)| after),
                        'S' => {
                            // a fraction: "1^2", "1/2" or "1#2"
                            let (fraction, after) = rest.split_once(';').unwrap_or((rest, ""));
                            line.push_str(&fraction.replace(['^', '#'], "/"));
                            rest = after;
                        }
                        // (\\, \{ and \} are the signs themselves)
                        other => line.push(other),
                    }
                }
                c => line.push(c),
            }
        }
        lines.push(line);
        lines
    }
}

/// `\U+XXXX` at the start of `s`: the letter it stands for, and what comes after.
fn escaped(s: &str) -> Option<(char, &str)> {
    let hex = s.strip_prefix("\\U+")?;
    let c = char::from_u32(u32::from_str_radix(hex.get(..4)?, 16).ok()?)?;
    Some((c, &hex[4..]))
}

/// `%%c`, `%%d`, `%%p` or the number of a letter (`%%176`) at the start of `s`: the sign it stands for, and what comes after.
fn sign(s: &str) -> Option<(char, &str)> {
    let after = s.strip_prefix("%%")?;
    if let Some(number) = after.get(..3).filter(|n| n.bytes().all(|b| b.is_ascii_digit())) {
        let sign = match number.parse().ok()? {
            // (as old drawings use them, after an angle and before a diameter: LibreDWG's r2.6/dim.dxf)
            127 => '°',
            129 => 'Ø',
            n => char::from_u32(n)?,
        };
        return Some((sign, &after[3..]));
    }
    let sign = match after.bytes().next()?.to_ascii_lowercase() {
        b'c' => 'Ø',
        b'd' => '°',
        b'p' => '±',
        _ => return None,
    };
    Some((sign, &after[1..]))
}

/// The encoding a file from before AutoCAD 2007 names ("ANSI_1254"); later ones are UTF-8.
pub fn encoding(version: &[u8], page: &[u8]) -> &'static encoding_rs::Encoding {
    if version >= b"AC1021".as_slice() {
        return encoding_rs::UTF_8;
    }
    let page = page.to_ascii_lowercase();
    let label: &[u8] = match page.strip_prefix(b"ansi_").unwrap_or(&page) {
        b"874" => b"windows-874",
        b"932" => b"shift_jis",
        b"936" => b"gbk",
        b"949" => b"euc-kr",
        b"950" => b"big5",
        b"1250" => b"windows-1250",
        b"1251" => b"windows-1251",
        b"1253" => b"windows-1253",
        b"1254" => b"windows-1254",
        b"1255" => b"windows-1255",
        b"1256" => b"windows-1256",
        b"1257" => b"windows-1257",
        b"1258" => b"windows-1258",
        _ => b"windows-1252",
    };
    encoding_rs::Encoding::for_label(label).unwrap_or(encoding_rs::WINDOWS_1252)
}
