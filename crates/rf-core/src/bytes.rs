//! Finding a byte in a buffer, our own in place of the memchr crate (issue 3137).

/// The first place `needle` is in `haystack`.
pub fn find_byte(needle: u8, haystack: &[u8]) -> Option<usize> {
    // Eight bytes at a time: xor the byte in, then the classic zero-byte trick marks a word that
    // holds it. The trick can also mark the byte after a hit (a borrow), so the word is scanned.
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    let spread = LO.wrapping_mul(needle as u64);
    let mut at = 0;
    while at + 8 <= haystack.len() {
        let win = &haystack[at..at + 8];
        let word = u64::from_ne_bytes(win.try_into().expect("eight bytes")) ^ spread;
        if word.wrapping_sub(LO) & !word & HI != 0 {
            if let Some(i) = win.iter().position(|&b| b == needle) {
                return Some(at + i);
            }
        }
        at += 8;
    }
    haystack[at..].iter().position(|&b| b == needle).map(|i| at + i)
}

/// Every place `needle` is in `haystack`, in order.
pub fn find_byte_iter(needle: u8, haystack: &[u8]) -> FindByte<'_> {
    FindByte { needle, haystack, at: 0 }
}

/// [`find_byte_iter`]'s iterator.
pub struct FindByte<'a> {
    needle: u8,
    haystack: &'a [u8],
    at: usize,
}

impl Iterator for FindByte<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let rest = self.haystack.get(self.at..)?;
        let i = find_byte(self.needle, rest)?;
        self.at += i + 1;
        Some(self.at - 1)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.haystack.len().saturating_sub(self.at)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every answer the fast search gives is the one a plain scan gives.
    fn same_as_naive(hay: &[u8], needle: u8) {
        let want: Vec<usize> = (0..hay.len()).filter(|&i| hay[i] == needle).collect();
        assert_eq!(find_byte(needle, hay), want.first().copied());
        assert_eq!(find_byte_iter(needle, hay).collect::<Vec<_>>(), want);
    }

    #[test]
    fn finds_every_byte_at_every_offset() {
        for at in 0..40 {
            let mut hay = vec![0x55u8; 40];
            hay[at] = 0xAA;
            same_as_naive(&hay, 0xAA);
            assert_eq!(find_byte(0xAA, &hay), Some(at));
        }
        same_as_naive(&[], 0xAA);
        same_as_naive(&[0xAA], 0xAA);
        same_as_naive(&[0x00], 0xAA);
    }

    #[test]
    fn every_byte_value_is_found() {
        let hay: Vec<u8> = (0..=255u8).rev().collect();
        for b in 0..=255u8 {
            same_as_naive(&hay, b);
        }
    }

    #[test]
    fn a_borrow_beside_a_zero_is_not_mistaken_for_it() {
        // the word trick may raise a false alarm on the byte after a hit; the answer must not move
        for pair in [[0x00u8, 0x01], [0x01, 0x00], [0x80, 0x00], [0x00, 0x80]] {
            // not the neighbour the borrow flags: the byte itself
            assert_eq!(find_byte(0x00, &pair), pair.iter().position(|&b| b == 0));
            same_as_naive(&pair, 0x01);
            same_as_naive(&pair, 0x00);
        }
    }

    #[test]
    fn long_buffers_with_many_hits() {
        let hay: Vec<u8> = (0..10_000).map(|i| if i % 7 == 0 { b'\n' } else { b'x' }).collect();
        same_as_naive(&hay, b'\n');
        same_as_naive(&hay, b'x');
        same_as_naive(&hay, b'z');
    }

    #[test]
    fn the_iterator_ends_and_stays_ended() {
        let mut it = find_byte_iter(b'a', b"banana");
        assert_eq!(it.by_ref().collect::<Vec<_>>(), [1, 3, 5]);
        assert_eq!(it.next(), None);
        assert_eq!(it.next(), None);
    }
}
