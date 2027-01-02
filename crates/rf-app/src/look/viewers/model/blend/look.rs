//! What a surface looks like: the colour, the picture and how much of it is there, from the nodes of its material. Only what a preview
//! can show is read; everything else in a material (roughness, bumps, noise) is left out.
use std::{collections::HashMap, path::Path, rc::Rc};
use super::{super::{folder::Folder, gltf, mesh::{Alpha, Material, Mesh, PLAIN}, texture::Source}, file::Item};

/// How far nodes are followed.
const DEEP: usize = 32;

/// What the materials of a file share.
#[derive(Default)]
pub struct Shared<'a> { folder: Option<Folder>, groups: HashMap<usize, Rc<Tree<'a>>> }

/// The nodes of a material or a group, and what lies between them.
struct Tree<'a> { nodes: Vec<Node<'a>>, links: Vec<[u64; 2]> }
struct Node<'a> { item: Item<'a>, kind: String, inputs: Vec<Item<'a>>, outputs: Vec<Item<'a>> }

impl<'a> Tree<'a> {
    fn of(tree: &Item<'a>) -> Self {
        let nodes = tree.list("nodes").into_iter().take(4096).map(|n| Node { kind: n.text("idname"), inputs: n.list("inputs"), outputs: n.list("outputs"), item: n }).collect();
        Self { nodes, links: tree.list("links").iter().map(|l| [l.pointer("fromsock"), l.pointer("tosock")]).collect() }
    }

    /// The node that gives a socket its value, and where that comes out of it.
    fn before(&self, socket: &Item) -> Option<(&Node<'a>, &Item<'a>)> {
        let mut to = socket.address();
        for _ in 0..DEEP {
            let from = self.links.iter().find(|l| l[1] == to)?[0];
            let found = self.nodes.iter().find_map(|n| Some((n, n.outputs.iter().find(|o| o.address() == from)?)))?;
            if found.0.kind != "NodeReroute" { return Some(found); }
            to = found.0.inputs.first()?.address();
        }
        None
    }
}

impl<'a> Node<'a> {
    fn input(&self, names: &[&str]) -> Option<&Item<'a>> { names.iter().find_map(|n| self.inputs.iter().find(|s| s.text("name") == *n)) }
    fn inputs_of(&self, kind: &str) -> impl Iterator<Item = &Item<'a>> { self.inputs.iter().filter(move |s| s.text("idname") == kind) }

    fn image(&self) -> Option<Item<'a>> {
        if self.kind != "ShaderNodeTexImage" { return None; }
        self.item.to("id").filter(|i| i.code() == *b"IM\0\0")
    }
}

/// Nodes, and the group they are looked at in.
struct Level<'b, 'a> { tree: &'b Tree<'a>, around: Option<(&'b Level<'b, 'a>, &'b Node<'a>)> }

/// Where a socket has its value from: a node, or itself.
enum Start<'b, 'a> { Node(&'b Node<'a>), Own(&'b Item<'a>) }

/// A colour (linear light), or a picture.
enum Colour<'a> { Plain([f32; 3]), Picture(Item<'a>) }

struct Surface<'a> {
    colour: Option<Colour<'a>>,
    /// The picture that says how much of it is there.
    shape: Option<Item<'a>>,
    share: f32,
}

fn number(socket: Option<&Item>) -> Option<f32> { Some(socket?.to("default_value")?.float("value")? as f32) }

/// `left`: how many more nodes are looked at, for the whole material. (A chain in which each mixes the one before with itself has
/// more ways through it than there is time for.)
struct Search<'k, 'a> { groups: &'k mut HashMap<usize, Rc<Tree<'a>>>, left: usize }

impl<'a> Search<'_, 'a> {
    /// Follows a socket, into groups and out of them, and does something with what is found there.
    fn follow<R>(&mut self, at: &Level<'_, 'a>, socket: &Item<'a>, deep: usize, then: &mut dyn FnMut(&mut Self, &Level<'_, 'a>, Start<'_, 'a>, usize) -> Option<R>) -> Option<R> {
        let deep = deep.checked_sub(1)?;
        self.left = self.left.checked_sub(1)?;
        let Some((node, out)) = at.tree.before(socket) else { return then(self, at, Start::Own(socket), deep) };
        let same = |s: &&Item<'a>| s.text("identifier") == out.text("identifier");
        match node.kind.as_str() {
            "ShaderNodeGroup" => {
                let group = node.item.to("id").filter(|i| i.code() == *b"NT\0\0")?;
                let tree = self.groups.entry(group.number()).or_insert_with(|| Rc::new(Tree::of(&group))).clone();
                let inner = Level { tree: &tree, around: Some((at, node)) };
                tree.nodes.iter().filter(|n| n.kind == "NodeGroupOutput").flat_map(|n| &n.inputs).filter(same).find_map(|s| self.follow(&inner, s, deep, then))
            }
            "NodeGroupInput" => {
                let (outer, group) = at.around?;
                self.follow(outer, group.inputs.iter().find(same)?, deep, then)
            }
            _ => then(self, at, Start::Node(node), deep),
        }
    }

    fn image(&mut self, at: &Level<'_, 'a>, socket: &Item<'a>, deep: usize) -> Option<Item<'a>> {
        self.follow(at, socket, deep, &mut |me, at, from, deep| {
            let Start::Node(n) = from else { return None };
            // (also one that is mixed with something, but none that is turned into its opposite)
            if !["ShaderNodeMix","ShaderNodeMixRGB"].contains(&n.kind.as_str()) { return n.image(); }
            n.inputs_of("NodeSocketColor").find_map(|s| me.image(at, s, deep))
        })
    }

    fn colour(&mut self, at: &Level<'_, 'a>, socket: &Item<'a>, deep: usize) -> Option<Colour<'a>> {
        let own = |s: &Item| Some(Colour::Plain(s.to("default_value")?.floats::<3>("value")?.map(|v| v as f32)));
        self.follow(at, socket, deep, &mut |me, at, from, deep| {
            let node = match from { Start::Node(n) => n, Start::Own(s) => return own(s) };
            match node.kind.as_str() {
                "ShaderNodeTexImage" => return node.image().map(Colour::Picture),
                "ShaderNodeRGB" => return node.outputs.first().and_then(own),
                _ => {}
            }
            // A node that changes or mixes colours: the first picture that goes into it, or else the first colour.
            let mut plain = Vec::new();
            for s in node.inputs_of("NodeSocketColor") {
                match me.colour(at, s, deep) {
                    Some(Colour::Plain(c)) => plain.push(c),
                    Some(picture) => return Some(picture),
                    None => {}
                }
            }
            // (two that are simply mixed: as much of each as it says, or half and half if that is worked out)
            let simple = match node.kind.as_str() {
                "ShaderNodeMix" => node.item.to("storage").is_some_and(|s| s.has("blend_type") && s.int("blend_type") == 0),
                "ShaderNodeMixRGB" => node.item.int("custom1") == 0,
                _ => false,
            };
            if let [a, b] = plain[..] && simple {
                let factor = node.input(&["Factor","Fac"]).filter(|s| at.tree.before(s).is_none());
                let t = number(factor).unwrap_or(0.5).clamp(0., 1.);
                return Some(Colour::Plain(std::array::from_fn(|k| a[k]+(b[k]-a[k])*t)));
            }
            plain.first().map(|&c| Colour::Plain(c))
        })
    }

    /// The first surface that says what colour it has, of those that are mixed.
    fn surface(&mut self, at: &Level<'_, 'a>, socket: &Item<'a>, deep: usize) -> Option<Surface<'a>> {
        self.follow(at, socket, deep, &mut |me, at, from, deep| {
            let Start::Node(node) = from else { return None };
            // (what lets everything through is mixed in where a leaf ends, and says nothing about its colour)
            if node.kind == "ShaderNodeBsdfTransparent" { return None; }
            if let Some(socket) = node.input(&["Base Color","Color"]) {
                let share = |s: Option<&Item>, or: f32| number(s).map_or(or, |v| v.clamp(0., 1.));
                let glass = ["ShaderNodeBsdfGlass","ShaderNodeBsdfRefraction"].contains(&node.kind.as_str());
                let through = if glass { 1. } else { share(node.input(&["Transmission Weight","Transmission"]), 0.) };
                let alpha = node.input(&["Alpha"]);
                let shape = alpha.and_then(|s| me.image(at, s, deep));
                return Some(Surface { colour: me.colour(at, socket, DEEP), shape, share: share(alpha, 1.)*(1.-0.6*through) });
            }
            // A picture between nothing and a surface says where the surface is.
            if node.kind == "ShaderNodeMixShader" {
                let mut both = node.inputs_of("NodeSocketShader");
                if let (Some(first), Some(second), Some(factor)) = (both.next(), both.next(), node.inputs.first())
                    && me.follow(at, first, deep, &mut |_, _, from, _| Some(matches!(from, Start::Node(n) if n.kind == "ShaderNodeBsdfTransparent"))) == Some(true) {
                    let mut found = me.surface(at, second, deep)?;
                    if found.shape.is_none() { found.shape = me.image(at, factor, deep); }
                    return Some(found);
                }
            }
            node.inputs_of("NodeSocketShader").find_map(|s| me.surface(at, s, deep))
        })
    }
}

/// The file of a picture that is not packed: in the model's own folder or in one inside it, never where a path leads that the model
/// gives. `//` at its beginning is the folder of the model.
pub fn beside(name: &str, path: &Path, folder: &mut Option<Folder>) -> Option<std::path::PathBuf> {
    let name = name.replace('\\', "/");
    let own = name.strip_prefix("//").and_then(|n| gltf::inside(path, n));
    own.or_else(|| folder.get_or_insert_with(|| Folder::of(path)).find(&name))
}

fn picture(image: &Item, path: &Path, folder: &mut Option<Folder>, mesh: &mut Mesh) -> Option<usize> {
    // (no films, no pictures that Blender makes, and none that is cut into tiles)
    if image.int("source") != 1 { return None; }
    let packed = image.list("packedfiles").iter().find_map(|p| p.to("packedfile")).or_else(|| image.to("packedfile"));
    let Some(packed) = packed else { return mesh.picture(Source::File(beside(&image.text("name"), path, folder)?)) };
    let size = usize::try_from(packed.int("size")).ok()?;
    mesh.room.take(size).ok()?;
    mesh.picture(Source::bytes(packed.bytes("data", size)?.into_owned()))
}

pub fn material<'a>(item: &Item<'a>, path: &Path, shared: &mut Shared<'a>, mesh: &mut Mesh) -> Material {
    let own = [item.float("r"), item.float("g"), item.float("b")];
    let color = if let [Some(r), Some(g), Some(b)] = own { [r,g,b].map(|v| v as f32) } else { PLAIN };
    let mut out = Material { color, texture: None, alpha: Alpha::None };
    if item.has("use_nodes") && item.int("use_nodes") == 0 { return out; }
    let Some(tree) = item.to("nodetree").map(|t| Tree::of(&t)) else { return out };
    // (one of several is the one that is used)
    let ends = || tree.nodes.iter().filter(|n| n.kind == "ShaderNodeOutputMaterial");
    let Some(end) = ends().find(|n| n.item.int("flag")&64 > 0).or_else(|| ends().next()) else { return out };
    let Shared { folder, groups } = shared;
    let mut search = Search { groups, left: 1000 };
    let Some(found) = end.input(&["Surface"]).and_then(|s| search.surface(&Level { tree: &tree, around: None }, s, DEEP)) else { return out };
    match found.colour {
        Some(Colour::Plain(c)) => out.color = c,
        Some(Colour::Picture(image)) => if let Some(t) = picture(&image, path, folder, mesh) { (out.texture, out.color) = (Some(t), [1.; 3]); },
        None => {}
    }
    if let Some(t) = found.shape.and_then(|image| picture(&image, path, folder, mesh)) {
        out.alpha = if out.texture != Some(t) { Alpha::Picture(t) }
            else if item.int("blend_method") == 3 { Alpha::Cut(item.float("alpha_threshold").unwrap_or(0.5) as f32) }
            else { Alpha::Glass(found.share) };
    }
    // (a glass has to be seen, also where a picture says that nearly nothing is there)
    if found.share < 0.99 { out.alpha = Alpha::Glass(found.share); }
    out
}
