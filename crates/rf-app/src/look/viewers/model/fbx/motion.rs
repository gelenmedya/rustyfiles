//! What moves in an FBX file: the keys of its parts and bones, and which points of a skin hang on which bone.
//!
//! A take (`AnimationStack`) has layers, of which the first one is read here. A layer has a curve node for each moving property of a part,
//! and that has a curve for each of the three axes. All of them are objects that find each other by the list of connections. FBX 6 kept
//! its takes in another way, and its models stand still.
use super::*;
use super::super::{mesh::pack, motion::{Held, Motion, Stands, Take, open}, room::entry};
use std::collections::HashSet;

/// One key and what belongs to it, whichever of the lists of [`Found`] it goes to; the smallest list has room for four.
const LINK: usize = entry::<(Key, Vec<Key>)>() + 4*size_of::<Key>();

/// The keys of one number.
struct Curve {
    /// In seconds, from the zero of the file.
    times: Vec<f64>,
    values: Vec<f32>,
    /// How it goes on from a key to the next one, and up to which key that holds.
    ways: Vec<(usize, Way)>,
}

#[derive(Clone, Copy, Default)]
struct Way {
    flags: u32,
    /// How steep it leaves its key and arrives at the next one, in units a second; and how far their pull reaches, as a share of the way.
    slopes: [f32; 2],
    pulls: [f32; 2],
}

const CONSTANT: u32 = 2;
const CUBIC: u32 = 8;
/// Of a constant key: the value is already that of the next one.
const NEXT: u32 = 0x100;
/// Of a cubic key: the program works the slope out (in one of two ways), unless a person has set it.
const AUTO: u32 = 0x300;
const SET: u32 = 0x400;
/// How it works them out: level next to a key of the same value; along the line between the neighbours, where the others take the middle
/// of the two slopes; and, together with that, never past a neighbour.
const LEVEL: u32 = 0x1000;
const BETWEEN: u32 = 0x2000;
const BOUNDED: u32 = 0x6000;
/// The pull of a slope is not the usual third.
const PULLS: [u32; 2] = [0x0100_0000, 0x0200_0000];

impl Curve {
    fn way(&self, key: usize) -> Way {
        self.ways.get(self.ways.partition_point(|w| w.0 <= key)).or(self.ways.last()).map_or_else(Way::default, |w| w.1)
    }

    /// The slope at a key that the program works out. (As Autodesk's own library does it, tried with files made for that.)
    fn auto(&self, key: usize, flags: u32) -> f64 {
        let to = |a: usize, b: usize| {
            let run = self.times[b]-self.times[a];
            if run > 0. { (self.values[b] as f64-self.values[a] as f64)/run } else { 0. }
        };
        let bounded = flags & BOUNDED == BOUNDED;
        let last = self.times.len()-1;
        if key == 0 || key == last { return if bounded || last == 0 { 0. } else if key == 0 { to(0,1) } else { to(last-1,last) }; }
        let (before, after) = (to(key-1,key), to(key,key+1));
        if flags & LEVEL != 0 && (before == 0. || after == 0.) { return 0.; }
        if flags & BETWEEN == 0 { return (before+after)/2.; }
        let slope = to(key-1,key+1);
        if !bounded { return slope; }
        // (the pull of a slope goes over a third of the way)
        let most = |side: f64| (3.*side*slope.signum()).max(0.);
        slope.signum()*slope.abs().min(most(before)).min(most(after))
    }

    fn slope(&self, key: usize, set: f32) -> f64 {
        let flags = self.way(key).flags;
        if flags & CUBIC != 0 && flags & AUTO != 0 && flags & SET == 0 { self.auto(key,flags) } else { set as f64 }
    }

    fn at(&self, time: f64) -> f64 {
        let next = self.times.partition_point(|&t| t <= time);
        if next == 0 { return self.values.first().copied().unwrap_or(0.) as f64; }
        let key = next-1;
        let a = self.values[key] as f64;
        if next == self.times.len() { return a; }
        let (b, from, long) = (self.values[next] as f64, self.times[key], self.times[next]-self.times[key]);
        let way = self.way(key);
        let part = (time-from)/long;
        if way.flags & CONSTANT != 0 { return if way.flags & NEXT != 0 { b } else { a }; }
        if way.flags & CUBIC == 0 { return a+(b-a)*part; }
        let (out, into) = (self.slope(key,way.slopes[0]), self.slope(next,way.slopes[1]));
        let [p, q] = [0,1].map(|k| if way.flags & PULLS[k] != 0 { (way.pulls[k] as f64).clamp(0.,1.) } else { 1./3. });
        // a curve of four points, of which the inner two stand on the slopes, at the shares `p` and `1-q` of the time between
        let bend = |s: f64, x1: f64, x2: f64, x3: f64, x0: f64| { let r = 1.-s; r*r*r*x0 + 3.*r*r*s*x1 + 3.*r*s*s*x2 + s*s*s*x3 };
        let mut s = part;
        if (p-1./3.).abs() > 1e-6 || (q-1./3.).abs() > 1e-6 {
            // (its time only goes up, so halving finds the place)
            let (mut lo, mut hi) = (0., 1.);
            for _ in 0..40 {
                s = (lo+hi)/2.;
                if bend(s,p,1.-q,1.,0.) < part { lo = s; } else { hi = s; }
            }
        }
        bend(s, a+out*p*long, b-into*q*long, b, a)
    }

    /// Whether it does anything.
    fn moves(&self) -> bool {
        let (lo, hi) = self.values.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        hi-lo > lo.abs().max(hi.abs())*1e-6 || self.values.len() > 1 && self.ways.iter().any(|(_, w)| w.flags & CUBIC != 0 && w.slopes != [0.; 2])
    }

    fn read<'a>(doc: &Doc<'a>, object: &Node<'a>, second: f64, room: &mut Room) -> Result<Self> {
        let mut list = |name: &str, to: &dyn Fn(f64) -> f64| -> Result<Vec<f64>> {
            let Some(node) = doc.child(object,name)? else { return Ok(Vec::new()) };
            doc.numbers(&node, MAX*4, room, to)
        };
        let times = list("KeyTime",&|v| v/second)?;
        let (flags, counts) = (list("KeyAttrFlags",&|v| v)?, list("KeyAttrRefCount",&|v| v)?);
        // (a text file writes the bits of these numbers as one whole number)
        let bits: &dyn Fn(f64) -> u32 = if doc.wide.is_some() { &|v| (v as f32).to_bits() } else { &|v| v as i64 as u32 };
        let data = list("KeyAttrDataFloat",&|v| v)?;
        let values = match doc.child(object,"KeyValueFloat")? { Some(node) => doc.numbers(&node, MAX*4, room, |v| v as f32)?, None => Vec::new() };
        ensure!(!times.is_empty() && times.len() == values.len(), "keys");
        ensure!(times.iter().all(|t| t.is_finite()) && times.is_sorted() && values.iter().all(|v| v.is_finite()), "keys");
        let mut ways = room.list(flags.len())?;
        let mut until = 0usize;
        for (i, &flags) in flags.iter().enumerate() {
            until = until.saturating_add(counts.get(i).map_or(1, |&n| n.max(0.) as usize));
            let mut way = Way { flags: flags as i64 as u32, ..Way::default() };
            if let Some(&[out, into, pulls, _]) = data.get(i*4..i*4+4) {
                way.slopes = [out,into].map(|v| Some(f32::from_bits(bits(v))).filter(|v| v.is_finite()).unwrap_or(0.));
                // (two shares of 16 bits each, in parts of 9999, stand where a number would)
                way.pulls = [bits(pulls) & 0xffff, bits(pulls) >> 16].map(|v| v as f32/9999.);
            }
            ways.push((until, way));
        }
        Ok(Self { times, values, ways })
    }
}

/// One moving property of a part: 0 where it is, 1 how it is turned, 2 its size.
struct Track { part: usize, property: usize, usual: Vec3, curves: [Option<usize>; 3] }

struct Tree {
    root: Place,
    /// Parents stand before their children.
    parts: Vec<(Said, Option<usize>, Model)>,
    curves: Vec<Curve>,
    /// Where a take begins, and its tracks in the order of the parts.
    takes: Vec<(f64, Vec<Track>)>,
}

impl Tree {
    fn worlds(&self, time: f64, tracks: &[Track], mut each: impl FnMut(&World)) {
        let above = World { place: self.root, turn: self.root, scale: [1.; 3], hidden: false };
        let mut worlds: Vec<World> = Vec::with_capacity(self.parts.len());
        let mut tracks = tracks.iter().peekable();
        for (i, (said, parent, still)) in self.parts.iter().enumerate() {
            let mut now = None;
            while let Some(track) = tracks.next_if(|t| t.part == i) {
                let values: &mut [Vec3; 3] = now.get_or_insert_with(|| said.still());
                values[track.property] = std::array::from_fn(|k| track.curves[k].map_or(track.usual[k], |c| self.curves[c].at(time)));
            }
            let model = now.map_or(*still, |values| said.model(still.at,values));
            let world = within(parent.map_or(&above, |p| &worlds[p]), &model);
            each(&world);
            worlds.push(world);
        }
    }
}

impl Stands for Tree {
    fn stand(&self, take: usize, time: f64, out: &mut Vec<Place>) {
        let (start, tracks) = &self.takes[take];
        self.worlds(start+time, tracks, |w| out.push(w.place));
    }
}

/// Pictures a second, by the number of the setting `TimeMode`.
fn rate(mode: i64, own: f64) -> f64 {
    match mode {
        1 => 120., 2 => 100., 3 => 60., 4 => 50., 5 => 48., 8 | 9 => 30_000./1001., 10 => 25., 11 => 24., 12 => 1000., 13 => 24_000./1001.,
        14 => own, 15 => 96., 16 => 72., 17 => 60_000./1001., 18 => 120_000./1001., _ => 30.,
    }
}

/// A 4 x 4 matrix as the file writes it: a point is a row, and the last row is the shift.
fn matrix(doc: &Doc, node: &Node, name: &str, room: &mut Room) -> Result<Option<Place>> {
    let Some(node) = doc.child(node,name)? else { return Ok(None) };
    let m = doc.numbers(&node, 16, room, |v| v)?;
    ensure!(m.len() == 16 && m.iter().all(|v| v.is_finite()), "matrix");
    Ok(Some(Place { m: std::array::from_fn(|r| std::array::from_fn(|c| m[c*4+r])), t: [m[12],m[13],m[14]] }))
}

type CurveNode<'a> = (Node<'a>, Option<Key<'a>>, [Option<Key<'a>>; 3]);

/// Everything in the file that can have to do with the motion of what is shown.
#[derive(Default)]
struct Found<'a> {
    models: HashMap<Key<'a>, Node<'a>>,
    shapes: HashMap<Key<'a>, Node<'a>>,
    /// Skins and the bones' shares in them.
    skins: HashMap<Key<'a>, Node<'a>>,
    stacks: Vec<(Key<'a>, Node<'a>)>,
    layers: HashSet<Key<'a>>,
    /// The layer each is in, and the curves of its axes.
    nodes: HashMap<Key<'a>, CurveNode<'a>>,
    curves: HashMap<Key<'a>, Node<'a>>,
    parent_of: HashMap<Key<'a>, Key<'a>>,
    /// The layers of a take, the skins of a shape, the clusters of a skin.
    below: HashMap<Key<'a>, Vec<Key<'a>>>,
    bone_of: HashMap<Key<'a>, Key<'a>>,
    /// Curve node, part and property.
    moved: Vec<(Key<'a>, Key<'a>, usize)>,
}

/// `count`: how many triangles are shown. `None`: nothing of them moves.
pub fn read(bytes: &[u8], shown: &[Shown], count: usize, closed: &AtomicBool, room: &mut Room) -> Result<Option<Motion>> {
    let (doc, all) = Doc::open(bytes,closed)?;
    let (mut root, mut mode, mut own) = (Place::HERE, 0, 0.);
    let mut second = 46_186_158_000f64;
    let mut usual = Vec::new();
    let mut found = Found::default();
    let wanted: HashSet<usize> = shown.iter().map(|s| s.shape).collect();
    for section in doc.nodes(all) {
        let section = section?;
        match section.name {
            // (files of version 8 count the time in another unit, unless they say that it is the old one)
            b"FBXHeaderExtension" => {
                let number = |node: &Node, name: &str| -> Result<Option<f64>> { Ok(match doc.child(node,name)? { Some(n) => doc.fields(&n,1)?.first().and_then(|f| f.real()), None => None }) };
                let old = match doc.child(&section,"OtherFlags")? { Some(flags) => number(&flags,"TCDefinition")? == Some(127.), None => false };
                if !old && number(&section,"FBXVersion")?.is_some_and(|v| v >= 8000.) { second = 141_120_000.; }
            }
            b"GlobalSettings" => {
                root = axes(&doc,&section)?;
                doc.properties(&section, |name, values| if let Some(v) = values.first().and_then(|v| v.real()) {
                    match name { b"TimeMode" => mode = v as i64, b"CustomFrameRate" => own = v, _ => {} }
                })?;
            }
            b"Definitions" => usual = usually(&doc,&section)?,
            b"Objects" => for object in doc.nodes(section.body.clone()) {
                let object = object?;
                let kept = match object.name {
                    b"Model" | b"Deformer" | b"AnimationStack" | b"AnimationLayer" | b"AnimationCurveNode" | b"AnimationCurve" => true,
                    b"Geometry" => wanted.contains(&object.values.start),
                    _ => false,
                };
                if !kept { continue; }
                let Some(key) = doc.fields(&object,1)?.first().and_then(|f| f.key()) else { continue };
                room.take(if object.name == b"AnimationCurveNode" { entry::<(Key, CurveNode)>() } else { entry::<(Key, Node)>() })?;
                match object.name {
                    b"Model" => { found.models.insert(key,object); }
                    b"Geometry" => { found.shapes.insert(key,object); }
                    b"Deformer" => { found.skins.insert(key,object); }
                    b"AnimationStack" => found.stacks.push((key,object)),
                    b"AnimationLayer" => { found.layers.insert(key); }
                    b"AnimationCurveNode" => { found.nodes.insert(key,(object,None,[None; 3])); }
                    _ => { found.curves.insert(key,object); }
                }
            },
            b"Connections" => for link in doc.nodes(section.body.clone()) {
                let link = link?;
                if !matches!(link.name, b"C" | b"Connect") { continue; }
                found.link(&doc.fields(&link,4)?, room)?;
            },
            _ => {}
        }
    }
    found.motion(&doc, shown, count, &usual, root, rate(mode,own), second, room)
}

/// The tree while it grows: a part comes in with everything it hangs on.
struct Growing<'a, 'b> {
    doc: &'b Doc<'a>,
    usual: &'b [(&'a [u8], Vec<Field<'a>>)],
    models: &'b HashMap<Key<'a>, Node<'a>>,
    parent_of: &'b HashMap<Key<'a>, Key<'a>>,
    number: HashMap<Key<'a>, usize>,
    parts: Vec<(Said, Option<usize>, Model)>,
}

impl<'a> Growing<'a, '_> {
    fn part(&mut self, key: Key<'a>, room: &mut Room) -> Result<usize> {
        let mut chain = vec![];
        let mut at = Some(key);
        while let Some(key) = at.filter(|k| !self.number.contains_key(k)) {
            ensure!(chain.len() <= self.models.len(), "a part inside itself");
            chain.push(key);
            at = self.parent_of.get(&key).copied();
        }
        let mut parent = at.map(|k| self.number[&k]);
        for key in chain.into_iter().rev() {
            room.take(entry::<(Said, Option<usize>, Model)>() + entry::<(Key, usize)>())?;
            let object = self.models.get(&key).context("part")?;
            let said = model(self.doc, self.usual, object)?;
            let still = said.model(object.values.start, said.still());
            self.parts.push((said, parent, still));
            parent = Some(self.parts.len()-1);
            self.number.insert(key, self.parts.len()-1);
        }
        parent.context("part")
    }
}

/// A name without the kind of its object, which the file writes before it or after it.
fn name(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    let text = text.split('\0').next().unwrap_or_default();
    text.strip_prefix("AnimStack::").unwrap_or(text).chars().take(100).collect()
}

impl<'a> Found<'a> {
    fn link(&mut self, fields: &[Field<'a>], room: &mut Room) -> Result<()> {
        let [kind, child, parent, ref to @ ..] = *fields else { return Ok(()) };
        let (Some(child), Some(parent)) = (child.key(), parent.key()) else { return Ok(()) };
        if kind.is("OO") {
            if self.models.contains_key(&child) {
                if self.models.contains_key(&parent) { self.parent_of.insert(child,parent); }
                else if self.skins.contains_key(&parent) { self.bone_of.insert(parent,child); }
                else { return Ok(()); }
            }
            else if self.layers.contains(&child) || self.skins.contains_key(&child) { self.below.entry(parent).or_default().push(child); }
            else if self.layers.contains(&parent) && let Some(node) = self.nodes.get_mut(&child) { node.1 = Some(parent); }
            else { return Ok(()); }
        } else {
            let Some(&Field::Text(to)) = to.first() else { return Ok(()) };
            if self.curves.contains_key(&child) {
                let (Some(node), Some(axis)) = (self.nodes.get_mut(&parent), [&b"d|X"[..], b"d|Y", b"d|Z"].iter().position(|a| *a == to)) else { return Ok(()) };
                node.2[axis] = Some(child);
            } else {
                let Some(property) = [&b"Lcl Translation"[..], b"Lcl Rotation", b"Lcl Scaling"].iter().position(|p| *p == to) else { return Ok(()) };
                if !self.nodes.contains_key(&child) || !self.models.contains_key(&parent) { return Ok(()); }
                self.moved.push((child,parent,property));
            }
        }
        room.take(LINK)
    }

    /// The bones of a shape: the share each has in it, and the bone.
    fn bones(&self, shape: Key<'a>) -> impl Iterator<Item=(&Node<'a>, Key<'a>)> {
        let below = |key: Key<'a>| self.below.get(&key).into_iter().flatten().copied();
        below(shape).flat_map(below).filter_map(|cluster| Some((self.skins.get(&cluster)?, *self.bone_of.get(&cluster)?)))
    }

    #[allow(clippy::too_many_arguments)]
    fn motion(self, doc: &Doc<'a>, shown: &[Shown], count: usize, usual: &[(&'a [u8], Vec<Field<'a>>)], root: Place, rate: f64, second: f64, room: &mut Room) -> Result<Option<Motion>> {
        room.take((self.shapes.len()+self.models.len())*entry::<(usize, Key)>())?;
        let shapes: HashMap<usize, Key> = self.shapes.iter().map(|(&key, node)| (node.values.start,key)).collect();
        let models: HashMap<usize, Key> = self.models.iter().map(|(&key, node)| (node.values.start,key)).collect();
        // (a shape can be written in the part itself)
        let shape_at = |at: usize| shapes.get(&at).or(models.get(&at)).copied().context("shape");
        let mut tree = Growing { doc, usual, models: &self.models, parent_of: &self.parent_of, number: HashMap::new(), parts: Vec::new() };
        for s in shown {
            open(doc.closed)?;
            tree.part(*models.get(&s.part).context("part")?, room)?;
            for (_, bone) in self.bones(shape_at(s.shape)?) { tree.part(bone, room)?; }
        }

        let (mut curves, mut known): (Vec<Curve>, HashMap<Key, Option<usize>>) = (Vec::new(), HashMap::new());
        let mut tracks: HashMap<Key, Vec<Track>> = HashMap::new();
        for &(node, part, property) in &self.moved {
            let Some(&part) = tree.number.get(&part) else { continue };
            let (object, Some(layer), axes) = &self.nodes[&node] else { continue };
            let mut own = [None; 3];
            for (own, key) in own.iter_mut().zip(axes) {
                let Some(key) = *key else { continue };
                if !known.contains_key(&key) {
                    room.take(entry::<Curve>() + entry::<(Key, Option<usize>)>())?;
                    let before = *room;
                    let number = match Curve::read(doc, &self.curves[&key], second, room) {
                        Ok(mut curve) => {
                            // (most curves of a skeleton stay where they are)
                            if !curve.moves() {
                                *room = before;
                                curve = Curve { times: vec![curve.times[0]], values: vec![curve.values[0]], ways: Vec::new() };
                            }
                            curves.push(curve);
                            Some(curves.len()-1)
                        }
                        Err(e) if e.is::<TooLarge>() => return Err(e),
                        // (without a curve that cannot be read the property stays as it is)
                        Err(_) => { open(doc.closed)?; *room = before; None }
                    };
                    known.insert(key,number);
                }
                *own = known[&key];
            }
            let mut usual = tree.parts[part].0.still()[property];
            doc.properties(object, |name, values| if let (Some(axis), Some(v)) = ([&b"d|X"[..], b"d|Y", b"d|Z"].iter().position(|a| *a == name), values.first().and_then(|v| v.real())) { usual[axis] = v; })?;
            room.take(entry::<Track>())?;
            tracks.entry(*layer).or_default().push(Track { part, property, usual, curves: own });
        }

        let (mut takes, mut named) = (Vec::new(), Vec::new());
        for (key, object) in &self.stacks {
            let Some(mut own) = self.below.get(key).and_then(|layers| tracks.remove(layers.first()?)) else { continue };
            let moving = || own.iter().flat_map(|t| t.curves).flatten().map(|c| &curves[c]).filter(|c| c.times.len() > 1);
            if moving().next().is_none() { continue; }
            let (mut from, mut to) = (0., 0.);
            doc.properties(object, |name, values| if let Some(v) = values.first().and_then(|v| v.real()) {
                match name { b"LocalStart" => from = v/second, b"LocalStop" => to = v/second, _ => {} }
            })?;
            // (a take that does not say how long it is, or longer than a day, is as long as its keys)
            if !(to > from && to-from < 86_400.) {
                (from, to) = moving().fold((f64::MAX, f64::MIN), |(from, to), c| (from.min(c.times[0]), to.max(c.times[c.times.len()-1])));
                if !(to > from && to-from < 86_400.) { continue; }
            }
            own.sort_by_key(|t| t.part);
            named.push(Take { name: match doc.fields(object,2)?.get(1) { Some(Field::Text(t)) => name(t), _ => String::new() }, from, long: to-from });
            takes.push((from,own));
        }
        if takes.is_empty() { return Ok(None); }

        let number = tree.number;
        let tree = Tree { root, parts: tree.parts, curves, takes };
        let mut still = Vec::with_capacity(tree.parts.len());
        tree.worlds(0., &[], |w| still.push((w.place, tree.parts[still.len()].2.shape)));
        let mut motion = Motion::new(named, rate, Box::new(tree), count, room)?;
        for shown in shown.chunk_by(|a, b| a.shape == b.shape) {
            let before = *room;
            let key = shape_at(shown[0].shape)?;
            let shape = self.shapes.get(&key).or(self.models.get(&key)).context("shape")?;
            let (Some(vertices), Some(polygons)) = (doc.child(shape,"Vertices")?, doc.child(shape,"PolygonVertexIndex")?) else { continue };
            let (points, ends) = (doc.numbers(&vertices, MAX*4, room, |v| v as f32)?, doc.numbers(&polygons, MAX*4, room, |v| v as i32)?);
            let normals = Layer::read(doc, shape, "LayerElementNormal", "Normals", Some("NormalsIndex"), ends.len().max(points.len()/3), room);
            let mut held: Vec<Held> = Vec::new();
            let mut bones = Vec::new();
            for (cluster, bone) in self.bones(key) {
                let (Some(indexes), Some(weights)) = (doc.child(cluster,"Indexes")?, doc.child(cluster,"Weights")?) else { continue };
                // (the file has it from the shape to the bone, as they were when the skin was made)
                let Some(bind) = matrix(doc, cluster, "Transform", room)? else { continue };
                let own = *room;
                let (indexes, weights) = (doc.numbers(&indexes, MAX*4, room, |v| v)?, doc.numbers(&weights, MAX*4, room, |v| v as f32)?);
                *room = own;
                if held.is_empty() { held = room.list(points.len()/3)?; held.resize(points.len()/3, Held::default()); }
                bones.push((*number.get(&bone).context("bone")? as u32, bind));
                let by = u16::try_from(bones.len())?;
                for (&i, &share) in indexes.iter().zip(&weights) {
                    // (a point that is not there costs nothing)
                    if i >= 0. && let Some(held) = held.get_mut(i as usize) { held.add(by, share); }
                }
            }
            for h in &mut held { h.whole(); }
            let after = *room;
            for s in shown {
                open(doc.closed)?;
                let part = *models.get(&s.part).and_then(|key| number.get(key)).context("part")?;
                // (triangle for triangle as they were read the first time)
                ensure!(motion.count() == s.first, "triangles");
                let (rest, inner) = still[part];
                let places: Vec<(u32, Place)> = std::iter::once((part as u32, inner)).chain(bones.iter().map(|(bone, bind)| (*bone, bind.of(&inner)))).collect();
                motion.part(points.as_chunks::<3>().0.iter().copied(), &places, (!bones.is_empty()).then_some(&held[..]), rest.of(&inner), room)?;
                let (mut first, mut polygon) = (0, 0);
                for (at, &i) in ends.iter().enumerate() {
                    if i >= 0 { continue; }
                    // the last corner of a polygon is written as its complement
                    let point = |k: usize| (if ends[k] < 0 { !ends[k] } else { ends[k] }) as usize;
                    let normal = |k: usize| normals.get(k,point(k),polygon).map_or(0, pack);
                    for k in first+1..at { motion.triangle([first,k,k+1].map(point), [first,k,k+1].map(normal))?; }
                    (first, polygon) = (at+1, polygon+1);
                }
            }
            // (what was read here is thrown away, what the parts took stays)
            room.back(before, after);
        }
        Ok(Some(motion))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::super::motion::{Moving, ROOM};

    const SECOND: f64 = 46_186_158_000.;
    /// The four corners that every part here has.
    const POINTS: &str = "0,0,0,1,0,0,0,2,0,0,0,3";

    /// A small file as text: what the parts say, their parents, the keys of the first take, and more objects and links.
    fn file(parts: &[(i64, i64, &str)], keys: &[(i64, &str, &str, &[(f64, f32, u32, [f32; 2], [f32; 2])])], more: &str, links: &str) -> String {
        let (mut objects, mut c) = (String::new(), String::new());
        for (id, parent, says) in parts {
            objects += &format!("Model: {id}, \"Model::p{id}\", \"Mesh\" {{\nProperties70: {{\n{says}\n}}\n}}\nGeometry: {}, \"Geometry::\", \"Mesh\" {{\nVertices: *12 {{ a: {POINTS} }}\nPolygonVertexIndex: *12 {{ a: 0,2,-2,0,1,-4,0,3,-3,1,2,-4 }}\n}}\n", id+1000);
            c += &format!("C: \"OO\",{id},{parent}\nC: \"OO\",{},{id}\n", id+1000);
        }
        objects += &format!("AnimationStack: 90, \"AnimStack::Walk\", \"\" {{\nProperties70: {{\nP: \"LocalStart\", \"KTime\", \"Time\", \"\",0\nP: \"LocalStop\", \"KTime\", \"Time\", \"\",{}\n}}\n}}\nAnimationLayer: 91, \"AnimLayer::Base\", \"\" {{\n}}\n", 2.*SECOND);
        c += "C: \"OO\",91,90\n";
        for (i, (part, what, axis, of)) in keys.iter().enumerate() {
            // (one node for all axes of a property)
            let first = keys.iter().position(|k| (k.0,k.1) == (*part,*what)).unwrap_or(i);
            let (node, curve) = (2000+first, 3000+i);
            let list = |each: &dyn Fn(&(f64, f32, u32, [f32; 2], [f32; 2])) -> String| of.iter().map(each).collect::<Vec<_>>().join(",");
            if first == i {
                objects += &format!("AnimationCurveNode: {node}, \"AnimCurveNode::\", \"\" {{\n}}\n");
                c += &format!("C: \"OO\",{node},91\nC: \"OP\",{node},{part}, \"Lcl {what}\"\n");
            }
            objects += &format!("AnimationCurve: {curve}, \"AnimCurve::\", \"\" {{\nKeyTime: *1 {{ a: {} }}\nKeyValueFloat: *1 {{ a: {} }}\nKeyAttrFlags: *1 {{ a: {} }}\nKeyAttrDataFloat: *4 {{ a: {} }}\nKeyAttrRefCount: *1 {{ a: {} }}\n}}\n",
                list(&|k| format!("{:.0}",k.0*SECOND)), list(&|k| k.1.to_string()), list(&|k| k.2.to_string()),
                list(&|k| format!("{},{},{},0",k.3[0].to_bits() as i32,k.3[1].to_bits() as i32,(k.4[0]*9999.) as u32 | ((k.4[1]*9999.) as u32) << 16)), list(&|_| "1".into()));
            c += &format!("C: \"OP\",{curve},{node}, \"d|{axis}\"\n");
        }
        format!("GlobalSettings: {{\nProperties70: {{\nP: \"TimeMode\", \"enum\", \"\", \"\",10\n}}\n}}\nObjects: {{\n{objects}{more}}}\nConnections: {{\n{c}{links}}}\n")
    }

    fn open(text: &str, bytes: usize) -> Result<Option<Moving>> {
        let mesh = Mesh::read(Path::new("x"), "fbx", text.as_bytes(), Default::default(), MAX)?;
        let Some(shown) = &mesh.shown else { return Ok(None) };
        let mut room = Room::of(bytes);
        let motion = read(text.as_bytes(), shown, mesh.triangles.len(), &mesh.closed, &mut room)?;
        motion.map(|m| Moving::of(m, &mesh, &Default::default(), &mut room)).transpose()
    }

    const THIRD: [f32; 2] = [1./3.; 2];
    const LINE: u32 = 4;

    /// The numbers beside the files here come from Autodesk's own library, which read the same files. (Pivots, and the ways 0 and 2 of
    /// taking over a scale, were worked out apart from this code by the formula in its manual: what reads with the library keeps
    /// them only where there is a key, and agrees there.)
    fn same(what: &str, ours: f32, theirs: f32) { assert!((ours-theirs).abs() < 2e-3, "{what}: {ours} and not {theirs}"); }

    #[test]
    fn model_fbx_keys_go_on_the_way_the_file_says() {
        let of = |keys: &[(f64, f32, u32, [f32; 2], [f32; 2])], theirs: [f32; 6]| {
            let mut m = open(&file(&[(2,0,"")], &[(2,"Translation","X",keys)], "", ""), ROOM).unwrap().unwrap();
            for (time, theirs) in [0.013,0.25,0.777,1.234,1.5,1.999].into_iter().zip(theirs) { same(&format!("{:x} at {time}",keys[0].2), m.unframed(0,time)[0][0], theirs); }
        };
        let plain = |flags: u32, keys: &[(f64, f32)]| keys.iter().map(|&(t,v)| (t,v,flags,[0.; 2],THIRD)).collect::<Vec<_>>();
        of(&plain(CONSTANT,&[(0.,1.),(0.5,10.),(1.5,3.),(2.,7.)]), [1.,1.,10.,10.,3.,3.]);
        of(&plain(CONSTANT|NEXT,&[(0.,1.),(0.5,10.),(2.,7.)]), [10.,10.,7.,7.,7.,7.]);
        of(&[(0.,0.,CUBIC|SET,[20.,-5.],THIRD),(1.,10.,CUBIC|SET|0x800,[0.,30.],THIRD),(2.,-4.,CUBIC|SET,[0.; 2],THIRD)], [0.2591,4.6094,10.1759,6.8007,-0.75,-4.0299]);
        let pulls = CUBIC|SET|PULLS[0]|PULLS[1];
        of(&[(0.,0.,pulls,[20.,-5.],[0.7,0.1]),(1.,10.,pulls,[4.,30.],[0.05,0.9]),(2.,-4.,pulls,[0.; 2],THIRD)], [0.2591,4.6428,10.6601,-9.395,-13.1498,-4.03]);
        let hills = [(0.,0.),(0.4,5.),(0.9,6.),(1.3,-3.),(1.6,-3.),(2.,8.)];
        of(&plain(0x108,&hills), [0.1646,3.4326,6.7304,-1.9213,-3.8611,7.9725]);
        of(&plain(0x1108,&hills), [0.1646,3.4326,6.7304,-2.439,-3.,7.9724]);
        of(&plain(0x6108,&hills), [0.013,3.0664,5.9851,-2.3458,-3.,7.9998]);
        of(&plain(0x2108,&[(0.,0.),(0.3,1.),(1.,1.02),(1.4,4.),(2.,3.9)]), [0.0446,0.9137,0.7822,2.8326,4.1949,3.9002]);
        // one way after another in the same curve
        of(&[(0.,0.,LINE,[0.; 2],THIRD),(0.5,5.,0x6108,[0.; 2],THIRD),(1.,6.,CONSTANT,[0.; 2],THIRD),(1.5,2.,CUBIC|SET,[3.,-7.],THIRD),(2.,8.,0x6108,[0.; 2],THIRD)], [0.13,2.5,5.9113,6.,2.,7.9999]);
    }

    fn says(what: &[(&str, [f64; 3])], numbers: &[(&str, i64)]) -> String {
        let vectors = what.iter().map(|(name, [x,y,z])| format!("P: \"{name}\", \"Vector3D\", \"Vector\", \"\",{x},{y},{z}\n"));
        vectors.chain(numbers.iter().map(|(name, n)| format!("P: \"{name}\", \"enum\", \"\", \"\",{n}\n"))).collect()
    }

    fn line(from: f32, to: f32) -> [(f64, f32, u32, [f32; 2], [f32; 2]); 2] { [(0.,from,LINE,[0.; 2],THIRD),(2.,to,LINE,[0.; 2],THIRD)] }

    fn stands(text: &str, theirs: [[f32; 3]; 4]) {
        let at = open(text,ROOM).unwrap().unwrap().unframed(0,0.777);
        // (the part that is asked about is the last one in the file)
        for (ours, theirs) in at[at.len()-4..].iter().zip(theirs) { for k in 0..3 { same("place", ours[k], theirs[k]); } }
    }

    #[test]
    fn model_fbx_parts_turn_in_the_order_and_around_the_points_the_file_says() {
        let turned = [("PreRotation",[15.,-25.,35.]),("PostRotation",[-40.,5.,12.]),("Lcl Translation",[1.,2.,3.]),("Lcl Scaling",[1.,2.,0.5]),("Lcl Rotation",[10.,20.,30.])];
        let z = [(0.,30.,LINE,[0.; 2],THIRD),(1.,90.,LINE,[0.; 2],THIRD),(2.,-200.,LINE,[0.; 2],THIRD)];
        for (order, theirs) in [
            [[1.,2.,3.],[0.5525,2.8436,3.2969],[1.603,0.9756,6.8193],[2.3223,2.708,2.9811]],
            [[1.,2.,3.],[0.6196,2.9073,3.1793],[0.7145,1.1116,6.8896],[2.3831,2.5357,3.2239]],
            [[1.,2.,3.],[1.0536,1.945,3.997],[0.0424,-1.8803,2.8375],[2.4542,1.6452,2.9023]],
            [[1.,2.,3.],[0.7474,2.9388,3.2341],[1.6165,1.2007,6.8705],[2.4328,2.4208,2.8587]],
            [[1.,2.,3.],[0.8102,1.9834,3.9817],[-0.2915,-1.7728,2.6863],[2.3908,1.5022,3.2604]],
            [[1.,2.,3.],[0.9986,2.0335,3.9994],[-0.7598,-1.5902,3.118],[2.347,1.3405,3.024]],
        ].into_iter().enumerate() {
            stands(&file(&[(2,0,&says(&turned,&[("RotationOrder",order as i64),("RotationActive",1)]))], &[(2,"Rotation","X",&line(10.,170.)),(2,"Rotation","Y",&line(20.,-60.)),(2,"Rotation","Z",&z)], "", ""), theirs);
        }
        let pivots = [("RotationPivot",[1.,2.,3.]),("RotationOffset",[0.5,-0.25,4.]),("ScalingPivot",[-2.,1.,0.5]),("ScalingOffset",[3.,1.,-1.]),
            ("GeometricTranslation",[1.,1.,1.]),("GeometricRotation",[30.,40.,50.]),("GeometricScaling",[2.,1.,0.5])];
        let (parent, part) = (says(&[("Lcl Translation",[5.,0.,0.]),("Lcl Scaling",[2.,1.,1.])],&[]), says(&[&turned[..],&pivots].concat(),&[("RotationActive",1)]));
        stands(&file(&[(3,0,&parent),(2,3,&part)], &[(2,"Rotation","X",&line(10.,170.)),(2,"Rotation","Z",&line(30.,-200.)),(2,"Scaling","Y",&line(2.,-1.)),(3,"Rotation","Y",&line(0.,180.))], "", ""),
            [[19.7912,5.3053,-8.4843],[21.1812,4.7636,-10.8326],[20.0774,4.0269,-6.9002],[19.5725,4.8605,-10.2629]]);
    }

    /// The three ways in which a part takes over the scale of what it hangs on.
    #[test]
    fn model_fbx_parts_take_over_the_scale_the_way_the_file_says() {
        for (way, theirs) in [
            [[-0.2729,1.3804,3.0461],[-1.3263,2.3046,2.8347],[-1.571,1.2406,8.9023],[0.6766,2.517,3.2837]],
            [[-0.7871,0.7481,2.2124],[-1.3932,1.3979,2.2889],[-4.3174,-0.37,7.2447],[1.2876,3.5211,1.5679]],
            [[0.2462,1.0017,3.1521],[-0.4971,1.6539,3.0029],[-0.1865,0.9551,5.1042],[2.1453,3.2749,3.6274]],
        ].into_iter().enumerate() {
            let own = [("RotationActive",1),("InheritType",way as i64)];
            let (top, middle, part) = (says(&[("Lcl Rotation",[20.,30.,40.]),("Lcl Scaling",[2.,1.,0.5])],&[]), says(&[("Lcl Rotation",[5.,0.,60.]),("Lcl Scaling",[1.,3.,1.])],&own), says(&[("Lcl Rotation",[0.,45.,0.]),("Lcl Translation",[1.,1.,1.])],&own));
            stands(&file(&[(4,0,&top),(3,4,&middle),(2,3,&part)], &[(3,"Rotation","X",&line(5.,100.)),(4,"Scaling","X",&line(2.,0.5))], "", ""), theirs);
        }
    }

    /// Two bones, one point between them, and one point that hangs on none.
    #[test]
    fn model_fbx_skin_follows_its_bones() {
        let bones = "Deformer: 50, \"Deformer::\", \"Skin\" {\n}\nDeformer: 51, \"SubDeformer::\", \"Cluster\" {\nIndexes: *2 { a: 1,2 }\nWeights: *2 { a: 0.5,1 }\nTransform: *16 { a: 1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1 }\n}\n\
            Deformer: 52, \"SubDeformer::\", \"Cluster\" {\nIndexes: *4 { a: 1,3,99,-1 }\nWeights: *4 { a: 1.5,0.2,1,1 }\nTransform: *16 { a: 1,0,0,0,0,1,0,0,0,0,1,0,-5,0,0,1 }\n}\n\
            Model: 7, \"Model::a\", \"LimbNode\" {\n}\nModel: 8, \"Model::b\", \"LimbNode\" {\nProperties70: {\nP: \"Lcl Translation\", \"Lcl Translation\", \"\", \"A\",5,0,0\n}\n}\n";
        let links = "C: \"OO\",50,1002\nC: \"OO\",51,50\nC: \"OO\",52,50\nC: \"OO\",7,0\nC: \"OO\",8,7\nC: \"OO\",7,51\nC: \"OO\",8,52\n";
        let keys = [(0.,0.,LINE,[0.; 2],THIRD),(2.,180.,LINE,[0.; 2],THIRD)];
        let mut m = open(&file(&[(2,0,"P: \"Lcl Translation\", \"Lcl Translation\", \"\", \"A\",0,9,0")], &[(8,"Rotation","Z",&keys)], bones, links), ROOM).unwrap().unwrap();
        let at = m.unframed(0,1.);
        // the second bone stands at x = 5 and has turned by 90 degrees there: (1,0,0) is 4 before it, and now 4 below it
        let by_second = [5.,-4.,0.];
        let theirs = [[0.,9.,0.], std::array::from_fn(|k| 0.25*[1.,0.,0.][k]+0.75*by_second[k]), [0.,2.,0.], [5.,-5.,3.]];
        for (ours, theirs) in at.iter().zip(theirs) { for k in 0..3 { same("skin", ours[k], theirs[k]); } }
    }

    /// The shape is written in its part, as FBX 6 does it, and the skin hangs on that.
    #[test]
    fn model_fbx_skin_of_a_shape_that_is_written_in_its_part() {
        let parts = "Model: 2, \"Model::p\", \"Mesh\" {\nVertices: *9 { a: 0,0,0,1,0,0,0,2,0 }\nPolygonVertexIndex: *3 { a: 0,1,-3 }\n}\nModel: 7, \"Model::a\", \"LimbNode\" {\n}\n\
            Deformer: 50, \"Deformer::\", \"Skin\" {\n}\nDeformer: 51, \"SubDeformer::\", \"Cluster\" {\nIndexes: *3 { a: 0,1,2 }\nWeights: *3 { a: 1,1,1 }\nTransform: *16 { a: 1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1 }\n}\n";
        let keys = [(0.,0.,LINE,[0.; 2],THIRD),(2.,4.,LINE,[0.; 2],THIRD)];
        let mut m = open(&file(&[], &[(2,"Translation","Y",&keys),(7,"Translation","X",&keys)], parts, "C: \"OO\",2,0\nC: \"OO\",7,0\nC: \"OO\",50,2\nC: \"OO\",51,50\nC: \"OO\",7,51\n"),ROOM).unwrap().unwrap();
        assert_eq!(m.unframed(0,1.), [[2.,0.,0.],[3.,0.,0.],[2.,2.,0.]]);
    }

    /// The motion comes a moment after the model. It begins with the same picture, and then makes room for the whole take.
    #[test]
    fn model_motion_begins_with_the_picture_of_the_model_that_stood_still() {
        let keys = [(0.,0.,LINE,[0.; 2],THIRD),(2.,40.,LINE,[0.; 2],THIRD)];
        let text = file(&[(2,0,"")], &[(2,"Translation","X",&keys)], "", "");
        let still = Mesh::read(Path::new("x"), "fbx", text.as_bytes(), Default::default(), MAX).unwrap();
        let mut m = open(&text,ROOM).unwrap().unwrap();
        let far = |m: &Moving| m.mesh.triangles.iter().zip(&still.triangles).flat_map(|(a, b)| a.iter().flatten().zip(b.iter().flatten())).fold(0f32, |far, (a, b)| far.max((a-b).abs()));
        m.show(0,0.,0.).unwrap();
        assert!(far(&m) < 1e-5 && m.mesh.reach.iter().zip(still.reach).all(|(a, b)| (a-b).abs() < 1e-5));
        // on the way the size only goes one way, and at the end the model is in the picture at both ends of the take
        let sizes: Vec<f32> = (0..=20).map(|i| { m.show(0,0.,i as f32/20.).unwrap(); (m.mesh.triangles[0][0][1]-m.mesh.triangles[0][1][1]).abs()/m.mesh.reach[0] }).collect();
        assert!(sizes.is_sorted_by(|a, b| a >= b) && sizes[20] < sizes[0]/3., "{sizes:?}");
        for time in [0.,2.] { m.show(0,time,1.).unwrap(); assert!(m.mesh.triangles.iter().flatten().flatten().all(|v| v.abs() <= 0.501)); }
    }

    #[test]
    fn model_fbx_takes_have_names_and_lengths_and_only_those_that_move_count() {
        let keys = [(0.,0.,LINE,[0.; 2],THIRD),(2.,4.,LINE,[0.; 2],THIRD)];
        let still = [(0.,3.,LINE,[0.; 2],THIRD),(2.,3.,LINE,[0.; 2],THIRD)];
        let one = file(&[(2,0,"")], &[(2,"Translation","X",&keys)], "", "");
        let m = open(&one,ROOM).unwrap().unwrap();
        assert_eq!((m.motion.takes.as_slice(), m.motion.rate), (&[Take { name: "Walk".into(), from: 0., long: 2. }][..], 25.));
        // no curves at all, curves that stay where they are, or that move what nobody sees
        assert!(open(&file(&[(2,0,"")], &[], "", ""),ROOM).unwrap().is_none());
        assert!(open(&file(&[(2,0,"")], &[(2,"Translation","X",&still)], "", ""),ROOM).unwrap().is_none());
        assert!(open(&file(&[(2,0,"")], &[(7,"Translation","X",&keys)], "Model: 7, \"Model::c\", \"Camera\" {\n}\n", ""),ROOM).unwrap().is_none());
        // without a length of its own a take is as long as its keys, and a rate that cannot be is the usual one
        let m = open(&one.replace("LocalStop","Nothing").replace("\"TimeMode\", \"enum\", \"\", \"\",10","\"TimeMode\", \"enum\", \"\", \"\",14\nP: \"CustomFrameRate\", \"double\", \"Number\", \"\",0"),ROOM).unwrap().unwrap();
        assert_eq!((m.motion.takes[0].long, m.motion.rate), (2.,30.));
        // the unit of time of version 8
        let header = "FBXHeaderExtension: {\nFBXVersion: 8000\n}\n";
        let m = open(&format!("{header}{one}"),ROOM).unwrap();
        assert!((m.unwrap().motion.takes[0].long-2.*SECOND/141_120_000.).abs() < 1e-6);
        let m = open(&format!("{}{one}",header.replace("8000","8000\nOtherFlags: {\nTCDefinition: 127\n}")),ROOM).unwrap().unwrap();
        assert_eq!(m.motion.takes[0].long, 2.);
    }

    #[test]
    fn model_fbx_damaged_motion_costs_only_the_motion() {
        let keys = [(0.,0.,LINE,[0.; 2],THIRD),(2.,4.,LINE,[0.; 2],THIRD)];
        let both = file(&[(2,0,"")], &[(2,"Translation","X",&keys),(2,"Translation","Y",&keys)], "", "");
        let first = |from: &str, to: &str| both.replacen(from,to,1);
        // a curve that is no curve: the other one goes on
        for text in [first("KeyValueFloat: *1 { a: 0,4 }","KeyValueFloat: *1 { a: 0,1.#QNAN }"), first("KeyValueFloat: *1 { a: 0,4 }","KeyValueFloat: *1 { a: 0 }"), first("KeyTime: *1 { a: 0,","KeyTime: *1 { a: 9999999999999,"), first("KeyTime","Nothing")] {
            let p = open(&text,ROOM).unwrap().unwrap().unframed(0,2.)[0];
            assert_eq!(p, [0.,4.,0.], "{text}");
        }
        // attributes that count wrong, or are not there
        for text in [both.replace("KeyAttrRefCount: *1 { a: 1,1 }","KeyAttrRefCount: *1 { a: -5,99999999999 }"), both.replace("KeyAttrFlags","Nothing"), both.replace("KeyAttrDataFloat","Nothing")] {
            assert_eq!(open(&text,ROOM).unwrap().unwrap().unframed(0,2.)[0], [4.,4.,0.]);
        }
        // a bone inside itself
        let round = "Deformer: 50, \"Deformer::\", \"Skin\" {\n}\nDeformer: 51, \"SubDeformer::\", \"Cluster\" {\n}\nModel: 7, \"Model::a\", \"LimbNode\" {\n}\nModel: 8, \"Model::b\", \"LimbNode\" {\n}\n";
        assert!(open(&file(&[(2,0,"")], &[(2,"Translation","X",&keys)], round, "C: \"OO\",50,1002\nC: \"OO\",51,50\nC: \"OO\",7,8\nC: \"OO\",8,7\nC: \"OO\",7,51\n"),ROOM).is_err());
        // too large for the room that motion has: said as such, and nothing else is
        let reason = |bytes| match open(&both,bytes) { Err(e) => e.is::<TooLarge>(), Ok(m) => { assert!(m.is_some()); false } };
        assert!(reason(1000) && reason(4000) && !reason(200_000));
    }
}
