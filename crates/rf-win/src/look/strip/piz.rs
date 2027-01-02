//! PIZ (OpenEXR's `ImfPizCompressor.cpp` and `ImfWav.cpp`).
//!
//! All the channels of a strip are one Huffman code, one after another: it has to be read up to the last one that is wanted. The
//! wavelets after it are made for the wanted ones alone.

use super::huffman::SPARE;
use super::{Room, Strip};

pub(super) fn unpack(packed: &[u8], strip: &Strip, room: &mut Room, out: &mut [Vec<u8>]) -> Option<()> {
    /// One bit for each of the 65536 numbers there are.
    const MAP: usize = 1 << 13;
    let (head, packed) = packed.split_first_chunk::<4>()?;
    let (low, high) = (usize::from(u16::from_le_bytes([head[0], head[1]])), usize::from(u16::from_le_bytes([head[2], head[3]])));
    if low >= MAP || high >= MAP {
        return None;
    }
    // only the numbers that occur in the strip have a place of their own (zero always has one)
    let (map, packed) = packed.split_at_checked(if low <= high { high - low + 1 } else { 0 })?;
    let there = map.iter().enumerate().flat_map(|(i, byte)| (0..8).filter(move |bit| byte >> bit & 1 == 1).map(move |bit| ((low + i) * 8 + bit) as u16));
    let mut table = Vec::with_capacity(1 << 16);
    table.push(0);
    table.extend(there.filter(|n| *n != 0));
    let few = table.len() <= 1 << 14;
    table.resize(1 << 16, 0);
    let table: &[u16; 1 << 16] = table.as_slice().try_into().ok()?;

    // (the length of what follows, which the crate does not look at either)
    let (_, packed) = packed.split_first_chunk::<4>()?;
    let before = |channel: usize| (0..channel).map(|c| strip.bytes(c) / 2).sum::<usize>();
    let until = before(strip.wanted.iter().max()? + 1);
    let numbers = &mut room.numbers;
    numbers.resize(until + SPARE, 0);
    let code = room.huffman.begin(packed, before(strip.channels.len()))?;
    room.huffman.read(code, numbers, 0, until)?;
    for (out, &channel) in out.iter_mut().zip(strip.wanted) {
        let numbers = numbers.get_mut(before(channel)..before(channel + 1))?;
        // (the two halves of a longer number are side by side, each with wavelets of its own)
        let apart = strip.channels[channel].size() / 2;
        for half in 0..apart {
            if few {
                unwave::<true>(&mut numbers[half..], strip.width, strip.height, apart);
            } else {
                unwave::<false>(&mut numbers[half..], strip.width, strip.height, apart);
            }
        }
        out.as_chunks_mut().0.iter_mut().zip(numbers).for_each(|(out, n)| *out = table[usize::from(*n)].to_le_bytes());
    }
    Some(())
}

/// Two numbers from their mean and their difference. `FEW`: the numbers have 14 bits and the difference has a sign.
#[inline(always)]
fn pair<const FEW: bool>(mean: u16, difference: u16) -> (u16, u16) {
    if FEW {
        let (mean, difference) = (i32::from(mean as i16), i32::from(difference as i16));
        let a = mean + (difference & 1) + (difference >> 1);
        (a as u16, (a - difference) as u16)
    } else {
        let b = mean.wrapping_sub(difference >> 1);
        (difference.wrapping_add(b).wrapping_sub(1 << 15), b)
    }
}

/// Undoes the wavelets of a channel in place, from the coarsest to the finest. `apart`: how far the next number of a line is.
fn unwave<const FEW: bool>(numbers: &mut [u16], width: usize, height: usize, apart: usize) {
    let line = width * apart;
    let Some(levels) = width.min(height).checked_ilog2() else { return };
    for level in (0..levels).rev() {
        // squares of `size` pixels are made from their four corners, which are `half` pixels from each other
        let (half, size) = (1 << level, 2 << level);
        let (right, next) = (half * apart, size * apart);
        let across = width / size;
        for y in 0..height / size {
            let (upper, lower) = numbers[y * size * line..].split_at_mut(half * line);
            let mut at = 0;
            for _ in 0..across {
                let (a, c) = pair::<FEW>(upper[at], lower[at]);
                let (b, d) = pair::<FEW>(upper[at + right], lower[at + right]);
                (upper[at], upper[at + right]) = pair::<FEW>(a, b);
                (lower[at], lower[at + right]) = pair::<FEW>(c, d);
                at += next;
            }
            // a column, and below a line, without a partner
            if width & half != 0 {
                (upper[at], lower[at]) = pair::<FEW>(upper[at], lower[at]);
            }
        }
        if height & half != 0 {
            let numbers = &mut numbers[height / size * size * line..];
            for at in (0..across).map(|x| x * next) {
                (numbers[at], numbers[at + right]) = pair::<FEW>(numbers[at], numbers[at + right]);
            }
        }
    }
}
