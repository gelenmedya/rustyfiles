//! The Huffman code for 16-bit numbers of PIZ and DWA (OpenEXR's `ImfHuf.cpp`), read only as far as it is needed and up to three
//! numbers at a time.

/// A code this long or shorter is found with one look at the table.
const SHORT: usize = 14;
const LONGEST: usize = 58;
/// All the numbers there are, and the sign for "the last one again".
const SYMBOLS: usize = (1 << 16) + 1;
/// What may be written behind the numbers that were asked for: a repetition, or an entry of the table.
pub(super) const SPARE: usize = 260;

/// An entry of the table, by the next [`SHORT`] bits: up to three numbers, then how many bits (8) and how many numbers (8).
const REPEAT: u64 = 4;

pub(super) struct Decoder {
    /// How long the code of every symbol is.
    lengths: Vec<u8>,
    one: Vec<(u32, u8)>,
    table: Vec<u64>,
    /// By length: the first code, how many there are, and where their symbols begin in `symbols`.
    first: [u64; LONGEST + 1],
    count: [u32; LONGEST + 1],
    start: [u32; LONGEST + 1],
    symbols: Vec<u32>,
    repeat: u32,
    /// Where it stands, and where the code ends, in bits.
    at: usize,
    end: usize,
    left: usize,
    last: Option<u16>,
}

/// The next 57 bits or more, the first one on top; behind the end there are zeros.
#[inline(always)]
fn peek(code: &[u8], at: usize) -> u64 {
    let from = at >> 3;
    let bits = match code.get(from..).and_then(|c| c.first_chunk()) {
        Some(bytes) => u64::from_be_bytes(*bytes),
        None => peek_at_end(code, from),
    };
    bits << (at & 7)
}

#[cold]
fn peek_at_end(code: &[u8], from: usize) -> u64 {
    let mut bytes = [0; 8];
    bytes.iter_mut().zip(code.iter().skip(from)).for_each(|(to, from)| *to = *from);
    u64::from_be_bytes(bytes)
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder {
            lengths: vec![0; SYMBOLS],
            one: vec![(0, 0); 1 << SHORT],
            table: vec![0; 1 << SHORT],
            first: [0; LONGEST + 1],
            count: [0; LONGEST + 1],
            start: [0; LONGEST + 1],
            symbols: vec![],
            repeat: 0,
            at: 0,
            end: 0,
            left: 0,
            last: None,
        }
    }

    /// Reads the table in front of `numbers` packed numbers. The answer is the code behind it, for [`Decoder::read`].
    pub fn begin<'a>(&mut self, packed: &'a [u8], numbers: usize) -> Option<&'a [u8]> {
        // the lowest and the highest symbol, the size of the table, the bits of the code, nothing
        let (head, packed) = packed.split_first_chunk::<20>()?;
        let word = |i: usize| u32::from_le_bytes([head[i * 4], head[i * 4 + 1], head[i * 4 + 2], head[i * 4 + 3]]) as usize;
        let (low, high, bits) = (word(0), word(1), word(3));
        if low > high || high >= SYMBOLS {
            return None;
        }
        let mut at = 0;
        let mut take = |bits: usize| {
            let value = (peek(packed, at) >> (64 - bits)) as usize;
            at += bits;
            value
        };
        self.lengths.fill(0);
        let mut symbol = low;
        while symbol <= high {
            // (59 to 63: so many symbols without a code)
            match take(6) {
                63 => symbol += take(8) + 6,
                n @ 59..=62 => symbol += n - 57,
                n => {
                    self.lengths[symbol] = n as u8;
                    symbol += 1;
                }
            }
        }
        let code = packed.get(at.div_ceil(8)..)?;
        if symbol != high + 1 || bits.div_ceil(8) != code.len() {
            return None;
        }
        self.codes(low, high)?;
        self.fill_table();
        (self.at, self.end, self.left, self.last) = (0, bits, numbers, None);
        Some(code)
    }

    /// Gives every symbol its code: the longest codes are the lowest numbers.
    fn codes(&mut self, low: usize, high: usize) -> Option<()> {
        self.count = [0; LONGEST + 1];
        self.lengths[low..=high].iter().filter(|l| **l > 0).for_each(|l| self.count[usize::from(*l)] += 1);
        let mut code = 0u64;
        for length in (1..=LONGEST).rev() {
            self.first[length] = code;
            code += u64::from(self.count[length]);
            // (a code that begins like another one would be read in one way here and in another one by the crate)
            if code > 1 << length || code & 1 == 1 && length > 1 {
                return None;
            }
            code >>= 1;
        }
        let mut before = 0;
        for (start, count) in self.start.iter_mut().zip(self.count) {
            *start = before;
            before += count;
        }
        self.symbols.clear();
        self.symbols.resize(before as usize, 0);
        self.one.fill((0, 0));
        let mut next = self.start;
        for symbol in low..=high {
            let length = usize::from(self.lengths[symbol]);
            if length == 0 {
                continue;
            }
            let nth = next[length] - self.start[length];
            self.symbols[next[length] as usize] = symbol as u32;
            next[length] += 1;
            if length <= SHORT {
                let (code, free) = ((self.first[length] + u64::from(nth)) as usize, SHORT - length);
                self.one.get_mut(code << free..(code + 1) << free)?.fill((symbol as u32, length as u8));
            }
        }
        self.repeat = high as u32;
        Some(())
    }

    fn fill_table(&mut self) {
        for (i, entry) in self.table.iter_mut().enumerate() {
            let (mut numbers, mut n, mut bits) = (0u64, 0u64, 0usize);
            while n < 3 {
                let (symbol, length) = self.one[(i << bits) & ((1 << SHORT) - 1)];
                if length == 0 || bits + usize::from(length) > SHORT || symbol == self.repeat {
                    break;
                }
                numbers |= u64::from(symbol) << (16 * n);
                bits += usize::from(length);
                n += 1;
            }
            let (symbol, length) = self.one[i];
            if length > 0 && symbol == self.repeat {
                (n, bits) = (REPEAT, usize::from(length));
            }
            *entry = numbers | (bits as u64) << 48 | n << 56;
        }
    }

    /// Writes numbers into `out` from `from` on, until `until` is reached or there are no more. The answer is how far it got: a few
    /// numbers more than were asked for, if there are more. `out` has [`SPARE`] places behind `until`.
    pub fn read(&mut self, code: &[u8], out: &mut [u16], from: usize, until: usize) -> Option<usize> {
        let table: &[u64; 1 << SHORT] = self.table.as_slice().try_into().ok()?;
        let end = from.checked_add(self.left)?;
        // (an entry with several numbers must not go beyond the last one: what follows the code is not a number)
        let (many, until) = (until.min(end.saturating_sub(3)), until.min(end));
        let out = out.get_mut(..until + SPARE)?;
        let (mut at, mut to) = (self.at, from);
        while to < until {
            let mut bits = peek(code, at);
            // four entries of 14 bits are 56 of the 57
            for _ in 0..4 {
                let entry = table[(bits >> (64 - SHORT)) as usize];
                let n = entry >> 56;
                if to >= many || !(1..=3).contains(&n) {
                    break;
                }
                let length = entry >> 48 & 63;
                out[to..to + 4].copy_from_slice(&[entry as u16, (entry >> 16) as u16, (entry >> 32) as u16, 0]);
                to += n as usize;
                at += length as usize;
                bits <<= length;
            }
            if to >= until {
                break;
            }
            let bits = peek(code, at);
            if to < many && (1..=3).contains(&(table[(bits >> (64 - SHORT)) as usize] >> 56)) {
                continue;
            }
            let (symbol, length) = match self.one[(bits >> (64 - SHORT)) as usize] {
                (_, 0) => self.long(bits & !0xffff_ffff | peek(code, at + 32) >> 32)?,
                (symbol, length) => (symbol, usize::from(length)),
            };
            at += length;
            if symbol == self.repeat {
                let times = (peek(code, at) >> 56) as usize;
                at += 8;
                let last = if to > from { out[to - 1] } else { self.last? };
                // (a repetition of nothing gets no further in `out`, so the end of the code has to stop it)
                if to + times > end || at > self.end {
                    return None;
                }
                out[to..to + times].fill(last);
                to += times;
            } else {
                out[to] = symbol as u16;
                to += 1;
            }
        }
        // (all the numbers, and code is left over: the crate knows what to say to that)
        if at > self.end || to == end && at != self.end {
            return None;
        }
        self.at = at;
        self.left = end - to;
        self.last = if to > from { Some(out[to - 1]) } else { self.last };
        Some(to)
    }

    /// The symbol of a code longer than [`SHORT`] at the top of `bits`, and its length.
    fn long(&self, bits: u64) -> Option<(u32, usize)> {
        (SHORT + 1..=LONGEST).find_map(|length| {
            let nth = (bits >> (64 - length)).checked_sub(self.first[length]).filter(|n| *n < u64::from(self.count[length]))?;
            Some((*self.symbols.get(self.start[length] as usize + nth as usize)?, length))
        })
    }
}
