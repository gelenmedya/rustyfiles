//! Office 97–2003 files (doc, xls, ppt): OLE compound files read with `cfb`, their text as
//! Markdown. Ported from Flick's office.cpp.
//! shortcut: text only, no headings/bold (needs the style sheet and FKPs), xls numbers without
//! their number formats (dates show as serials, as xlsx cells do here); port Flick's
//! FormatNumber if that matters.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::{OUT_MAX, Sheet, Slide, end, esc, numfmt, push_block};

type Ole = cfb::CompoundFile<std::fs::File>;

fn open(path: &Path) -> Result<Ole> {
    cfb::CompoundFile::open(std::fs::File::open(path)?).context(crate::tr::tr("Belge açılamadı"))
}

fn stream(cf: &mut Ole, name: &str) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    cf.open_stream(name).context(crate::tr::tr("Belge okunamadı"))?.take(256 << 20).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Little-endian reads that give 0 past the end (malformed files).
fn u16at(s: &[u8], o: usize) -> usize {
    s.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as usize)
}
fn u32at(s: &[u8], o: usize) -> usize {
    s.get(o..o + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn utf16(b: &[u8]) -> String {
    char::decode_utf16(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]))).map(|c| c.unwrap_or('\u{FFFD}')).collect()
}

// ---------------------------------------------------------------- doc

/// Word 97+: the main text through the piece table, as paragraphs.
pub(super) fn doc(path: &Path) -> Result<String> {
    let mut cf = open(path)?;
    let wd = stream(&mut cf, "/WordDocument")?;
    if u16at(&wd, 0) != 0xA5EC {
        bail!(crate::tr::tr("Word belgesi değil"));
    }
    let flags = u16at(&wd, 0x0A);
    if flags & 0x0100 != 0 {
        bail!(crate::tr::tr("Bu belge parola ile korunuyor"));
    }
    let p = 32 + 2 + u16at(&wd, 32) * 2; // FibRgW97
    let lw = p + 2;
    let p = lw + u16at(&wd, p) * 4; // FibRgLw97
    let fc = p + 2;
    if u16at(&wd, p) < 34 {
        bail!(crate::tr::tr("Word belgesi okunamadı"));
    }
    let ccp_text = u32at(&wd, lw + 3 * 4);
    let (fc_clx, lcb_clx) = (u32at(&wd, fc + 33 * 8), u32at(&wd, fc + 33 * 8 + 4));
    let table_s = stream(&mut cf, if flags & 0x0200 != 0 { "/1Table" } else { "/0Table" })?;
    let end_clx = fc_clx + lcb_clx;
    if end_clx > table_s.len() {
        bail!(crate::tr::tr("Word belgesi okunamadı"));
    }
    let mut k = fc_clx;
    while k < end_clx && table_s[k] == 1 {
        k += 3 + u16at(&table_s, k + 1); // Prc
    }
    if k >= end_clx || table_s[k] != 2 {
        bail!(crate::tr::tr("Word belgesi okunamadı"));
    }
    let lcb = u32at(&table_s, k + 1).min(end_clx.saturating_sub(k + 5)); // PlcPcd, within the Clx
    k += 5;
    let pieces = if lcb >= 4 { (lcb - 4) / 12 } else { 0 };
    let mut text = String::new();
    for j in 0..pieces {
        if text.len() >= OUT_MAX {
            break;
        }
        let cp0 = u32at(&table_s, k + j * 4);
        let cp1 = u32at(&table_s, k + j * 4 + 4).min(ccp_text);
        if cp0 >= cp1 {
            continue;
        }
        let fcv = u32at(&table_s, k + (pieces + 1) * 4 + j * 8 + 2);
        let n = cp1 - cp0;
        if fcv & 0x4000_0000 != 0 {
            // 8-bit text (cp1252)
            let off = (fcv & 0x3FFF_FFFF) / 2;
            let Some(b) = wd.get(off..off + n) else { break };
            text.push_str(&encoding_rs::WINDOWS_1252.decode_without_bom_handling(b).0);
        } else {
            let off = fcv & 0x3FFF_FFFF;
            let Some(b) = wd.get(off..off + n * 2) else { break };
            text.push_str(&utf16(b));
        }
    }

    let mut out = String::new();
    let (mut para, mut run) = (String::new(), String::new());
    let mut field: Vec<bool> = Vec::new(); // per open field: still in its code (shown from the separator on)
    for c in text.chars() {
        let hide = field.last() == Some(&true);
        if c >= ' ' && !hide {
            run.push(c);
            continue;
        }
        para.push_str(&esc(&std::mem::take(&mut run)));
        match c {
            '\u{13}' => field.push(true),
            '\u{14}' => {
                if let Some(f) = field.last_mut() {
                    *f = false;
                }
            }
            '\u{15}' => {
                field.pop();
            }
            _ if hide => {}
            '\r' | '\u{07}' | '\u{0C}' => {
                if !push_block(&mut out, para.trim()) {
                    break;
                }
                para.clear();
            }
            '\u{0B}' => para.push_str("  \n"),
            '\t' => para.push(' '),
            '\u{1E}' => para.push('-'),
            _ => {}
        }
    }
    para.push_str(&esc(&run));
    push_block(&mut out, para.trim());
    if out.is_empty() {
        bail!(crate::tr::tr("Belgede metin bulunamadı"));
    }
    Ok(end(out))
}

// ---------------------------------------------------------------- ppt

/// One slide being collected; text atoms are typed by the TextHeaderAtom before them.
struct Texts {
    kind: usize,
    slide: Slide,
}

impl Texts {
    fn text(&mut self, s: &[u8], a: usize, rt: usize, len: usize) {
        let Some(b) = s.get(a + 8..a + 8 + len) else { return };
        let w: String = if rt == 0x0FA0 { utf16(b) } else { b.iter().map(|&c| c as char).collect() }; // low bytes of UTF-16
        if self.kind == 2 {
            return; // notes
        }
        let title = self.kind == 0 || self.kind == 6;
        let bullets = matches!(self.kind, 1 | 7 | 8);
        // paragraphs end with \r, lines with 0x0B
        for part in w.split('\r') {
            let part: String = part.chars().map(|c| if c == '\u{0B}' || c == '\t' { ' ' } else { c }).filter(|&c| c >= ' ').collect();
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if title {
                if !self.slide.title.is_empty() {
                    self.slide.title.push(' ');
                }
                self.slide.title.push_str(part);
            } else {
                self.slide.para(part, bullets);
            }
        }
    }

    /// Text atoms anywhere under a container (OfficeArt shapes nest).
    fn walk(&mut self, s: &[u8], from: usize, end: usize, depth: usize) {
        let mut a = from;
        while a + 8 <= end && depth < 16 {
            let (rt, len) = (u16at(s, a + 2), u32at(s, a + 4));
            if a + 8 + len > end {
                break;
            }
            if u16at(s, a) & 0xF == 0xF {
                self.walk(s, a + 8, a + 8 + len, depth + 1);
            } else if rt == 0x0F9F {
                self.kind = u32at(s, a + 8);
            } else if rt == 0x0FA0 || rt == 0x0FA8 {
                self.text(s, a, rt, len);
            }
            a += 8 + len;
        }
    }
}

/// PowerPoint 97+: slides in the order of the document's SlideListWithText; per slide its text
/// there (older files) and the text atoms in its drawing. Records are found through the persist
/// directory of the newest edit (Current User -> UserEditAtom chain).
pub(super) fn ppt(path: &Path) -> Result<Vec<Slide>> {
    let mut cf = open(path)?;
    let s = stream(&mut cf, "/PowerPoint Document")?;
    let cu = stream(&mut cf, "/Current User")?;
    let mut persist: HashMap<usize, usize> = HashMap::new(); // persist id -> offset (newest edit wins)
    let mut doc_ref = 0;
    let mut edit = u32at(&cu, 16);
    for _ in 0..1000 {
        if edit == 0 || u16at(&s, edit + 2) != 0x0FF5 {
            break;
        }
        if doc_ref == 0 {
            doc_ref = u32at(&s, edit + 24);
        }
        let dir = u32at(&s, edit + 20);
        if u16at(&s, dir + 2) == 0x1772 {
            let end = s.len().min(dir + 8 + u32at(&s, dir + 4));
            let mut q = dir + 8;
            while q + 4 <= end {
                let v = u32at(&s, q);
                let (id, n) = (v & 0xFFFFF, v >> 20);
                q += 4;
                for j in 0..n {
                    if q + 4 > end {
                        break;
                    }
                    persist.entry(id + j).or_insert(u32at(&s, q));
                    q += 4;
                }
            }
        }
        let last = u32at(&s, edit + 16);
        if last >= edit {
            break;
        }
        edit = last;
    }
    let at = |r: usize| persist.get(&r).copied().unwrap_or(s.len());
    let doc = at(doc_ref);
    if u16at(&s, doc + 2) != 0x03E8 {
        bail!(crate::tr::tr("Sunu okunamadı"));
    }

    let mut out: Vec<Slide> = Vec::new();
    let doc_end = s.len().min(doc + 8 + u32at(&s, doc + 4));
    let mut k = doc + 8;
    while k + 8 <= doc_end {
        let next = k + 8 + u32at(&s, k + 4);
        // the slides' SlideListWithText (instance 0)
        if u16at(&s, k + 2) == 0x0FF0 && u16at(&s, k) >> 4 == 0 {
            let list_end = doc_end.min(next);
            let mut cur: Option<(usize, Texts)> = None;
            let finish = |cur: Option<(usize, Texts)>, out: &mut Vec<Slide>| {
                let Some((at_slide, mut sl)) = cur else { return };
                if u16at(&s, at_slide + 2) == 0x03EE {
                    sl.walk(&s, at_slide + 8, s.len().min(at_slide + 8 + u32at(&s, at_slide + 4)), 0);
                }
                out.push(sl.slide);
            };
            let mut a = k + 8;
            while a + 8 <= list_end {
                let (rt, len) = (u16at(&s, a + 2), u32at(&s, a + 4));
                if a + 8 + len > list_end {
                    break;
                }
                if rt == 0x03F3 {
                    finish(cur.take(), &mut out);
                    if out.len() >= 2000 {
                        return Ok(out);
                    }
                    cur = Some((at(u32at(&s, a + 8)), Texts { kind: 4, slide: Slide::default() }));
                } else if let Some((_, sl)) = cur.as_mut() {
                    if rt == 0x0F9F {
                        sl.kind = u32at(&s, a + 8);
                    } else if rt == 0x0FA0 || rt == 0x0FA8 {
                        sl.text(&s, a, rt, len);
                    }
                }
                a += 8 + len;
            }
            finish(cur, &mut out);
        }
        k = next;
    }
    if out.is_empty() {
        bail!(crate::tr::tr("Sunuda slayt bulunamadı"));
    }
    Ok(out)
}

// ---------------------------------------------------------------- xls

/// Record data split over CONTINUE records.
struct Segs<'a> {
    seg: Vec<&'a [u8]>,
    s: usize,
    o: usize,
}

impl<'a> Segs<'a> {
    fn new(seg: Vec<&'a [u8]>) -> Self {
        Segs { seg, s: 0, o: 0 }
    }
    fn byte(&mut self) -> Option<u8> {
        while self.s < self.seg.len() && self.o >= self.seg[self.s].len() {
            self.s += 1;
            self.o = 0;
        }
        let b = *self.seg.get(self.s)?.get(self.o)?;
        self.o += 1;
        Some(b)
    }
    fn get(&mut self, bytes: usize) -> usize {
        (0..bytes).map_while(|k| self.byte().map(|b| (b as usize) << (8 * k))).sum()
    }
    fn done(&self) -> bool {
        self.s >= self.seg.len()
    }
    /// Characters may continue in the next record, which then starts with a new flags byte.
    fn chars(&mut self, mut cch: usize, mut high: bool) -> String {
        let mut w: Vec<u16> = Vec::new();
        while cch > 0 && self.s < self.seg.len() {
            if self.o >= self.seg[self.s].len() {
                self.s += 1;
                if self.s >= self.seg.len() {
                    break;
                }
                self.o = 1;
                high = self.seg[self.s].first().is_some_and(|b| b & 1 != 0);
                continue;
            }
            w.push(self.get(if high { 2 } else { 1 }) as u16);
            cch -= 1;
        }
        String::from_utf16_lossy(&w)
    }
    /// XLUnicodeRichExtendedString / XLUnicodeString / ShortXLUnicodeString.
    fn string(&mut self, wide_len: bool) -> String {
        let cch = self.get(if wide_len { 2 } else { 1 });
        let flags = self.get(1);
        let runs = if flags & 8 != 0 { self.get(2) } else { 0 };
        let ext = if flags & 4 != 0 { self.get(4) } else { 0 };
        let r = self.chars(cch, flags & 1 != 0);
        for _ in 0..runs * 4 + ext {
            if self.byte().is_none() {
                break;
            }
        }
        r
    }
}

fn rk(v: usize) -> f64 {
    let v = v as u32;
    let d = if v & 2 != 0 { ((v as i32) >> 2) as f64 } else { f64::from_bits(((v & !3) as u64) << 32) };
    if v & 1 != 0 { d / 100.0 } else { d }
}

fn f64at(d: &[u8], o: usize) -> Option<f64> {
    d.get(o..o + 8).map(|b| f64::from_le_bytes(b.try_into().unwrap()))
}

/// Excel 97+ (BIFF8): every worksheet's cells; strings from the SST, numbers and dates through
/// the number format of their XF.
pub(super) fn xls(path: &Path) -> Result<Vec<Sheet>> {
    let mut cf = open(path)?;
    let s = stream(&mut cf, "/Workbook")?;
    if u16at(&s, 0) != 0x0809 || u16at(&s, 4) != 0x0600 {
        bail!(crate::tr::tr("Yalnız Excel 97 ve sonrası açılır"));
    }
    let rec = |k: usize| &s[(k + 4).min(s.len())..(k + 4 + u16at(&s, k + 2)).min(s.len())];
    let mut sst: Vec<String> = Vec::new();
    let mut sheets: Vec<(usize, String)> = Vec::new();
    let mut codes: HashMap<usize, String> = HashMap::new(); // FORMAT: id -> code
    let mut xf_format: Vec<usize> = Vec::new(); // XF: its format id
    let mut d1904 = false;
    let mut k = 0;
    while k + 4 <= s.len() && u16at(&s, k) != 0x000A {
        let (ty, d) = (u16at(&s, k), rec(k));
        match ty {
            0x00FC => {
                // SST and its CONTINUE records
                let mut seg = vec![d.get(8..).unwrap_or(&[])];
                let mut c = k + 4 + d.len();
                while c + 4 <= s.len() && u16at(&s, c) == 0x003C {
                    seg.push(rec(c));
                    c += 4 + u16at(&s, c + 2);
                }
                let mut g = Segs::new(seg);
                for _ in 0..u32at(d, 4).min(1 << 20) {
                    if g.done() {
                        break;
                    }
                    sst.push(g.string(true));
                }
            }
            0x0085 if d.get(5) == Some(&0) => {
                // BOUNDSHEET of a worksheet (charts and macro sheets dropped)
                sheets.push((u32at(d, 0), Segs::new(vec![d.get(6..).unwrap_or(&[])]).string(false)));
            }
            0x041E => {
                codes.insert(u16at(d, 0), Segs::new(vec![d.get(2..).unwrap_or(&[])]).string(true));
            }
            0x00E0 => xf_format.push(u16at(d, 2)),
            0x0022 => d1904 = u16at(d, 0) == 1,
            0x002F => bail!(crate::tr::tr("Bu çalışma kitabı parola ile korunuyor")),
            _ => {}
        }
        k += 4 + u16at(&s, k + 2);
    }
    let str_of = |i: usize| sst.get(i).cloned().unwrap_or_default();

    let number = |v: f64, xf: usize| {
        let id = xf_format.get(xf).copied().unwrap_or(0);
        match codes.get(&id) {
            Some(code) => numfmt::format_number(v, code, d1904),
            None => numfmt::format_number(v, &numfmt::builtin(id), d1904),
        }
    };

    let mut out: Vec<Sheet> = Vec::new();
    for (pos, name) in sheets.into_iter().take(32) {
        let mut sheet = Sheet { name, ..Default::default() };
        let mut put = |r: usize, c: usize, v: String, num: bool| {
            sheet.put(r, c, v, num);
        };
        let (mut depth, mut pending) = (0, None);
        let mut k = pos;
        while k + 4 <= s.len() {
            let (ty, d) = (u16at(&s, k), rec(k));
            k += 4 + d.len();
            let (r, c, xf) = (u16at(d, 0), u16at(d, 2), u16at(d, 4));
            match ty {
                0x0809 => depth += 1,
                0x000A => {
                    depth -= 1;
                    if depth <= 0 {
                        break;
                    }
                }
                _ if depth != 1 => {}
                0x00FD => put(r, c, str_of(u32at(d, 6)), false),
                0x0203 => put(r, c, f64at(d, 6).map(|v| number(v, xf)).unwrap_or_default(), true),
                0x027E => put(r, c, number(rk(u32at(d, 6)), xf), true),
                0x00BD => {
                    // MULRK
                    let mut o = 4;
                    let mut c = c;
                    while o + 6 <= d.len().saturating_sub(2) {
                        put(r, c, number(rk(u32at(d, o + 2)), u16at(d, o)), true);
                        o += 6;
                        c += 1;
                    }
                }
                0x0204 => put(r, c, Segs::new(vec![d.get(6..).unwrap_or(&[])]).string(true), false), // LABEL
                0x0205 if d.len() >= 8 => put(r, c, if d[7] != 0 { "#ERROR" } else if d[6] != 0 { "TRUE" } else { "FALSE" }.into(), false),
                0x0006 if d.len() >= 14 => {
                    // FORMULA: the cached result
                    if u16at(d, 12) != 0xFFFF {
                        put(r, c, f64at(d, 6).map(|v| number(v, xf)).unwrap_or_default(), true);
                    } else if d[6] == 0 {
                        pending = Some((r, c));
                    } else if d[6] == 1 {
                        put(r, c, if d[8] != 0 { "TRUE" } else { "FALSE" }.into(), false);
                    }
                }
                0x0207 => {
                    // STRING after a string formula
                    if let Some((r, c)) = pending.take() {
                        put(r, c, Segs::new(vec![d]).string(true), false);
                    }
                }
                _ => {}
            }
        }
        out.push(sheet);
    }
    if out.is_empty() {
        bail!(crate::tr::tr("Çalışma kitabında sayfa bulunamadı"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    fn ole_file(name: &str, streams: &[(&str, &[u8])]) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rf-ole-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(name);
        let mut cf = cfb::CompoundFile::create(std::fs::File::create(&p).unwrap()).unwrap();
        for (n, b) in streams {
            cf.create_stream(n).unwrap().write_all(b).unwrap();
        }
        cf.flush().unwrap();
        p
    }

    fn put16(b: &mut [u8], o: usize, v: usize) {
        b[o..o + 2].copy_from_slice(&(v as u16).to_le_bytes());
    }
    fn put32(b: &mut [u8], o: usize, v: usize) {
        b[o..o + 4].copy_from_slice(&(v as u32).to_le_bytes());
    }

    #[test]
    fn word_97_text_through_the_piece_table() {
        // a hyperlink field (its code hidden, its result shown), a tab, a markup character
        let text: Vec<u16> = "Merhaba \u{13} HYPERLINK x \u{14}bağlantı\u{15}\tson*\rİkinci\r".encode_utf16().collect();
        let mut wd = vec![0u8; 1024 + text.len() * 2];
        put16(&mut wd, 0, 0xA5EC);
        put16(&mut wd, 0x0A, 0x0200); // the 1Table stream
        put16(&mut wd, 32, 14); // FibRgW97: 14 words
        put16(&mut wd, 62, 22); // FibRgLw97: 22 longs
        put32(&mut wd, 64 + 12, text.len()); // ccpText
        put16(&mut wd, 152, 93); // FibRgFcLcb97
        put32(&mut wd, 154 + 33 * 8, 0); // fcClx
        put32(&mut wd, 154 + 33 * 8 + 4, 21); // lcbClx
        for (i, c) in text.iter().enumerate() {
            put16(&mut wd, 1024 + i * 2, *c as usize);
        }
        // Clx: a PlcPcd of one piece, UTF-16 text at 1024
        let mut table = vec![0u8; 21];
        table[0] = 2;
        put32(&mut table, 1, 16);
        put32(&mut table, 5, 0);
        put32(&mut table, 9, text.len());
        put32(&mut table, 13 + 2, 1024);
        let p = ole_file("a.doc", &[("/WordDocument", &wd), ("/1Table", &table)]);
        assert_eq!(super::doc(&p).unwrap(), "Merhaba bağlantı son\\*\n\nİkinci\n\n");
    }

    fn rec(out: &mut Vec<u8>, ty: u16, d: &[u8]) {
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&(d.len() as u16).to_le_bytes());
        out.extend_from_slice(d);
    }

    #[test]
    fn excel_97_cells() {
        let bof = [0x00, 0x06, 0x05, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let boundsheet = |pos: u32| [&pos.to_le_bytes()[..], &[0, 0, 5, 0], b"Sat"].concat();
        let globals_len = |w: &Vec<u8>| w.len();
        let mut g = Vec::new();
        rec(&mut g, 0x0809, &bof);
        let at = g.len();
        rec(&mut g, 0x0085, &boundsheet(0));
        // SST: "Ürün" (UTF-16), "Elma" (8-bit)
        let mut sst = vec![2, 0, 0, 0, 2, 0, 0, 0];
        sst.extend_from_slice(&[4, 0, 1]);
        sst.extend("Ürün".encode_utf16().flat_map(u16::to_le_bytes));
        sst.extend_from_slice(&[4, 0, 0]);
        sst.extend_from_slice(b"Elma");
        rec(&mut g, 0x00FC, &sst);
        rec(&mut g, 0x000A, &[]);
        let pos = globals_len(&g) as u32;
        g[at + 4..at + 8].copy_from_slice(&pos.to_le_bytes());
        rec(&mut g, 0x0809, &bof);
        rec(&mut g, 0x00FD, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // A1 = sst[0]
        rec(&mut g, 0x00FD, &[1, 0, 0, 0, 0, 0, 1, 0, 0, 0]); // A2 = sst[1]
        rec(&mut g, 0x0203, &[1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x29, 0x40]); // B2 = 12.5
        rec(&mut g, 0x027E, &[1, 0, 2, 0, 0, 0, 0x0E, 0, 0, 0]); // C2 = RK 3
        rec(&mut g, 0x000A, &[]);
        let p = ole_file("a.xls", &[("/Workbook", &g)]);
        let sheets = super::xls(&p).unwrap();
        assert_eq!((sheets.len(), sheets[0].name.as_str(), sheets[0].cut), (1, "Sat", false));
        let cells = |r: usize| sheets[0].rows[r].iter().map(|c| (c.text.as_str(), c.num)).collect::<Vec<_>>();
        assert_eq!(cells(0), [("Ürün", false)]);
        assert_eq!(cells(1), [("Elma", false), ("12.5", true), ("3", true)]);
        assert_eq!(super::super::kind_of("xls", b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1"), Some(super::super::Kind::Xls));
        assert_eq!(super::super::kind_of("xls", b"<html>"), None);
    }
}
