//! A few channels of a packed strip of an OpenEXR file, without unpacking the others.
//!
//! WHY: Nuke and most renderers write all the layers of a render into one part, and there a strip has every channel of its lines. The
//! `exr` crate unpacks all of them. For a film that is most of the time: of a 4K frame with twenty layers one is shown, and nineteen
//! are made only to be thrown away.
//!
//! What comes out is, bit for bit, what the crate gives. Whatever is not as it should be (a length, a count, a kind this does not
//! know) makes the answer `None`, and the strip is left to the crate, which reads it or says what is wrong with it. So nothing here
//! may trust a number from the file: no memory is asked for by one that was not compared with the size of the strip, and nothing is
//! indexed by one.
//!
//! What is skipped is not looked at either: damage inside another layer goes unnoticed.

mod dwa;
mod huffman;
mod piz;

use ::exr::prelude::{Compression, SampleType};
use flate2::{Decompress, FlushDecompress, Status};

/// A channel as the header has it.
pub(super) struct Channel {
    pub name: String,
    pub kind: SampleType,
    pub quantize_linearly: bool,
}

impl Channel {
    fn size(&self) -> usize {
        self.kind.bytes_per_sample()
    }
}

/// What is asked of a strip. All its channels have a sample for every pixel.
pub(super) struct Strip<'a> {
    pub compression: Compression,
    pub width: usize,
    pub height: usize,
    pub channels: &'a [Channel],
    /// Which channels, each at most once.
    pub wanted: &'a [usize],
}

impl Strip<'_> {
    fn pixels(&self) -> usize {
        self.width * self.height
    }

    /// The bytes of a channel in the unpacked strip.
    fn bytes(&self, channel: usize) -> usize {
        self.pixels() * self.channels[channel].size()
    }
}

/// The memory it works in, about 0.6 MB, kept from one strip to the next.
pub(super) struct Room {
    inflate: Inflate,
    bytes: Vec<u8>,
    more_bytes: Vec<u8>,
    numbers: Vec<u16>,
    huffman: huffman::Decoder,
}

impl Room {
    fn new() -> Room {
        Room { inflate: Inflate::new(), bytes: vec![], more_bytes: vec![], numbers: vec![], huffman: huffman::Decoder::new() }
    }
}

/// Puts every wanted channel into an `out` of its own, one line after another, the bytes as [`::exr`] gives them.
///
/// `strip` has been measured against the largest one that is read at all (see `block_bytes`). `room` is made by the first strip that
/// needs it.
pub(super) fn unpack(packed: &[u8], strip: &Strip, room: &mut Option<Room>, out: &mut Vec<Vec<u8>>) -> Option<()> {
    let unpack = match strip.compression {
        Compression::DWAA(_) | Compression::DWAB(_) => dwa::unpack,
        Compression::PIZ => piz::unpack,
        _ => return None,
    };
    let twice = strip.wanted.iter().enumerate().any(|(i, w)| strip.wanted[..i].contains(w));
    let whole: usize = (0..strip.channels.len()).map(|c| strip.bytes(c)).sum();
    // (a strip that did not get smaller lies in the file as it is; a machine that turns its numbers around is not for here)
    if twice || packed.is_empty() || packed.len() >= whole || cfg!(target_endian = "big") {
        return None;
    }
    out.resize_with(strip.wanted.len(), Vec::new);
    for (out, &channel) in out.iter_mut().zip(strip.wanted) {
        out.resize(strip.bytes(channel), 0);
    }
    unpack(packed, strip, room.get_or_insert_with(Room::new), out)
}

/// Unpacks a zlib stream piece by piece.
struct Inflate {
    state: Decompress,
    /// Small enough to stay in the processor's cache: what is not wanted never gets to the memory.
    piece: Vec<u8>,
}

impl Inflate {
    fn new() -> Inflate {
        Inflate { state: Decompress::new(true), piece: vec![0; 256 << 10] }
    }

    /// Hands `take` the first `until` bytes in order, each piece with its place. A stream with `whole` bytes that is unpacked to its
    /// end has to end there, with the right checksum.
    fn read(&mut self, packed: &[u8], until: usize, whole: usize, mut take: impl FnMut(usize, &[u8])) -> Option<()> {
        self.state.reset(true);
        let mut at = 0;
        while at < until {
            let most = self.piece.len().min(until - at);
            let rest = packed.get(usize::try_from(self.state.total_in()).ok()?..)?;
            self.state.decompress(rest, &mut self.piece[..most], FlushDecompress::None).ok()?;
            let n = usize::try_from(self.state.total_out()).ok()? - at;
            if n == 0 {
                return None;
            }
            take(at, &self.piece[..n]);
            at += n;
        }
        if until == whole {
            // (the end and the checksum are read when more is asked for)
            let rest = packed.get(usize::try_from(self.state.total_in()).ok()?..)?;
            let end = self.state.decompress(rest, &mut self.piece[..1], FlushDecompress::None).ok()?;
            if end != Status::StreamEnd || self.state.total_out() != whole as u64 {
                return None;
            }
        }
        Some(())
    }
}

/// Puts the low and the high bytes of numbers together, which are packed apart from each other.
fn join(low: &[u8], high: &[u8], out: &mut [u8]) {
    out.as_chunks_mut::<2>().0.iter_mut().zip(low.iter().zip(high)).for_each(|(out, (l, h))| *out = [*l, *h]);
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ::exr::block::UncompressedBlock;
    use ::exr::block::chunk::{Chunk, CompressedBlock};
    use ::exr::meta::MetaData;
    use ::exr::prelude::*;

    use super::{Channel, unpack};

    /// Smooth like a picture (noise would not get smaller, and is then not packed at all), with some of everything else in it.
    fn numbers(seed: usize, (w, h): (usize, usize)) -> Vec<f32> {
        let value = |x: usize, y: usize| match (x + 3 * y + seed) % 211 {
            0 => 40.,
            1 => -0.3,
            2 => 1e-7,
            _ if (y + seed) % 23 < 9 => 0.25 * (seed % 3) as f32,
            n => ((x * (seed + 2)) as f32 / 17.).sin() * 0.4 + 0.5 + y as f32 * 0.01 + (n % 5) as f32 * 0.002,
        };
        (0..w * h).map(|i| value(i % w, i / w)).collect()
    }

    /// Layers of every kind in one part, as a compositing program writes them.
    fn file(size: (usize, usize), compression: Compression) -> Vec<u8> {
        let names = [
            "R half", "G half", "B half", "A half", "light.R float", "light.G float", "light.B float", "light.A float", "N.X half", "N.Y half", "N.Z half", "P.X float", "P.Y float", "P.Z float",
            "depth.Z float", "id.id uint", "mask.A uint", "odd.R half", "odd.B float", "ao.Y half", "zlast.R half", "zlast.G half", "zlast.B half", "zlast.BY linear",
        ];
        let channel = |(i, name): (usize, &str)| {
            let (name, kind) = name.split_once(' ').unwrap();
            let v = numbers(i, size);
            let samples = match kind {
                "float" => FlatSamples::F32(v),
                "uint" => FlatSamples::U32(v.into_iter().map(|v| (v * 9.) as u32).collect()),
                _ => FlatSamples::F16(v.into_iter().map(f16::from_f32).collect()),
            };
            AnyChannel { quantize_linearly: kind == "linear", ..AnyChannel::new(name, samples) }
        };
        let channels = AnyChannels::sort(names.into_iter().enumerate().map(channel).collect());
        let encoding = Encoding { compression, ..Encoding::SMALL_LOSSLESS };
        let mut bytes = Cursor::new(Vec::new());
        Image::from_layer(Layer::new(size, LayerAttributes::default(), encoding, channels)).write().to_buffered(&mut bytes).unwrap();
        bytes.into_inner()
    }

    struct Packed {
        meta: MetaData,
        channels: Vec<Channel>,
        /// With its width and height.
        strips: Vec<(Chunk, usize, usize)>,
    }

    fn packed(file: &[u8]) -> Packed {
        let mut file = Cursor::new(file);
        let meta = MetaData::read_from_buffered(&mut file, false).unwrap();
        let part = &meta.headers[0];
        file.set_position(file.position() + part.chunk_count as u64 * 8);
        let (size, lines) = (part.layer_size, part.compression.scan_lines_per_block());
        let strips = (0..part.chunk_count).map(|i| (Chunk::read(&mut file, &meta).unwrap(), size.0, lines.min(size.1 - i * lines))).collect();
        let channels = part.channels.list.iter().map(|c| Channel { name: c.name.to_string(), kind: c.sample_type, quantize_linearly: c.quantize_linearly }).collect();
        Packed { meta, channels, strips }
    }

    fn bytes(chunk: &Chunk) -> &Vec<u8> {
        let CompressedBlock::ScanLine(strip) = &chunk.compressed_block else { panic!("not a strip") };
        &strip.compressed_pixels_le
    }

    /// The same channels of the strip as the crate unpacks it.
    fn by_the_crate(chunk: Chunk, file: &Packed, (w, h): (usize, usize), wanted: &[usize]) -> Option<Vec<Vec<u8>>> {
        let all = UncompressedBlock::decompress_chunk(chunk, &file.meta, false).ok()?.data;
        let before = |c: usize| file.channels[..c].iter().map(Channel::size).sum::<usize>();
        let line = before(file.channels.len()) * w;
        let one = |&c: &usize| (0..h).flat_map(|y| &all[y * line + before(c) * w..][..w * file.channels[c].size()]).copied().collect();
        Some(wanted.iter().map(one).collect())
    }

    const OURS: [Compression; 3] = [Compression::DWAA(None), Compression::DWAB(None), Compression::PIZ];

    fn wanted(channels: &[Channel]) -> Vec<Vec<usize>> {
        let of = |names: &[&str]| names.iter().map(|n| channels.iter().position(|c| c.name == *n).unwrap()).collect();
        let layers = [&["R", "G", "B", "A"][..], &["light.R", "light.G", "light.B", "light.A"], &["N.X", "N.Y", "N.Z"], &["zlast.R", "zlast.G", "zlast.B"], &["odd.R", "odd.B"], &["P.Z", "depth.Z", "P.X"]];
        (0..channels.len()).map(|c| vec![c]).chain(layers.map(of)).chain([(0..channels.len()).rev().collect()]).collect()
    }

    #[test]
    fn a_layer_alone_is_the_same_as_among_the_others() {
        let mut room = None;
        for compression in OURS {
            for size in [(97, 61), (8, 8), (3, 5), (1, 40), (300, 32)] {
                let file = packed(&file(size, compression));
                let pixel: usize = file.channels.iter().map(Channel::size).sum();
                for (nr, (chunk, w, h)) in file.strips.iter().enumerate() {
                    // (what would not get smaller is in the file as it is, and there is nothing to unpack)
                    if bytes(chunk).len() == w * h * pixel {
                        assert!(w * h <= 64, "{compression:?} {size:?}, strip {nr} is not packed");
                        continue;
                    }
                    for wanted in wanted(&file.channels) {
                        let what = format!("{compression:?} {size:?}, strip {nr}, channels {wanted:?}");
                        let ask = super::Strip { compression, width: *w, height: *h, channels: &file.channels, wanted: &wanted };
                        let mut out = vec![vec![1; 7]; 9];
                        unpack(bytes(chunk), &ask, &mut room, &mut out).unwrap_or_else(|| panic!("{what}: left to the crate"));
                        assert!(out == by_the_crate(chunk.clone(), &file, (*w, *h), &wanted).unwrap(), "{what}");
                    }
                }
            }
        }
    }

    /// The numbers at the beginning of a strip say how long everything in it is. In a damaged file they can come to terabytes, and memory
    /// that cannot be had ends the program.
    #[test]
    fn a_strip_that_asks_for_terabytes_gets_no_more_than_its_size() {
        for compression in OURS {
            let file = packed(&file((61, 33), compression));
            let (chunk, w, h) = &file.strips[0];
            let whole = w * h * file.channels.iter().map(Channel::size).sum::<usize>();
            let wanted: Vec<usize> = (0..file.channels.len()).collect();
            let ask = super::Strip { compression, width: *w, height: *h, channels: &file.channels, wanted: &wanted };
            for at in 0..200 {
                for lie in [1 << 44, u64::MAX] {
                    let mut bad = bytes(chunk).clone();
                    bad[at..at + 8].copy_from_slice(&lie.to_le_bytes());
                    let (mut room, mut out) = (None, Vec::new());
                    let read = unpack(&bad, &ask, &mut room, &mut out).is_some();
                    // (DWA begins with a version and nine sizes)
                    let is_size = compression != Compression::PIZ && (8..80).contains(&at) && at % 8 == 0;
                    assert!(!(read && is_size), "{compression:?}, {lie} at {at}");
                    let room = room.unwrap();
                    let taken = room.bytes.capacity() + room.more_bytes.capacity() + room.numbers.capacity() * 2 + out.iter().map(Vec::capacity).sum::<usize>();
                    assert!(taken <= whole * 6 + (1 << 20), "{compression:?}, {lie} at {at}: {taken} bytes for a strip of {whole}");
                }
            }
        }
    }

    #[test]
    fn a_damaged_strip_is_left_to_the_crate_or_read_as_it_reads_it() {
        let mut room = None;
        let mut random = 1u64;
        let mut next = |below: usize| {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (random >> 33) as usize % below
        };
        for compression in OURS {
            let file = packed(&file((61, 33), compression));
            let (chunk, w, h) = &file.strips[0];
            let whole = bytes(chunk);
            let all: Vec<usize> = (0..file.channels.len()).collect();
            for round in 0..1000 {
                let mut bad = whole.clone();
                match round % 4 {
                    0 => bad.truncate(next(whole.len())),
                    1 => (0..=next(4)).for_each(|_| bad[next(whole.len())] = next(256) as u8),
                    // (the numbers at the beginning say how long everything is)
                    2 => bad[next(140)] ^= 1 << next(8),
                    _ => {
                        let (from, len) = (next(whole.len()), next(64));
                        bad[from..].iter_mut().take(len).for_each(|b| *b = [0, 255][round / 4 % 2]);
                    }
                }
                let wanted = if round % 3 == 0 { all.clone() } else { vec![next(all.len())] };
                let ask = super::Strip { compression, width: *w, height: *h, channels: &file.channels, wanted: &wanted };
                let mut out = Vec::new();
                if unpack(&bad, &ask, &mut room, &mut out).is_none() {
                    continue;
                }
                let mut chunk = chunk.clone();
                let CompressedBlock::ScanLine(strip) = &mut chunk.compressed_block else { panic!("not a strip") };
                strip.compressed_pixels_le = bad;
                match by_the_crate(chunk, &file, (*w, *h), &wanted) {
                    Some(right) => assert!(out == right, "{compression:?}, round {round}"),
                    // (what is not asked for is not looked at)
                    None => assert!(wanted.len() < all.len(), "{compression:?}, round {round}: the crate finds it damaged"),
                }
            }
        }
    }
}
