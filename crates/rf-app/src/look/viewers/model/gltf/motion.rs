//! What moves in a glTF file: the keys of its nodes, and which points of a skin hang on which node.
//!
//! Every animation is a take. It has channels, each for one property of one node, and a channel has a list of times and a list of values.
//! The shapes that a model blends (`weights`) and what extensions move are not read.
use super::*;
use std::collections::HashSet;
use crate::t;
use super::super::{mesh::pack, motion::{Held, Motion, Stands, Take, open as wanted}, room::entry};

/// The file counts no pictures. If its keys do not tell how many a second there were, there are so many.
const RATE: f64 = 30.;
const RATES: [f64; 13] = [24., 24_000./1001., 25., 30., 30_000./1001., 48., 50., 60., 60_000./1001., 72., 96., 100., 120.];

const PROPERTIES: [&str; 3] = ["translation", "rotation", "scale"];

#[derive(Clone, Copy, PartialEq)]
enum Way { Line, Step, Curve }

/// The keys of one property of a node.
#[derive(Clone, Copy)]
struct Track {
    part: usize,
    /// 0 where it is, 1 how it is turned, 2 its size.
    property: usize,
    way: Way,
    times: usize,
    /// Where its values begin. A curve has three for each key: how steep it arrives, the value, and how steep it leaves.
    values: usize,
}

struct Tree {
    /// Parents stand before their children. (`None`: a matrix, which cannot move.)
    parts: Vec<(Place, Option<Said>, Option<usize>)>,
    times: Vec<Vec<f32>>,
    values: Vec<Vec<f32>>,
    /// Where a take begins, and its tracks in the order of the parts.
    takes: Vec<(f64, Vec<Track>)>,
}

impl Track {
    fn at<const N: usize>(&self, tree: &Tree, time: f64) -> [f64; N] {
        let (times, values) = (&tree.times[self.times], &tree.values[self.values]);
        let each = if self.way == Way::Curve { 3 } else { 1 };
        // (`part`: which of the three)
        let get = |key: usize, part: usize| -> [f64; N] { std::array::from_fn(|k| values[(key*each+part)*N+k] as f64) };
        let value = |key: usize| get(key, each/2);
        let next = times.partition_point(|&t| t as f64 <= time);
        if next == 0 { return value(0); }
        if next == times.len() || self.way == Way::Step { return value(next-1); }
        let (a, b, from) = (value(next-1), value(next), times[next-1] as f64);
        let long = times[next] as f64-from;
        let s = (time-from)/long;
        if self.way == Way::Curve {
            let (out, into) = (get(next-1,2), get(next,0));
            let (s2, s3) = (s*s, s*s*s);
            return std::array::from_fn(|k| (2.*s3-3.*s2+1.)*a[k] + (s3-2.*s2+s)*long*out[k] + (3.*s2-2.*s3)*b[k] + (s3-s2)*long*into[k]);
        }
        let (mut p, mut q) = (1.-s, s);
        if self.property == 1 {
            // a turn goes the shorter way, at an even speed
            let cos: f64 = (0..N).map(|k| a[k]*b[k]).sum::<f64>();
            let angle = cos.abs().min(1.).acos();
            if angle > 1e-3 { (p, q) = ((p*angle).sin()/angle.sin(), (q*angle).sin()/angle.sin()); }
            if cos < 0. { q = -q; }
        }
        std::array::from_fn(|k| a[k]*p + b[k]*q)
    }
}

/// A turn must have the length 1, or it would be a size as well.
fn turned(q: [f64; 4]) -> [f64; 4] {
    let long = q.iter().map(|v| v*v).sum::<f64>().sqrt();
    if long > 0. && long.is_finite() { q.map(|v| v/long) } else { [0.,0.,0.,1.] }
}

impl Stands for Tree {
    fn stand(&self, take: usize, time: f64, out: &mut Vec<Place>) {
        let (start, tracks) = &self.takes[take];
        let mut tracks = tracks.iter().peekable();
        for (i, (still, said, parent)) in self.parts.iter().enumerate() {
            let mut now = None;
            while let Some(track) = tracks.next_if(|t| t.part == i) {
                let Some(said) = said else { continue };
                let now = now.get_or_insert(*said);
                match track.property {
                    0 => now.shift = track.at(self,start+time),
                    1 => now.turn = turned(track.at(self,start+time)),
                    _ => now.scale = track.at(self,start+time),
                }
            }
            let own = now.map_or(*still, |said| said.place());
            out.push(parent.map_or(own, |p: usize| out[p].of(&own)));
        }
    }
}

/// The numbers of an accessor, `wide` of them for each thing it counts. (Whole numbers are shares of the largest one.)
fn numbers(doc: &Value, data: &Data, id: &Value, kind: &str, wide: usize, room: &mut Room) -> Result<Vec<f32>> {
    let a = &doc["accessors"][num(id)?];
    ensure!(a["type"] == kind, "type");
    let component = num(&a["componentType"])?;
    let size = match component { 5120 | 5121 => 1, 5122 | 5123 => 2, 5126 => 4, _ => anyhow::bail!("type") };
    ensure!(component == 5126 || a["normalized"] == true, "type");
    let all = elements(doc, data, a, size*wide)?;
    let mut out = room.list(all.size_hint().0*wide)?;
    for b in all {
        out.extend(b[..size*wide].chunks_exact(size).map(|b| match component {
            5120 => (b[0] as i8 as f32/127.).max(-1.),
            5121 => b[0] as f32/255.,
            5122 => (i16::from_le_bytes([b[0],b[1]]) as f32/32767.).max(-1.),
            5123 => u16::from_le_bytes([b[0],b[1]]) as f32/65535.,
            _ => f32::from_le_bytes([b[0],b[1],b[2],b[3]]),
        }));
    }
    Ok(out)
}

/// Pictures a second, if the keys stand as evenly as those that a program has written for every picture.
fn rate(times: &[f32]) -> Option<f64> {
    let [first, .., last] = times else { return None };
    let gaps = (times.len()-1) as f64;
    let gap = (*last as f64-*first as f64)/gaps;
    if gaps < 2. || gap <= 0. || times.windows(2).any(|w| ((w[1]-w[0]) as f64-gap).abs() > gap*0.05) { return None; }
    let near = |r: f64| (r*gap-1.).abs();
    RATES.into_iter().min_by(|a, b| near(*a).total_cmp(&near(*b))).filter(|r| near(*r) < 0.002)
}

/// The nodes that the picture needs while they are found: each comes in with everything it hangs on.
struct Growing<'a> {
    nodes: &'a [Value],
    parent_of: HashMap<usize, usize>,
    number: HashMap<usize, usize>,
    parts: Vec<(Place, Option<Said>, Option<usize>)>,
}

impl Growing<'_> {
    fn part(&mut self, node: usize, room: &mut Room) -> Result<usize> {
        let mut chain = vec![];
        let mut at = Some(node);
        while let Some(node) = at.filter(|n| !self.number.contains_key(n)) {
            ensure!(chain.len() <= self.nodes.len(), "a node inside itself");
            chain.push(node);
            at = self.parent_of.get(&node).copied();
        }
        let mut parent = at.and_then(|n| self.number.get(&n).copied());
        for node in chain.into_iter().rev() {
            room.take(entry::<(Place, Option<Said>, Option<usize>)>() + entry::<(usize, usize)>())?;
            let (still, said) = place(self.nodes.get(node).context("node")?)?;
            self.parts.push((still, said, parent));
            parent = Some(self.parts.len()-1);
            self.number.insert(node, self.parts.len()-1);
        }
        parent.context("node")
    }
}

/// Whether the file has keys for a place, a turn or a size at all.
pub fn any(doc: &Value) -> bool {
    doc["animations"].as_array().into_iter().flatten().any(|a| a["channels"].as_array().into_iter().flatten().any(|c| PROPERTIES.iter().any(|p| c["target"]["path"] == *p)))
}

/// `count`: how many triangles are shown. `None`: nothing of them moves.
pub fn read(path: &Path, data: &[u8], shown: &[Shown], count: usize, closed: &AtomicBool, room: &mut Room) -> Result<Option<Motion>> {
    let (doc, bytes) = open(path, data, closed, room)?;
    let bytes = &bytes;
    let none = Vec::new();
    let nodes = doc["nodes"].as_array().unwrap_or(&none);
    let mut parent_of = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        for child in node["children"].as_array().unwrap_or(&none) {
            room.take(entry::<(usize, usize)>())?;
            parent_of.insert(num(child)?, i);
        }
    }
    let mut tree = Growing { nodes, parent_of, number: HashMap::new(), parts: Vec::new() };
    let mut stand = HashMap::new();
    scene(&doc, &mut stand, room)?;
    let mut skins = HashSet::new();
    for s in shown {
        wanted(closed)?;
        tree.part(s.part, room)?;
        let Some(skin) = doc["nodes"][s.part]["skin"].as_u64() else { continue };
        room.take(entry::<usize>())?;
        if !skins.insert(s.part) { continue; }
        for joint in doc["skins"][skin as usize]["joints"].as_array().unwrap_or(&none) {
            // (one that is not in the scene: `Skin::read` does not take the skin)
            if let Some(joint) = joint.as_u64().map(|j| j as usize).filter(|j| stand.contains_key(j)) { tree.part(joint, room)?; }
        }
    }

    let (mut times, mut values): (Vec<Vec<f32>>, Vec<Vec<f32>>) = (Vec::new(), Vec::new());
    // (one list of times often serves every node)
    let mut known: HashMap<usize, Option<usize>> = HashMap::new();
    let (mut takes, mut named, mut fastest) = (Vec::new(), Vec::new(), None);
    for animation in doc["animations"].as_array().unwrap_or(&none) {
        let mut tracks: Vec<Track> = Vec::new();
        let (mut from, mut to) = (f64::MAX, f64::MIN);
        for channel in animation["channels"].as_array().unwrap_or(&none) {
            wanted(closed)?;
            let (Some(property), Some(node)) = (PROPERTIES.iter().position(|p| channel["target"]["path"] == *p), channel["target"]["node"].as_u64()) else { continue };
            let Some(&part) = tree.number.get(&(node as usize)) else { continue };
            let Some(sampler) = channel["sampler"].as_u64().and_then(|s| animation["samplers"].get(s as usize)) else { continue };
            let way = match sampler["interpolation"].as_str() { Some("STEP") => Way::Step, Some("CUBICSPLINE") => Way::Curve, _ => Way::Line };
            let Some(input) = sampler["input"].as_u64().map(|i| i as usize) else { continue };
            room.take(entry::<Track>())?;
            if !known.contains_key(&input) {
                room.take(entry::<(usize, Option<usize>)>() + entry::<Vec<f32>>())?;
                let before = *room;
                let list = numbers(&doc, bytes, &sampler["input"], "SCALAR", 1, room).and_then(|t| { ensure!(t.iter().all(|t| t.is_finite()) && t.is_sorted(), "keys"); Ok(t) });
                known.insert(input, match list {
                    Ok(list) => { times.push(list); Some(times.len()-1) }
                    Err(e) if e.is::<TooLarge>() => return Err(e),
                    // (without keys that cannot be read the property stays as it is)
                    Err(_) => { *room = before; None }
                });
            }
            let Some(own) = known[&input] else { continue };
            let (kind, wide) = if property == 1 { ("VEC4", 4) } else { ("VEC3", 3) };
            let before = *room;
            let list = match numbers(&doc, bytes, &sampler["output"], kind, wide, room) {
                Ok(list) => list,
                Err(e) if e.is::<TooLarge>() => return Err(e),
                Err(_) => { *room = before; continue; }
            };
            let keys = times[own].len();
            let each = if way == Way::Curve { 3 } else { 1 };
            if list.len() < keys*each*wide || list.iter().any(|v| !v.is_finite()) { *room = before; continue; }
            // (a node that stays where it is has keys too, often as many as the others)
            if keys > 1 && list.chunks_exact(wide*each).any(|k| k != &list[..wide*each]) || way == Way::Curve && list[..keys*each*wide].chunks_exact(wide*3).any(|k| k[..wide].iter().chain(&k[wide*2..]).any(|v| *v != 0.)) {
                (from, to) = (from.min(times[own][0] as f64), to.max(times[own][keys-1] as f64));
                if let Some(rate) = rate(&times[own]) { fastest = Some(fastest.map_or(rate, |f: f64| f.max(rate))); }
            }
            room.take(entry::<Vec<f32>>())?;
            values.push(list);
            tracks.push(Track { part, property, way, times: own, values: values.len()-1 });
        }
        if !(to > from && to-from < 86_400.) { continue; }
        tracks.sort_by_key(|t| t.part);
        named.push(Take { name: animation["name"].as_str().unwrap_or_default().chars().take(100).collect(), from, long: to-from });
        takes.push((from, tracks));
    }
    if takes.is_empty() { return Ok(None); }
    // A program can write a scene as one animation for every object. Where no two of them move the same thing, they are one motion, and
    // that comes first; each can still be chosen by itself.
    let every = takes.iter().map(|(_, tracks)| tracks.len()).sum::<usize>();
    room.take(every*(entry::<(usize, usize)>() + entry::<Track>()))?;
    let mut moved = HashSet::new();
    if takes.len() > 1 && takes.iter().flat_map(|(_, tracks)| tracks).all(|t| moved.insert((t.part,t.property))) {
        let from = named.iter().map(|t| t.from).fold(f64::MAX, f64::min);
        let to = named.iter().map(|t| t.from+t.long).fold(f64::MIN, f64::max);
        let mut all: Vec<Track> = takes.iter().flat_map(|(_, tracks)| tracks).copied().collect();
        all.sort_by_key(|t| t.part);
        named.insert(0, Take { name: t!("Hepsi birlikte").into(), from, long: to-from });
        takes.insert(0, (from,all));
    }

    let mut still: Vec<Place> = Vec::with_capacity(tree.parts.len());
    for (own, _, parent) in &tree.parts { still.push(parent.map_or(*own, |p| still[p].of(own))); }
    let number = tree.number;
    let stands = Tree { parts: tree.parts, times, values, takes };
    let mut motion = Motion::new(named, fastest.unwrap_or(RATE), Box::new(stands), count, room)?;
    for s in shown {
        wanted(closed)?;
        let before = *room;
        // (triangle for triangle as they were read the first time)
        ensure!(motion.count() == s.first, "triangles");
        let part = *number.get(&s.part).context("node")?;
        let p = &doc["meshes"][num(&nodes[s.part]["mesh"])?]["primitives"][s.shape];
        let points = numbers(&doc, bytes, &p["attributes"]["POSITION"], "VEC3", 3, room)?;
        let mut places = vec![(part as u32, Place::HERE)];
        let mut held: Vec<Held> = Vec::new();
        // (as in the model that stands still: a skin that cannot be read leaves the mesh where its node is)
        let after = *room;
        let skin = match skins.contains(&s.part).then(|| Skin::read(&doc, bytes, s.part, &stand, p, points.len()/3, room)) {
            Some(Err(e)) if e.is::<TooLarge>() => return Err(e),
            Some(Err(_)) => { *room = after; None }
            skin => skin.and_then(Result::ok),
        };
        if let Some(skin) = skin {
            for (joint, bind) in &skin.nodes { places.push((*number.get(joint).context("joint")? as u32, *bind)); }
            held = room.list(points.len()/3)?;
            for point in 0..points.len()/3 {
                let mut one = Held::default();
                for (by, share) in skin.held[point*skin.sets..(point+1)*skin.sets].iter().flat_map(|(by, share)| by.iter().zip(share)) {
                    // (a joint that is not there costs nothing)
                    if (*by as usize) < skin.nodes.len() { one.add(u16::try_from(*by as usize+1)?, *share); }
                }
                one.whole();
                held.push(one);
            }
        }
        let normals = numbers(&doc, bytes, &p["attributes"]["NORMAL"], "VEC3", 3, room).unwrap_or_default();
        let read = *room;
        motion.part(points.as_chunks::<3>().0.iter().copied(), &places, (!held.is_empty()).then_some(&held[..]), still[part], room)?;
        let normal = |i: usize| normals.as_chunks::<3>().0.get(i).map_or(0, |n| pack(*n));
        let mut face = |t: [usize; 3]| motion.triangle(t, t.map(normal));
        if p["indices"].is_null() { for i in 0..points.len()/9 { face([i*3,i*3+1,i*3+2])?; } } else {
            let (size, all) = accessor(&doc, bytes, &p["indices"], "SCALAR")?;
            let mut all = all.map(|b| whole(b,size));
            while let (Some(a), Some(b), Some(c)) = (all.next(), all.next(), all.next()) { face([a,b,c])?; }
        }
        // (what was read here is thrown away, what the part took stays)
        room.back(before, read);
    }
    // (the points of a skin stood where the joints had them)
    motion.still = still;
    Ok(Some(motion))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::super::motion::{Moving, ROOM};

    /// The corners of the one triangle that every node here shows.
    const POINTS: [f32; 9] = [0.,0.,0., 1.,0.,0., 0.,2.,0.];

    /// A small binary file: lists of numbers, and the rest of its text.
    #[derive(Default)]
    struct File { bin: Vec<u8>, views: Vec<String>, lists: Vec<String> }

    impl File {
        fn new() -> Self { let mut f = Self::default(); f.list(&POINTS,"VEC3",3); f }

        fn list(&mut self, values: &[f32], kind: &str, wide: usize) -> usize {
            self.views.push(format!(r#"{{"buffer":0,"byteOffset":{},"byteLength":{}}}"#, self.bin.len(), values.len()*4));
            self.lists.push(format!(r#"{{"bufferView":{},"componentType":5126,"type":"{kind}","count":{}}}"#, self.lists.len(), values.len()/wide));
            self.bin.extend(values.iter().flat_map(|v| v.to_le_bytes()));
            self.lists.len()-1
        }

        /// One animation, of `(node, property, way, times, values)`.
        fn animation(&mut self, name: &str, keys: &[(usize, &str, &str, &[f32], &[f32])]) -> String {
            let (mut channels, mut samplers) = (Vec::new(), Vec::new());
            for (node, property, way, times, values) in keys {
                let (kind, wide) = if *property == "rotation" { ("VEC4", 4) } else { ("VEC3", 3) };
                let (input, output) = (self.list(times,"SCALAR",1), self.list(values,kind,wide));
                channels.push(format!(r#"{{"sampler":{},"target":{{"node":{node},"path":"{property}"}}}}"#, samplers.len()));
                samplers.push(format!(r#"{{"input":{input},"output":{output},"interpolation":"{way}"}}"#));
            }
            format!(r#"{{"name":"{name}","channels":[{}],"samplers":[{}]}}"#, channels.join(","), samplers.join(","))
        }

        /// `skin`: what the triangle says about its joints.
        fn written(&self, nodes: &str, animations: &[String], skin: &str, more: &str) -> Vec<u8> {
            let all = (0..nodes.matches("{\"n\"").count()).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
            let mut json = format!(r#"{{"buffers":[{{"byteLength":{}}}],"bufferViews":[{}],"accessors":[{}],"scenes":[{{"nodes":[{all}]}}],"nodes":[{nodes}],
                "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0{skin}}}}}]}}],"animations":[{}]{more}}}"#, self.bin.len(), self.views.join(","), self.lists.join(","), animations.join(",")).into_bytes();
            while json.len()%4 != 0 { json.push(b' '); }
            let mut glb = b"glTF".to_vec();
            for n in [2, (28+json.len()+self.bin.len()) as u32, json.len() as u32, 0x4e4f534a] { glb.extend(n.to_le_bytes()); }
            glb.extend(json);
            glb.extend((self.bin.len() as u32).to_le_bytes());
            glb.extend(b"BIN\0");
            glb.extend(&self.bin);
            glb
        }
    }

    fn open(bytes: &[u8], most: usize) -> Result<Option<(Mesh, Moving)>> {
        let mesh = Mesh::read(Path::new("x.glb"), "glb", bytes, Default::default(), MAX)?;
        let Some(shown) = &mesh.shown else { return Ok(None) };
        let mut room = Room::of(most);
        let motion = read(Path::new("x.glb"), bytes, shown, mesh.triangles.len(), &mesh.closed, &mut room)?;
        let moving = motion.map(|m| Moving::of(m, &mesh, &Default::default(), &mut room)).transpose()?;
        Ok(moving.map(|m| (mesh, m)))
    }

    fn same(ours: Point, right: [f32; 3]) { assert!((0..3).all(|k| (ours[k]-right[k]).abs() < 1e-4), "{ours:?} and not {right:?}"); }

    #[test]
    fn model_gltf_keys_go_on_the_way_the_file_says() {
        let of = |property: &str, way: &str, times: &[f32], values: &[f32], right: &[(f64, [f32; 3])]| {
            let mut file = File::new();
            let moves = file.animation("a", &[(0,property,way,times,values)]);
            let (_, mut m) = open(&file.written(r#"{"n":0,"mesh":0}"#,&[moves],"",""),ROOM).unwrap().unwrap();
            assert_eq!((m.motion.takes[0].from,m.motion.takes[0].long), (times[0] as f64,(times[times.len()-1]-times[0]) as f64));
            // (the corner that a turn moves)
            for (time, right) in right { same(m.unframed(0,*time)[1], *right); }
        };
        let x = [0.,0.,0., 10.,0.,0., 30.,0.,0.];
        of("translation","LINEAR",&[1.,2.,4.],&x,&[(0.,[1.,0.,0.]),(0.5,[6.,0.,0.]),(2.,[21.,0.,0.]),(3.,[31.,0.,0.]),(9.,[31.,0.,0.])]);
        of("translation","STEP",&[1.,2.,4.],&x,&[(0.5,[1.,0.,0.]),(1.,[11.,0.,0.]),(2.9,[11.,0.,0.]),(3.,[31.,0.,0.])]);
        // arrives, is, leaves: 0.125*2*3 + 0.5*4 + 0.125*2*1 in the middle
        of("translation","CUBICSPLINE",&[0.,2.],&[0.,0.,0., 0.,0.,0., 3.,0.,0., -1.,0.,0., 4.,0.,0., 0.,0.,0.],&[(0.,[1.,0.,0.]),(1.,[4.,0.,0.]),(2.,[5.,0.,0.])]);
        of("scale","LINEAR",&[0.,1.],&[1.,1.,1., 3.,1.,1.],&[(0.25,[1.5,0.,0.])]);
        // a quarter turn around z, the second key written from its other side: the shorter way, at an even speed
        let half = 0.5f32.sqrt();
        of("rotation","LINEAR",&[0.,1.],&[0.,0.,0.,1., 0.,0.,-half,-half],&[(1./3.,[0.75f32.sqrt(),0.5,0.]),(1.,[0.,1.,0.])]);
    }

    /// The triangle on two joints, the nodes 1 and 2; its tip half on the second one, which has gone up from 1 to 3 since it was bound.
    fn on_joints(node: &str, skin: usize, joint: (&str, &[f32])) -> Vec<u8> {
        let mut file = File::new();
        let by = file.lists.len();
        file.views.push(format!(r#"{{"buffer":0,"byteOffset":{},"byteLength":12}}"#, file.bin.len()));
        file.lists.push(format!(r#"{{"bufferView":{by},"componentType":5121,"type":"VEC4","count":3}}"#));
        file.bin.extend([0u8,0,0,0, 0,0,0,0, 0,1,0,0]);
        let shares = file.list(&[1.,0.,0.,0., 1.,0.,0.,0., 0.5,0.5,0.,0.],"VEC4",4);
        let bind = |up: f32| [1.,0.,0.,0., 0.,1.,0.,0., 0.,0.,1.,0., 0.,up,0.,1.];
        let binds = file.list(&[bind(0.),bind(-1.)].concat(),"MAT4",16);
        let moves = file.animation("a", &[(2,joint.0,"LINEAR",&[0.,1.],joint.1)]);
        file.written(&format!(r#"{{"n":0,"mesh":0,"skin":{skin}{node}}},{{"n":1}},{{"n":2,"translation":[0,3,0]}}"#), &[moves], &format!(r#","JOINTS_0":{by},"WEIGHTS_0":{shares}"#),
            &format!(r#","skins":[{{"joints":[1,2],"inverseBindMatrices":{binds}}},{{"joints":[1,9]}}]"#))
    }

    #[test]
    fn model_gltf_skin_moves_with_its_joints() {
        // (a turn by half around x: where the node of the mesh stands does not count, also not for the way the surface faces)
        let (mesh, mut m) = open(&on_joints(r#","rotation":[1,0,0,0]"#,0,("translation",&[0.,3.,0., 0.,5.,0.])),ROOM).unwrap().unwrap();
        for (time, up) in [(0.,3.),(0.5,3.5),(1.,4.)] {
            let at = m.unframed(0,time);
            same(at[1],[1.,0.,0.]);
            same(at[2],[0.,up,0.]);
        }
        m.show(0,0.,0.).unwrap();
        let still = mesh.rounded(&Default::default()).unwrap()[0].map(super::super::super::mesh::unpack);
        for (ours, still) in m.mesh.normals[0].map(super::super::super::mesh::unpack).into_iter().zip(still) {
            assert!(still[2] > 0.99 && ours[2] > 0.99, "{ours:?} {still:?}");
        }
        // and the model starts from where it stood still
        for (ours, still) in m.mesh.triangles[0].into_iter().zip(mesh.triangles[0]) { same(ours,still); }
        // a joint that is not there: the mesh stays with its own node, which nothing moves
        assert!(open(&on_joints("",1,("translation",&[0.,3.,0., 0.,5.,0.])),ROOM).unwrap().is_none());
    }

    #[test]
    fn model_gltf_with_an_animation_for_every_part_plays_them_together() {
        let nodes = r#"{"n":0,"mesh":0},{"n":1,"mesh":0,"translation":[0,0,5]}"#;
        let up = [0.,0.,0., 0.,4.,0.];
        let mut file = File::new();
        let (a, b) = (file.animation("a", &[(0,"translation","LINEAR",&[0.,1.],&up)]), file.animation("b", &[(1,"translation","LINEAR",&[1.,3.],&up)]));
        let (_, mut m) = open(&file.written(nodes,&[a,b],"",""),ROOM).unwrap().unwrap();
        assert_eq!(m.motion.takes.iter().map(|t| (t.from,t.long)).collect::<Vec<_>>(), [(0.,3.),(0.,1.),(1.,2.)]);
        assert_eq!((&m.motion.takes[1].name[..],&m.motion.takes[2].name[..]), ("a","b"));
        // (the last node is read first; it waits for its time)
        let at = m.unframed(0,2.);
        same(at[3],[0.,4.,0.]);
        same(at[0],[0.,2.,0.]);
        // by itself the other part stays where the file has it
        same(m.unframed(1,1.)[0],[0.,0.,5.]);
        // two that move the same part are two motions of it
        let mut file = File::new();
        let two = ["walk","run"].map(|name| file.animation(name, &[(0,"translation","LINEAR",&[0.,1.],&up)]));
        let (_, m) = open(&file.written(nodes,&two,"",""),ROOM).unwrap().unwrap();
        assert_eq!(m.motion.takes.iter().map(|t| &t.name[..]).collect::<Vec<_>>(), ["walk","run"]);
    }

    #[test]
    fn model_gltf_keys_that_cannot_be_read_leave_the_model_still() {
        let of = |property: &str, times: &[f32], values: &[f32]| {
            let mut file = File::new();
            let moves = file.animation("a", &[(0,property,"LINEAR",times,values)]);
            file.written(r#"{"n":0,"mesh":0}"#,&[moves],"","")
        };
        let up = [0.,0.,0., 0.,4.,0.];
        assert!(open(&of("translation",&[0.,1.],&up),ROOM).unwrap().is_some());
        for (times, values) in [(&[1f32,0.][..],&up[..]),(&[0.,f32::NAN],&up),(&[0.,0.],&up),(&[0.,1.],&up[..3]),(&[0.,1.],&[0.,0.,0., 0.,f32::INFINITY,0.]),(&[0.,1e9],&up),(&[0.],&up[..3])] {
            assert!(open(&of("translation",times,values),ROOM).unwrap().is_none(), "{times:?} {values:?}");
        }
        // nothing that could move the model is looked for a second time
        assert!(Mesh::read(Path::new("x.glb"),"glb",&of("weights",&[0.,1.],&up),Default::default(),MAX).unwrap().shown.is_none());
        // more memory than there is: said, and not a crash
        assert!(open(&of("translation",&[0.,1.],&up),1000).is_err_and(|e| e.is::<TooLarge>()));
    }
}
