//! DWAA and DWAB (OpenEXR's `internal_dwa_decoder.h`, by way of the `exr` crate).
//!
//! The colours of a strip are blocks of 8x8 pixels as cosines. Their first numbers (DC) lie together and so do all the others (AC),
//! which are one long Huffman code: it has to be read up to the layer that is wanted, but the cosines and everything after them are
//! made for that layer alone. Alphas (RLE) and the channels kept as they are (depth, normals) lie apart from the colours.

use std::ops::Range;
use std::sync::LazyLock;

// WHY: the crate hides it in its documentation ("public only for benchmarking"). It is used all the same because its result has to be
// the crate's to the last bit, which depends on the order of the sums. Should it go away one day, this no longer compiles, and should it
// change, the tests that compare the two do not pass.
use ::exr::compression::dwa::discrete_cosine_transform::dct_inverse_8x8_batch;
use ::exr::prelude::{SampleType, f16};

use super::huffman::{self, SPARE};
use super::{Channel, Inflate, Room, Strip, join};

/// How a channel is packed.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    AsItIs,
    Cosines,
    Rle,
}

/// What is done with the channels of some name and kind.
struct Rule<'a> {
    name: &'a [u8],
    any_case: bool,
    kind: SampleType,
    way: Way,
    /// Red, green or blue, when the three of a layer are packed as one brightness and two colours.
    colour: Option<usize>,
}

/// How big the parts of a strip are, packed and unpacked.
struct Sizes {
    as_it_is: usize,
    as_it_is_packed: usize,
    ac_packed: usize,
    dc_packed: usize,
    rle_packed: usize,
    rle_tokens: usize,
    rle: usize,
    ac: usize,
    dc: usize,
}

pub(super) fn unpack(packed: &[u8], strip: &Strip, room: &mut Room, out: &mut [Vec<u8>]) -> Option<()> {
    let (sizes, packed) = sizes(packed)?;
    let (rules, packed) = rules(packed)?;
    let (as_it_is, packed) = packed.split_at_checked(sizes.as_it_is_packed)?;
    let (ac, packed) = packed.split_at_checked(sizes.ac_packed)?;
    let (dc, packed) = packed.split_at_checked(sizes.dc_packed)?;
    let rle = packed.get(..sizes.rle_packed)?;

    let (ways, groups) = sort(strip.channels, &rules)?;
    // what the strip says of itself has to fit its size: nothing below asks for memory by these numbers before that
    let blocks = strip.width.div_ceil(8) * strip.height.div_ceil(8);
    let cosines = ways.iter().filter(|w| **w == Way::Cosines).count() * blocks;
    let of = |way: Way| (0..ways.len()).filter(|c| ways[*c] == way).map(|c| strip.bytes(c)).sum::<usize>();
    let fits = sizes.as_it_is == of(Way::AsItIs) && sizes.rle == of(Way::Rle) && sizes.rle_tokens <= sizes.rle * 2 && sizes.dc == cosines && sizes.ac <= cosines * 63;
    if !fits {
        return None;
    }
    // the channels of one way lie one behind the other: which of `out` are among them, and where
    let places = |way: Way| {
        let mut places: Vec<(usize, Range<usize>)> = Vec::new();
        let mut at = 0;
        for channel in (0..ways.len()).filter(|c| ways[*c] == way) {
            let place = at..at + strip.bytes(channel);
            at = place.end;
            places.extend(strip.wanted.iter().position(|w| *w == channel).map(|i| (i, place)));
        }
        places
    };
    unpack_as_it_is(as_it_is, sizes.as_it_is, &places(Way::AsItIs), &mut room.inflate, out)?;
    unpack_rle(rle, &sizes, &places(Way::Rle), strip, room, out)?;
    unpack_cosines(ac, dc, &sizes, &groups, strip, room, out)
}

fn sizes(packed: &[u8]) -> Option<(Sizes, &[u8])> {
    let (head, packed) = packed.split_first_chunk::<88>()?;
    let mut numbers = head.as_chunks::<8>().0.iter().map(|n| u64::from_le_bytes(*n));
    // (the first version has its rules nowhere in the file; it is rare, and the crate knows them)
    if numbers.next()? != 2 {
        return None;
    }
    let mut size = || usize::try_from(numbers.next()?).ok().filter(|n| *n <= isize::MAX as usize);
    let sizes = Sizes {
        as_it_is: size()?,
        as_it_is_packed: size()?,
        ac_packed: size()?,
        dc_packed: size()?,
        rle_packed: size()?,
        rle_tokens: size()?,
        rle: size()?,
        ac: size()?,
        dc: size()?,
    };
    // (the AC numbers may be in a zlib stream instead of a Huffman code: no program is known that writes them so)
    (size()? == 0).then_some((sizes, packed))
}

/// The rules, and what is behind them.
fn rules(packed: &[u8]) -> Option<(Vec<Rule<'_>>, &[u8])> {
    /// OpenEXR writes 15 of them at most.
    const MOST: usize = 256;
    let size = usize::from(u16::from_le_bytes(*packed.first_chunk()?));
    let (mut bytes, packed) = (packed.get(2..size)?, &packed[size..]);
    let mut rules = Vec::new();
    while !bytes.is_empty() {
        let end = bytes.iter().position(|b| *b == 0)?;
        let (name, rest) = bytes.split_at(end);
        let &[_, how, kind, ref rest @ ..] = rest else { return None };
        if rules.len() == MOST || !name.is_ascii() || name.len() > 128 {
            return None;
        }
        bytes = rest;
        rules.push(Rule {
            name,
            any_case: how & 1 == 1,
            kind: match kind {
                0 => SampleType::U32,
                1 => SampleType::F16,
                2 => SampleType::F32,
                _ => return None,
            },
            way: match how >> 2 & 3 {
                0 => Way::AsItIs,
                1 => Way::Cosines,
                2 => Way::Rle,
                _ => return None,
            },
            colour: match how >> 4 {
                0 => None,
                n @ 1..=3 => Some(usize::from(n) - 1),
                _ => return None,
            },
        });
    }
    Some((rules, packed))
}

/// The way of every channel, and the channels packed as cosines in the order they lie in: first the red, green and blue ones that
/// belong together, then every other one by itself.
fn sort(channels: &[Channel], rules: &[Rule]) -> Option<(Vec<Way>, Vec<Vec<usize>>)> {
    let mut ways = vec![Way::AsItIs; channels.len()];
    let mut layers: Vec<(&str, [Option<usize>; 3])> = Vec::new();
    for (i, channel) in channels.iter().enumerate() {
        let (layer, name) = channel.name.split_at(channel.name.rfind('.').map_or(0, |dot| dot + 1));
        let at = layers.iter().position(|l| l.0 == layer).unwrap_or_else(|| {
            layers.push((layer, [None; 3]));
            layers.len() - 1
        });
        for rule in rules.iter().filter(|r| r.kind == channel.kind) {
            if if rule.any_case { rule.name.eq_ignore_ascii_case(name.as_bytes()) } else { rule.name == name.as_bytes() } {
                ways[i] = rule.way;
                if let Some(colour) = rule.colour {
                    layers[at].1[colour] = Some(i);
                }
            }
        }
        if ways[i] == Way::Cosines && channel.kind == SampleType::U32 {
            return None;
        }
    }
    let mut groups = Vec::new();
    let mut grouped = vec![false; channels.len()];
    for (_, colours) in layers {
        if let [Some(r), Some(g), Some(b)] = colours
            && [r, g, b].iter().all(|c| ways[*c] == Way::Cosines)
        {
            groups.push(vec![r, g, b]);
            [r, g, b].iter().for_each(|c| grouped[*c] = true);
        }
    }
    groups.extend((0..channels.len()).filter(|c| ways[*c] == Way::Cosines && !grouped[*c]).map(|c| vec![c]));
    Some((ways, groups))
}

fn unpack_as_it_is(packed: &[u8], whole: usize, places: &[(usize, Range<usize>)], inflate: &mut Inflate, out: &mut [Vec<u8>]) -> Option<()> {
    let Some((_, last)) = places.last() else { return Some(()) };
    let mut places = places.iter().peekable();
    inflate.read(packed, last.end, whole, |at, bytes| {
        while let Some((i, place)) = places.peek() {
            let (from, to) = (place.start.max(at), place.end.min(at + bytes.len()));
            if from < to {
                out[*i][from - place.start..to - place.start].copy_from_slice(&bytes[from - at..to - at]);
            }
            if place.end > at + bytes.len() {
                break;
            }
            places.next();
        }
    })
}

/// The alphas: a run-length code in a zlib stream, all the low bytes of a channel before its high ones.
fn unpack_rle(packed: &[u8], sizes: &Sizes, places: &[(usize, Range<usize>)], strip: &Strip, room: &mut Room, out: &mut [Vec<u8>]) -> Option<()> {
    let Some((_, last)) = places.last() else { return Some(()) };
    let (tokens, bytes) = (&mut room.more_bytes, &mut room.bytes);
    tokens.resize(sizes.rle_tokens, 0);
    room.inflate.read(packed, sizes.rle_tokens, sizes.rle_tokens, |at, piece| tokens[at..at + piece.len()].copy_from_slice(piece))?;
    bytes.clear();
    let mut tokens = tokens.as_slice();
    while bytes.len() < last.end {
        let (&n, rest) = tokens.split_first()?;
        if n < 128 {
            let (&byte, rest) = rest.split_first()?;
            bytes.resize(bytes.len() + usize::from(n) + 1, byte);
            tokens = rest;
        } else {
            let (some, rest) = rest.split_at_checked(256 - usize::from(n))?;
            bytes.extend_from_slice(some);
            tokens = rest;
        }
    }
    for (i, place) in places {
        let (out, bytes, n) = (&mut out[*i], bytes.get(place.clone())?, strip.pixels());
        if out.len() == n * 2 {
            join(&bytes[..n], &bytes[n..], out);
        } else {
            for (i, out) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *out = [bytes[i], bytes[i + n], bytes[i + n * 2], bytes[i + n * 3]];
            }
        }
    }
    Some(())
}

/// The AC numbers, unpacked a piece at a time.
struct Ac<'a> {
    code: &'a [u8],
    numbers: &'a mut Vec<u16>,
    /// The ones in `numbers` that were not taken yet, and how many are still packed.
    here: Range<usize>,
    packed: usize,
}

/// "Nothing but zeros up to the end of the block."
const END: u16 = 0xff00;
/// No block takes more numbers than this.
const BLOCK: usize = 64;

impl<'a> Ac<'a> {
    fn new(packed: &'a [u8], sizes: &Sizes, numbers: &'a mut Vec<u16>, huffman: &mut huffman::Decoder) -> Option<Ac<'a>> {
        const PIECE: usize = 1 << 14;
        numbers.clear();
        numbers.resize(BLOCK + PIECE + SPARE, END);
        let code = if sizes.ac == 0 { &[] } else { huffman.begin(packed, sizes.ac)? };
        Some(Ac { code, numbers, here: 0..0, packed: sizes.ac })
    }

    /// The numbers the next block may take. Behind the last one there are [`END`]s: a strip with too few of them is noticed by
    /// [`Ac::taken`].
    #[inline(always)]
    fn next(&mut self, huffman: &mut huffman::Decoder) -> Option<&[u16; BLOCK]> {
        if self.here.len() < BLOCK && self.packed > 0 {
            self.fill(huffman)?;
        }
        self.numbers.get(self.here.start..)?.first_chunk()
    }

    #[inline(never)]
    fn fill(&mut self, huffman: &mut huffman::Decoder) -> Option<()> {
        self.numbers.copy_within(self.here.clone(), 0);
        let had = self.here.len();
        let until = self.numbers.len() - SPARE;
        let has = huffman.read(self.code, self.numbers, had, until)?;
        self.packed = self.packed.checked_sub(has - had)?;
        self.here = 0..has;
        if self.packed == 0 {
            self.numbers.get_mut(has..has + BLOCK)?.fill(END);
        }
        Some(())
    }

    #[inline(always)]
    fn taken(&mut self, n: usize) -> Option<()> {
        self.here.start += n;
        (self.here.start <= self.here.end).then_some(())
    }
}

/// Where in a block the number that comes `i`th belongs: they go through it in a zigzag, the finest details last.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// How far a number of a block moves the place of the next one.
#[inline(always)]
fn step(number: u16) -> usize {
    match number {
        END => BLOCK,
        // a run of zeros
        END.. => usize::from(number & 255),
        _ => 1,
    }
}

fn unpack_cosines(ac: &[u8], dc: &[u8], sizes: &Sizes, groups: &[Vec<usize>], strip: &Strip, room: &mut Room, out: &mut [Vec<u8>]) -> Option<()> {
    let is_wanted = |group: &Vec<usize>| group.iter().any(|c| strip.wanted.contains(c));
    let Some(last) = groups.iter().rposition(is_wanted) else { return Some(()) };
    // (DC and the alphas lie at the end of a strip and have a checksum: a strip that was not written to its end is found out by them)
    let firsts = &mut room.bytes;
    firsts.resize(sizes.dc * 2, 0);
    room.inflate.read(dc, sizes.dc * 2, sizes.dc * 2, |at, piece| firsts[at..at + piece.len()].copy_from_slice(piece))?;
    let mut sum = 128u8;
    for byte in firsts.iter_mut() {
        sum = sum.wrapping_add(*byte).wrapping_sub(128);
        *byte = sum;
    }
    let (low, high) = firsts.split_at(sizes.dc);

    let mut ac = Ac::new(ac, sizes, &mut room.numbers, &mut room.huffman)?;
    let blocks = strip.width.div_ceil(8) * strip.height.div_ceil(8);
    let mut before = 0;
    for group in &groups[..=last] {
        let mine = before..before + group.len() * blocks;
        before = mine.end;
        if is_wanted(group) {
            let firsts = (low.get(mine.clone())?, high.get(mine)?);
            unpack_group(group, firsts, &mut ac, &mut room.huffman, strip, out)?;
            continue;
        }
        for _ in mine {
            let numbers = ac.next(&mut room.huffman)?;
            let (mut place, mut n) = (1, 0);
            while place < BLOCK {
                place += step(numbers[n]);
                n += 1;
            }
            ac.taken(n)?;
        }
    }
    Some(())
}

/// One channel, or the red, green and blue of a layer.
fn unpack_group(group: &[usize], (low, high): (&[u8], &[u8]), ac: &mut Ac, huffman: &mut huffman::Decoder, strip: &Strip, out: &mut [Vec<u8>]) -> Option<()> {
    /// So many blocks side by side are finished together, while they are still in the processor's cache.
    const TOGETHER: usize = 16;
    let tables = &*TABLES;
    let (across, down) = (strip.width.div_ceil(8), strip.height.div_ceil(8));
    // (the firsts of one channel lie before those of the next, everything else goes block by block)
    let first = |channel: usize, block: usize| Some(u16::from_le_bytes([*low.get(channel * across * down + block)?, *high.get(channel * across * down + block)?]));
    let places: Vec<Option<usize>> = group.iter().map(|c| strip.wanted.iter().position(|w| w == c)).collect();
    let as_light = group.len() == 3 || !strip.channels[group[0]].quantize_linearly;
    let mut blocks = [[[0f32; 64]; 3]; TOGETHER];
    for y in 0..down {
        for x in (0..across).step_by(TOGETHER) {
            let blocks = &mut blocks[..TOGETHER.min(across - x)];
            let mut waves = [[false; 3]; TOGETHER];
            for (i, block) in blocks.iter_mut().enumerate() {
                for channel in 0..group.len() {
                    let block = &mut block[channel];
                    *block = [0.; 64];
                    block[0] = tables.half_to_float[usize::from(first(channel, y * across + x + i)?)];
                    let numbers = ac.next(huffman)?;
                    let (mut place, mut n) = (1, 0);
                    while place < BLOCK {
                        let number = numbers[n];
                        if number < END {
                            block[usize::from(ZIGZAG[place])] = tables.half_to_float[usize::from(number)];
                            waves[i][channel] = true;
                        }
                        place += step(number);
                        n += 1;
                    }
                    ac.taken(n)?;
                    if !waves[i][channel] {
                        // (all of one value: the crate has a short way too, and its last bit is not that of the long one)
                        *block = [block[0] * 0.3535536f32 * 0.3535536f32; 64];
                    }
                }
            }
            dct_inverse_8x8_batch(blocks.iter_mut().zip(&waves).flat_map(|(b, w)| b.iter_mut().zip(w)).filter_map(|(b, w)| w.then_some(b)));
            for (i, block) in blocks.iter_mut().enumerate() {
                if group.len() == 3 {
                    let [first, second, third] = block;
                    for ((r, g), b) in first.iter_mut().zip(second).zip(third) {
                        let (y, by, ry) = (*r, *g, *b);
                        (*r, *g, *b) = (y + 1.5747 * ry, y - 0.1873 * by - 0.4682 * ry, y + 1.8556 * by);
                    }
                }
                for (block, place) in block.iter().zip(&places) {
                    let Some(place) = *place else { continue };
                    let mut numbers = block.map(half_bits);
                    if as_light {
                        numbers.iter_mut().for_each(|n| *n = tables.to_light[usize::from(*n)]);
                    }
                    let (left, channel) = ((x + i) * 8, &mut out[place]);
                    let wide = (strip.width - left).min(8);
                    let size = strip.channels[strip.wanted[place]].size();
                    for (line, numbers) in numbers.as_chunks::<8>().0.iter().enumerate().take(strip.height - y * 8) {
                        let at = ((y * 8 + line) * strip.width + left) * size;
                        let line = &mut channel[at..at + wide * size];
                        if size == 2 {
                            line.as_chunks_mut().0.iter_mut().zip(numbers).for_each(|(to, n)| *to = n.to_le_bytes());
                        } else {
                            line.as_chunks_mut().0.iter_mut().zip(numbers).for_each(|(to, n)| *to = f16::from_bits(*n).to_f32().to_le_bytes());
                        }
                    }
                }
            }
        }
    }
    Some(())
}

/// The nearest half float, of two equally near ones the even one, as [`f16::from_f32`] gives it.
///
/// WHY: that one asks at every number what the processor can do. This is only sums and choices, which the compiler does for several
/// numbers at once.
#[inline(always)]
fn half_bits(v: f32) -> u16 {
    let (bits, sign) = (v.to_bits() & 0x7fff_ffff, v.to_bits() >> 16 & 0x8000);
    let usual = (bits.wrapping_sub(0x3800_0000).wrapping_add(0xfff).wrapping_add(bits >> 13 & 1) >> 13).min(0x7c00);
    // (the smallest ones are rounded by adding a number whose last bit is worth as much as theirs)
    let small = (f32::from_bits(bits) + 0.5).to_bits().wrapping_sub(0x3f00_0000);
    let no_number = 0x7e00 | bits >> 13 & 0x3ff;
    let half = if bits > 0x7f80_0000 {
        no_number
    } else if bits < 0x3880_0000 {
        small
    } else {
        usual
    };
    (half | sign) as u16
}

struct Tables {
    half_to_float: Vec<f32>,
    /// The colours are packed on a curve like the eye's.
    to_light: Vec<u16>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let light = |v: f32| {
        if !v.is_finite() {
            return 0;
        }
        let light = if v.abs() <= 1. { v.abs().powf(2.2) } else { 9.02501329156_f32.powf(v.abs() - 1.) };
        f16::from_f32(if v < 0. { -1. } else { 1. } * light).to_bits()
    };
    let half_to_float: Vec<f32> = (0..=u16::MAX).map(|n| f16::from_bits(n).to_f32()).collect();
    Tables { to_light: half_to_float.iter().map(|v| light(*v)).collect(), half_to_float }
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_becomes_the_nearest_half_float() {
        // every half float, the middle between it and the next one, and what is beside them
        let halves = (0..=u16::MAX).map(|n| f16::from_bits(n).to_f32().to_bits());
        let near = halves.flat_map(|b| [b, b.wrapping_add(0x1000)]).flat_map(|b| [b.wrapping_sub(1), b, b.wrapping_add(1)]);
        for bits in near.chain((0..u32::MAX).step_by(65_521)) {
            let v = f32::from_bits(bits);
            assert_eq!(half_bits(v), f16::from_f32(v).to_bits(), "{v:?} {bits:#x}");
        }
    }

    #[test]
    fn the_zigzag_goes_through_the_whole_block() {
        let mut seen = ZIGZAG;
        seen.sort_unstable();
        assert!(seen.iter().enumerate().all(|(i, n)| i == usize::from(*n)));
    }
}
