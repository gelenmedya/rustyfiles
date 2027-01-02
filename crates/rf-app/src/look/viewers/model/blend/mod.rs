//! Blender's own files (#2764): the meshes that are visible in the scene, each where it stands, in the colours of their materials. Read
//! from the file alone, without Blender.
//!
//! A file holds every mesh as it was modelled; what the modifiers make of it is worked out by Blender when it opens the file, and is
//! not in there. So a model is shown as it is before them, and the window names the ones that would change its shape.
mod file;
mod look;
mod shape;
#[cfg(test)]
mod tests;

use anyhow::{Result, ensure};
use std::{collections::{BTreeSet, HashMap}, path::Path, sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}}};
use super::{eye::{Eye, Lens}, mesh::{Corner, Material, Mesh, PARTS, TooLarge}, place::{Place, Vec3}, room::Room};
use file::{Blend, Item};
use shape::Shape;

/// How many parents, and how many groups in groups.
const DEEP: usize = 64;
/// A scene with Geometry Nodes that has fewer triangles of its own shows little without them: a bare hill, and not the meadow on it.
const SCANT: usize = 10_000;

/// What the preview shows, and what it has to say about it.
pub struct Scene {
    pub mesh: Mesh,
    /// The modifiers that are left out and would change the shape, the most frequent first.
    pub left_out: Vec<String>,
    /// Some of the meshes could not be read.
    pub broken: bool,
    /// What else there is to see in the scene.
    pub missing: BTreeSet<More>,
    /// Nodes make nearly all that there is to see in the scene, and the mesh is what they started from.
    pub scant: bool,
    /// What the scene's camera sees.
    pub eye: Option<Eye>,
}

/// Kinds of things that a scene can show and that are not shown here.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum More { Nodes, Particles, Hair, Curves, Surfaces, Text, Metaballs, Pencil, Points, Volumes, Copies, Elsewhere }

/// There is nothing to show: no mesh in the scene is visible. (The file may have a saved picture.)
#[derive(Debug)]
pub struct Nothing;
impl std::fmt::Display for Nothing {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("no visible mesh") }
}
impl std::error::Error for Nothing {}

/// `most`: triangles.
pub fn open(path: &Path, closed: &Arc<AtomicBool>, most: usize) -> Result<Scene> {
    let mut room = Room::default();
    let blend = Blend::open(path, &mut room, closed)?;
    read(path, &blend, room, closed, most)
}

fn read(path: &Path, blend: &Blend, room: Room, closed: &Arc<AtomicBool>, most: usize) -> Result<Scene> {
    // (before 2.80 a file does not say what of it is visible)
    ensure!(blend.version >= 280, Nothing);
    let mut mesh = Mesh { closed: closed.clone(), most, materials: vec![Material::default()], room, ..Mesh::default() };
    let mut parts = Parts { shown: Vec::new(), left: PARTS, missing: BTreeSet::new() };
    for object in visible(blend) {
        let place = UP.of(&world(&object));
        parts.add(object, place, DEEP)?;
    }

    // Each mesh is read once, however many objects show it.
    let mut missing = parts.missing;
    // (what Blender draws only as lines, to cut with it or to see what is behind, is not in the way here either)
    let solid = |p: &Part| p.object.int("dt") > 2;
    if parts.shown.iter().any(solid) { parts.shown.retain(solid); }
    let mut order: Vec<Vec<Part>> = Vec::new();
    let mut known: HashMap<(usize, Option<u32>), usize> = HashMap::new();
    let mut names: HashMap<String, usize> = HashMap::new();
    for part in parts.shown {
        ensure!(!closed.load(Relaxed), "closed");
        let modifiers = modifiers(&part.object);
        for name in modifiers.left_out { *names.entry(name).or_default() += 1; }
        let i = *known.entry((part.data.number(), modifiers.angle.map(f32::to_bits))).or_insert(order.len());
        if i == order.len() { order.push(Vec::new()); }
        order[i].push(Part { angle: modifiers.angle, ..part });
    }

    // (said at once, and not after a second of reading)
    let all = order.iter().map(|parts| shape::triangles(&parts[0].data).saturating_mul(parts.len())).fold(0, usize::saturating_add);
    ensure!(all <= most, TooLarge);

    let mut shared = look::Shared::default();
    let mut materials: HashMap<usize, u16> = HashMap::new();
    let mut broken = false;
    for parts in &order {
        // (the lists of the mesh before are gone; the pictures stay)
        let mut lists = mesh.room;
        let shape = match Shape::read(&parts[0].data, parts[0].angle, &mut lists) {
            Ok(Some(shape)) => shape,
            Ok(None) => continue,
            Err(e) if e.is::<TooLarge>() || closed.load(Relaxed) => return Err(e),
            Err(_) => { broken = true; continue; }
        };
        for part in parts {
            let slots: Vec<u16> = slots(part).into_iter().map(|m| m.map_or(0, |m| *materials.entry(m.number()).or_insert_with(|| {
                let made = look::material(&m, path, &mut shared, &mut mesh);
                mesh.add(made)
            }))).collect();
            place(&shape, &part.place, &slots, lists, &mut mesh)?;
        }
    }
    ensure!(!closed.load(Relaxed), "closed");
    ensure!(!blend.spent(), TooLarge);
    ensure!(!mesh.triangles.is_empty(), Nothing);
    // (the file says which faces are flat, so none is made round afterwards)
    mesh.normals.resize(mesh.triangles.len(), [0; 3]);
    // (a mesh that says nothing about places in a picture shows its first corner everywhere)
    if !mesh.sources.is_empty() { mesh.uv.resize(mesh.triangles.len(), [[0.; 2]; 3]); }
    // (what these make has no mesh in the file)
    missing.extend([("Geometry Nodes",More::Nodes),("Particles",More::Particles)].iter().filter(|(n,_)| names.contains_key(*n)).map(|&(_,m)| m));
    let mut left_out: Vec<(String, usize)> = names.into_iter().collect();
    left_out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let (centre, extent) = mesh.frame()?;
    let eye = camera(blend).and_then(|lens| Eye::of(&lens, centre, extent, &mesh));
    let scant = missing.contains(&More::Nodes) && mesh.triangles.len() < SCANT;
    Ok(Scene { mesh, scant, left_out: left_out.into_iter().map(|(n,_)| n).collect(), broken, missing, eye })
}

/// Blender has z up.
const UP: Place = Place { m: [[1.,0.,0.],[0.,0.,1.],[0.,-1.,0.]], t: [0.; 3] };

struct Part<'a> { object: Item<'a>, data: Item<'a>, place: Place, angle: Option<f32> }

struct Parts<'a> { shown: Vec<Part<'a>>, left: usize, missing: BTreeSet<More> }

impl<'a> Parts<'a> {
    /// An object, or what is put in its place: a collection, with everything in it.
    fn add(&mut self, object: Item<'a>, place: Place, deep: usize) -> Result<()> {
        self.left = self.left.checked_sub(1).ok_or(TooLarge)?;
        self.missing.extend(more(&object));
        if object.code() != *b"OB\0\0" { return Ok(()); }
        if object.int("type") == 1 && let Some(data) = object.to("data").filter(|d| d.code() == *b"ME\0\0") {
            self.shown.push(Part { object, data, place, angle: None });
            return Ok(());
        }
        if object.int("type") != 0 || object.int("transflag")&0x100 == 0 { return Ok(()); }
        let group = ["instance_collection","dup_group"].iter().find_map(|n| object.to(n)).filter(|g| g.code() == *b"GR\0\0");
        let Some(group) = group else { return Ok(()) };
        let start = group.floats::<3>("dupli_ofs").unwrap_or_default();
        let place = place.of(&Place::shift(start.map(|v| -v)));
        let mut open = vec![(group, deep)];
        while let Some((group, deep)) = open.pop() {
            let Some(deep) = deep.checked_sub(1) else { continue };
            self.left = self.left.checked_sub(1).ok_or(TooLarge)?;
            for child in group.list("gobject").iter().filter_map(|c| c.to("ob")) {
                // (what is hidden in all views; an eye that is closed in the scene counts only there)
                if (child.int("visibility_flag")|child.int("restrictflag"))&1 > 0 { continue; }
                let there = place.of(&world(&child));
                self.add(child, there, deep)?;
            }
            open.extend(group.list("children").iter().filter_map(|c| c.to("collection")).filter(|c| c.int("flag")&1 == 0).map(|c| (c, deep)));
        }
        Ok(())
    }
}

/// The scene that was open when the file was saved.
fn scene<'a>(blend: &'a Blend) -> Option<Item<'a>> {
    blend.first(b"GLOB").and_then(|g| g.to("curscene")).filter(|s| s.code() == *b"SC\0\0").or_else(|| blend.first(b"SC\0\0"))
}

/// The camera that the scene is rendered through. None if there is none, or one that sees all around itself.
fn camera(blend: &Blend) -> Option<Lens> {
    let scene = scene(blend)?;
    let object = scene.to("camera").filter(|o| o.code() == *b"OB\0\0")?;
    let data = object.to("data").filter(|d| d.code() == *b"CA\0\0" && d.int("type") < 2)?;
    let number = |name: &str| data.float(name).filter(|v| v.is_finite());
    let place = UP.of(&looking(&object));
    let picture = scene.part("r")?;
    let side = |pixels: &str, shape: &str| picture.int(pixels) as f64*picture.float(shape).filter(|&v| v > 0.).unwrap_or(1.);
    let (w, h) = (side("xsch","xasp"), side("ysch","yasp"));
    if !(w > 0. && h > 0.) { return None; }
    // The lens fills one side of the picture: the longer one, or the one that the camera names.
    let fit = data.int("sensor_fit");
    let long = if fit == 2 || fit != 1 && h > w { h/w } else { 1. };
    let parallel = data.int("type") == 1;
    let lens = if parallel { 1./number("ortho_scale")? } else { number("lens")?/number(if fit == 2 { "sensor_y" } else { "sensor_x" }).unwrap_or(32.) };
    Some(Lens {
        axes: std::array::from_fn(|k| place.m.map(|r| r[k])),
        at: place.t,
        lens: lens*long,
        shift: ["shiftx","shifty"].map(|n| number(n).unwrap_or(0.)*long),
        parallel,
        near: number("clip_start").or(number("clipsta")).unwrap_or(0.1),
        tall: h/w,
    })
}

/// Where a camera stands, and what it is told to look at.
fn looking(object: &Item) -> Place {
    let place = world(object);
    let on: Vec<Item> = object.list("constraints").into_iter().filter(|c| c.int("flag")&0x200 == 0 && c.float("enforce") != Some(0.)).collect();
    if on.is_empty() { return place; }
    // (until 4.0 a file also has the place that came out of all of them)
    if let Some(m) = object.floats::<16>("obmat").or_else(|| object.floats::<16>("object_to_world")) {
        return Place { m: std::array::from_fn(|r| [m[r],m[4+r],m[8+r]]), t: [m[12],m[13],m[14]] };
    }
    // Two that turn it to an object: one keeps the top of the picture up, the other turns it the shortest way.
    let aim = on.iter().rev().filter_map(|c| c.to("data")).find(|d| ["bTrackToConstraint","bDampTrackConstraint"].contains(&d.kind.name.as_str()));
    let Some(aim) = aim else { return place };
    let Some(target) = aim.to("tar").filter(|t| t.code() == *b"OB\0\0") else { return place };
    let to = world(&target).t;
    let unit = |v: Vec3| { let long = v.iter().map(|v| v*v).sum::<f64>().sqrt(); v.map(|v| v/long) };
    let cross = |a: Vec3, b: Vec3| [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]];
    let mut axes: [Vec3; 3] = std::array::from_fn(|k| unit(place.m.map(|r| r[k])));
    // (it looks along its z, backwards)
    let back = unit(std::array::from_fn(|k| place.t[k]-to[k]));
    if aim.kind.name == "bTrackToConstraint" {
        let right = unit(cross([0.,0.,1.], back));
        axes = [right, cross(back, right), back];
    } else {
        let around = cross(axes[2], back);
        let along = 1.+(0..3).map(|k| axes[2][k]*back[k]).sum::<f64>();
        axes = axes.map(|v| { let (a, b) = (cross(around, v), cross(around, cross(around, v))); std::array::from_fn(|k| v[k]+a[k]+b[k]/along) });
    }
    // (straight above or below it, or in it)
    if !axes.iter().flatten().all(|v| v.is_finite()) { return place; }
    Place { m: std::array::from_fn(|r| axes.map(|a| a[r])), t: place.t }
}

/// The objects that are visible in the scene the file was saved with. Blender writes down for each what came out of all its switches
/// and those of its collections.
fn visible(blend: &Blend) -> Vec<Item<'_>> {
    let global = blend.first(b"GLOB");
    let layers = scene(blend).map_or_else(Vec::new, |s| s.list("view_layers"));
    let used = global.map_or(0, |g| g.pointer("cur_view_layer"));
    let Some(layer) = layers.iter().find(|l| l.address() == used).or(layers.first()) else { return Vec::new() };
    layer.list("object_bases").iter().filter(|b| b.int("flag")&0x10 > 0).filter_map(|b| b.to("object")).collect()
}

/// What an object shows that is not shown here.
fn more(object: &Item) -> Option<More> {
    // (what is in another file has only its name here)
    if object.code() != *b"OB\0\0" { return (object.code() == *b"ID\0\0").then_some(More::Elsewhere); }
    let elsewhere = |name: &str| object.to(name).is_some_and(|d| d.code() == *b"ID\0\0");
    if elsewhere("data") || elsewhere("instance_collection") { return Some(More::Elsewhere); }
    // (one that is repeated on the points or the faces of another)
    if object.int("transflag")&0x210 > 0 { return Some(More::Copies); }
    match object.int("type") {
        // a curve that is only a path has no thickness
        2 => object.to("data").is_some_and(|c| ["ext1","ext2","extrude","bevel_radius"].iter().any(|n| c.float(n).is_some_and(|v| v != 0.)) || c.pointer("bevobj") != 0).then_some(More::Curves),
        3 => Some(More::Surfaces),
        4 => Some(More::Text),
        5 => Some(More::Metaballs),
        27 => Some(More::Hair),
        28 => Some(More::Points),
        29 => Some(More::Volumes),
        // (until 4.2, and since then)
        26 | 30 => Some(More::Pencil),
        _ => None,
    }
}

/// Where an object stands, its parents included.
fn world(object: &Item) -> Place {
    let mut place = own(object);
    let mut now = object.clone();
    for _ in 0..DEEP {
        let Some(parent) = now.to("parent").filter(|p| p.code() == *b"OB\0\0" && p.number() != object.number()) else { break };
        if let Some(m) = now.floats::<16>("parentinv") {
            // (column after column)
            place = Place { m: std::array::from_fn(|r| [m[r],m[4+r],m[8+r]]), t: [m[12],m[13],m[14]] }.of(&place);
        }
        place = own(&parent).of(&place);
        now = parent;
    }
    place
}

/// Its own place: a scale, a turn and a shift, and to each of them a second one.
fn own(object: &Item) -> Place {
    let three = |name: &str| object.floats::<3>(name);
    let quaternion = |[w,x,y,z]: [f64; 4]| {
        let long = (w*w+x*x+y*y+z*z).sqrt();
        let [w,x,y,z] = if long > 0. { [w/long,x/long,y/long,z/long] } else { [1.,0.,0.,0.] };
        Place { m: [
            [1.-2.*(y*y+z*z), 2.*(x*y-z*w), 2.*(x*z+y*w)],
            [2.*(x*y+z*w), 1.-2.*(x*x+z*z), 2.*(y*z-x*w)],
            [2.*(x*z-y*w), 2.*(y*z+x*w), 1.-2.*(x*x+y*y)],
        ], t: [0.; 3] }
    };
    let around = |axis: &str, angle: &str| {
        let ([x,y,z], angle) = (three(axis).unwrap_or_default(), object.float(angle).unwrap_or(0.)/2.);
        let long = (x*x+y*y+z*z).sqrt();
        if long > 0. { let s = angle.sin()/long; quaternion([angle.cos(),x*s,y*s,z*s]) } else { Place::HERE }
    };
    let turn = match object.int("rotmode") {
        0 => object.floats("dquat").map_or(Place::HERE, quaternion).of(&object.floats("quat").map_or(Place::HERE, quaternion)),
        -1 => around("drotAxis","drotAngle").of(&around("rotAxis","rotAngle")),
        n => {
            let order = [[0,1,2],[0,2,1],[1,0,2],[1,2,0],[2,0,1],[2,1,0]][(n-1).clamp(0,5) as usize];
            let turn = |name: &str| Place::turn(three(name).unwrap_or_default().map(f64::to_degrees), order);
            turn("drot").of(&turn("rot"))
        }
    };
    let (a, b) = (three("size").or_else(|| three("scale")).unwrap_or([1.; 3]), three("dscale").unwrap_or([1.; 3]));
    let (c, d) = (three("loc").unwrap_or_default(), three("dloc").unwrap_or_default());
    Place { t: std::array::from_fn(|k| c[k]+d[k]), ..turn.of(&Place::scale(std::array::from_fn(|k| a[k]*b[k]))) }
}

struct Modifiers { angle: Option<f32>, left_out: Vec<String> }

/// What the modifiers that are switched on in the view would do.
fn modifiers(object: &Item) -> Modifiers {
    let mut out = Modifiers { angle: None, left_out: Vec::new() };
    for m in object.list("modifiers") {
        if m.part("modifier").map_or(0, |m| m.int("mode"))&1 == 0 { continue; }
        let kind = m.kind.name.trim_end_matches("ModifierData");
        let name = match kind {
            // these change how a surface is lit or what lies on it, or prepare something for others
            "WeightedNormal" | "NormalEdit" | "EdgeSplit" | "UVProject" | "UVWarp" | "DataTransfer" | "WeightVGEdit" | "WeightVGMix" | "WeightVGProximity" | "Triangulate" => continue,
            "Nodes" => {
                if let Some(angle) = shading(&m) { out.angle = angle.or(out.angle); continue; }
                "Geometry Nodes".to_string()
            }
            "Subsurf" => "Subdivision Surface".to_string(),
            "MeshSeqCache" => "Mesh Sequence Cache".to_string(),
            "ParticleSystem" => "Particles".to_string(),
            _ => {
                let mut name = String::new();
                for (i, c) in kind.chars().enumerate() { if i > 0 && c.is_uppercase() { name.push(' '); } name.push(c); }
                name
            }
        };
        if !out.left_out.contains(&name) { out.left_out.push(name); }
    }
    out
}

/// Some for nodes that only change how the surface is lit: then every node that a geometry comes out of leaves its shape alone. "Smooth by
/// Angle", which took the place of a switch of the mesh in 4.1, is one of these; inside is the angle it was given.
fn shading(modifier: &Item) -> Option<Option<f32>> {
    let group = modifier.to("node_group").filter(|g| g.code() == *b"NT\0\0")?;
    let mut by_angle = false;
    for node in group.list("nodes") {
        let kind = node.text("idname");
        by_angle |= kind == "GeometryNodeInputMeshEdgeAngle";
        if ["NodeGroupInput","NodeGroupOutput","NodeReroute","GeometryNodeSetShadeSmooth"].contains(&kind.as_str()) { continue; }
        if node.list("outputs").iter().any(|s| s.text("idname") == "NodeSocketGeometry") { return None; }
    }
    if !by_angle { return Some(None); }
    // (the only number among its settings; a float keeps its bits in the place of a whole number)
    let settings = modifier.part("settings").and_then(|s| s.to("properties")?.part("data")).map_or_else(Vec::new, |d| d.list("group"));
    let given = settings.iter().find(|p| p.int("type") == 2).and_then(|p| Some(f32::from_bits(p.part("data")?.int("val") as u32)));
    Some(Some(given.filter(|a| (0. ..=std::f32::consts::PI).contains(a)).unwrap_or(30f32.to_radians())))
}

/// The materials of an object, in the order that its faces count them. For each it says whether it is the object's own or the mesh's.
fn slots<'a>(part: &Part<'a>) -> Vec<Option<Item<'a>>> {
    let most = u16::MAX as usize;
    let (mut slots, own) = (part.data.pointers("mat", most), part.object.pointers("mat", most));
    let bits = part.object.whole("matbits", most).unwrap_or_default();
    slots.resize(slots.len().max(own.len()), None);
    for (i, m) in own.into_iter().enumerate() { if bits.get(i).is_some_and(|&b| b != 0) { slots[i] = m; } }
    slots.into_iter().map(|m| m.filter(|m| m.code() == *b"MA\0\0")).collect()
}

/// Puts a mesh in one of its places. `room`: what its lists have left.
fn place(shape: &Shape, place: &Place, slots: &[u16], mut room: Room, mesh: &mut Mesh) -> Result<()> {
    let mut points = room.list(shape.points.len())?;
    points.extend(shape.points.iter().map(|p| place.point(p.map(f64::from)).map(|v| v as f32)));
    let facing = place.facing();
    let (mut triangles, mut work) = (Vec::new(), 100_000_000);
    for face in 0..shape.faces() {
        shape.cut(face, &mut work, &mut triangles);
        // (a face that names a place after the last one has the last one)
        let slot = shape.material.get(face).copied().unwrap_or(0) as usize;
        let material = slots.get(slot).or(slots.last()).copied().unwrap_or(0);
        for t in &triangles {
            let corners = t.map(|c| Corner {
                normal: shape.facing.get(c).map_or([0.; 3], |f| facing.direction(f.map(f64::from)).map(|v| v as f32)),
                uv: shape.uv.get(c).copied().unwrap_or_default(),
            });
            mesh.dressed(&points, &t.map(|c| shape.corners[c] as usize), &corners, material)?;
        }
    }
    Ok(())
}
