//! The compositions of an After Effects project (`aep`, and its template `aet`).
//!
//! A project is one RIFX container: RIFF with big-endian lengths. `RIFX Egg!` holds a `LIST Fold`, that a `LIST Item` for
//! everything in the Project panel. An item starts with `idta` (its kind), then its name (`Utf8`); a folder has its items in a
//! `LIST Sfdr`, a composition its size, frame rate and length in `cdta`. After that comes everything else in the composition,
//! nearly all of the file: it is stepped over by its length, so a project of any size is read in a few hundred bytes for each item.
//!
//! The places of the numbers were found by comparing projects made for this with After Effects 27, and hold in the older test projects
//! of <https://github.com/boltframe/aftereffects-aep-parser> (MIT) too.

use std::io::{Read, Seek, SeekFrom};

use anyhow::{Result, bail};

use super::{Tr, push_block, table};

/// As many as a sheet of a workbook has rows; the rest are only counted.
const SHOWN: usize = 500;
/// Folders in folders; a real project has a few.
const DEPTH: usize = 64;
/// The most of a name that is read, in bytes.
const NAME: u32 = 1024;
/// What one step reads: the start of an item, up to the last number that is wanted.
const WINDOW: usize = 1024;
/// The most that is read of a file, whatever its lengths say.
const BUDGET: usize = 32 << 20;

pub(super) fn has_signature(head: &[u8]) -> bool {
    head.starts_with(b"RIFX") && head.get(8..12) == Some(b"Egg!")
}

#[derive(Debug, PartialEq)]
struct Composition {
    name: String,
    folder: String,
    width: u16,
    height: u16,
    /// Frames in a second, in 1/65536.
    rate: u32,
    /// The length in seconds, as a fraction.
    length: (u32, u32),
}

/// The file, read a window at a time.
struct Source<R> {
    file: R,
    len: u64,
    window: Vec<u8>,
    start: u64,
    budget: usize,
}

impl<R: Read + Seek> Source<R> {
    fn new(mut file: R) -> Result<Self> {
        let len = file.seek(SeekFrom::End(0))?;
        Ok(Self { file, len, window: Vec::new(), start: 0, budget: BUDGET })
    }

    /// `n` bytes at `at` (never more than a window); None past the end of the file, or when enough has been read.
    fn bytes(&mut self, at: u64, n: usize) -> Option<&[u8]> {
        if at < self.start || at + n as u64 > self.start + self.window.len() as u64 {
            let take = self.len.checked_sub(at)?.min(WINDOW as u64) as usize;
            if take < n || take > self.budget {
                return None;
            }
            self.budget -= take;
            // (nothing is kept of a read that fails half way)
            self.window.clear();
            self.file.seek(SeekFrom::Start(at)).ok()?;
            let mut window = vec![0; take];
            self.file.read_exact(&mut window).ok()?;
            (self.window, self.start) = (window, at);
        }
        let from = (at - self.start) as usize;
        self.window.get(from..from + n)
    }

    fn u16(&mut self, at: u64) -> Option<u16> {
        Some(u16::from_be_bytes(self.bytes(at, 2)?.try_into().ok()?))
    }

    fn u32(&mut self, at: u64) -> Option<u32> {
        Some(u32::from_be_bytes(self.bytes(at, 4)?.try_into().ok()?))
    }

    fn id(&mut self, at: u64) -> Option<[u8; 4]> {
        self.bytes(at, 4)?.try_into().ok()
    }
}

/// A list being gone through: where its next chunk is, where it ends.
struct List {
    at: u64,
    end: u64,
    /// The folder its items are in, with the folders around it.
    folder: String,
}

#[derive(Debug, Default, PartialEq)]
struct Project {
    /// The first [`SHOWN`].
    compositions: Vec<Composition>,
    count: usize,
    /// The file ends too early, or its lengths make no sense: there may have been more.
    damaged: bool,
}

fn read<R: Read + Seek>(file: R) -> Result<Project> {
    let mut file = Source::new(file)?;
    let mut project = Project::default();
    if !file.bytes(0, 12).is_some_and(has_signature) {
        bail!(crate::tr::tr("After Effects projesi okunamadı"));
    }
    let end = 8 + u64::from(file.u32(4).unwrap_or(0));
    project.damaged = end > file.len;
    let mut open = vec![List { at: 12, end: end.min(file.len), folder: String::new() }];
    while let Some(list) = open.last_mut() {
        if list.at + 8 > list.end {
            open.pop();
            continue;
        }
        let at = list.at;
        let (Some(id), Some(len)) = (file.id(at), file.u32(at + 4)) else {
            project.damaged = true;
            break;
        };
        // (an odd length is filled up to an even one)
        list.at = at + 8 + u64::from(len) + u64::from(len % 2);
        let mut end = at + 8 + u64::from(len);
        if end > list.end {
            project.damaged = true;
            end = list.end;
        }
        if &id != b"LIST" || len < 4 {
            continue;
        }
        let inside = match file.id(at + 8) {
            Some(kind) if &kind == b"Fold" => Some(List { at: at + 12, end, folder: list.folder.clone() }),
            Some(kind) if &kind == b"Item" => item(&mut file, at + 12, end, &list.folder, &mut project),
            _ => None,
        };
        if let Some(inside) = inside {
            if open.len() < DEPTH {
                open.push(inside);
            } else {
                project.damaged = true;
            }
        }
    }
    if project.damaged && project.count == 0 {
        bail!(crate::tr::tr("After Effects projesi okunamadı"));
    }
    Ok(project)
}

/// Reads the start of an item: a composition goes to the project, of a folder the list of its items is given back.
fn item<R: Read + Seek>(file: &mut Source<R>, mut at: u64, end: u64, folder: &str, project: &mut Project) -> Option<List> {
    const FOLDER: u16 = 1;
    const COMPOSITION: u16 = 4;
    let (mut kind, mut name) = (None, None::<String>);
    while at + 8 <= end {
        let (Some(id), Some(len)) = (file.id(at), file.u32(at + 4)) else { break };
        let (body, next) = (at + 8, at + 8 + u64::from(len) + u64::from(len % 2));
        if body + u64::from(len) > end {
            break;
        }
        match &id {
            b"idta" if kind.is_none() && len >= 2 => {
                kind = file.u16(body);
                // (footage and solids: nothing to read)
                if !matches!(kind, Some(FOLDER | COMPOSITION)) {
                    return None;
                }
            }
            // the first text after `idta` is the name
            b"Utf8" if kind.is_some() && name.is_none() => {
                name = Some(String::from_utf8_lossy(file.bytes(body, len.min(NAME) as usize)?).trim().to_string());
            }
            b"LIST" if kind == Some(FOLDER) && len >= 4 && file.id(body).is_some_and(|k| &k == b"Sfdr") => {
                let name = name.unwrap_or_default();
                let folder = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                // (a path of long names stays short enough for a list)
                let folder = if folder.len() > NAME as usize { "…".to_string() } else { folder };
                return Some(List { at: body + 4, end: body + u64::from(len), folder });
            }
            b"cdta" if kind == Some(COMPOSITION) && len >= 160 => {
                let composition = Composition {
                    name: name.unwrap_or_default(),
                    folder: folder.to_string(),
                    width: file.u16(body + 140)?,
                    height: file.u16(body + 142)?,
                    rate: file.u32(body + 156)?,
                    length: (file.u32(body + 44)?, file.u32(body + 48)?),
                };
                project.count += 1;
                if project.compositions.len() < SHOWN {
                    project.compositions.push(composition);
                }
                return None;
            }
            _ => {}
        }
        at = next;
    }
    project.damaged = true;
    None
}

/// 25, 23.976, 0.04: at most `places` decimals, without zeros at the end, in the user's decimal mark.
fn decimal(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    text.replace('.', &rf_core::format::decimal_mark().to_string())
}

/// 1:00, 0:03.5, 0:00.04: a composition is often shorter than a second.
fn length((length, scale): (u32, u32)) -> String {
    if scale == 0 {
        return String::new();
    }
    let hundredths = (u64::from(length) * 100 + u64::from(scale) / 2) / u64::from(scale);
    let part = decimal((hundredths % 100) as f64 / 100.0, 2);
    format!("{}{}", rf_core::format::duration(hundredths / 100), &part[1..])
}

pub(super) fn compositions<R: Read + Seek>(file: R, tr: Tr) -> Result<String> {
    let project = read(file)?;
    if project.count == 0 {
        return Ok(table(&[vec![tr("Bu projede kompozisyon yok")]]));
    }
    let mut rows = vec![vec![tr("Ad"), tr("Boyutlar"), tr("Kare hızı"), tr("Süre")]];
    for c in &project.compositions {
        let rate = format!("{} fps", decimal(f64::from(c.rate) / 65536.0, 3));
        rows.push(vec![c.name.clone(), format!("{} × {}", c.width, c.height), rate, length(c.length)]);
    }
    // (no empty column for a project without folders)
    if project.compositions.iter().any(|c| !c.folder.is_empty()) {
        rows[0].push(tr("Klasör"));
        rows.iter_mut().skip(1).zip(&project.compositions).for_each(|(row, c)| row.push(c.folder.clone()));
    }
    let mut out = String::new();
    let more = if project.damaged { "+" } else { "" };
    push_block(&mut out, &format!("## {}: {}{more}", tr("Kompozisyonlar"), project.count));
    push_block(&mut out, &table(&rows));
    if project.damaged || project.count > SHOWN {
        push_block(&mut out, "*…*");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = [id.as_slice(), &(body.len() as u32).to_be_bytes(), body].concat();
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    fn list(kind: &[u8; 4], parts: &[Vec<u8>]) -> Vec<u8> {
        chunk(b"LIST", &[kind.as_slice(), &parts.concat()].concat())
    }

    fn item_of(kind: u16, name: &str, rest: &[Vec<u8>]) -> Vec<u8> {
        let mut idta = vec![0; 84];
        idta[..2].copy_from_slice(&kind.to_be_bytes());
        list(b"Item", &[chunk(b"iide", &[0; 4]), chunk(b"idta", &idta), chunk(b"Utf8", name.as_bytes()), rest.concat()])
    }

    fn comp(name: &str, size: (u16, u16), rate: u32, length: (u32, u32)) -> Vec<u8> {
        comp_with(name, size, rate, length, 40)
    }

    /// A composition with a layer of `layer` bytes.
    fn comp_with(name: &str, (w, h): (u16, u16), rate: u32, (length, scale): (u32, u32), layer: usize) -> Vec<u8> {
        let mut cdta = vec![0; 204];
        cdta[44..48].copy_from_slice(&length.to_be_bytes());
        cdta[48..52].copy_from_slice(&scale.to_be_bytes());
        cdta[140..142].copy_from_slice(&w.to_be_bytes());
        cdta[142..144].copy_from_slice(&h.to_be_bytes());
        cdta[156..160].copy_from_slice(&rate.to_be_bytes());
        // (a layer with a text and an item's mark in it: neither may be taken for the composition's own)
        let layer = list(b"Layr", &[chunk(b"Utf8", b"Layer"), list(b"Item", &[vec![7; layer]])]);
        item_of(4, name, &[list(b"dats", &[vec![0; 12]]), chunk(b"cdta", &cdta), layer])
    }

    fn folder(name: &str, items: &[Vec<u8>]) -> Vec<u8> {
        item_of(1, name, &[list(b"Sfdr", items)])
    }

    fn project(items: &[Vec<u8>]) -> Vec<u8> {
        let parts = [chunk(b"head", &[0; 20]), chunk(b"acer", &[0]), list(b"Fold", &[chunk(b"fdta", &[0; 14]), items.concat()])];
        let mut file = chunk(b"RIFX", &[b"Egg!".as_slice(), &parts.concat()].concat());
        // the metadata after the container is no part of it
        file.extend_from_slice(b"<?xpacket begin?>");
        file
    }

    fn sample() -> Vec<u8> {
        project(&[
            comp("Empty", (100, 100), 25 << 16, (1024, 25600)),
            folder("Precomps", &[
                folder("Titles", &[comp("Lower third", (1920, 1080), 0x17_F9DB, (84000, 23976))]),
                comp("Zażółć | 日本", (640, 360), 0x3B_F0A4, (24000, 23976)),
            ]),
            item_of(7, "", &[chunk(b"cdta", &[1; 204])]),
            comp("Film 4K", (3840, 2160), 24 << 16, (3_661 * 24576, 24576)),
        ])
    }

    fn text(file: Vec<u8>) -> Result<String> {
        compositions(Cursor::new(file), &|s| s.to_string())
    }

    #[test]
    fn the_compositions_of_a_project_with_their_folders() {
        assert!(has_signature(&sample()));
        let mark = rf_core::format::decimal_mark();
        let want = "## Kompozisyonlar: 4\n\n\
            | Ad | Boyutlar | Kare hızı | Süre | Klasör |\n| --- | --- | --- | --- | --- |\n\
            | Empty | 100 × 100 | 25 fps | 0:00.04 |  |\n\
            | Lower third | 1920 × 1080 | 23.976 fps | 0:03.5 | Precomps/Titles |\n\
            | Zażółć \\| 日本 | 640 × 360 | 59.94 fps | 0:01 | Precomps |\n\
            | Film 4K | 3840 × 2160 | 24 fps | 1:01:01 |  |\n\n";
        assert_eq!(text(sample()).unwrap(), want.replace('.', &mark.to_string()));
        assert_eq!(text(project(&[folder("Main", &[])])).unwrap(), "| Bu projede kompozisyon yok |\n| --- |\n");
    }

    #[test]
    fn a_long_project_is_counted_to_its_end_and_little_of_it_is_read() {
        struct Counting(Cursor<Vec<u8>>, usize);
        impl Read for Counting {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(out)?;
                self.1 += n;
                Ok(n)
            }
        }
        impl Seek for Counting {
            fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
                self.0.seek(to)
            }
        }
        let many: Vec<_> = (0..700).map(|i| comp_with(&format!("Shot {i}"), (1920, 1080), 25 << 16, (0, 25), 20_000)).collect();
        let mut file = Counting(Cursor::new(project(&many)), 0);
        let read = read(&mut file).unwrap();
        assert_eq!((read.count, read.compositions.len(), read.damaged), (700, SHOWN, false));
        assert!(file.1 <= 702 * WINDOW, "{} bytes read", file.1);
    }

    #[test]
    fn a_file_cut_short_keeps_what_is_there_and_never_panics() {
        let file = sample();
        for end in 0..file.len() {
            if let Ok(md) = text(file[..end].to_vec()) {
                assert!(md.contains("| Empty |"), "{end}: {md}");
            }
        }
        // cut inside the second composition: the first is shown, and that there was more
        let second = file.windows(11).position(|w| w == b"Lower third").unwrap();
        let md = text(file[..second].to_vec()).unwrap();
        assert_eq!(
            md.replace(rf_core::format::decimal_mark(), "."),
            "## Kompozisyonlar: 1+\n\n| Ad | Boyutlar | Kare hızı | Süre |\n| --- | --- | --- | --- |\n| Empty | 100 × 100 | 25 fps | 0:00.04 |\n\n*…*\n\n"
        );
        assert!(text(b"RIFX\0\0\0\x04Egg".to_vec()).is_err());
        assert!(text(b"RIFF\0\0\0\x04Egg!".to_vec()).is_err());
    }

    #[test]
    fn lengths_that_lie_do_not_lead_out_of_their_list() {
        let good = sample();
        // every length and kind in the file, made huge, zero and odd in turn
        for at in 0..good.len() - 4 {
            for lie in [u32::MAX, 0, 1, 0x7FFF_FFFF] {
                let mut bad = good.clone();
                bad[at..at + 4].copy_from_slice(&lie.to_be_bytes());
                let _ = text(bad);
            }
        }
        // folders in folders without an end
        let mut deep = comp("Deep", (1, 1), 1 << 16, (1, 1));
        for _ in 0..DEPTH + 10 {
            deep = folder("F", &[deep]);
        }
        let read = read(Cursor::new(project(&[comp("Top", (1, 1), 1 << 16, (1, 0)), deep]))).unwrap();
        assert_eq!((read.count, read.damaged), (1, true));
        assert_eq!(length((1, 0)), "");
    }
}
