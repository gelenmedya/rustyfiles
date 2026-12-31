//! From the modules of a QR code to its text (ISO/IEC 18004).

use super::Grid;

/// The error correction words of a block, by level (L, M, Q, H) and version (1 to 40).
#[rustfmt::skip]
pub(super) const EC_WORDS: [[u8; 40]; 4] = [
    [7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28, 28, 28, 30, 30, 26, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
    [10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28],
    [13, 22, 18, 26, 18, 24, 18, 22, 20, 24, 28, 26, 24, 20, 30, 24, 28, 28, 26, 30, 28, 30, 30, 30, 30, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
    [17, 28, 22, 16, 22, 28, 26, 26, 24, 28, 24, 28, 22, 24, 24, 30, 28, 28, 26, 28, 30, 24, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
];

/// The blocks the words are spread over, by level and version.
#[rustfmt::skip]
pub(super) const BLOCKS: [[u8; 40]; 4] = [
    [1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8, 8, 9, 9, 10, 12, 12, 12, 13, 14, 15, 16, 17, 18, 19, 19, 20, 21, 22, 24, 25],
    [1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23, 25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49],
    [1, 1, 2, 2, 4, 4, 6, 6, 8, 8, 8, 10, 12, 16, 12, 17, 16, 18, 21, 20, 23, 23, 25, 27, 29, 34, 34, 35, 38, 40, 43, 45, 48, 51, 53, 56, 59, 62, 65, 68],
    [1, 1, 2, 4, 4, 4, 5, 6, 8, 8, 11, 11, 16, 16, 18, 16, 19, 21, 25, 25, 25, 34, 30, 32, 35, 37, 40, 42, 45, 48, 51, 54, 57, 60, 63, 66, 70, 74, 77, 81],
];

/// The middles of the small squares, across and down.
pub(super) fn alignment(version: usize) -> Vec<usize> {
    if version == 1 {
        return Vec::new();
    }
    let n = version / 7 + 2;
    let size = version * 4 + 17;
    let step = if version == 32 { 26 } else { (size - 13).div_ceil(2 * n - 2) * 2 };
    let mut at: Vec<usize> = (0..n - 1).map(|i| size - 7 - i * step).collect();
    at.push(6);
    at.reverse();
    at
}

/// Whether a module belongs to the code's own marks (squares, lines, format) and not to the data.
pub(super) fn is_mark(version: usize, middles: &[usize], x: usize, y: usize) -> bool {
    let size = version * 4 + 17;
    let corner = (x < 9 && y < 9) || (x + 8 >= size && y < 9) || (x < 9 && y + 8 >= size);
    let number = version >= 7 && ((x + 11 >= size && y < 6) || (y + 11 >= size && x < 6));
    let last = middles.len().saturating_sub(1);
    let small = |i: usize, j: usize| !((i == 0 && j == 0) || (i == 0 && j == last) || (i == last && j == 0));
    corner || number || x == 6 || y == 6 || middles.iter().enumerate().any(|(i, &mx)| x.abs_diff(mx) <= 2 && middles.iter().enumerate().any(|(j, &my)| y.abs_diff(my) <= 2 && small(i, j)))
}

pub(super) fn is_masked(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y) % 2 == 0,
        1 => y % 2 == 0,
        2 => x % 3 == 0,
        3 => (x + y) % 3 == 0,
        4 => (x / 3 + y / 2) % 2 == 0,
        5 => x * y % 2 + x * y % 3 == 0,
        6 => (x * y % 2 + x * y % 3) % 2 == 0,
        _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
    }
}

/// The 15 bits that say the level (0 to 3 for L, M, Q, H) and the mask.
pub(super) fn format_bits(level: usize, mask: u8) -> u32 {
    let data = ([1u32, 0, 3, 2][level] << 3) | u32::from(mask);
    let rest = (0..10).fold(data, |r, _| (r << 1) ^ ((r >> 9) * 0x537));
    ((data << 10) | rest) ^ 0x5412
}

/// Where the format's bits stand: twice, from bit 0 on.
pub(super) fn format_places(size: usize) -> [[(usize, usize); 15]; 2] {
    let near = std::array::from_fn(|i| match i {
        0..=5 => (8, i),
        6 => (8, 7),
        7 => (8, 8),
        8 => (7, 8),
        _ => (14 - i, 8),
    });
    let far = std::array::from_fn(|i| if i < 8 { (size - 1 - i, 8) } else { (8, size - 15 + i) });
    [near, far]
}

/// The level and the mask, from the copy that is nearest to a right one (up to three wrong modules can be told).
fn format_of(grid: &Grid) -> Option<(usize, u8)> {
    let read = format_places(grid.size).map(|p| p.iter().enumerate().fold(0u32, |bits, (i, &(x, y))| bits | (u32::from(grid.at(x, y)) << i)));
    let all = (0..4).flat_map(|level| (0..8u8).map(move |mask| (level, mask)));
    let (far, found) = all.map(|(level, mask)| (read.iter().map(|r| (r ^ format_bits(level, mask)).count_ones()).min().unwrap_or(99), (level, mask))).min_by_key(|(far, _)| *far)?;
    (far <= 3).then_some(found)
}

/// The places of the data's bits, in their order: up and down in columns of two, from the right.
pub(super) fn path(version: usize) -> Vec<(usize, usize)> {
    let size = version * 4 + 17;
    let middles = alignment(version);
    let mut out = Vec::new();
    let mut right = size - 1;
    loop {
        if right == 6 {
            right = 5;
        }
        let up = (right + 1) & 2 == 0;
        for i in 0..size {
            let y = if up { size - 1 - i } else { i };
            out.extend([(right, y), (right - 1, y)].into_iter().filter(|&(x, y)| !is_mark(version, &middles, x, y)));
        }
        if right < 3 {
            break;
        }
        right -= 2;
    }
    out
}

/// How long each block is, without its error correction: the first ones are one word shorter.
pub(super) fn block_lengths(version: usize, level: usize, words: usize) -> Vec<usize> {
    let (n, ec) = (BLOCKS[level][version - 1] as usize, EC_WORDS[level][version - 1] as usize);
    let short = n - words % n;
    (0..n).map(|i| words / n - ec + usize::from(i >= short)).collect()
}

pub(super) fn text(grid: &Grid) -> Option<String> {
    let version = grid.size.checked_sub(17)? / 4;
    if !(1..=40).contains(&version) || grid.size != version * 4 + 17 {
        return None;
    }
    let (level, mask) = format_of(grid)?;
    let bits: Vec<bool> = path(version).into_iter().map(|(x, y)| grid.at(x, y) != is_masked(mask, x, y)).collect();
    let words: Vec<u8> = bits.chunks_exact(8).map(|b| b.iter().fold(0, |w, &bit| (w << 1) | u8::from(bit))).collect();
    // the blocks were written word by word in turn: first their data, then their error correction
    let lengths = block_lengths(version, level, words.len());
    let ec = EC_WORDS[level][version - 1] as usize;
    let mut blocks: Vec<Vec<u8>> = vec![Vec::new(); lengths.len()];
    let mut next = words.into_iter();
    for i in 0..*lengths.last()? {
        for (block, _) in blocks.iter_mut().zip(&lengths).filter(|(_, n)| i < **n) {
            block.push(next.next()?);
        }
    }
    for _ in 0..ec {
        for block in &mut blocks {
            block.push(next.next()?);
        }
    }
    let mut data = Vec::new();
    for (mut block, n) in blocks.into_iter().zip(lengths) {
        correct(&mut block, ec)?;
        data.extend_from_slice(&block[..n]);
    }
    message(&data, version)
}

/// Counting in the field of 256 elements the error correction uses: the powers of 2 and their logarithms.
pub(super) struct Field {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Field {
    pub(super) fn new() -> Field {
        let (mut exp, mut log, mut x) = ([0u8; 512], [0u8; 256], 1u32);
        for i in 0..255 {
            exp[i] = x as u8;
            exp[i + 255] = x as u8;
            log[x as usize] = i as u8;
            x = (x << 1) ^ if x & 0x80 != 0 { 0x11D } else { 0 };
        }
        Field { exp, log }
    }

    pub(super) fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 { 0 } else { self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize] }
    }

    fn div(&self, a: u8, b: u8) -> u8 {
        if a == 0 { 0 } else { self.exp[self.log[a as usize] as usize + 255 - self.log[b as usize] as usize] }
    }

    pub(super) fn pow2(&self, n: usize) -> u8 {
        self.exp[n % 255]
    }

    /// A polynomial (its lowest member first) at `x`.
    fn at(&self, p: &[u8], x: u8) -> u8 {
        p.iter().rev().fold(0, |sum, &c| self.mul(sum, x) ^ c)
    }
}

/// Puts the wrong words of a block right (Reed-Solomon). `None` when too many are wrong.
fn correct(block: &mut [u8], ec: usize) -> Option<()> {
    let f = Field::new();
    let syndromes = |block: &[u8]| -> Vec<u8> { (0..ec).map(|i| block.iter().fold(0, |sum, &c| f.mul(sum, f.pow2(i)) ^ c)).collect() };
    let syn = syndromes(block);
    if syn.iter().all(|&s| s == 0) {
        return Some(());
    }
    // where: the polynomial whose roots are the places (Berlekamp and Massey)
    let (mut place, mut old) = (vec![1u8], vec![1u8]);
    let (mut errors, mut shift, mut last) = (0usize, 1usize, 1u8);
    for i in 0..ec {
        let off = (0..=errors.min(place.len() - 1)).fold(0, |sum, j| sum ^ f.mul(place[j], syn[i - j]));
        if off == 0 {
            shift += 1;
            continue;
        }
        let before = place.clone();
        let by = f.div(off, last);
        place.resize(place.len().max(old.len() + shift), 0);
        for (j, &c) in old.iter().enumerate() {
            place[j + shift] ^= f.mul(by, c);
        }
        if 2 * errors <= i {
            (errors, old, last, shift) = (i + 1 - errors, before, off, 1);
        } else {
            shift += 1;
        }
    }
    if errors * 2 > ec {
        return None;
    }
    // what: Forney's formula
    let mut value: Vec<u8> = (0..ec).map(|i| (0..=i.min(place.len() - 1)).fold(0, |sum, j| sum ^ f.mul(place[j], syn[i - j]))).collect();
    value.truncate(errors);
    let slope: Vec<u8> = place.iter().enumerate().skip(1).map(|(i, &c)| if i % 2 == 1 { c } else { 0 }).collect();
    let mut found = 0;
    for i in 0..block.len() {
        let power = block.len() - 1 - i;
        let inverse = f.pow2(255 - power % 255);
        if f.at(&place, inverse) != 0 {
            continue;
        }
        let below = f.at(&slope, inverse);
        if below == 0 {
            return None;
        }
        block[i] ^= f.mul(f.pow2(power), f.div(f.at(&value, inverse), below));
        found += 1;
    }
    (found == errors && syndromes(block).iter().all(|&s| s == 0)).then_some(())
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn left(&self) -> usize {
        self.data.len() * 8 - self.at
    }

    fn take(&mut self, n: usize) -> Option<u32> {
        if n > self.left() {
            return None;
        }
        let v = (self.at..self.at + n).fold(0, |v, i| (v << 1) | u32::from(self.data[i / 8] >> (7 - i % 8) & 1));
        self.at += n;
        Some(v)
    }
}

const SIGNS: &[u8; 45] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

/// The parts of the message, each written in its own way.
fn message(data: &[u8], version: usize) -> Option<String> {
    let mut r = Reader { data, at: 0 };
    let size = usize::from(version > 9) + usize::from(version > 26);
    // (text in bytes may be cut in the middle of a letter by the next part: they are put together first)
    let (mut out, mut bytes, mut set) = (String::new(), Vec::new(), None);
    while r.left() >= 4 {
        let mode = r.take(4)?;
        if mode != 4 && mode != 3 {
            out.push_str(&letters(&std::mem::take(&mut bytes), set));
        }
        match mode {
            0 => break,
            1 => {
                let mut n = r.take([10, 12, 14][size])?;
                while n > 0 {
                    let k = n.min(3);
                    let v = r.take([0, 4, 7, 10][k as usize])?;
                    out.push_str(&format!("{v:0width$}", width = k as usize));
                    n -= k;
                }
            }
            2 => {
                let mut n = r.take([9, 11, 13][size])?;
                while n > 0 {
                    let pair = n >= 2;
                    let v = r.take(if pair { 11 } else { 6 })? as usize;
                    if pair {
                        out.push(*SIGNS.get(v / 45)? as char);
                    }
                    out.push(*SIGNS.get(v % 45)? as char);
                    n -= if pair { 2 } else { 1 };
                }
            }
            4 => {
                let n = r.take([8, 16, 16][size])?;
                for _ in 0..n {
                    bytes.push(r.take(8)? as u8);
                }
            }
            8 => {
                // two bytes of Shift-JIS in 13 bits
                let n = r.take([8, 10, 12][size])?;
                let mut pairs = Vec::new();
                for _ in 0..n {
                    let v = r.take(13)?;
                    let v = (v / 0xC0) << 8 | (v % 0xC0);
                    let v = v + if v < 0x1F00 { 0x8140 } else { 0xC140 };
                    pairs.extend([(v >> 8) as u8, v as u8]);
                }
                out.push_str(&of_code_page(&pairs, 932)?);
            }
            7 => {
                // the letters of the bytes that follow
                let first = r.take(8)?;
                let n = if first & 0x80 == 0 {
                    first
                } else if first & 0xC0 == 0x80 {
                    (first & 0x3F) << 8 | r.take(8)?
                } else {
                    (first & 0x1F) << 16 | r.take(16)?
                };
                out.push_str(&letters(&std::mem::take(&mut bytes), set));
                set = Some(n);
            }
            // a part of a message over several codes: its number and check are passed over
            3 => {
                r.take(16)?;
            }
            // (the marks of trade codes)
            5 => {}
            9 => {
                r.take(8)?;
            }
            _ => return None,
        }
    }
    out.push_str(&letters(&bytes, set));
    Some(out)
}

/// The text of bytes. Codes seldom say which letters they mean: it is UTF-8 when it can be, else Japanese or Western.
fn letters(bytes: &[u8], set: Option<u32>) -> String {
    let named = match set {
        Some(20) => Some(932),
        Some(n @ 3..=18) => Some(28590 + n - 2),
        Some(n @ 21..=24) => Some([1250, 1251, 1252, 1256][n as usize - 21]),
        Some(28) => Some(950),
        Some(29 | 32) => Some(54936),
        Some(30) => Some(949),
        _ => None,
    };
    let named = named.and_then(|page| of_code_page(bytes, page));
    let plain = |b: &[u8]| b.iter().map(|&b| b as char).collect::<String>();
    let mut text = named.or_else(|| std::str::from_utf8(bytes).ok().map(str::to_string)).or_else(|| of_code_page(bytes, 1252)).unwrap_or_else(|| plain(bytes));
    if text.starts_with('\u{FEFF}') {
        text.remove(0);
    }
    text
}

fn of_code_page(bytes: &[u8], page: u32) -> Option<String> {
    use windows::Win32::Globalization::{MB_ERR_INVALID_CHARS, MultiByteToWideChar};
    if bytes.is_empty() {
        return Some(String::new());
    }
    let flags = MB_ERR_INVALID_CHARS;
    let n = unsafe { MultiByteToWideChar(page, flags, bytes, None) };
    let mut wide = vec![0u16; n.max(0) as usize];
    let n = unsafe { MultiByteToWideChar(page, flags, bytes, Some(&mut wide)) };
    (n > 0).then(|| String::from_utf16_lossy(&wide[..n as usize]))
}
