//! Frames of a sequence unpacked row by row, straight into the size they are shown in, on one thread.
//!
//! WHY: read whole and made smaller afterwards, a 4K frame passes through 130 MB of memory (an OpenEXR one; 60 MB a PNG), and a dozen of
//! them at once wait for each other there: on 16 cores a film of 4K EXR files stopped at 17 frames a second however many were read at a
//! time. A row fits in the processor's own memory, so twice as many frames at once are twice as many frames.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::thumbs::Bgra;

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum No {
    /// It has to be read the usual way: rows that come in another order, a picture to be turned, a rare kind of samples.
    NotThisWay,
    /// Not a picture, or not all of it; or nobody wants it any more.
    Broken,
}

pub(super) struct Small {
    pub pixels: Bgra,
    /// See `Picture::file_alpha`.
    pub file_alpha: Option<Vec<u8>>,
    /// The size in the file.
    pub size: (u32, u32),
    pub see_through: bool,
}

/// The size with the longer side at most `max_side`.
pub(super) fn fit(w: u32, h: u32, max_side: u32) -> (u32, u32) {
    let longer = w.max(h);
    if longer <= max_side {
        return (w, h);
    }
    let k = f64::from(max_side) / f64::from(longer);
    (((f64::from(w) * k).round() as u32).max(1), ((f64::from(h) * k).round() as u32).max(1))
}

const WHOLE: u32 = 1 << 14;

/// Which samples one pixel of the smaller picture is made of, and how much of each it covers: together always [`WHOLE`].
struct Span {
    first: usize,
    shares: Vec<u32>,
}

fn spans(size: usize, out: usize) -> Vec<Span> {
    (0..out)
        .map(|i| {
            // (in units of one `out`th of a sample there are no fractions)
            let (from, to) = (i * size, (i + 1) * size);
            let (first, last) = (from / out, (to - 1) / out);
            let share = |end: usize| ((end.clamp(from, to) - from) as u64 * u64::from(WHOLE) + size as u64 / 2) / size as u64;
            let shares = (first..=last).map(|s| (share((s + 1) * out) - share(s * out)) as u32).collect();
            Span { first, shares }
        })
        .collect()
}

/// Makes a picture smaller while its rows come in: every pixel is the mean of what it covers, of the bytes as the screen shows them, so a
/// film looks as its frames do when it stands.
pub(super) struct Shrink {
    size: (usize, usize),
    out: (usize, usize),
    across: Vec<Span>,
    down: Vec<Span>,
    /// The row that came, made narrower; and the rows of the present pixel line, added up.
    line: Vec<u32>,
    sums: Vec<u32>,
    /// A row with transparency, its colours multiplied by it: what cannot be seen must not colour what can.
    covered: Vec<u8>,
    /// Rows taken and lines finished.
    taken: usize,
    made: usize,
    data: Vec<u8>,
    see_through: bool,
    file_alpha: Option<FileAlpha>,
}

/// The alphas of the file, one value a pixel where [`Shrink`] has four. They are there from the first row on in which one of them is not
/// the alpha that is shown: most films have no such row, and cost nothing more.
struct FileAlpha {
    line: Vec<u32>,
    sums: Vec<u32>,
    data: Vec<u8>,
}

impl Shrink {
    pub fn new((w, h): (u32, u32), max_side: u32) -> Shrink {
        let (ow, oh) = fit(w, h, max_side);
        let same = (ow, oh) == (w, h);
        let (size, out) = ((w as usize, h as usize), (ow as usize, oh as usize));
        let values = if same { 0 } else { out.0 * 4 };
        Shrink {
            size,
            out,
            across: if same { vec![] } else { spans(size.0, out.0) },
            down: if same { vec![] } else { spans(size.1, out.1) },
            line: vec![0; values],
            sums: vec![0; values],
            covered: vec![],
            taken: 0,
            made: 0,
            data: Vec::with_capacity(out.0 * out.1 * 4),
            see_through: false,
            file_alpha: None,
        }
    }

    /// A picture that was read whole, made smaller the same way.
    pub fn picture(p: &Bgra, file_alpha: Option<&[u8]>, max_side: u32) -> Option<Small> {
        let mut small = Shrink::new((p.width, p.height), max_side);
        let mut alphas = file_alpha.map(|a| a.chunks_exact(p.width as usize));
        for row in p.data.chunks_exact(p.width as usize * 4) {
            let alphas = alphas.as_mut().and_then(Iterator::next);
            small.row_with(row, row.as_chunks::<4>().0.iter().all(|p| p[3] == 255), alphas);
        }
        small.finish()
    }

    /// The next row, BGRA. `opaque` when no pixel of it is transparent.
    pub fn row(&mut self, row: &[u8], opaque: bool) {
        self.row_with(row, opaque, None);
    }

    /// The next row, with the alphas of the file where they are not those of the row.
    pub fn row_with(&mut self, row: &[u8], opaque: bool, alphas: Option<&[u8]>) {
        debug_assert_eq!(row.len(), self.size.0 * 4);
        if self.taken == self.size.1 {
            return;
        }
        if alphas.is_some() && self.file_alpha.is_none() {
            // (up to here they were the same)
            let mut data = Vec::with_capacity(self.out.0 * self.out.1);
            data.extend(self.data.as_chunks::<4>().0.iter().map(|p| p[3]));
            let sums: Vec<u32> = self.sums.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
            self.file_alpha = Some(FileAlpha { line: vec![0; sums.len()], sums, data });
        }
        self.see_through |= !opaque;
        self.taken += 1;
        if self.across.is_empty() {
            self.data.extend_from_slice(row);
            if let Some(file) = &mut self.file_alpha {
                match alphas {
                    Some(alphas) => file.data.extend_from_slice(alphas),
                    None => file.data.extend(row.as_chunks::<4>().0.iter().map(|p| p[3])),
                }
            }
            return;
        }
        let row = if opaque {
            row
        } else {
            self.covered.clear();
            self.covered.extend_from_slice(row);
            for p in self.covered.as_chunks_mut::<4>().0 {
                let a = u32::from(p[3]);
                if a < 255 {
                    (p[0], p[1], p[2]) = (over_255(u32::from(p[0]) * a), over_255(u32::from(p[1]) * a), over_255(u32::from(p[2]) * a));
                }
            }
            &self.covered
        };
        let samples = row.as_chunks::<4>().0;
        for (to, span) in self.line.as_chunks_mut::<4>().0.iter_mut().zip(&self.across) {
            let mut sum = [0u32; 4];
            for (sample, share) in samples[span.first..].iter().zip(&span.shares) {
                for (sum, v) in sum.iter_mut().zip(sample) {
                    *sum += u32::from(*v) * share;
                }
            }
            // (16 bits stay, so that a share of the row fits beside them)
            *to = sum.map(|v| v >> 6);
        }
        if let Some(file) = &mut self.file_alpha {
            match alphas {
                Some(alphas) => file.line.iter_mut().zip(&self.across).for_each(|(to, span)| {
                    *to = alphas[span.first..].iter().zip(&span.shares).map(|(v, share)| u32::from(*v) * share).sum::<u32>() >> 6;
                }),
                None => file.line.iter_mut().zip(self.line.as_chunks::<4>().0).for_each(|(to, p)| *to = p[3]),
            }
        }
        let y = self.taken - 1;
        // a row on the border of two lines belongs to both
        while let Some(span) = self.down.get(self.made).filter(|s| s.first <= y) {
            let share = span.shares[y - span.first];
            self.sums.iter_mut().zip(&self.line).for_each(|(sum, v)| *sum += v * share);
            if let Some(file) = &mut self.file_alpha {
                file.sums.iter_mut().zip(&file.line).for_each(|(sum, v)| *sum += v * share);
            }
            if y + 1 < span.first + span.shares.len() {
                break;
            }
            self.finish_line();
        }
    }

    fn finish_line(&mut self) {
        let byte = |v: u32| ((v + (1 << 21)) >> 22) as u8;
        for p in self.sums.as_chunks::<4>().0 {
            let a = byte(p[3]);
            self.data.extend_from_slice(&match a {
                255 => [byte(p[0]), byte(p[1]), byte(p[2]), 255],
                0 => [0; 4],
                _ => {
                    let whole = u64::from(p[3]);
                    let c = |v: u32| ((u64::from(v) * 255 + whole / 2) / whole).min(255) as u8;
                    [c(p[0]), c(p[1]), c(p[2]), a]
                }
            });
        }
        self.sums.fill(0);
        if let Some(file) = &mut self.file_alpha {
            file.data.extend(file.sums.iter().map(|v| byte(*v)));
            file.sums.fill(0);
        }
        self.made += 1;
    }

    /// The picture, when all its rows came.
    pub fn finish(self) -> Option<Small> {
        let Shrink { size, out, taken, data, see_through, file_alpha, .. } = self;
        let whole = taken == size.1 && data.len() == out.0 * out.1 * 4;
        whole.then(|| Small { pixels: Bgra { width: out.0 as u32, height: out.1 as u32, data }, file_alpha: file_alpha.map(|f| f.data), size: (size.0 as u32, size.1 as u32), see_through })
    }
}

fn over_255(v: u32) -> u8 {
    ((v + 127) / 255) as u8
}

/// A PNG, 8 or 16 bits, of any colours.
pub(super) fn png(bytes: &[u8], max_side: u32, unwanted: &AtomicBool) -> Result<Small, No> {
    use png::{BitDepth, ColorType, Decoder, Limits, Transformations};
    let mut decoder = Decoder::new_with_limits(Cursor::new(bytes), Limits { bytes: 512 << 20 });
    decoder.set_ignore_text_chunk(true);
    decoder.set_transformations(Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(|_| No::Broken)?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    // (a photo's notes may say that it lies on its side)
    if info.interlaced || info.exif_metadata.is_some() {
        return Err(No::NotThisWay);
    }
    let (colour, depth) = reader.output_color_type();
    let wide = match depth {
        BitDepth::Eight => false,
        BitDepth::Sixteen => true,
        _ => return Err(No::NotThisWay),
    };
    let mut small = Shrink::new((w, h), max_side);
    let mut line = vec![255u8; w as usize * 4];
    let mut narrow = vec![];
    for _ in 0..h {
        if unwanted.load(Ordering::Relaxed) {
            return Err(No::Broken);
        }
        let row = reader.next_row().map_err(|_| No::Broken)?.ok_or(No::Broken)?;
        let mut row = row.data();
        if wide {
            // (rounded, as the usual way does it, and not cut off)
            narrow.clear();
            narrow.extend(row.as_chunks::<2>().0.iter().map(|b| ((u32::from(u16::from_be_bytes(*b)) + 128) / 257) as u8));
            row = &narrow;
        }
        let to = line.as_chunks_mut::<4>().0;
        let mut least = 255u8;
        match colour {
            ColorType::Rgb => to.iter_mut().zip(row.as_chunks::<3>().0).for_each(|(o, p)| *o = [p[2], p[1], p[0], 255]),
            ColorType::Rgba => to.iter_mut().zip(row.as_chunks::<4>().0).for_each(|(o, p)| {
                *o = [p[2], p[1], p[0], p[3]];
                least &= p[3];
            }),
            ColorType::Grayscale => to.iter_mut().zip(row).for_each(|(o, p)| *o = [*p, *p, *p, 255]),
            ColorType::GrayscaleAlpha => to.iter_mut().zip(row.as_chunks::<2>().0).for_each(|(o, p)| {
                *o = [p[0], p[0], p[0], p[1]];
                least &= p[1];
            }),
            ColorType::Indexed => return Err(No::NotThisWay),
        }
        small.row(&line, least == 255);
    }
    small.finish().ok_or(No::Broken)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shrunk(size: (u32, u32), max_side: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Small {
        let mut s = Shrink::new(size, max_side);
        for y in 0..size.1 {
            let row: Vec<u8> = (0..size.0).flat_map(|x| pixel(x, y)).collect();
            s.row(&row, row.chunks(4).all(|p| p[3] == 255));
        }
        s.finish().unwrap()
    }

    #[test]
    fn the_shares_of_a_pixel_are_always_a_whole() {
        for (size, out) in [(3840, 1920), (3840, 2560), (2160, 1440), (2160, 1013), (7, 3), (8192, 16), (5, 5), (1000, 999)] {
            let spans = spans(size, out);
            assert_eq!((spans.len(), spans[0].first), (out, 0));
            assert!(spans.iter().all(|s| s.shares.iter().sum::<u32>() == WHOLE), "{size} to {out}");
            let last = &spans[out - 1];
            assert_eq!(last.first + last.shares.len(), size, "{size} to {out}");
        }
    }

    #[test]
    fn a_plain_colour_stays_what_it_is_in_every_size() {
        for size in [(300, 200), (301, 199), (64, 480)] {
            for side in [500, 299, 200, 150, 77, 16] {
                let s = shrunk(size, side, |_, _| [10, 200, 255, 255]);
                assert_eq!((s.pixels.width, s.pixels.height), fit(size.0, size.1, side));
                assert!(s.pixels.data.chunks(4).all(|p| p == [10, 200, 255, 255]), "{size:?} {side}");
                assert!(!s.see_through);
            }
        }
    }

    #[test]
    fn every_pixel_is_the_mean_of_what_it_covers() {
        let s = shrunk((6, 2), 4, |x, _| [if x % 3 == 0 { 0 } else { 240 }, 0, 0, 255]);
        // six samples in four pixels: one and a half each; two rows in one line (4 × 1.33 is one line high)
        assert_eq!((s.pixels.width, s.pixels.height), (4, 1));
        assert_eq!(s.pixels.data.chunks(4).map(|p| p[0]).collect::<Vec<_>>(), [80, 240, 80, 240]);
    }

    #[test]
    fn what_cannot_be_seen_does_not_colour_what_can() {
        // white, and beside it a fully transparent green
        let s = shrunk((4, 4), 2, |x, _| if x % 2 == 0 { [255, 255, 255, 255] } else { [0, 255, 0, 0] });
        assert!(s.see_through);
        assert!(s.pixels.data.chunks(4).all(|p| p == [255, 255, 255, 128]), "{:?}", s.pixels.data);
    }
}
