//! Models that move: where every point of a model is at a moment.
//!
//! A reader says where the parts and the bones of a file stand ([`Stands`]) and which points hang on which of them. Everything after
//! that is the same for every format: the points, the directions the surface faces, and one frame for the whole take, so that the model
//! does not change its size while it moves. Nothing here knows of a file.
use super::mesh::{Mesh, Point, Triangle, looked_at, pack, unpack};
use super::{place::{Place, Vec3}, raster::{Camera, Quality}, room::Room};
use anyhow::{Context, Result, ensure};
use std::sync::{Mutex, atomic::{AtomicBool, Ordering::Relaxed}};

/// All that the motion of one model may take in memory, the triangles that it moves included. A model that needs more stands still.
pub const ROOM: usize = 512 << 20;
/// At so many moments of a take, its start and its end included, is measured how much of the picture the model needs.
const LOOKS: usize = 9;
/// Points or triangles that a thread takes at once.
const SHARE: usize = 8192;

/// Where the parts and the bones of a file stand.
pub trait Stands: Send + Sync {
    /// In the scene, `time` seconds after the start of a take. `out` is empty; the others count its places by their number.
    fn stand(&self, take: usize, time: f64, out: &mut Vec<Place>);
}

/// One of the motions in a file. The times are in seconds; `from` is where it begins in the file's own count.
#[derive(Clone, Debug, PartialEq)]
pub struct Take { pub name: String, pub from: f64, pub long: f64 }

/// So many places can hold a point. Four, as in many games, are too few: programs that work the shares out by themselves give up to
/// eight to a point near a joint, and without the small ones a character is as much as a hundredth of its size off.
const HOLD: usize = 8;

/// The places a point hangs on, counted within its part, and how much on each of them, the most first. The shares are 1 together.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Held { by: [u16; HOLD], share: [f32; HOLD] }

impl Held {
    /// Of more than there is room for the largest stay.
    pub fn add(&mut self, by: u16, share: f32) {
        // (this way a share that is not a number does not count either)
        if !(share > self.share[HOLD-1]) || !share.is_finite() { return; }
        let at = self.share.partition_point(|s| *s >= share);
        self.by.copy_within(at..HOLD-1, at+1);
        self.share.copy_within(at..HOLD-1, at+1);
        (self.by[at], self.share[at]) = (by, share);
    }

    /// A point that nothing holds goes with the part itself, which is its place number 0.
    pub fn whole(&mut self) {
        let sum: f32 = self.share.iter().sum();
        *self = if sum > 0. && sum.is_finite() { Held { share: self.share.map(|s| s/sum), ..*self } } else { let mut share = [0.; HOLD]; share[0] = 1.; Held { by: [0; HOLD], share } };
    }
}

struct Part {
    /// Where its points, its triangles and its places begin; they go on to where those of the next one begin.
    points: usize,
    triangles: usize,
    places: usize,
    /// Where its points stand in `held`, if it hangs on bones.
    held: Option<usize>,
    /// As the file shows it without motion.
    rest: Place,
}

pub struct Motion {
    pub takes: Vec<Take>,
    /// Pictures a second, as the file counts them.
    pub rate: f64,
    stands: Box<dyn Stands>,
    parts: Vec<Part>,
    /// One of the places of `stands`, and how the points stand in it.
    places: Vec<(u32, Place)>,
    points: Vec<Point>,
    held: Vec<Held>,
    /// Where the places of `stands` are without motion, if points hung on their bones then too. Empty: every part stood as a whole.
    pub still: Vec<Place>,
    corners: Vec<[u32; 3]>,
    /// Where the surface faces at the corners, within the part. Empty: the file does not say.
    normals: Vec<[u32; 3]>,
}

impl Motion {
    /// `count`: how many triangles there will be.
    pub fn new(takes: Vec<Take>, rate: f64, stands: Box<dyn Stands>, count: usize, room: &mut Room) -> Result<Self> {
        // (a rate that cannot be is the usual one)
        let rate = if (1. ..=1000.).contains(&rate) { rate } else { 30. };
        Ok(Self { takes, rate, stands, parts: vec![], places: vec![], points: vec![], held: vec![], still: vec![], corners: room.list(count)?, normals: room.list(count)? })
    }

    /// How many triangles the parts have so far.
    pub fn count(&self) -> usize { self.corners.len() }

    /// The next part. Its first place is its own, the others are those that `held` counts, one of these for each point.
    pub fn part(&mut self, points: impl ExactSizeIterator<Item=Point>, places: &[(u32, Place)], held: Option<&[Held]>, rest: Place, room: &mut Room) -> Result<()> {
        ensure!(!places.is_empty() && held.is_none_or(|h| h.len() == points.len() && h.iter().flat_map(|h| h.by).all(|b| (b as usize) < places.len())), "held");
        // (a list that grows can take twice its size)
        room.take(points.len()*2*size_of::<Point>() + places.len()*2*size_of::<(u32, Place)>() + held.map_or(0, |h| 2*size_of_val(h)) + 200)?;
        self.parts.push(Part { points: self.points.len(), triangles: self.corners.len(), places: self.places.len(), held: held.map(|_| self.held.len()), rest });
        self.points.extend(points);
        self.places.extend_from_slice(places);
        self.held.extend_from_slice(held.unwrap_or_default());
        Ok(())
    }

    /// A triangle of the latest part, by the numbers of its points there. `normals`: packed, or 0 where the file does not say.
    pub fn triangle(&mut self, corners: [usize; 3], normals: [u32; 3]) -> Result<()> {
        let part = self.parts.last().context("part")?;
        let there = self.points.len()-part.points;
        // (the lists do not grow)
        ensure!(corners.iter().all(|&c| c < there) && self.corners.len() < self.corners.capacity(), "index");
        let first = part.points;
        if normals != [0; 3] {
            self.normals.resize(self.corners.len(), [0; 3]);
            self.normals.push(normals);
        }
        self.corners.push(corners.map(|c| (first+c) as u32));
        Ok(())
    }

    /// Calls `each` with the parts that have something in `from..to`, and what that is. `start`: where a part begins.
    fn across(&self, from: usize, to: usize, start: impl Fn(&Part) -> usize, mut each: impl FnMut(&Part, usize, usize)) {
        let first = self.parts.partition_point(|p| start(p) <= from).max(1)-1;
        for (i, part) in self.parts.iter().enumerate().skip(first) {
            let (begins, ends) = (start(part).max(from), self.parts.get(i+1).map_or(to, |next| start(next).min(to)));
            if begins >= to { break; }
            if begins < ends { each(part, begins, ends); }
        }
    }
}

type Rows = [[f32; 4]; 3];
type Turns = [[f32; 3]; 3];

/// A place as the points need it, and the same for the directions.
fn quick(place: &Place) -> (Rows, Turns) {
    let facing = place.facing().m;
    // (only the direction counts: a model in millimetres would leave the range of these numbers)
    let most = facing.iter().flatten().fold(0f64, |a, v| a.max(v.abs()));
    let part = if most > 0. { 1./most } else { 0. };
    (std::array::from_fn(|r| [place.m[r][0] as f32, place.m[r][1] as f32, place.m[r][2] as f32, place.t[r] as f32]), facing.map(|r| r.map(|v| (v*part) as f32)))
}

/// Does `work` with the pieces of a list on several threads, or on this one if there are few.
fn shared<T: Send>(list: impl ExactSizeIterator<Item=T> + Send, work: impl Fn(T) + Sync) {
    // (a thread for every four pieces: with one for each, a model of 100,000 triangles is ready no sooner and costs twice the work)
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 12).min(list.len().div_ceil(4));
    let list = Mutex::new(list);
    let take = || loop {
        let Some(piece) = list.lock().unwrap().next() else { break };
        work(piece);
    };
    std::thread::scope(|s| { for _ in 1..threads { s.spawn(take); } take(); });
}

/// What part of the scene the picture shows.
#[derive(Clone, Copy)]
struct Frame { centre: Vec3, extent: f64, /** See [`Mesh::reach`]. */ reach: [f32; 2] }

impl Frame {
    fn place(&self) -> Place { Place::scale([1./self.extent; 3]).of(&Place::shift(self.centre.map(|v| -v))) }

    /// On the way to another one: 0 is this one, 1 the other. (A camera of the file, [`super::eye::Eye`], would have to come along: its
    /// place is counted in the frame of the model that stood still. No format that moves has one yet.)
    fn towards(&self, to: &Frame, part: f64) -> Frame {
        let part = part.clamp(0.,1.);
        // (slow at both ends)
        let part = part*part*(3.-2.*part);
        let size = |a: f64, b: f64| if a > 0. && b > 0. { a*(b/a).powf(part) } else { b };
        Frame {
            centre: std::array::from_fn(|k| self.centre[k]+(to.centre[k]-self.centre[k])*part), extent: size(self.extent,to.extent),
            reach: std::array::from_fn(|k| size(self.reach[k] as f64,to.reach[k] as f64) as f32),
        }
    }
}

/// A model at one moment of its motion.
pub struct Moving {
    pub mesh: Mesh,
    pub motion: Motion,
    /// The frame of the model as it stood still, and that of a whole take.
    still: Frame,
    whole: Option<(usize, Frame)>,
    /// What `mesh` shows now.
    now: Option<(usize, f64, f32)>,
    // (kept from picture to picture)
    stand: Vec<Place>,
    quick: Vec<(Rows, Turns)>,
    points: Vec<Point>,
}

impl Moving {
    /// `mesh`: the same model without motion, triangle for triangle.
    pub fn of(mut motion: Motion, mesh: &Mesh, quality: &Quality, room: &mut Room) -> Result<Self> {
        let count = mesh.triangles.len();
        ensure!(motion.corners.len() == count && !motion.takes.is_empty() && count > 0, "triangles");
        room.take(count*36 + size_of_val(&mesh.uv[..]) + size_of_val(&mesh.material[..]) + motion.points.len()*12 + mesh.materials.len()*100)?;
        if motion.normals.is_empty() && let Some(smooth) = mesh.rounded(quality) {
            // worked out for the model as it stands: brought back into the parts, they go with them
            let mut normals = std::mem::take(&mut motion.normals);
            normals.resize(count, [0; 3]);
            let mut stood: Vec<Place> = Vec::new();
            if !motion.still.is_empty() {
                stood = room.list(motion.places.len())?;
                stood.extend(motion.places.iter().map(|(by, inner)| motion.still.get(*by as usize).unwrap_or(&Place::HERE).of(inner)));
            }
            motion.across(0, count, |p| p.triangles, |part, from, to| {
                let whole = part.rest.turned_back();
                for i in from..to {
                    normals[i] = std::array::from_fn(|c| {
                        if smooth[i][c] == 0 { return 0; }
                        let n = unpack(smooth[i][c]).map(f64::from);
                        let back = match part.held.filter(|_| !stood.is_empty()) {
                            None => whole.direction(n),
                            Some(first) => {
                                let held = &motion.held[first+motion.corners[i][c] as usize-part.points];
                                let mut sum = [0.; 3];
                                for (by, share) in held.by.iter().zip(held.share).take_while(|(_, share)| *share > 0.) {
                                    let back = stood[part.places+*by as usize].turned_back().direction(n);
                                    for r in 0..3 { sum[r] += back[r]*share as f64; }
                                }
                                sum
                            }
                        };
                        pack(back.map(|v| v as f32))
                    });
                }
            });
            motion.normals = normals;
        }
        room.take(motion.normals.len()*12)?;
        let moved = Mesh {
            triangles: vec![[[0.; 3]; 3]; count], normals: vec![[0; 3]; motion.normals.len()], uv: mesh.uv.clone(), material: mesh.material.clone(),
            materials: mesh.materials.clone(), textures: mesh.textures.clone(), closed: mesh.closed.clone(), most: mesh.most,
            // (never worked out from one moment of the motion)
            smooth: vec![].into(), ..Mesh::default()
        };
        let still = Frame { centre: mesh.whole.0.map(f64::from), extent: mesh.whole.1 as f64, reach: mesh.reach };
        let mut moving = Self { mesh: moved, points: vec![[0.; 3]; motion.points.len()], motion, still, whole: None, now: None, stand: vec![], quick: vec![] };
        moving.show(0, 0., 0.)?;
        Ok(moving)
    }

    /// Makes `mesh` the model at a moment of a take. `near`: from 0, the picture as the model that stood still had it, to 1, the one
    /// in which the whole take has its place. (The size of the model must not jump when its motion has been read.)
    pub fn show(&mut self, take: usize, time: f64, near: f32) -> Result<()> {
        ensure!(take < self.motion.takes.len(), "take");
        let whole = match self.whole {
            Some((of, whole)) if of == take => whole,
            _ => self.measure(take)?,
        };
        if self.now != Some((take, time, near)) {
            let frame = self.still.towards(&whole, near as f64);
            self.pose(take, time, &frame.place());
            self.mesh.reach = frame.reach;
            self.now = Some((take, time, near));
        }
        Ok(())
    }

    /// One frame for the whole take: a model that grows or walks away stays in the picture, and does not jump.
    fn measure(&mut self, take: usize) -> Result<Frame> {
        (self.now, self.whole) = (None, None);
        let long = self.motion.takes[take].long;
        let looks: Vec<f64> = (0..LOOKS).map(|i| long*i as f64/(LOOKS-1) as f64).collect();
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let mut counts = Vec::new();
        for &time in &looks {
            ensure!(!self.mesh.closed.load(Relaxed), "closed");
            self.pose(take, time, &Place::HERE);
            // (there can be nothing to see at one moment)
            let Some((l, h, looked_at)) = looked_at(&self.mesh.triangles) else { continue };
            for k in 0..3 { (lo[k], hi[k]) = (lo[k].min(l[k]), hi[k].max(h[k])); }
            counts.push((time, looked_at));
        }
        let extent = (0..3).map(|k| hi[k]-lo[k]).fold(0f32, f32::max);
        ensure!(extent > 0. && extent.is_finite(), "size");
        let centre: Vec3 = std::array::from_fn(|k| (lo[k]/2.+hi[k]/2.) as f64);
        let (mut reach, tilt) = ([0f32; 2], Camera::default().pitch.sin_cos());
        for (time, looked_at) in counts {
            ensure!(!self.mesh.closed.load(Relaxed), "closed");
            self.pose(take, time, &Place::HERE);
            for t in self.mesh.triangles.iter_mut().filter(|t| looked_at(t)) {
                for p in t { Mesh::reached(&mut reach, tilt, std::array::from_fn(|k| (p[k]-centre[k] as f32)/extent)); }
            }
        }
        let whole = Frame { centre, extent: extent as f64, reach };
        self.whole = Some((take, whole));
        Ok(whole)
    }

    /// Where the file has the points, with nothing moved into the picture.
    #[cfg(test)]
    pub fn unframed(&mut self, take: usize, time: f64) -> Vec<Point> {
        self.now = None;
        self.pose(take, time, &Place::HERE);
        self.points.clone()
    }

    fn pose(&mut self, take: usize, time: f64, frame: &Place) {
        let Self { mesh, motion, stand, quick: places, points, .. } = self;
        stand.clear();
        motion.stands.stand(take, time, stand);
        places.clear();
        places.extend(motion.places.iter().map(|(by, inner)| quick(&frame.of(stand.get(*by as usize).unwrap_or(&Place::HERE)).of(inner))));
        let places = &places[..];
        shared(points.chunks_mut(SHARE).enumerate(), |(n, out)| {
            let base = n*SHARE;
            motion.across(base, base+out.len(), |p| p.points, |part, from, to| {
                let own = &places[part.places..];
                for i in from..to {
                    let p = motion.points[i];
                    let at = |m: &Rows| -> Point { std::array::from_fn(|r| m[r][0]*p[0] + m[r][1]*p[1] + m[r][2]*p[2] + m[r][3]) };
                    let moved = match part.held {
                        None => at(&own[0].0),
                        Some(first) => {
                            let held = &motion.held[first+i-part.points];
                            let mut sum = [0f32; 3];
                            for (by, share) in held.by.iter().zip(held.share).take_while(|(_, share)| *share > 0.) {
                                let q = at(&own[*by as usize].0);
                                for r in 0..3 { sum[r] += q[r]*share; }
                            }
                            sum
                        }
                    };
                    // (a broken point costs its triangles, not the whole model)
                    out[i-base] = if moved.iter().all(|v| v.abs() < 1e25) { moved } else { [f32::NAN; 3] };
                }
            });
        });
        let points = &points[..];
        shared(mesh.triangles.chunks_mut(SHARE).zip(motion.corners.chunks(SHARE)), |(out, corners): (&mut [Triangle], &[[u32; 3]])| {
            for (t, c) in out.iter_mut().zip(corners) { *t = c.map(|c| points[c as usize]); }
        });
        shared(mesh.normals.chunks_mut(SHARE).enumerate(), |(n, out)| {
            let base = n*SHARE;
            motion.across(base, base+out.len(), |p| p.triangles, |part, from, to| {
                let own = &places[part.places..];
                for i in from..to {
                    out[i-base] = std::array::from_fn(|c| {
                        let packed = motion.normals[i][c];
                        if packed == 0 { return 0; }
                        let n = unpack(packed);
                        let at = |m: &Turns| -> Point { std::array::from_fn(|r| m[r][0]*n[0] + m[r][1]*n[1] + m[r][2]*n[2]) };
                        pack(match part.held {
                            None => at(&own[0].1),
                            Some(first) => {
                                let held = &motion.held[first+motion.corners[i][c] as usize-part.points];
                                let mut sum = [0f32; 3];
                                for (by, share) in held.by.iter().zip(held.share).take_while(|(_, share)| *share > 0.) {
                                    let q = at(&own[*by as usize].1);
                                    for r in 0..3 { sum[r] += q[r]*share; }
                                }
                                sum
                            }
                        })
                    });
                }
            });
        });
    }
}

/// Whether anybody still waits.
pub fn open(closed: &AtomicBool) -> Result<()> { ensure!(!closed.load(Relaxed), "closed"); Ok(()) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_point_near_a_joint_hangs_on_all_its_bones() {
        let mut held = Held::default();
        for (by, share) in [(3,0.1), (1,0.3), (6,0.05), (2,0.15), (5,f32::NAN), (4,0.12), (7,0.), (8,0.28)] { held.add(by, share); }
        held.whole();
        assert_eq!(held.by, [1,8,2,4,3,6,0,0]);
        assert!(held.share.iter().zip([0.3,0.28,0.15,0.12,0.1,0.05,0.,0.]).all(|(a, b)| (a-b).abs() < 1e-6), "{held:?}");
        // (of ten the smallest two are left out, and the rest makes up for them)
        let mut held = Held::default();
        for by in 1..=10 { held.add(by, by as f32); }
        held.whole();
        assert_eq!(held.by, [10,9,8,7,6,5,4,3]);
        assert!((held.share.iter().sum::<f32>()-1.).abs() < 1e-6);
        // nothing holds it: the part itself does
        let mut held = Held::default();
        held.whole();
        assert_eq!((held.by[0], held.share[0]), (0,1.));
    }
}
