//! Pictures on a model, and how a pixel of one is read.
use rf_win::{look::decode, thumbs::Bgra};
use super::read_all;
use std::{hash::{DefaultHasher, Hash, Hasher}, path::PathBuf, sync::{Mutex, atomic::AtomicBool}};

/// (a number made from the bytes stands before them: whether two pictures are the same is asked for every pair of them)
#[derive(PartialEq)]
pub enum Source { File(PathBuf), Bytes(u64, Vec<u8>) }

impl Source {
    pub fn bytes(bytes: Vec<u8>) -> Self {
        let mut hash = DefaultHasher::new();
        bytes.hash(&mut hash);
        Self::Bytes(hash.finish(), bytes)
    }
}

/// A picture and its halves down to one pixel: a texture seen from far away is read from a small one, or it would flicker.
pub struct Texture {
    levels: Vec<Bgra>,
    /// Its alpha says what is there and what is not (leaves, a grille), and is no other data that somebody keeps in it.
    pub cutout: bool,
    /// It has an alpha at all.
    pub alpha: bool,
}

impl Texture {
    pub fn load(source: &Source, max_side: u32, closed: &AtomicBool) -> Option<Self> {
        let decoded = match source {
            Source::File(path) => {
                let file = std::fs::File::open(path).ok()?;
                let size = file.metadata().ok()?.len();
                if size > decode::TEXTURE_FILE as u64 { return None; }
                // (several are read side by side, but only one large file at a time)
                static LARGE: Mutex<()> = Mutex::new(());
                let _turn = (size > 32<<20).then(|| LARGE.lock().unwrap_or_else(|e| e.into_inner()));
                decode::decode_texture(&read_all(file, size, size, closed).ok()?, max_side)
            }
            Source::Bytes(_, bytes) => decode::decode_texture(bytes, max_side),
        }.ok()?;
        let first = decoded.frames.into_iter().next()?.0;
        // (a picture of no width would have no first pixel to repeat)
        if first.data.is_empty() || first.data.len() != first.width as usize*first.height as usize*4 { return None; }
        let (mut none, mut some, mut all) = (0, 0, 0);
        for p in first.data.chunks_exact(4) { match p[3] { 0..32 => none += 1, 32..224 => some += 1, _ => all += 1 } }
        let (alpha, cutout) = (none+some > 0, none*100 > all && some*10 < all);
        let mut levels = vec![first];
        while let Some(last) = levels.last().filter(|l| l.width > 1 || l.height > 1) { levels.push(half(last)); }
        Some(Self { levels, cutout, alpha })
    }

    pub fn bytes(&self) -> usize { self.levels.iter().map(|l| l.data.len()).sum() }

    /// The level for a triangle that shows `area` of the picture (1: the whole of it) on that many pixels. One that is smaller
    /// than a pixel counts as one: in a smaller level it would take the colour of what lies around it, which behind leaves is often black.
    pub fn level(&self, area: f32, pixels: f32) -> &Bgra {
        let texels = area*self.levels[0].width as f32*self.levels[0].height as f32/pixels.max(1.);
        let level = (texels.max(1.).log2()*0.5+0.4) as usize;
        &self.levels[level.min(self.levels.len()-1)]
    }
}

/// What cannot be seen gives no colour: around cut-out leaves it is often black.
pub fn half(from: &Bgra) -> Bgra {
    let (w, h) = (from.width as usize, from.height as usize);
    let (width, height) = ((w/2).max(1), (h/2).max(1));
    let mut data = Vec::with_capacity(width*height*4);
    for y in 0..height {
        let (one, two) = ((y*2).min(h-1)*w, (y*2+1).min(h-1)*w);
        for x in 0..width {
            let (l, r) = ((x*2).min(w-1), (x*2+1).min(w-1));
            let four = [one+l,one+r,two+l,two+r].map(|i| &from.data[i*4..i*4+4]);
            let alpha: u32 = four.iter().map(|p| p[3] as u32).sum();
            for k in 0..3 {
                data.push(match alpha {
                    0 | 1020 => four.iter().map(|p| p[k] as u32).sum::<u32>()/4,
                    _ => four.iter().map(|p| p[k] as u32*p[3] as u32).sum::<u32>()/alpha,
                } as u8);
            }
            data.push((alpha/4) as u8);
        }
    }
    Bgra { width: width as u32, height: height as u32, data }
}

/// The four pixels around a place and their shares, in 256ths. The picture repeats in all directions.
#[inline(always)]
fn around(level: &Bgra, u: f32, v: f32) -> [(usize, u32); 4] {
    let place = |v: f32, n: u32| {
        let at = ((v-v.floor())*(n*256) as f32) as u32 + n*256 - 128;
        ((at>>8)%n, ((at>>8)+1)%n, at&255)
    };
    let ((l,r,x), (t,b,y)) = (place(u,level.width), place(v,level.height));
    let at = |x: u32, y: u32| (y as usize*level.width as usize+x as usize)*4;
    [(at(l,t),(256-x)*(256-y)), (at(r,t),x*(256-y)), (at(l,b),(256-x)*y), (at(r,b),x*y)]
}

/// Red, green and blue as linear light. (The four pixels are mixed before the curve is undone: a third of the work, and the
/// difference cannot be seen between neighbours.)
#[inline(always)]
pub fn color(level: &Bgra, u: f32, v: f32) -> [f32; 3] {
    static LINEAR: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| std::array::from_fn(|i| {
        let v = i as f32/255.;
        if v <= 0.04045 { v/12.92 } else { ((v+0.055)/1.055).powf(2.4) }
    }));
    let four = around(level,u,v);
    let linear = &*LINEAR;
    [2,1,0].map(|k| linear[(four.iter().map(|&(i,s)| level.data[i+k] as u32*s).sum::<u32>()>>16) as usize & 255])
}

/// How much of the surface is there, 0 to 1: the alpha, or the brightness of a picture that has none.
#[inline(always)]
pub fn alpha(level: &Bgra, own: bool, u: f32, v: f32) -> f32 {
    around(level,u,v).iter().map(|&(i,s)| level.data[i+if own { 3 } else { 1 }] as u32*s).sum::<u32>() as f32 / 16_711_680.
}
