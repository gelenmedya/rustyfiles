use super::{Choice, Limits, Shown, Volume, choose, vdb::{self, Cell, Class, File, LEAF}};
use std::{collections::BTreeMap, io::{Cursor, Write}, sync::{Mutex, atomic::{AtomicBool, Ordering::Relaxed}}};

const LIMITS: Limits = Limits { cells: 1_000_000, triangles: 400_000 };

/// A file made here: how its values are packed and what is in it.
#[derive(Clone)]
struct Made { version: u32, packing: u32, half: bool, grids: Vec<Sheet>, creator: Option<&'static str>, note: Option<&'static str> }

#[derive(Clone)]
struct Sheet {
    name: &'static str,
    class: &'static str,
    kind: &'static str,
    map: Vec<u8>,
    background: f32,
    leaves: BTreeMap<Cell, ([f32; LEAF], [u64; 8])>,
    /// Blocks of 8 x 8 x 8 with one value, and whether they are in use.
    tiles: BTreeMap<Cell, (f32, bool)>,
}

fn put(out: &mut Vec<u8>, text: &str) { out.extend((text.len() as u32).to_le_bytes()); out.extend(text.as_bytes()); }

fn uniform(size: f64) -> Vec<u8> {
    let mut out = Vec::new();
    put(&mut out, "UniformScaleMap");
    for v in [size,size,1./size,1./size/size,0.5/size] { for _ in 0..3 { out.extend(v.to_le_bytes()); } }
    out
}

fn to_half(v: f32) -> [u8; 2] {
    let bits = v.to_bits();
    let sign = (bits>>16 & 0x8000) as u16;
    if v.abs() < 6.2e-5 { return sign.to_le_bytes(); }
    (sign | (((bits>>13) & 0x3_ffff) - (112<<10)) as u16).to_le_bytes()
}

/// Simple, but with repeats that overlap themselves.
fn to_lz4(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let more = |out: &mut Vec<u8>, mut n: usize| if n >= 15 { n -= 15; while n >= 255 { out.push(255); n -= 255; } out.push(n as u8); };
    let (mut from, mut at) = (0, 1);
    while at < b.len() {
        let run = b[at..].iter().take_while(|&&v| v == b[at-1]).count();
        // (the last bytes stand for themselves)
        if run < 8 || at+run+5 > b.len() { at += run.max(1); continue; }
        let n = at-from;
        out.push((n.min(15)<<4 | (run-4).min(15)) as u8);
        more(&mut out, n);
        out.extend(&b[from..at]);
        out.extend([1,0]);
        more(&mut out, run-4);
        at += run;
        from = at;
        at += 1;
    }
    let n = b.len()-from;
    out.push((n.min(15)<<4) as u8);
    more(&mut out, n);
    out.extend(&b[from..]);
    out
}

fn to_blosc(b: &[u8], size: usize) -> Vec<u8> {
    let count = b.len()/size;
    let mut sorted = Vec::new();
    for k in 0..size { for i in 0..count { sorted.push(b[i*size+k]); } }
    let parts = if b.len()/size >= 128 { size } else { 1 };
    let mut out = vec![2, 1, 1|1<<5, size as u8];
    for n in [b.len(), b.len(), 0, 20] { out.extend((n as u32).to_le_bytes()); }
    for part in sorted.chunks(b.len()/parts) {
        let packed = to_lz4(part);
        let packed = if packed.len() < part.len() { &packed[..] } else { part };
        out.extend((packed.len() as u32).to_le_bytes());
        out.extend(packed);
    }
    let all = out.len() as u32;
    out[12..16].copy_from_slice(&all.to_le_bytes());
    out
}

fn is(mask: &[u64], i: usize) -> bool { mask[i/64]>>(i%64) & 1 == 1 }

impl Made {
    fn new(grids: Vec<Sheet>) -> Self { Self { version: 224, packing: 6, half: false, grids, creator: None, note: None } }

    fn values(&self, sheet: &Sheet, values: &[f32], mask: &[u64], out: &mut Vec<u8>) {
        let one = |v: f32| -> Vec<u8> { v.to_le_bytes().repeat(if sheet.kind == "vec3s" { 3 } else { 1 }) };
        let mut kept = values.to_vec();
        if self.version >= 222 {
            let bg = sheet.background;
            let mut others: Vec<f32> = Vec::new();
            for (i, v) in values.iter().enumerate() { if !is(mask,i) && !others.contains(v) { others.push(*v); } }
            // the second of the two is where the bit is set
            let (form, first, second) = match others[..] {
                _ if self.packing&2 == 0 => (6, vec![], None),
                [] => (0, vec![], None),
                [a] if a == bg => (0, vec![], None),
                [a] if a == -bg => (1, vec![], None),
                [a] => (2, vec![a], None),
                [a,b] if a.abs() == bg && a == -b => (3, vec![], Some(bg)),
                [a,b] if a == bg || b == bg => (4, vec![if a == bg { b } else { a }], Some(bg)),
                [a,b] => (5, vec![a,b], Some(b)),
                _ => (6, vec![], None),
            };
            out.push(form);
            for v in first { out.extend(one(v)); }
            if let Some(second) = second {
                let mut bits = vec![0u8; values.len()/8];
                for (i, v) in values.iter().enumerate() { if !is(mask,i) && *v == second { bits[i/8] |= 1<<(i%8); } }
                out.extend(bits);
            }
            if form != 6 { kept = values.iter().enumerate().filter(|(i,_)| is(mask,*i)).map(|(_,v)| *v).collect(); }
        }
        let bytes: Vec<u8> = kept.iter().flat_map(|&v| if self.half { to_half(v).to_vec() } else { one(v) }).collect();
        if self.packing&5 == 0 { out.extend(bytes); return; }
        if self.half && kept.is_empty() { return; }
        let packed = if bytes.is_empty() { Vec::new() } else if self.packing&4 != 0 { to_blosc(&bytes, if self.half { 2 } else { 4 }) } else {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&bytes).unwrap();
            z.finish().unwrap()
        };
        if !packed.is_empty() && packed.len() < bytes.len() { out.extend((packed.len() as i64).to_le_bytes()); out.extend(packed); }
        else { out.extend((-(bytes.len() as i64)).to_le_bytes()); out.extend(bytes); }
    }

    /// The shape, then the values.
    fn tree(&self, sheet: &Sheet, out: &mut Vec<u8>) {
        let old = self.version < 222;
        let one = |v: f32| v.to_le_bytes().repeat(if sheet.kind == "vec3s" { 3 } else { 1 });
        let node = |at: Cell, bits: i32| at.map(|v| v>>bits<<bits);
        let all: Vec<Cell> = sheet.leaves.keys().chain(sheet.tiles.keys()).copied().collect();
        let mut tops: Vec<Cell> = all.iter().map(|&c| node(c,12)).collect();
        tops.sort(); tops.dedup();
        let place = |at: Cell, bits: i32, side: i32| { let [x,y,z] = at.map(|v| (v>>side & ((1<<bits)-1)) as usize); (x<<bits | y)<<bits | z };
        out.extend(1u32.to_le_bytes());
        out.extend(one(sheet.background));
        out.extend(0u32.to_le_bytes());
        out.extend((tops.len() as u32).to_le_bytes());
        let mut last = Vec::new();
        let write = |out: &mut Vec<u8>, m: &[u64]| for w in m { out.extend(w.to_le_bytes()); };
        let inner = |out: &mut Vec<u8>, children: &[u64], used: &[u64], values: &[f32]| {
            write(out, children);
            write(out, used);
            let values: Vec<f32> = values.iter().enumerate().filter(|(i,_)| !old || !is(children,*i)).map(|(_,v)| *v).collect();
            self.values(sheet, &values, used, out);
        };
        for top in tops {
            for v in top { out.extend(v.to_le_bytes()); }
            let mut below: Vec<Cell> = all.iter().filter(|c| node(**c,12) == top).map(|&c| node(c,7)).collect();
            below.sort_by_key(|&c| place(c,5,7)); below.dedup();
            let mut children = vec![0u64; 512];
            for &c in &below { let i = place(c,5,7); children[i/64] |= 1<<(i%64); }
            inner(out, &children, &vec![0; 512], &vec![sheet.background; 32768]);
            for mid in below {
                let (mut children, mut used, mut values) = (vec![0u64; 64], vec![0u64; 64], vec![sheet.background; 4096]);
                let mut leaves: Vec<_> = sheet.leaves.iter().filter(|(c,_)| node(**c,7) == mid).collect();
                leaves.sort_by_key(|(c,_)| place(**c,4,3));
                for (c, _) in &leaves { let i = place(**c,4,3); children[i/64] |= 1<<(i%64); }
                for (c, (v, on)) in sheet.tiles.iter().filter(|(c,_)| node(**c,7) == mid) {
                    let i = place(*c,4,3);
                    values[i] = *v;
                    if *on { used[i/64] |= 1<<(i%64); }
                }
                inner(out, &children, &used, &values);
                for (c, (values, mask)) in leaves {
                    write(out, mask);
                    write(&mut last, mask);
                    if old { for v in c { last.extend(v.to_le_bytes()); } last.push(1); }
                    self.values(sheet, values, mask, &mut last);
                }
            }
        }
        out.extend(last);
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(0x5644_4220u64.to_le_bytes());
        for v in [self.version, 9, 0] { out.extend(v.to_le_bytes()); }
        out.push(1);
        if self.version < 222 { out.push((self.packing&1) as u8); }
        out.extend([b'0'; 36]);
        out.extend((self.creator.is_some() as u32).to_le_bytes());
        if let Some(c) = self.creator { put(&mut out, "creator"); put(&mut out, "string"); put(&mut out, c); }
        out.extend((self.grids.len() as u32).to_le_bytes());
        for g in &self.grids {
            put(&mut out, g.name);
            put(&mut out, &format!("Tree_{}_5_4_3{}", g.kind, if self.half { "_HalfFloat" } else { "" }));
            put(&mut out, "");
            let places = out.len();
            out.extend([0; 24]);
            let start = out.len() as u64;
            if self.version >= 222 { out.extend(self.packing.to_le_bytes()); }
            out.extend((1+self.note.is_some() as u32).to_le_bytes());
            put(&mut out, "class"); put(&mut out, "string"); put(&mut out, g.class);
            if let Some(n) = self.note { put(&mut out, n); put(&mut out, "string"); put(&mut out, "1"); }
            out.extend(&g.map);
            self.tree(g, &mut out);
            let end = out.len() as u64;
            for (i, v) in [start,start,end].into_iter().enumerate() { out[places+i*8..][..8].copy_from_slice(&v.to_le_bytes()); }
        }
        out
    }
}

fn sheet(name: &'static str, class: &'static str, background: f32) -> Sheet {
    Sheet { name, class, kind: "float", map: uniform(0.1), background, leaves: BTreeMap::new(), tiles: BTreeMap::new() }
}

/// Every voxel of the leaves from `-n` up to `n` along each axis; None: not in use, with that value.
fn fill(sheet: &mut Sheet, n: i32, value: impl Fn(i32, i32, i32) -> Result<f32, f32>) {
    for x in -n..n { for y in -n..n { for z in -n..n {
        let at = [x*8,y*8,z*8];
        let (mut values, mut mask) = ([0.; LEAF], [0u64; 8]);
        for (i, v) in values.iter_mut().enumerate() {
            *v = match value(at[0]+(i>>6) as i32, at[1]+(i>>3&7) as i32, at[2]+(i&7) as i32) { Ok(v) => { mask[i/64] |= 1<<(i%64); v } Err(v) => v };
        }
        if mask != [0; 8] { sheet.leaves.insert(at, (values, mask)); } else if values[0] != sheet.background { sheet.tiles.insert(at, (values[0], false)); }
    } } }
}

fn long(x: i32, y: i32, z: i32) -> f32 { ((x*x+y*y+z*z) as f32).sqrt() }

/// A ball of smoke, denser in the middle.
fn puff(name: &'static str, r: f32) -> Sheet {
    let mut s = sheet(name, "fog volume", 0.);
    fill(&mut s, (r/8.) as i32+1, |x,y,z| { let d = 1.-long(x,y,z)/r; if d > 0. { Ok(d) } else { Err(0.) } });
    s
}

/// The distance to a ball, three voxels to both sides.
fn ball(r: f32) -> Sheet {
    let mut s = sheet("body", "level set", 3.);
    fill(&mut s, (r/8.) as i32+2, |x,y,z| { let d = long(x,y,z)-r; if d.abs() < 3. { Ok(d) } else { Err(3f32.copysign(d)) } });
    s
}

fn open(bytes: &[u8]) -> anyhow::Result<Volume> { super::read(Cursor::new(bytes), LIMITS, false, u64::MAX, &AtomicBool::new(false)) }

/// With few cells: for the tests that open thousands of files.
fn survives(bytes: &[u8]) {
    let limits = Limits { cells: 30_000, triangles: 30_000 };
    if let Ok(v) = super::read(Cursor::new(bytes), limits, false, u64::MAX, &AtomicBool::new(false)) && let Shown::Fog(f) = &v.shown { f.draw((0.3,0.3,1.),16,16,true,100.,&AtomicBool::new(false)); }
}

type Values = BTreeMap<Cell, (Vec<f32>, [u64; 8])>;

fn leaves(bytes: &[u8]) -> (Values, bool, vdb::Tree) {
    let closed = AtomicBool::new(false);
    let mut file = File::open(Cursor::new(bytes)).unwrap();
    let grid = file.grids[0].clone();
    let tree = file.tree(&grid, true, &closed).unwrap();
    let out = Mutex::new(Values::new());
    let broken = file.leaves(&grid, &tree, &closed, |i, mask, values| { out.lock().unwrap().insert(tree.leaves[i], (values.to_vec(), *mask)); }).unwrap();
    (out.into_inner().unwrap(), broken, tree)
}

#[test]
fn volume_values_come_back_from_every_way_of_packing() {
    // values that a half can hold too, and every way in which those that are not in use are written
    for (n, others) in [[0.,0.],[2.,2.],[-2.,-2.],[5.,5.],[2.,-2.],[2.,5.],[5.,7.]].into_iter().enumerate() {
        let mut s = sheet("density", "fog volume", if n == 0 { 0. } else { 2. });
        fill(&mut s, 1, |x,y,z| if (x+y+z)%3 == 0 { Ok((x*8+y) as f32*0.25) } else { Err(others[(x&1) as usize]) });
        for version in [220,222,224] { for packing in [0,1,2,3,4,6] { for half in [false,true] {
            // (the older ones know ZIP only)
            if version == 220 && packing > 1 { continue; }
            let made = Made { version, packing, half, ..Made::new(vec![s.clone()]) };
            let (got, broken, tree) = leaves(&made.bytes());
            let what = format!("{n} {version} {packing} {half}");
            assert!(!broken, "{what}");
            assert_eq!(got.len(), s.leaves.len(), "{what}");
            assert_eq!(tree.active, s.leaves.values().map(|l| l.1.iter().map(|w| w.count_ones() as u64).sum::<u64>()).sum::<u64>());
            for (at, (values, mask)) in &s.leaves { assert!(got[at].1 == *mask && got[at].0 == values.to_vec(), "{what} {at:?}"); }
        } } }
    }
}

#[test]
fn volume_lz4_and_blosc() {
    let mut out = [0; 12];
    // "ab", then ten bytes that repeat it
    assert_eq!(vdb::lz4(&[0x26,b'a',b'b',2,0,0x00], &mut out).unwrap(), 12);
    assert_eq!(&out, b"abababababab");
    for bad in [&[][..], &[0x26], &[0x26,b'a',b'b',3,0,0], &[0x26,b'a',b'b',0,0,0], &[0x2f,b'a',b'b',2,0,255,255,0], &[0xf0,255]] { assert!(vdb::lz4(bad, &mut out).is_err(), "{bad:?}"); }
    let from: Vec<u8> = (0..2048u32).map(|i| if i%4 == 3 { 63 } else { (i*i/7) as u8 }).collect();
    for part in [&from[..], &from[..40]] {
        let mut out = vec![0; part.len()];
        vdb::blosc(&to_blosc(part,4), &mut out, &mut Vec::new()).unwrap();
        assert!(out == part);
    }
    // as it is: the flag 2
    let mut plain = vec![2,1,2,4];
    for n in [8u32,8,24] { plain.extend(n.to_le_bytes()); }
    plain.extend(b"12345678");
    let mut out = [0; 8];
    vdb::blosc(&plain, &mut out, &mut Vec::new()).unwrap();
    assert_eq!(&out, b"12345678");
}

#[test]
fn volume_half_numbers() {
    for (bits, v) in [(0u16,0f32),(0x3c00,1.),(0xc000,-2.),(0x7bff,65504.),(1,5.960_464_5e-8),(0x7c00,f32::INFINITY)] { assert_eq!(vdb::half(bits.to_le_bytes()), v); }
    assert!(vdb::half([0,0x7e]).is_nan());
}

#[test]
fn volume_transforms_put_a_voxel_in_its_place() {
    let three = |v: [f64; 3]| v.into_iter().flat_map(f64::to_le_bytes).collect::<Vec<u8>>();
    let map = |name: &str, parts: &[[f64; 3]]| { let mut b = Vec::new(); put(&mut b, name); for p in parts { b.extend(three(*p)); } b };
    let affine = [[0.,2.,0.],[0.,-1.,0.],[0.,0.,0.],[0.,1.,0.],[5.,6.,7.]];
    let mut turned = map("AffineMap", &affine);
    turned.extend(1f64.to_le_bytes());
    let zero = [0.; 3];
    // 100 voxels wide, 50 deep; the box behind it is 10 long
    let mut frustum = map("NonlinearFrustumMap", &[zero,[100.,50.,50.]]);
    for v in [0.5f64,2.] { frustum.extend(v.to_le_bytes()); }
    frustum.extend(map("ScaleMap", &[[10.; 3],zero,zero,zero,zero]));
    for (map, at, straight) in [
        (map("ScaleTranslateMap", &[[5.,6.,7.],[1.,2.,3.],zero,zero,zero,zero]), [6.,10.,16.], false),
        (map("ScaleMap", &[[1.,2.,3.],zero,zero,zero,zero]), [1.,4.,9.], false),
        (map("TranslationMap", &[[5.,6.,7.]]), [6.,8.,10.], false),
        (turned, [5.-2.,2.+6.,3.+7.], false),
        (frustum, [(1.-50.)*0.1,(2.-25.)*0.1,3.*0.4], true),
    ] {
        let mut s = puff("density",6.);
        s.map = map;
        let file = File::open(Cursor::new(Made::new(vec![s]).bytes())).unwrap();
        let got = file.grids[0].map.place([1.,2.,3.]);
        assert!(got.iter().zip(at).all(|(a,b): (&f64,f64)| (a-b).abs() < 1e-9), "{got:?} {at:?}");
        assert_eq!(file.grids[0].map.straightened, straight);
    }
    // a grid that is flat in one direction has no way back
    let mut s = puff("density",6.);
    s.map = map("ScaleMap", &[[1.,0.,1.],zero,zero,zero,zero]);
    assert!(File::open(Cursor::new(Made::new(vec![s]).bytes())).is_err());
}

fn draw(v: &Volume, yaw: f32, still: bool) -> Vec<u8> {
    let Shown::Fog(fog) = &v.shown else { panic!("fog") };
    fog.draw((yaw,0.32,1.),120,120,still,200.,&AtomicBool::new(false))
}

fn pixel(p: &[u8], x: usize, y: usize) -> [u8; 4] { p[(y*120+x)*4..][..4].try_into().unwrap() }

#[test]
fn volume_smoke_is_thick_in_the_middle_lit_from_above_and_stays_in_the_picture() {
    let v = open(&Made::new(vec![puff("density",30.)]).bytes()).unwrap();
    assert_eq!((v.size, v.reduced(), v.broken(), &v.names[..]), ([59; 3], 1, false, &["density".to_string()][..]));
    for (yaw, still) in [(-0.52,true),(1.,true),(2.5,false),(-0.52,false)] {
        let p = draw(&v, yaw, still);
        assert!(pixel(&p,60,60)[3] > 180, "{:?}", pixel(&p,60,60));
        // (near the rim, where the ball is thin)
        assert!(pixel(&p,60,60)[3] > pixel(&p,106,60)[3].saturating_add(30), "{:?}", pixel(&p,106,60));
        assert!((0..120).all(|i| [pixel(&p,i,0),pixel(&p,i,119),pixel(&p,0,i),pixel(&p,119,i)].iter().all(|p| p[3] == 0)), "it leaves the picture");
        assert!(pixel(&p,45,42)[1] > pixel(&p,75,78)[1], "the lamp is on the upper left");
    }
}

#[test]
fn volume_fire_shines_and_soot_does_not() {
    let grey = |p: [u8; 4]| p[2].abs_diff(p[0]) < 40;
    let smoke = open(&Made::new(vec![puff("density",20.)]).bytes()).unwrap();
    assert!(grey(pixel(&draw(&smoke,0.,true),60,60)));
    for (name, map) in [("flame",uniform(0.1)),("temperature",uniform(0.1)),("flame",uniform(0.2))] {
        // (with voxels of twice the size it needs half as many)
        let mut fire = puff(name, if map == uniform(0.2) { 10. } else { 20. });
        fire.map = map;
        let both = open(&Made::new(vec![puff("density",20.),fire]).bytes()).unwrap();
        let p = pixel(&draw(&both,0.,true),60,60);
        // (smoke alone stays below 40, see above)
        assert!(p[2] as i32 > p[0] as i32+50, "{name} {p:?}");

    }
}

#[test]
fn volume_large_one_is_shown_smaller_and_first_as_a_shape() {
    let bytes = Made::new(vec![puff("density",40.)]).bytes();
    let read = |cells, quick, large| super::read(Cursor::new(&bytes[..]), Limits { cells, ..LIMITS }, quick, large, &AtomicBool::new(false)).unwrap();
    let (whole, less, shape) = (read(1_000_000,false,0), read(100_000,false,0), read(1_000_000,true,0));
    assert_eq!((whole.reduced(), less.reduced(), shape.reduced()), (1,2,8));
    assert!(shape.quick && !read(1_000_000,true,u64::MAX).quick);
    let bytes = |v: &Volume| match &v.shown { Shown::Fog(fog) => fog.bytes(), _ => panic!("fog") };
    assert!(bytes(&less) < bytes(&whole));
    for v in [&whole,&less,&shape] { assert!(pixel(&draw(v,0.,true),60,60)[3] > 150); }
    // the same place and size, whatever the cells are
    let wide = |v: &Volume| (0..120).filter(|&x| pixel(&draw(v,0.,true),x,60)[3] > 100).count();
    assert!(wide(&whole).abs_diff(wide(&less)) < 8, "{} {}", wide(&whole), wide(&less));
}

#[test]
fn volume_block_of_one_value_is_filled() {
    let mut s = sheet("density", "fog volume", 0.);
    for x in 0..4 { for y in 0..4 { for z in 0..4 { s.tiles.insert([x*8,y*8,z*8], (1.,true)); } } }
    let v = open(&Made::new(vec![s]).bytes()).unwrap();
    assert_eq!((v.size, v.active), ([32; 3], 32768));
    assert!(pixel(&draw(&v,0.,true),60,60)[3] > 200);
}

#[test]
fn volume_surface_is_closed_and_as_large_as_it_was() {
    let r = 20.;
    let bytes = Made::new(vec![ball(r)]).bytes();
    for (most, shift) in [(400_000,0),(5_000,1),(1_200,2)] {
        let v = super::read(Cursor::new(&bytes[..]), Limits { triangles: most, ..LIMITS }, true, 0, &AtomicBool::new(false)).unwrap();
        let Shown::Surface(s) = &v.shown else { panic!("surface") };
        assert!(s.shift >= shift && !s.broken && s.triangles.len() <= most && !v.quick, "{} {}", s.shift, s.triangles.len());
        // (the voxels are 0.1 wide)
        let points = || s.triangles.iter().flatten();
        let middle: [f32; 3] = std::array::from_fn(|k| (points().map(|p| p[k]).fold(f32::MAX,f32::min)+points().map(|p| p[k]).fold(f32::MIN,f32::max))/2.);
        let off = 0.02+0.06*s.shift as f32;
        for (t, n) in s.triangles.iter().zip(&s.normals) { for (p, n) in t.iter().zip(n) {
            let out: [f32; 3] = std::array::from_fn(|k| p[k]-middle[k]);
            let far = out.iter().map(|v| v*v).sum::<f32>().sqrt();
            assert!((far-r*0.1).abs() < off, "{far}");
            assert!((0..3).map(|k| n[k]*out[k]).sum::<f32>() > 0., "it faces outwards");
        } }
        // without a hole every edge has a second triangle
        let mut edges: BTreeMap<[[u32; 3]; 2], i32> = BTreeMap::new();
        for t in &s.triangles { for k in 0..3 {
            let mut e = [t[k],t[(k+1)%3]].map(|p| p.map(|v| (v+0.).to_bits()));
            if e[0] == e[1] { continue; }
            e.sort();
            *edges.entry(e).or_default() += 1;
        } }
        assert!(edges.values().all(|n| n%2 == 0), "{} open", edges.values().filter(|n| *n%2 != 0).count());
    }
}

#[test]
fn volume_the_right_grid_is_shown() {
    let grids = |list: &[(&'static str, &'static str, &'static str)]| {
        let sheets = list.iter().map(|&(name,class,kind)| Sheet { kind, class, ..puff(name,6.) }).collect();
        File::open(Cursor::new(Made::new(sheets).bytes())).unwrap().grids
    };
    let fog = "fog volume";
    assert_eq!(choose(&grids(&[("vel","staggered","vec3s"),("Density",fog,"float"),("flame",fog,"float"),("heat",fog,"float")])), Choice { smoke: Some(1), fire: Some(2), surface: None });
    assert_eq!(choose(&grids(&[("v","unknown","vec3s"),("body","level set","float")])), Choice { surface: Some(1), ..Choice::default() });
    assert_eq!(choose(&grids(&[("v","unknown","vec3s")])), Choice { smoke: Some(0), ..Choice::default() });
    assert_eq!(choose(&grids(&[("mask","unknown","bool")])), Choice::default());
    // vectors are shown by their length, and what cannot be shown is named
    let v = open(&Made::new(vec![Sheet { kind: "vec3s", ..puff("vel",20.) }]).bytes()).unwrap();
    assert!(pixel(&draw(&v,0.,true),60,60)[3] > 150);
    let v = open(&Made::new(vec![Sheet { kind: "bool", ..puff("mask",6.) }]).bytes()).unwrap();
    assert!(matches!(v.shown, Shown::Nothing) && v.names == ["mask"]);
    let v = open(&Made::new(vec![sheet("density",fog,0.)]).bytes()).unwrap();
    assert!(matches!(v.shown, Shown::Nothing) && v.active == 0);
    let v = open(&Made { creator: Some("Blender/Smoke"), ..Made::new(vec![puff("density",6.)]) }.bytes()).unwrap();
    assert!(v.z_up);
    for (note, up) in [("embergen_version",true),("file_base_resolution",true),("simulation_time",false)] {
        assert_eq!(open(&Made { note: Some(note), ..Made::new(vec![puff("density",6.)]) }.bytes()).unwrap().z_up, up, "{note}");
    }
    let class = File::open(Cursor::new(Made::new(vec![ball(5.)]).bytes())).unwrap().grids[0].class;
    assert_eq!(class, Class::Surface);
}

#[test]
fn volume_file_that_was_cut_off_shows_what_it_has() {
    let made = Made::new(vec![puff("density",30.)]);
    let bytes = made.bytes();
    let v = open(&bytes[..bytes.len()*9/10]).unwrap();
    assert!(v.broken());
    // everywhere else an error or a picture, and never the end of the program
    for made in [made, Made { packing: 3, half: true, ..Made::new(vec![ball(9.)]) }, Made { version: 220, packing: 1, ..Made::new(vec![puff("density",9.)]) }] {
        let bytes = made.bytes();
        let step = (bytes.len()/150).max(1);
        for end in (0..400.min(bytes.len())).chain((400..bytes.len()).step_by(step)) { survives(&bytes[..end]); }
    }
}

#[test]
fn volume_damaged_bytes_are_survived() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || { seed ^= seed<<13; seed ^= seed>>7; seed ^= seed<<17; seed };
    let mut fire = puff("flame",9.);
    fire.map = uniform(0.2);
    for made in [Made::new(vec![puff("density",9.),fire]), Made { packing: 1, ..Made::new(vec![ball(9.)]) }, Made { packing: 0, ..Made::new(vec![ball(9.)]) }] {
        let good = made.bytes();
        for round in 0..300 {
            let mut bytes = good.clone();
            for _ in 0..1+next()%6 {
                // (half of them near the start, where the sizes and places are)
                let most = if round%2 == 0 { 600.min(bytes.len()) } else { bytes.len() };
                let at = next() as usize%most;
                bytes[at] = match next()%4 { 0 => 0, 1 => 255, 2 => 127, _ => next() as u8 };
            }
            survives(&bytes);
        }
        // and bytes that never were a file, behind a good start
        for _ in 0..100 {
            let keep = next() as usize%200;
            let mut bytes = good[..keep].to_vec();
            bytes.extend((0..4000).map(|_| next() as u8));
            survives(&bytes);
        }
    }
}

#[test]
fn volume_file_cannot_ask_for_more_than_it_has() {
    // a text, a list and a node that say they are huge
    let good = Made::new(vec![puff("density",6.)]).bytes();
    // (the number of notes, right after the name of the file)
    let notes = 8+12+1+36;
    for at in [notes, notes+4, notes+8] {
        let mut bytes = good.clone();
        bytes[at..at+4].copy_from_slice(&u32::MAX.to_le_bytes());
        let _ = open(&bytes);
    }
    // two leaves at both ends of what a number can say: the picture is coarse, but its memory is not more
    let mut s = puff("density",6.);
    let leaf = *s.leaves.values().next().unwrap();
    s.leaves.insert([1<<29,0,0], leaf);
    s.leaves.insert([-(1<<29),-(1<<29),1<<28], leaf);
    let v = open(&Made::new(vec![s]).bytes()).unwrap();
    let Shown::Fog(fog) = &v.shown else { panic!() };
    assert!(v.reduced() > 1<<20 && fog.bytes() < 4_000_000);
}

#[test]
fn volume_reading_stops_when_the_preview_is_closed() {
    let closed = AtomicBool::new(true);
    for s in [puff("density",9.), ball(9.)] { assert!(super::read(Cursor::new(Made::new(vec![s]).bytes()), LIMITS, false, 0, &closed).is_err()); }
    let v = open(&Made::new(vec![puff("density",9.)]).bytes()).unwrap();
    let Shown::Fog(fog) = &v.shown else { panic!() };
    assert!(closed.load(Relaxed) && fog.draw((0.,0.,1.),64,64,true,100.,&closed).iter().all(|&b| b == 0));
}
