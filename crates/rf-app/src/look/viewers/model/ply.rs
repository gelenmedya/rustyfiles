//! PLY files: a list of points with whatever their writer added, and faces if it is a mesh. As text or in bytes of either order.
use super::mesh::{Corner, MAX, Mesh, TooLarge};
use anyhow::{Context, Result, bail, ensure};
use std::sync::atomic::Ordering::Relaxed;

/// How a number is written.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind { I8, U8, I16, U16, I32, U32, F32, F64 }

impl Kind {
    fn of(name: &str) -> Result<Self> {
        Ok(match name {
            "char" | "int8" => Self::I8, "uchar" | "uint8" => Self::U8, "short" | "int16" => Self::I16, "ushort" | "uint16" => Self::U16,
            "int" | "int32" => Self::I32, "uint" | "uint32" => Self::U32, "float" | "float32" => Self::F32, "double" | "float64" => Self::F64,
            _ => bail!("type"),
        })
    }
    pub fn size(self) -> usize {
        match self { Self::I8 | Self::U8 => 1, Self::I16 | Self::U16 => 2, Self::I32 | Self::U32 | Self::F32 => 4, Self::F64 => 8 }
    }
}

/// Where a number stands in a record: counted in bytes, or in words if the file is text.
#[derive(Clone, Copy)]
pub struct Column { pub at: usize, pub kind: Kind, pub big: bool }

impl Column {
    /// (the caller has checked that the record is long enough)
    #[inline(always)]
    pub fn get(self, record: &[u8]) -> f64 {
        macro_rules! read { ($t:ty) => {{
            let bytes = record[self.at..self.at+size_of::<$t>()].try_into().unwrap();
            (if self.big { <$t>::from_be_bytes(bytes) } else { <$t>::from_le_bytes(bytes) }) as f64
        }}; }
        match self.kind {
            Kind::I8 => read!(i8), Kind::U8 => read!(u8), Kind::I16 => read!(i16), Kind::U16 => read!(u16),
            Kind::I32 => read!(i32), Kind::U32 => read!(u32), Kind::F32 => read!(f32), Kind::F64 => read!(f64),
        }
    }
}

struct Property { name: String, column: Column, /// How its length is written, if it is a list.
    list: Option<Kind> }

pub struct Element { pub name: String, pub count: u64, properties: Vec<Property>, /// Of one record; 0 if it has a list and so no fixed size.
    pub size: usize }

impl Element {
    pub fn column(&self, names: &[&str]) -> Option<Column> {
        self.properties.iter().find(|p| p.list.is_none() && names.contains(&p.name.as_str())).map(|p| p.column)
    }
    pub fn three(&self, names: [&[&str]; 3]) -> Option<[Column; 3]> {
        let [a,b,c] = names.map(|n| self.column(n));
        Some([a?,b?,c?])
    }
    pub fn place(&self) -> Option<[Column; 3]> { self.three([&["x"],&["y"],&["z"]]) }
}

pub struct Header { pub text: bool, big: bool, pub elements: Vec<Element>, /// Where the first record stands.
    pub end: usize }

/// The most a header may take. (A splat has 62 properties, in about 2 KB.)
pub const HEAD: usize = 64 << 10;

impl Header {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.starts_with(b"ply"));
        let bytes = &bytes[..bytes.len().min(HEAD)];
        let mut header = Self { text: false, big: false, elements: Vec::new(), end: 0 };
        for line in bytes.split_inclusive(|&b| b == b'\n') {
            header.end += line.len();
            let line = String::from_utf8_lossy(line);
            let words: Vec<_> = line.split_whitespace().collect();
            match words[..] {
                ["format",form,..] => match form {
                    "ascii" => header.text = true, "binary_little_endian" => {}, "binary_big_endian" => header.big = true, _ => bail!("format"),
                },
                ["element",name,count] => header.elements.push(Element { name: name.into(), count: count.parse()?, properties: Vec::new(), size: 0 }),
                ["property","list",count,kind,name] => {
                    let (big, last) = (header.big, header.elements.last_mut().context("element")?);
                    last.properties.push(Property { name: name.into(), column: Column { at: 0, kind: Kind::of(kind)?, big }, list: Some(Kind::of(count)?) });
                }
                ["property",kind,name] => {
                    let (big, text, last) = (header.big, header.text, header.elements.last_mut().context("element")?);
                    let kind = Kind::of(kind)?;
                    last.properties.push(Property { name: name.into(), column: Column { at: last.size, kind, big }, list: None });
                    last.size += if text { 1 } else { kind.size() };
                }
                ["end_header"] => {
                    for e in &mut header.elements { if e.properties.iter().any(|p| p.list.is_some()) { e.size = 0; } }
                    return Ok(header);
                }
                _ => {}
            }
        }
        bail!("header")
    }

    /// The points of a file that has nothing but points, and where the first one stands.
    pub fn points(&self) -> Option<(&Element, usize)> {
        if self.elements.iter().any(|e| matches!(e.name.as_str(),"face" | "tristrips") && e.count > 0) { return None; }
        let first = self.elements.first()?;
        (first.name == "vertex" && first.size > 0 && first.place().is_some()).then_some((first, self.end))
    }
}

/// The numbers of one element after the other, whichever way they are written.
struct Numbers<'a> { rest: &'a [u8], text: bool, big: bool }

impl Numbers<'_> {
    fn next(&mut self, kind: Kind) -> Result<f64> {
        if self.text {
            let from = self.rest.iter().position(|b| !b.is_ascii_whitespace()).context("end")?;
            let word = &self.rest[from..];
            let to = word.iter().position(|b| b.is_ascii_whitespace()).unwrap_or(word.len());
            self.rest = &word[to..];
            return Ok(std::str::from_utf8(&word[..to])?.parse()?);
        }
        ensure!(self.rest.len() >= kind.size(), "end");
        let value = Column { at: 0, kind, big: self.big }.get(self.rest);
        self.rest = &self.rest[kind.size()..];
        Ok(value)
    }
}

pub fn read(bytes: &[u8], mesh: &mut Mesh) -> Result<()> {
    let header = Header::read(bytes)?;
    let mut numbers = Numbers { rest: &bytes[header.end..], text: header.text, big: header.big };
    let (mut points, mut corners) = (Vec::new(), Vec::new());
    let mut ids = Vec::new();
    for element in &header.elements {
        // (each number takes a byte at least, so a count that the file cannot hold ends the reading early)
        ensure!(!element.properties.is_empty() || element.count == 0);
        let vertex = element.name == "vertex";
        if vertex && element.count > 0 {
            ensure!(points.is_empty(), "points twice");
            ensure!(element.count <= 3*MAX as u64, TooLarge);
            // (at their full size at once: a list that grows is there twice for a moment)
            let count = element.count as usize;
            ensure!(count <= numbers.rest.len(), "end");
            points = mesh.room.list(count)?;
            corners = mesh.room.list(count)?;
        }
        let to: Vec<Option<usize>> = element.properties.iter().map(|p| match p.name.as_str() {
            "x" => Some(0), "y" => Some(1), "z" => Some(2), "nx" => Some(3), "ny" => Some(4), "nz" => Some(5),
            "s" | "u" | "texture_u" => Some(6), "t" | "v" | "texture_v" => Some(7), _ => None,
        }).collect();
        let painted = to.contains(&Some(7));
        for _ in 0..element.count {
            ensure!(!mesh.closed.load(Relaxed), "closed");
            let mut own = [0f32; 8];
            for (property, to) in element.properties.iter().zip(&to) {
                let Some(count) = property.list else {
                    let value = numbers.next(property.column.kind)? as f32;
                    if let Some(to) = to { own[*to] = value; }
                    continue;
                };
                let count = numbers.next(count)?;
                ensure!((0. ..=MAX as f64).contains(&count));
                let wanted = element.name == "face" && matches!(property.name.as_str(),"vertex_indices" | "vertex_index");
                ids.clear();
                for _ in 0..count as usize {
                    let id = numbers.next(property.column.kind)?;
                    if wanted { ids.push(id as usize); }
                }
                if wanted {
                    let around: Vec<Corner> = ids.iter().map(|&i| corners.get(i).copied().unwrap_or_default()).collect();
                    mesh.dressed(&points, &ids, &around, 0)?;
                }
            }
            if vertex {
                points.push([own[0],own[1],own[2]]);
                corners.push(Corner { normal: [own[3],own[4],own[5]], uv: [own[6], if painted { 1.-own[7] } else { 0. }] });
            }
        }
    }
    Ok(())
}
