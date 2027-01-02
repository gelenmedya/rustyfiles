//! Frames of an OpenEXR sequence for playing, one thread each: a strip is unpacked, its half floats become the screen's bytes by a table,
//! and the rows go into the size the film is shown in. Everything the ordinary reader ([`exr`]) shows as light looks the same here; what
//! is rarer (tiles, other layers, subsampled colours) is left to it.

use std::io::Cursor;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use ::exr::block::chunk::Chunk;
use ::exr::meta::{BlockDescription, MetaData};
use ::exr::prelude::{SampleType, f16};

use super::rows::{No, Shrink, Small};
use crate::look::decode::{alpha_byte, cover, srgb_byte};
use crate::look::exr::{self, Kind};

/// All there is to know about a half float, by its bits: there are only 65,536 of them.
struct Halves {
    light: Vec<f32>,
    /// The screen's byte for so much light, and the byte of an alpha.
    screen: Vec<u8>,
    alpha: Vec<u8>,
}

static HALVES: LazyLock<Halves> = LazyLock::new(|| {
    let light: Vec<f32> = (0..=u16::MAX).map(|b| f16::from_bits(b).to_f32()).collect();
    let screen = light.iter().map(|v| srgb_byte(*v)).collect();
    let alpha = light.iter().map(|v| alpha_byte(*v)).collect();
    Halves { light, screen, alpha }
});

/// A channel's samples in one row, as they lie in the unpacked strip.
#[derive(Clone, Copy)]
enum Samples<'a> {
    Half(&'a [[u8; 2]]),
    Float(&'a [[u8; 4]]),
}

impl Samples<'_> {
    fn light(self, x: usize) -> f32 {
        match self {
            Samples::Half(s) => HALVES.light[usize::from(u16::from_ne_bytes(s[x]))],
            Samples::Float(s) => f32::from_ne_bytes(s[x]),
        }
    }

    /// Writes this channel's bytes into place `at` of every pixel.
    fn put(self, to: &mut [[u8; 4]], at: usize, half: &[u8], float: fn(f32) -> u8) {
        match self {
            Samples::Half(s) => {
                let half: &[u8; 1 << 16] = half.try_into().expect("a byte for every half float");
                to.iter_mut().zip(s).for_each(|(p, b)| p[at] = half[usize::from(u16::from_ne_bytes(*b))]);
            }
            Samples::Float(s) => to.iter_mut().zip(s).for_each(|(p, b)| p[at] = float(f32::from_ne_bytes(*b))),
        }
    }
}

/// One row as BGRA; whether no pixel of it is transparent.
fn row(to: &mut [[u8; 4]], colours: [Samples; 3], alpha: Option<Samples>) -> bool {
    let tables = &*HALVES;
    for (at, c) in [2, 1, 0].into_iter().zip(colours) {
        c.put(to, at, &tables.screen, srgb_byte);
    }
    let Some(alpha) = alpha else {
        to.iter_mut().for_each(|p| p[3] = 255);
        return true;
    };
    alpha.put(to, 3, &tables.alpha, alpha_byte);
    if to.iter().fold(255, |least, p| least & p[3]) == 255 {
        return true;
    }
    // The colours in the file are multiplied by the alpha, the ones on the screen are not. (Where nothing is, nothing has to be done, and
    // in most rows with an alpha that is nearly everywhere.)
    let mut opaque = true;
    for (x, p) in to.iter_mut().enumerate() {
        if *p != [0; 4] && !(alpha.light(x) >= 1.) {
            let [r, g, b] = colours.map(|c| c.light(x));
            let a = cover([r, g, b, alpha.light(x)]);
            let k = if a > 0. { 1. / a } else { 1. };
            *p = [srgb_byte(b * k), srgb_byte(g * k), srgb_byte(r * k), alpha_byte(a)];
        }
        opaque &= p[3] == 255;
    }
    opaque
}

/// Which part of a file the picture is in, and where in a row its channels are.
struct Plan {
    part: usize,
    /// The bytes before the channel in one pixel, and what it holds.
    picks: Vec<(usize, SampleType)>,
    bytes_per_pixel: usize,
}

/// The size of the picture, and whether [`read`] can read it.
pub(super) fn facts(bytes: &[u8]) -> Result<((u32, u32), bool), No> {
    let meta = exr::header_of(&mut Cursor::new(bytes)).map_err(|_| No::Broken)?;
    // (a file with nothing but named layers is a picture too: the first of them)
    let first = exr::list(&meta.headers).first().ok_or(No::Broken)?.part;
    let size = exr::shown_size(&meta.headers[first]).map_err(|_| No::Broken)?;
    Ok((size, plan(&meta).is_ok()))
}

fn plan(meta: &MetaData) -> Result<Plan, No> {
    let layers = exr::list(&meta.headers);
    let layer = layers.first().ok_or(No::Broken)?;
    let part = &meta.headers[layer.part];
    if layer.kind != Kind::Colour || !matches!(part.blocks, BlockDescription::ScanLines) || part.deep {
        return Err(No::NotThisWay);
    }
    let mut before = 0;
    let channels: Vec<(usize, SampleType, bool)> = part
        .channels
        .list
        .iter()
        .map(|c| {
            let at = before;
            before += c.sample_type.bytes_per_sample();
            (at, c.sample_type, (c.sampling.0, c.sampling.1) == (1, 1))
        })
        .collect();
    let picks: Vec<(usize, SampleType)> = layer.picks.iter().map(|&i| (channels[i].0, channels[i].1)).collect();
    let usual = channels.iter().all(|c| c.2) && picks.iter().all(|p| p.1 != SampleType::U32) && matches!(picks.len(), 1 | 3 | 4);
    if usual { Ok(Plan { part: layer.part, picks, bytes_per_pixel: before }) } else { Err(No::NotThisWay) }
}

pub(super) fn read(bytes: &[u8], max_side: u32, unwanted: &AtomicBool) -> Result<Small, No> {
    let mut file = Cursor::new(bytes);
    let meta = exr::header_of(&mut file).map_err(|_| No::Broken)?;
    let Plan { part: number, picks, bytes_per_pixel } = plan(&meta)?;
    let part = &meta.headers[number];
    let (w, h) = exr::shown_size(part).map_err(|_| No::Broken)?;
    exr::block_bytes(part).map_err(|_| No::Broken)?;
    let strips = exr::table(&meta, number, &mut file, bytes.len() as u64).map_err(|_| No::Broken)?;

    // the file's rows and columns as they lie in the picture: a crop leaves some of it empty, an overscan has more than it
    let (data, shown) = (part.own_attributes.layer_position, part.shared_attributes.display_window.position);
    let (left, top) = (i64::from(data.0) - i64::from(shown.0), i64::from(data.1) - i64::from(shown.1));
    let wide = part.layer_size.0;
    let from = (-left).clamp(0, wide as i64) as usize;
    let to = (i64::from(w) - left).clamp(from as i64, wide as i64) as usize;
    let at = left.clamp(0, i64::from(w)) as usize;
    let nothing = [0, 0, 0, if picks.len() == 4 { 0 } else { 255 }];
    let empty = vec![nothing; w as usize];
    let full = to - from == w as usize;

    let mut small = Shrink::new((w, h), max_side);
    let mut line = empty.clone();
    let mut next = 0i64;
    let lines = part.compression.scan_lines_per_block();
    for (i, strip) in strips.into_iter().enumerate() {
        if unwanted.load(Ordering::Relaxed) {
            return Err(No::Broken);
        }
        let y = top + (i * lines) as i64;
        if y >= i64::from(h) || y + lines as i64 <= 0 {
            continue;
        }
        file.set_position(strip);
        let strip = Chunk::read(&mut file, &meta).map_err(|_| No::Broken)?;
        let strip = crate::look::exr_strips::unpack(strip, &meta).map_err(|_| No::Broken)?;
        if strip.index.layer != number || strip.index.pixel_position.1 != i * lines || strip.index.pixel_size.0 != wide {
            return Err(No::NotThisWay);
        }
        for (r, bytes) in strip.data.chunks_exact(wide * bytes_per_pixel).enumerate() {
            let y = y + r as i64;
            if y < 0 || y >= i64::from(h) {
                continue;
            }
            while next < y {
                small.row(empty.as_flattened(), nothing[3] == 255);
                next += 1;
            }
            let channel = |(before, kind): (usize, SampleType)| {
                let bytes = &bytes[wide * before..][..wide * kind.bytes_per_sample()];
                match kind {
                    SampleType::F16 => Samples::Half(&bytes.as_chunks().0[from..to]),
                    _ => Samples::Float(&bytes.as_chunks().0[from..to]),
                }
            };
            let colours = if picks.len() == 1 { [channel(picks[0]); 3] } else { [channel(picks[0]), channel(picks[1]), channel(picks[2])] };
            let opaque = row(&mut line[at..at + (to - from)], colours, picks.get(3).map(|p| channel(*p)));
            small.row(line.as_flattened(), opaque && (full || nothing[3] == 255));
            next += 1;
        }
    }
    while next < i64::from(h) {
        small.row(empty.as_flattened(), nothing[3] == 255);
        next += 1;
    }
    small.finish().ok_or(No::Broken)
}

#[cfg(test)]
mod tests {
    use ::exr::prelude::*;

    use super::*;
    use crate::look::exr::tests::{ZIP, part, save};
    use crate::look::exr::{Request, read_in};

    const SIZE: (usize, usize) = (97, 61);

    /// Values of every kind there is in a render: dark, bright, beyond white, below zero.
    fn noise(seed: u32, most: f32) -> Vec<f32> {
        (0..(SIZE.0 * SIZE.1) as u32).map(|i| ((i * 7919 + seed * 104_729) % 1009) as f32 / 1009. * most - 0.05).collect()
    }

    fn half(v: Vec<f32>) -> FlatSamples {
        FlatSamples::F16(v.into_iter().map(f16::from_f32).collect())
    }

    /// With an alpha the colours are multiplied by it, as in every render.
    fn channels(names: &'static str, kind: fn(Vec<f32>) -> FlatSamples) -> Vec<(&'static str, FlatSamples)> {
        let alpha: Vec<f32> = noise(9, 1.5).into_iter().map(|a| a.clamp(0., 1.)).collect();
        let one = |i: usize| match &names[i..=i] {
            "A" => ("A", kind(alpha.clone())),
            c if names.contains('A') => (["R", "G", "B"]["RGB".find(c).unwrap()], kind(noise(i as u32, 2.).iter().zip(&alpha).map(|(v, a)| v * a).collect())),
            c => (["R", "G", "B", "Y"]["RGBY".find(c).unwrap()], kind(noise(i as u32, 2.))),
        };
        (0..names.len()).map(one).collect()
    }

    fn file(name: &str, shown: IntegerBounds, parts: Vec<Layer<AnyChannels<FlatSamples>>>) -> Vec<u8> {
        let path = save(&format!("film-{name}"), shown, parts);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        bytes
    }

    fn film(bytes: &[u8], max_side: u32) -> std::result::Result<Small, No> {
        super::read(bytes, max_side, &AtomicBool::new(false))
    }

    /// The film's picture is, byte for byte, the one that is shown when it stands.
    fn same_as_standing(what: &str, bytes: &[u8]) {
        let still = read_in(bytes, &Request { layer: None, max_side: 4096, threads: 1, range: None, cancel: None }).unwrap().0;
        let film = film(bytes, 4096).unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(film.size, (still.width, still.height), "{what}");
        let (a, b) = (&film.pixels.data, &still.frames[0].0.data);
        let differs = a.chunks(4).zip(b.chunks(4)).position(|(a, b)| a != b && (a[3], b[3]) != (0, 0));
        assert!(a.len() == b.len() && differs.is_none(), "{what}: at {differs:?}");
        assert_eq!(film.see_through, b.chunks(4).any(|p| p[3] < 255), "{what}");
        assert_eq!(facts(bytes), Ok((film.size, true)), "{what}");
    }

    /// A strip that says it unpacks to terabytes: before `exr_strips` such a frame ended the program.
    #[test]
    fn a_strip_that_asks_for_terabytes_is_a_damaged_frame() {
        let encoding = Encoding { compression: Compression::DWAA(None), ..ZIP };
        let good = file("terabytes", IntegerBounds::from_dimensions(SIZE), vec![part("", SIZE, encoding, channels("RGB", half))]);
        assert!(film(&good, 64).is_ok());
        let mut head = Cursor::new(&good[..]);
        let meta = exr::header_of(&mut head).unwrap();
        let first = exr::table(&meta, 0, &mut head, good.len() as u64).unwrap()[0] as usize;
        // (its line and its length come first, then a version and the sizes)
        let mut bad = good;
        bad[first + 16..][..8].copy_from_slice(&(1u64 << 44).to_le_bytes());
        assert!(matches!(film(&bad, 64), Err(No::Broken)));
    }

    #[test]
    fn a_frame_plays_as_it_stands() {
        let whole = IntegerBounds::from_dimensions(SIZE);
        use Compression::*;
        for compression in [Uncompressed, RLE, ZIP1, ZIP16, PIZ, PXR24, B44, B44A, DWAA(None), DWAB(None)] {
            for names in ["RGB", "RGBA", "Y"] {
                let encoding = Encoding { compression, ..ZIP };
                for (kind, make) in [("half", half as fn(_) -> _), ("float", FlatSamples::F32 as fn(_) -> _)] {
                    let bytes = file("kinds", whole, vec![part("", SIZE, encoding, channels(names, make))]);
                    same_as_standing(&format!("{compression:?} {names} {kind}"), &bytes);
                }
            }
        }
        // a glow: colour where the alpha is nothing, or less than the colour
        for alpha in [vec![0.; SIZE.0 * SIZE.1], noise(9, 0.3)] {
            let mut glow = channels("RGB", half);
            glow.push(("A", half(alpha)));
            same_as_standing("a glow", &file("glow", whole, vec![part("", SIZE, ZIP, glow)]));
        }
        // other layers and other channels between the ones that are shown
        let mut many = channels("RGBA", half);
        many.extend([("Z", FlatSamples::F32(noise(20, 50.))), ("N.X", half(noise(21, 1.))), ("AO", half(noise(22, 1.)))]);
        same_as_standing("among other channels", &file("many", whole, vec![part("", SIZE, ZIP, many)]));
        let parts = vec![part("depth", SIZE, ZIP, vec![("Z", FlatSamples::F32(noise(3, 9.)))]), part("beauty", SIZE, ZIP, channels("RGB", half))];
        same_as_standing("the second part", &file("parts", whole, parts));
    }

    #[test]
    fn a_crop_and_an_overscan_play_as_they_stand() {
        for (what, corner, shown) in [
            ("crop", (20, 10), IntegerBounds::new((0, 0), (200, 100))),
            ("overscan", (0, 0), IntegerBounds::new((8, 21), (60, 30))),
            ("half outside", (-30, 40), IntegerBounds::new((-5, 10), (90, 77))),
            ("elsewhere", (0, 0), IntegerBounds::new((500, 500), (40, 40))),
        ] {
            for names in ["RGB", "RGBA"] {
                let mut p = part("", SIZE, ZIP, channels(names, half));
                p.attributes.layer_position = corner.into();
                same_as_standing(&format!("{what} {names}"), &file("windows", shown, vec![p]));
            }
        }
    }

    #[test]
    fn a_bright_point_stays_as_bright_as_the_screen_makes_it() {
        // one sample 50 times as bright as white among black ones, four to a pixel: what is left of it is a quarter of white. The mean
        // of the light would be white four times as wide, and the picture would flash when it stops.
        let spot: Vec<f32> = (0..64).map(|i| if i == 0 { 50. } else { 0. }).collect();
        let channels = ["R", "G", "B"].map(|c| (c, half(spot.clone()))).to_vec();
        let bytes = file("spot", IntegerBounds::from_dimensions((8, 8)), vec![part("", (8, 8), ZIP, channels)]);
        let small = film(&bytes, 4).unwrap().pixels;
        assert_eq!((small.width, &small.data[..8]), (4, &[64, 64, 64, 255, 0, 0, 0, 255][..]));
    }

    #[test]
    fn what_it_cannot_read_is_left_to_the_usual_reader() {
        let whole = IntegerBounds::from_dimensions(SIZE);
        let tiles = Encoding { blocks: Blocks::Tiles((16, 16).into()), ..ZIP };
        for (what, p) in [
            ("tiles", part("", SIZE, tiles, channels("RGB", half))),
            ("depth", part("", SIZE, ZIP, vec![("Z", FlatSamples::F32(noise(1, 9.)))])),
        ] {
            let bytes = file("rare", whole, vec![p]);
            assert_eq!(film(&bytes, 64).err(), Some(No::NotThisWay), "{what}");
            assert_eq!(facts(&bytes), Ok(((97, 61), false)), "{what}");
        }
    }

    #[test]
    fn a_frame_not_written_to_its_end_is_broken() {
        let bytes = file("cut", IntegerBounds::from_dimensions(SIZE), vec![part("", SIZE, ZIP, channels("RGBA", half))]);
        for len in [0, 3, 100, bytes.len() / 2, bytes.len() - 1] {
            assert_eq!(film(&bytes[..len], 64).err(), Some(No::Broken), "{len} bytes");
        }
        assert_eq!(super::read(&bytes, 64, &AtomicBool::new(true)).err(), Some(No::Broken), "given up");
    }
}
