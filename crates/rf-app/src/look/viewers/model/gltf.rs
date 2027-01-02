//! Uncompressed triangle primitives, each where its node stands in the scene. A sidecar buffer is in or below the model's folder, never at a URL.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{collections::HashMap, path::{Path, PathBuf}, sync::atomic::Ordering::Relaxed};
use super::{FILE, read_all, mesh::{Alpha, Corner, Material, Mesh, MAX, PARTS, Point, TooLarge, xyz, u32_at}};
use super::{folder::Folder, place::Place, room::Room, texture::Source};

fn base64(s: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut bits = 0;
    let mut word = 0u32;
    for b in s.bytes().take_while(|&b| b != b'=') {
        let n = match b {
            b'A'..=b'Z' => b-b'A', b'a'..=b'z' => b-b'a'+26,
            b'0'..=b'9' => b-b'0'+52, b'+' => 62, b'/' => 63,
            _ => anyhow::bail!("base64"),
        };
        word = (word << 6) | n as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((word >> bits) as u8);
        }
    }
    Ok(out)
}

/// A name in an address: `%20` is a space.
fn plain(uri: &str) -> String {
    let b = uri.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let code = (b[i] == b'%').then(|| b.get(i+1..i+3)).flatten().and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?,16).ok());
        out.push(code.unwrap_or(b[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A file that the model names: in the model's own folder or in a folder inside it (`data/chair.bin`). None for everything else, as a
/// model from somebody else must not open files in other places, or ask another computer for them.
pub(super) fn inside(model: &Path, name: &str) -> Option<PathBuf> {
    // (for Windows `\` is a slash too, and `:` stands after a drive or before a hidden part of a file)
    if name.contains(['\\', ':', '\0']) { return None; }
    let mut at = model.parent()?.to_path_buf();
    let mut steps = name.split('/').filter(|s| *s != ".").peekable();
    while let Some(step) = steps.next() {
        // nothing before the first slash is the root; `..` leads out, and Windows drops dots and spaces at the end of any name
        if step.is_empty() || step.ends_with(['.', ' ']) { return None; }
        at.push(step);
        // a link is not followed: it can lead anywhere
        let kind = at.symlink_metadata().ok()?.file_type();
        if steps.peek().is_none() { return kind.is_file().then_some(at); }
        if !kind.is_dir() { return None; }
    }
    None
}

/// About the most memory a JSON text takes once it is read: a list of a few letters takes hundreds of bytes. (Measured, for the shapes
/// that take the most.)
fn cost(json: &[u8]) -> usize { json.iter().map(|b| match b { b'{' => 250, b'[' | b':' => 340, b',' => 240, _ => 0 }).sum() }

fn num(v: &Value) -> Result<usize> { Ok(v.as_u64().context("number")?.try_into()?) }

fn accessor<'a>(doc: &Value, data: &'a [u8], id: &Value, kind: &str) -> Result<(usize, impl Iterator<Item=&'a [u8]> + use<'a>)> {
    let a = &doc["accessors"][num(id)?];
    let view = &doc["bufferViews"][num(&a["bufferView"])?];
    ensure!(view["buffer"] == 0 && a["sparse"].is_null());
    ensure!(a["type"] == kind, "type");
    let size = match (num(&a["componentType"])?, kind) {
        (5126, "VEC3") => 12, (5126, "VEC2") => 8,
        (5121, "SCALAR") => 1, (5123, "SCALAR") => 2, (5125, "SCALAR") => 4,
        // (joints, their shares, and their matrices)
        (5121, "VEC4") => 4, (5123, "VEC4") => 8, (5126, "VEC4") => 16, (5126, "MAT4") => 64,
        _ => anyhow::bail!("type"),
    };
    let stride = num(&view["byteStride"]).unwrap_or(size);
    let count = num(&a["count"])?;
    ensure!(stride >= size && stride <= 252 && count > 0);
    ensure!(count <= 3*MAX, TooLarge);
    let b = data.get(num(&view["byteOffset"]).unwrap_or(0)..).context("offset")?
        .get(..num(&view["byteLength"])?).context("length")?
        .get(num(&a["byteOffset"]).unwrap_or(0)..).context("accessor")?;
    ensure!(b.len() >= (count-1)*stride+size);
    Ok((size, b.chunks(stride).take(count)))
}

/// Where a node stands in its parent: a matrix, or a shift, a turn (a quaternion) and a scale.
fn place(node: &Value) -> Result<Place> {
    fn list<const N: usize>(v: &Value, or: [f64; N]) -> Result<[f64; N]> {
        let Some(v) = v.as_array() else { return Ok(or) };
        ensure!(v.len() == N);
        let mut out = or;
        for (to, v) in out.iter_mut().zip(v) { *to = v.as_f64().context("number")?; }
        Ok(out)
    }
    if !node["matrix"].is_null() {
        let m = list(&node["matrix"], [0.; 16])?;
        return Ok(Place { m: std::array::from_fn(|r| [m[r], m[4+r], m[8+r]]), t: [m[12],m[13],m[14]] });
    }
    let [x,y,z,w] = list(&node["rotation"], [0.,0.,0.,1.])?;
    let turn = Place { m: [
        [1.-2.*(y*y+z*z), 2.*(x*y-z*w), 2.*(x*z+y*w)],
        [2.*(x*y+z*w), 1.-2.*(x*x+z*z), 2.*(y*z-x*w)],
        [2.*(x*z-y*w), 2.*(y*z+x*w), 1.-2.*(x*x+y*y)],
    ], t: list(&node["translation"], [0.; 3])? };
    Ok(turn.of(&Place::scale(list(&node["scale"], [1.; 3])?)))
}

/// The meshes of the scene and their places, and the number of the node if points of it hang on joints. A mesh can stand in many places.
/// `stand`: where every node is that a skin can name.
fn scene(doc: &Value, stand: &mut HashMap<usize, Place>, room: &mut Room) -> Result<Vec<(usize, Place, Option<usize>)>> {
    let skins = doc["skins"].is_array();
    let mut shown = Vec::new();
    let none = Vec::new();
    let nodes = doc["nodes"].as_array().unwrap_or(&none);
    let mut open: Vec<(usize, Place)> = Vec::new();
    let listed = &doc["scenes"][num(&doc["scene"]).unwrap_or(0)]["nodes"];
    // A node has one parent at most, so each is met once; in a damaged file they can go round in a circle, or one can be named
    // again and again. They count before they are put on the list, or the list itself could grow without an end.
    let mut left = nodes.len();
    let mut take = |list: &Value| -> Result<Vec<usize>> {
        let list = list.as_array().unwrap_or(&none);
        left = left.checked_sub(list.len()).context("a node inside itself")?;
        list.iter().map(num).collect()
    };
    open.extend(take(listed)?.into_iter().map(|id| (id, Place::HERE)));
    while let Some((id, parent)) = open.pop() {
        let node = nodes.get(id).context("node")?;
        if node["extensions"]["KHR_node_visibility"]["visible"] == false { continue; }
        let here = parent.of(&place(node)?);
        if !node["mesh"].is_null() { shown.push((num(&node["mesh"])?, here, node["skin"].is_u64().then_some(id))); }
        if skins {
            room.take(size_of::<(usize, Place)>()*2)?;
            stand.insert(id, here);
        }
        open.extend(take(&node["children"])?.into_iter().map(|id| (id, here)));
    }
    // a file of meshes only, without a scene
    if shown.is_empty() {
        let meshes = doc["meshes"].as_array().context("meshes")?.len();
        shown.extend((0..meshes).map(|i| (i, Place::HERE, None)));
    }
    Ok(shown)
}

/// The points of a mesh that hang on joints. Where its own node stands says nothing about them.
struct Skin {
    joints: Vec<Place>,
    /// For every point `sets` times four joints, and how much of it hangs on each.
    sets: usize,
    held: Vec<([u16; 4], [f32; 4])>,
}

impl Skin {
    /// `p`: the primitive, which has `count` points.
    fn read(doc: &Value, bytes: &[u8], node: usize, stand: &HashMap<usize, Place>, p: &Value, count: usize, room: &mut Room) -> Result<Self> {
        let skin = &doc["skins"][num(&doc["nodes"][node]["skin"])?];
        let list = skin["joints"].as_array().context("joints")?;
        let mut joints = room.list(list.len())?;
        for joint in list { joints.push(*stand.get(&num(joint)?).context("joint")?); }
        // (without them the points already are where the joints count from)
        if !skin["inverseBindMatrices"].is_null() {
            let (_, binds) = accessor(doc, bytes, &skin["inverseBindMatrices"], "MAT4")?;
            ensure!(binds.size_hint().0 >= joints.len(), "matrices");
            for (joint, b) in joints.iter_mut().zip(binds) {
                let c = [xyz(b,0)?, xyz(b,16)?, xyz(b,32)?, xyz(b,48)?].map(|c| c.map(f64::from));
                *joint = joint.of(&Place { m: std::array::from_fn(|r| [c[0][r], c[1][r], c[2][r]]), t: c[3] });
            }
        }
        // (eight joints for one point are as many as programs write)
        let sets = (0..2).take_while(|i| !p["attributes"][format!("JOINTS_{i}")].is_null()).count();
        let mut held = room.list(count*sets)?;
        held.resize(count*sets, ([0; 4], [0.; 4]));
        for set in 0..sets {
            let (size, by) = accessor(doc, bytes, &p["attributes"][format!("JOINTS_{set}")], "VEC4")?;
            let (wide, shares) = accessor(doc, bytes, &p["attributes"][format!("WEIGHTS_{set}")], "VEC4")?;
            ensure!(size < 16 && by.size_hint().0 >= count && shares.size_hint().0 >= count, "joints");
            for ((held, by), share) in held.iter_mut().skip(set).step_by(sets).zip(by).zip(shares) {
                *held = (std::array::from_fn(|k| match size { 4 => by[k] as u16, _ => u16::from_le_bytes([by[k*2],by[k*2+1]]) }), std::array::from_fn(|k| match wide {
                    4 => share[k] as f32/255.,
                    8 => u16::from_le_bytes([share[k*2],share[k*2+1]]) as f32/65535.,
                    _ => f32::from_le_bytes([share[k*4],share[k*4+1],share[k*4+2],share[k*4+3]]),
                }));
            }
        }
        Ok(Self { joints, sets, held })
    }

    /// Where a point stands, if a joint holds it.
    fn place(&self, point: usize) -> Option<Place> {
        let (mut sum, mut all) = (Place { m: [[0.; 3]; 3], t: [0.; 3] }, 0.);
        for (by, share) in self.held[point*self.sets..(point+1)*self.sets].iter().flat_map(|(by, share)| by.iter().zip(share)) {
            let share = *share as f64;
            if !(share > 0. && share.is_finite()) { continue; }
            let Some(joint) = self.joints.get(*by as usize) else { continue };
            for r in 0..3 {
                for c in 0..3 { sum.m[r][c] += joint.m[r][c]*share; }
                sum.t[r] += joint.t[r]*share;
            }
            all += share;
        }
        (all > 0.).then(|| Place { m: sum.m.map(|r| r.map(|v| v/all)), t: sum.t.map(|v| v/all) })
    }
}

pub fn read(path: &Path, data: &[u8], mesh: &mut Mesh) -> Result<()> {
    let (json, bin) = if data.starts_with(b"glTF") {
        ensure!(u32_at(data,4)? == 2 && u32_at(data,16)? == 0x4e4f534a);
        let end = 20+u32_at(data,12)? as usize;
        let json = data.get(20..end).context("json")?;
        ensure!(u32_at(data,end+4)? == 0x004e4942);
        (json, data.get(end+8..).context("bin")?)
    } else { (data, &[][..]) };
    ensure!(json.len() <= 32<<20, TooLarge);
    mesh.room.take(cost(json))?;
    let doc: Value = serde_json::from_slice(json)?;
    let owned;
    let bytes = if let Some(uri) = doc["buffers"][0]["uri"].as_str() {
        owned = if uri.starts_with("data:") {
            base64(uri.split_once(";base64,").context("data uri")?.1)?
        } else {
            // (looked at as it will be opened: `%2F` is a slash too)
            let name = plain(uri);
            ensure!(name.to_ascii_lowercase().ends_with(".bin"));
            let side = inside(path,&name).context("side file")?;
            let meta = side.symlink_metadata()?;
            ensure!(meta.len() <= FILE, TooLarge);
            read_all(std::fs::File::open(side)?,meta.len(),FILE,&mesh.closed)?
        };
        owned.as_slice()
    } else { bin };
    let mut folder = None;
    let mut load = |mesh: &mut Mesh, image: &Value| -> Option<usize> {
        let source = if let Some(uri) = image["uri"].as_str() {
            if uri.starts_with("data:") { Source::bytes(base64(uri.split_once(";base64,")?.1).ok()?) }
            else {
                let name = plain(uri);
                // where the model says, as two folders can have a picture of the same name; and if it is not there, by its name alone
                let named = if name.contains('/') { inside(path,&name) } else { None };
                Source::File(named.or_else(|| folder.get_or_insert_with(|| Folder::of(path)).find(&name))?)
            }
        } else {
            let view = &doc["bufferViews"][image["bufferView"].as_u64()? as usize];
            if view["buffer"] != 0 { return None; }
            let from = view["byteOffset"].as_u64().unwrap_or(0) as usize;
            let part = bytes.get(from..)?.get(..view["byteLength"].as_u64()? as usize)?;
            // (a damaged file can give the same bytes to thousands of pictures)
            mesh.room.take(part.len()).ok()?;
            Source::bytes(part.to_vec())
        };
        mesh.picture(source)
    };
    // (one that cannot be read is not tried again for every material that names it)
    let mut known: HashMap<usize, Option<usize>> = HashMap::new();
    let mut picture = |mesh: &mut Mesh, id: &Value| -> Option<usize> {
        let texture = &doc["textures"][id["index"].as_u64()? as usize];
        let number = texture["source"].as_u64().or_else(|| texture["extensions"]["EXT_texture_webp"]["source"].as_u64())? as usize;
        *known.entry(number).or_insert_with(|| load(mesh, &doc["images"][number]))
    };
    // (as many as can have a number; the rest look as if they had none)
    let materials = doc["materials"].as_array().into_iter().flatten().take(u16::MAX as usize).map(|m| {
        ensure!(!mesh.closed.load(Relaxed), "closed");
        let factor = &m["pbrMetallicRoughness"]["baseColorFactor"];
        let texture = picture(mesh, &m["pbrMetallicRoughness"]["baseColorTexture"]);
        let through = m["extensions"]["KHR_materials_transmission"]["transmissionFactor"].as_f64().unwrap_or(0.) as f32;
        let alpha = match m["alphaMode"].as_str() {
            Some("MASK") => Alpha::Cut(m["alphaCutoff"].as_f64().unwrap_or(0.5) as f32),
            Some("BLEND") => Alpha::Glass(factor[3].as_f64().unwrap_or(1.) as f32*(1.-0.6*through)),
            _ if through > 0. => Alpha::Glass(1.-0.6*through),
            _ => Alpha::None,
        };
        Ok(mesh.add(Material { color: std::array::from_fn(|k| factor[k].as_f64().unwrap_or(1.) as f32), texture, alpha }))
    }).collect::<Result<Vec<u16>>>()?;
    let (mut budget, mut parts) = (12*MAX, PARTS);
    let mut stand = HashMap::new();
    let shown = scene(&doc, &mut stand, &mut mesh.room)?;
    let room = mesh.room;
    for (id, place, skinned) in shown {
        for p in doc["meshes"][id]["primitives"].as_array().context("primitives")? {
            ensure!(!mesh.closed.load(Relaxed), "closed");
            parts = parts.checked_sub(1).ok_or(TooLarge)?;
            if p["mode"].as_u64().unwrap_or(4) != 4 { continue; }
            let (_, positions) = accessor(&doc, bytes, &p["attributes"]["POSITION"], "VEC3")?;
            budget = budget.checked_sub(positions.size_hint().0).ok_or(TooLarge)?;
            // (the lists of the part before are gone)
            mesh.room = room;
            let mut points = mesh.room.list(positions.size_hint().0)?;
            // (a skin that cannot be read leaves the mesh where its node is)
            let before = mesh.room;
            let skin = skinned.and_then(|node| Skin::read(&doc, bytes, node, &stand, p, positions.size_hint().0, &mut mesh.room).ok());
            if skin.is_none() { mesh.room = before; }
            let held = |i: usize| skin.as_ref().and_then(|s| s.place(i));
            for (i, b) in positions.enumerate() { points.push(held(i).unwrap_or(place).point(xyz(b,0)?.map(f64::from)).map(|v| v as f32)); }
            let mut ids: Vec<usize>;
            if p["indices"].is_null() { ids = mesh.room.list(points.len())?; ids.extend(0..points.len()); } else {
                let (size, indices) = accessor(&doc, bytes, &p["indices"], "SCALAR")?;
                budget = budget.checked_sub(indices.size_hint().0).ok_or(TooLarge)?;
                ids = mesh.room.list(indices.size_hint().0)?;
                ids.extend(indices.map(|b| match size {
                    1 => b[0] as usize, 2 => u16::from_le_bytes([b[0],b[1]]) as usize,
                    _ => u32::from_le_bytes([b[0],b[1],b[2],b[3]]) as usize,
                }));
            }
            // (what is missing or written in a way not read here costs the looks, not the model)
            let facing = place.facing();
            let mut normals: Vec<Point> = Vec::new();
            if let Ok((_, all)) = accessor(&doc, bytes, &p["attributes"]["NORMAL"], "VEC3") {
                normals = mesh.room.list(points.len())?;
                for (i, b) in all.take(points.len()).enumerate() {
                    normals.push(held(i).map_or(facing, |p| p.facing()).direction(xyz(b,0)?.map(f64::from)).map(|v| v as f32));
                }
            }
            let set = p["material"].as_u64().map_or(0, |m| doc["materials"][m as usize]["pbrMetallicRoughness"]["baseColorTexture"]["texCoord"].as_u64().unwrap_or(0));
            let mut uvs: Vec<[f32; 2]> = Vec::new();
            if let Ok((_, all)) = accessor(&doc, bytes, &p["attributes"][format!("TEXCOORD_{set}")], "VEC2") {
                uvs = mesh.room.list(points.len())?;
                for b in all.take(points.len()) { uvs.push([f32::from_bits(u32_at(b,0)?), f32::from_bits(u32_at(b,4)?)]); }
            }
            let material = p["material"].as_u64().and_then(|m| materials.get(m as usize)).copied().unwrap_or(0);
            for tri in ids.chunks_exact(3) {
                let corners = [0,1,2].map(|k| Corner { normal: normals.get(tri[k]).copied().unwrap_or_default(), uv: uvs.get(tri[k]).copied().unwrap_or_default() });
                mesh.dressed(&points,tri,&corners,material)?;
            }
        }
    }
    Ok(())
}
