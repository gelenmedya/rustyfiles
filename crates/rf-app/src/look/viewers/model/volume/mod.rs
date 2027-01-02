//! OpenVDB files (.vdb): which of the grids is shown, and how. Nothing in this folder needs the rest of the 3D preview.
pub mod fog;
pub mod surface;
pub mod vdb;
#[cfg(test)]
mod tests;

use anyhow::Result;
use fog::{Fog, Plan};
use std::{fs, io::{Read, Seek}, path::Path, sync::atomic::AtomicBool};
use surface::Surface;
use vdb::{Class, File, Grid};

pub enum Shown {
    Fog(Fog),
    Surface(Surface),
    /// Grids that are only listed: points, vectors without anything else to see, yes and no.
    Nothing,
}

pub struct Volume {
    pub shown: Shown,
    /// The names of all grids.
    pub names: Vec<String>,
    /// Of the one that is shown, in voxels, and how many are in use.
    pub size: [u64; 3],
    pub active: u64,
    /// Only the shape so far: the values are still to be read.
    pub quick: bool,
    pub z_up: bool,
    /// It widens like the view of a camera, and is shown as a straight box.
    pub straightened: bool,
}

impl Volume {
    /// The picture has so many voxels in one along each side.
    pub fn reduced(&self) -> u32 { match &self.shown { Shown::Fog(f) => 1<<f.shift.min(31), Shown::Surface(s) => 1<<s.shift, Shown::Nothing => 1 } }
    pub fn broken(&self) -> bool { match &self.shown { Shown::Fog(f) => f.broken, Shown::Surface(s) => s.broken, Shown::Nothing => false } }
}

/// What a picture may take.
#[derive(Clone, Copy)]
pub struct Limits { pub cells: usize, pub triangles: usize }

/// The values of a grid that take more than this in the file are read after its shape is shown.
const LARGE: u64 = 32<<20;

/// `quick`: of a large cloud only the shape, which is there at once.
pub fn open(path: &Path, limits: Limits, quick: bool, closed: &AtomicBool) -> Result<Volume> { read(fs::File::open(path)?, limits, quick, LARGE, closed) }

fn read<R: Read+Seek>(from: R, limits: Limits, quick: bool, large: u64, closed: &AtomicBool) -> Result<Volume> {
    let mut file = File::open(from)?;
    let grids = file.grids.clone();
    let names = grids.iter().map(|g| g.name.clone()).collect();
    let choice = choose(&grids);
    let Some(main) = choice.surface.or(choice.smoke).or(choice.fire).map(|i| &grids[i]) else {
        return Ok(Volume { shown: Shown::Nothing, names, size: [0; 3], active: 0, quick: false, z_up: false, straightened: false });
    };
    let (z_up, straightened) = (file.z_up, main.map.straightened);
    let tree = file.tree(main, choice.surface.is_some(), closed)?;
    let size = std::array::from_fn(|k| tree.high[k].saturating_sub(tree.low[k]).max(0) as u64);
    let active = tree.active;
    // (the first pictures of a simulation often have nothing in them yet)
    if active == 0 && (choice.surface.is_some() || choice.smoke.is_none() || choice.fire.is_none()) {
        return Ok(Volume { shown: Shown::Nothing, names, size: [0; 3], active: 0, quick: false, z_up, straightened });
    }
    let quick = quick && choice.surface.is_none() && file.weight(main, &tree) > large;
    let shown = if choice.surface.is_some() { Shown::Surface(surface::read(&mut file, main, tree, limits.triangles, closed)?) } else {
        let grid = |i: Option<usize>| i.map(|i| &grids[i]);
        let hot = choice.fire.is_some_and(|i| !grids[i].name.to_lowercase().contains("flame"));
        let plan = Plan { smoke: grid(choice.smoke), fire: grid(choice.fire), hot, z_up, cells: limits.cells, quick };
        Shown::Fog(Fog::read(&mut file, &plan, tree, closed)?)
    };
    Ok(Volume { shown, names, size, active, quick, z_up, straightened })
}

#[derive(Default, Debug, PartialEq)]
struct Choice { smoke: Option<usize>, fire: Option<usize>, surface: Option<usize> }

/// Smoke and its fire if there are any, by the names that simulation programs give them; else a surface; else the largest grid.
fn choose(grids: &[Grid]) -> Choice {
    let named = |names: &[&str]| names.iter().find_map(|name| grids.iter().position(|g| g.can_show() && !g.is_vector() && g.class != Class::Surface && g.name.to_lowercase() == *name));
    let mut choice = Choice { smoke: named(&["density","smoke","soot","cloud","fog","dens"]), fire: named(&["flame","flames","fire","burn","heat","temperature","temp"]), surface: None };
    if choice.smoke.is_some() || choice.fire.is_some() { return choice; }
    // (of several the one with the most voxels, and the first if the file does not count them)
    let largest = |wanted: &dyn Fn(&Grid) -> bool| (0..grids.len()).filter(|&i| grids[i].can_show() && wanted(&grids[i])).max_by_key(|&i| (grids[i].voxels, std::cmp::Reverse(i)));
    choice.surface = largest(&|g| g.class == Class::Surface && !g.is_vector());
    if choice.surface.is_none() {
        // (of vectors, a wind for example, how long they are)
        choice.smoke = largest(&|g| g.class == Class::Fog).or_else(|| largest(&|g| !g.is_vector())).or_else(|| largest(&|_| true));
    }
    choice
}
