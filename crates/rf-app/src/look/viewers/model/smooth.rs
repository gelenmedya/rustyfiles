//! Rounded shapes for a model that does not say where its surface faces (most STL files): neighbours that meet at a small angle are
//! lit as one surface, and an edge stays an edge.
use super::mesh::{Point, Triangle, pack};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// The larger ones are left flat: their triangles are about as small as a pixel.
const MOST: usize = 2_000_000;
/// The cosine of 40 degrees.
const EDGE: f32 = 0.766;

pub fn normals(triangles: &[Triangle], closed: &AtomicBool) -> Vec<[u32; 3]> {
    if triangles.len() > MOST { return Vec::new(); }
    // corners at the same place are one point, whatever number the file gives them
    let size = (triangles.len()*6).next_power_of_two();
    let mut table = vec![u32::MAX; size];
    let corner = |i: usize| triangles[i/3][i%3];
    let mut first: Vec<u32> = Vec::with_capacity(triangles.len()*3);
    let mut count = vec![0u32; triangles.len()*3+1];
    for i in 0..triangles.len()*3 {
        if i%(1<<18) == 0 && closed.load(Relaxed) { return Vec::new(); }
        // (adding zero: -0 and 0 are one place)
        let p = corner(i).map(|v| (v+0.).to_bits());
        let mut at = (p[0].wrapping_mul(0x9E37_79B1) ^ p[1].wrapping_mul(0x85EB_CA77).rotate_left(11) ^ p[2].wrapping_mul(0xC2B2_AE3D).rotate_left(21)) as usize;
        at = at.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 20;
        let mut tries = 0;
        let point = loop {
            at &= size-1;
            let there = table[at];
            if there == u32::MAX { table[at] = i as u32; break i as u32; }
            if corner(there as usize).map(|v| (v+0.).to_bits()) == p { break there; }
            at += 1;
            // (points picked to meet in the table would be compared all with all: then an edge stays where there is none)
            tries += 1;
            if tries == 1000 { break i as u32; }
        };
        first.push(point);
        count[point as usize+1] += 1;
    }
    drop(table);
    for i in 1..count.len() { count[i] += count[i-1]; }
    let start = count;
    let mut next = start.clone();
    let mut faces = vec![0u32; first.len()];
    for (i, &point) in first.iter().enumerate() {
        faces[next[point as usize] as usize] = (i/3) as u32;
        next[point as usize] += 1;
    }
    drop(next);
    let dot = |a: Point, b: Point| a[0]*b[0]+a[1]*b[1]+a[2]*b[2];
    let unit = |v: Point| { let long = dot(v,v).sqrt(); if long > 0. { v.map(|v| v/long) } else { v } };
    let side = |a: Point, b: Point| -> Point { unit(std::array::from_fn(|k| b[k]-a[k])) };
    let facing = |t: &Triangle| -> Point {
        let (u, v) = (side(t[0],t[1]), side(t[0],t[2]));
        unit([u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]])
    };
    // The angle of a face at a point is its say there. By its size a flat side cut into two triangles would count once or twice,
    // whichever way it is cut, and a pipe would look dented.
    let angle = |t: &Triangle, at: Point| {
        let k = (0..3).find(|&k| t[k] == at).unwrap_or(0);
        dot(side(t[k],t[(k+1)%3]), side(t[k],t[(k+2)%3])).clamp(-1.,1.).acos()
    };
    let mut out = vec![[0u32; 3]; triangles.len()];
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
    let share = triangles.len().div_ceil(threads).max(1);
    std::thread::scope(|s| for (part, out) in out.chunks_mut(share).enumerate() {
        let (first, start, faces) = (&first, &start, &faces);
        s.spawn(move || for (i, out) in out.iter_mut().enumerate() {
            let i = part*share+i;
            let own = facing(&triangles[i]);
            for k in 0..3 {
                let point = first[i*3+k] as usize;
                let at = triangles[i][k];
                let mut sum = own.map(|v| v*angle(&triangles[i],at));
                // (a fan of a million triangles around one point would take forever)
                for &other in faces[start[point] as usize..start[point+1] as usize].iter().take(64).filter(|&&o| o as usize != i) {
                    let n = facing(&triangles[other as usize]);
                    if dot(own,n) > EDGE {
                        let share = angle(&triangles[other as usize],at);
                        for (s, v) in sum.iter_mut().zip(n) { *s += v*share; }
                    }
                }
                out[k] = pack(sum);
            }
        });
    });
    out
}
