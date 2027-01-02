use super::{Blend, Item, Mesh, More, Nothing, Room, Scene, TooLarge, camera, file::{Bytes, limited}, look, modifiers, own, read, shape::Shape, visible, world};
use std::{path::{Path, PathBuf}, sync::{Arc, atomic::AtomicBool}};

/// The structures of the files made here: only the fields that are read, in another order and without the gaps that Blender leaves,
/// because every file says itself where they are.
const STRUCTURES: &str = "
Link: void *next, void *prev
ListBase: void *first, void *last
FileGlobal: int pad, Scene *curscene, ViewLayer *cur_view_layer
Scene: ListBase view_layers, Object *camera, RenderData r
RenderData: int xsch, int ysch, float xasp, float yasp
Camera: char type, char sensor_fit, float lens, float ortho_scale, float shiftx, float shifty, float sensor_x, float sensor_y, float clip_start
bConstraint: bConstraint *next, void *data, short flag, float enforce
bTrackToConstraint: Object *tar
bDampTrackConstraint: Object *tar
ViewLayer: ViewLayer *next, ListBase object_bases
Base: Base *next, short flag, Object *object
ID: char name[66]
Curve: float ext1, float ext2, Object *bevobj
Object: short type, char dt, short transflag, short rotmode, uint8_t visibility_flag, void *data, Object *parent, float parentinv[4][4], float loc[3], float dloc[3], \
float rot[3], float drot[3], float size[3], float dscale[3], float quat[4], float dquat[4], float rotAxis[3], float rotAngle, float drotAxis[3], float drotAngle, \
ListBase modifiers, ListBase constraints, Material **mat, char *matbits, Collection *instance_collection
Collection: ListBase gobject, ListBase children, float dupli_ofs[3], uint8_t flag
CollectionObject: CollectionObject *next, Object *ob
CollectionChild: CollectionChild *next, Collection *collection
ModifierData: ModifierData *next, int type, int mode
SubsurfModifierData: ModifierData modifier, short levels
BevelModifierData: ModifierData modifier, float value
WeightedNormalModifierData: ModifierData modifier, short weight
NodesModifierSettings: IDProperty *properties
NodesModifierData: ModifierData modifier, bNodeTree *node_group, NodesModifierSettings settings
IDPropertyData: void *pointer, ListBase group, int val
IDProperty: IDProperty *next, char type, IDPropertyData data
bNodeTree: ListBase nodes, ListBase links
bNode: bNode *next, char idname[64], ListBase inputs, ListBase outputs, ID *id, void *storage, int flag
bNodeSocket: bNodeSocket *next, char idname[64], char name[64], char identifier[64], void *default_value
bNodeLink: bNodeLink *next, bNodeSocket *fromsock, bNodeSocket *tosock
bNodeSocketValueRGBA: float value[4]
bNodeSocketValueFloat: float value
NodeShaderMix: int8_t blend_type
Material: float r, float g, float b, char use_nodes, bNodeTree *nodetree
Image: char name[1024], short source, ListBase packedfiles
ImagePackedFile: ImagePackedFile *next, PackedFile *packedfile
PackedFile: int size, void *data
CustomDataLayer: int type, int active_rnd, char name[68], void *data
CustomData: CustomDataLayer *layers
Attribute: char *name, short data_type, int8_t domain, int8_t storage_type, void *data
AttributeArray: void *data, int64_t size
AttributeStorage: Attribute *dna_attributes
Mesh: int totvert, int totedge, int totpoly, int totloop, int *poly_offset_indices, short flag, float smoothresh, char *default_uv_map_attribute, Material **mat, \
CustomData vdata, CustomData edata, CustomData pdata, CustomData ldata, AttributeStorage attribute_storage, MVert *mvert, MEdge *medge, MPoly *mpoly, MLoop *mloop
MVert: float co[3], short no[3], char flag, char bweight
MEdge: int v1, int v2, char crease, char bweight, short flag
MPoly: int loopstart, int totloop, short mat_nr, char flag, char pad
MLoop: int v, int e
MLoopUV: float uv[2], int flag";

const PLAIN: [(&str, usize); 8] = [("float",4),("int",4),("short",2),("char",1),("int8_t",1),("uint8_t",1),("int64_t",8),("void",0)];

type Fields = Vec<(&'static str, &'static str)>;

fn structures() -> Vec<(&'static str, Fields)> {
    STRUCTURES.lines().filter(|l| !l.is_empty()).map(|l| {
        let (name, fields) = l.split_once(": ").unwrap();
        (name, fields.split(", ").map(|f| f.trim().split_once(' ').unwrap()).collect())
    }).collect()
}

fn long(kind: &str, name: &str) -> usize {
    let one = if name.starts_with('*') { 8 } else { size(kind) };
    name.split('[').skip(1).fold(one, |n, p| n*p.trim_end_matches(']').parse::<usize>().unwrap())
}

fn size(kind: &str) -> usize {
    if let Some(p) = PLAIN.iter().find(|p| p.0 == kind) { return p.1; }
    let all = structures();
    all.iter().find(|s| s.0 == kind).unwrap_or_else(|| panic!("{kind}")).1.iter().map(|&(kind, name)| long(kind, name)).sum()
}

/// Where a field is and what it is made of; `modifier.mode` is one in another structure.
fn place(kind: &str, path: &str) -> (usize, &'static str) {
    let (first, rest) = path.split_once('.').map_or((path, None), |(a, b)| (a, Some(b)));
    let mut at = 0;
    for (kind, name) in structures().into_iter().find(|s| s.0 == kind).unwrap().1 {
        if name.split('[').next().unwrap().trim_start_matches('*') == first {
            let Some(rest) = rest else { return (at, if name.starts_with('*') { "pointer" } else { kind }) };
            let inner = place(kind, rest);
            return (at+inner.0, inner.1);
        }
        at += long(kind, name);
    }
    panic!("{path}")
}

fn dna() -> Vec<u8> {
    fn number(list: &mut Vec<&'static str>, name: &'static str) -> [u8; 2] {
        let i = list.iter().position(|n| *n == name).unwrap_or_else(|| { list.push(name); list.len()-1 });
        (i as u16).to_le_bytes()
    }
    fn texts(out: &mut Vec<u8>, code: &[u8], list: &[&str]) {
        out.extend(code);
        out.extend((list.len() as u32).to_le_bytes());
        for t in list { out.extend(t.as_bytes()); out.push(0); }
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let all = structures();
    let (mut names, mut types) = (Vec::new(), vec![""]);
    for p in PLAIN { types.push(p.0); }
    let mut rows = Vec::new();
    for (name, fields) in &all {
        rows.extend(number(&mut types, *name));
        rows.extend((fields.len() as u16).to_le_bytes());
        for &(kind, name) in fields { rows.extend(number(&mut types, kind)); rows.extend(number(&mut names, name)); }
    }
    let mut out = b"SDNA".to_vec();
    texts(&mut out, b"NAME", &names);
    texts(&mut out, b"TYPE", &types);
    out.extend(b"TLEN");
    for t in &types { out.extend((if t.is_empty() { 0 } else { size(t) as u16 }).to_le_bytes()); }
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend(b"STRC");
    out.extend((all.len() as u32).to_le_bytes());
    out.extend(rows);
    out
}

/// The value of a field: a whole number, numbers, an address, letters.
#[derive(Clone, Copy)]
enum V<'a> { I(i64), F(&'a [f32]), P(u64), T(&'a str) }
use V::*;

/// Code, structure, how many of them, address, bytes.
type Block = ([u8; 4], u32, u32, u64, Vec<u8>);

#[derive(Default)]
struct Made { blocks: Vec<Block> }

impl Made {
    fn row(&mut self, code: &[u8; 4], kind: &str, address: u64, rows: &[&[(&str, V)]]) {
        let one = size(kind);
        let mut bytes = vec![0; one*rows.len()];
        for (row, out) in rows.iter().zip(bytes.chunks_exact_mut(one)) { for (name, value) in *row {
            let (at, kind) = place(kind, name);
            let value: Vec<u8> = match value {
                I(v) => v.to_le_bytes()[..size(kind)].to_vec(),
                F(v) => v.iter().flat_map(|v| v.to_le_bytes()).collect(),
                P(v) => { assert_eq!(kind, "pointer"); v.to_le_bytes().to_vec() }
                T(v) => v.as_bytes().to_vec(),
            };
            out[at..at+value.len()].copy_from_slice(&value);
        } }
        let number = structures().iter().position(|s| s.0 == kind).unwrap();
        self.blocks.push((*code, number as u32, rows.len() as u32, address, bytes));
    }
    fn put(&mut self, code: &[u8; 4], kind: &str, address: u64, fields: &[(&str, V)]) { self.row(code, kind, address, &[fields]); }
    fn data(&mut self, kind: &str, address: u64, fields: &[(&str, V)]) { self.put(b"DATA", kind, address, fields); }
    fn raw(&mut self, address: u64, bytes: impl IntoIterator<Item = u8>) { self.blocks.push((*b"DATA", 0, 1, address, bytes.into_iter().collect())); }
    fn ints(&mut self, address: u64, v: &[u32]) { self.raw(address, v.iter().flat_map(|v| v.to_le_bytes())); }
    fn floats(&mut self, address: u64, v: &[f32]) { self.raw(address, v.iter().flat_map(|v| v.to_le_bytes())); }

    /// Another block in the place of the one with that address.
    fn instead(&mut self, kind: &str, address: u64, fields: &[(&str, V)]) {
        let i = self.blocks.iter().position(|b| b.3 == address).unwrap();
        self.data(kind, address, fields);
        self.blocks.swap_remove(i);
    }

    /// `version`: from 500 on with the wide heads.
    fn file(&self, version: u32) -> Vec<u8> {
        let wide = version >= 500;
        let mut out = if wide { format!("BLENDER17-01v{version:04}") } else { format!("BLENDER-v{version}") }.into_bytes();
        let (dna, end): (Block, Block) = ((*b"DNA1", 0, 1, 1<<40, dna()), (*b"ENDB", 0, 0, 0, Vec::new()));
        for (code, kind, count, address, bytes) in self.blocks.iter().chain([&dna, &end]) {
            out.extend(code);
            if wide {
                out.extend(kind.to_le_bytes());
                out.extend(address.to_le_bytes());
                out.extend((bytes.len() as u64).to_le_bytes());
                out.extend((*count as u64).to_le_bytes());
            } else {
                out.extend((bytes.len() as u32).to_le_bytes());
                out.extend(address.to_le_bytes());
                out.extend(kind.to_le_bytes());
                out.extend(count.to_le_bytes());
            }
            out.extend(bytes);
        }
        out
    }

    /// The scene, with these objects in it: the address of each, and its flag.
    fn scene(&mut self, objects: &[(u64, i64)]) {
        self.put(b"GLOB", "FileGlobal", 10, &[("curscene",P(20)),("cur_view_layer",P(22))]);
        self.put(b"SC\0\0", "Scene", 20, &[("view_layers.first",P(21))]);
        self.data("ViewLayer", 21, &[("next",P(22))]);
        self.data("ViewLayer", 22, &[("object_bases.first",P(1000))]);
        for (i, &(object, flag)) in objects.iter().enumerate() {
            let next = if i+1 < objects.len() { 1001+i as u64 } else { 0 };
            self.data("Base", 1000+i as u64, &[("next",P(next)),("flag",I(flag)),("object",P(object))]);
        }
    }

    /// An object with the mesh of [`Self::mesh`], or with none (0).
    fn object(&mut self, address: u64, mesh: u64, more: &[(&str, V)]) {
        let mut fields = vec![("type",I((mesh > 0) as i64)),("data",P(mesh)),("rotmode",I(1)),("dt",I(5)),("size",F(&[1.; 3])),("dscale",F(&[1.; 3]))];
        fields.extend(more);
        self.put(b"OB\0\0", "Object", address, &fields);
    }

    /// Two squares at a right angle, the second one round and of the second material, in the way that this version writes them.
    fn mesh(&mut self, address: u64, how: How) {
        let points: [f32; 18] = [0.,0.,0., 1.,0.,0., 1.,1.,0., 0.,1.,0., 0.,0.,1., 1.,0.,1.];
        let (corners, edges): ([u32; 8], [u32; 8]) = ([0,1,2,3, 1,0,4,5], [0,1,2,3, 0,4,5,6]);
        let uv: [f32; 16] = [0.,0., 1.,0., 1.,1., 0.,1., 0.,0., 1.,0., 1.,1., 0.,1.];
        let mut fields = vec![("totvert",I(6)),("totedge",I(7)),("totpoly",I(2)),("totloop",I(8)),("mat",P(50))];
        match how {
            How::Rows => fields.extend([("mvert",P(60)),("medge",P(61)),("mpoly",P(62)),("mloop",P(63)),("ldata.layers",P(64))]),
            How::Layers => fields.extend([("poly_offset_indices",P(59)),("vdata.layers",P(60)),("pdata.layers",P(62)),("ldata.layers",P(63))]),
            How::Storage => fields.extend([("poly_offset_indices",P(59)),("attribute_storage.dna_attributes",P(60)),("default_uv_map_attribute",P(80))]),
        }
        self.put(b"ME\0\0", "Mesh", address, &fields);
        self.raw(50, [30u64,31].iter().flat_map(|v| v.to_le_bytes()));
        match how {
            How::Rows => {
                let rows: Vec<_> = points.chunks(3).map(|p| [("co",F(p))]).collect();
                self.row(b"DATA", "MVert", 60, &rows.iter().map(|r| &r[..]).collect::<Vec<_>>());
                self.row(b"DATA", "MEdge", 61, &[&[][..]; 7]);
                self.row(b"DATA", "MPoly", 62, &[&[("totloop",I(4))], &[("loopstart",I(4)),("totloop",I(4)),("mat_nr",I(1)),("flag",I(1))]]);
                let rows: Vec<_> = corners.iter().zip(edges).map(|(&v, e)| [("v",I(v as i64)),("e",I(e as i64))]).collect();
                self.row(b"DATA", "MLoop", 63, &rows.iter().map(|r| &r[..]).collect::<Vec<_>>());
                self.data("CustomDataLayer", 64, &[("type",I(16)),("data",P(65))]);
                let rows: Vec<_> = uv.chunks(2).map(|p| [("uv",F(p))]).collect();
                self.row(b"DATA", "MLoopUV", 65, &rows.iter().map(|r| &r[..]).collect::<Vec<_>>());
                return;
            }
            How::Layers => {
                self.data("CustomDataLayer", 60, &[("type",I(48)),("name",T("position")),("data",P(70))]);
                self.row(b"DATA", "CustomDataLayer", 62, &[
                    &[("type",I(11)),("name",T("material_index")),("data",P(71))], &[("type",I(50)),("name",T("sharp_face")),("data",P(72))]]);
                self.row(b"DATA", "CustomDataLayer", 63, &[
                    &[("type",I(11)),("name",T(".corner_vert")),("data",P(73))], &[("type",I(11)),("name",T(".corner_edge")),("data",P(74))],
                    &[("type",I(49)),("name",T("UVMap")),("data",P(75))]]);
            }
            How::Storage => {
                let all = [("position",7,0,70),("material_index",3,2,71),("sharp_face",0,2,72),(".corner_vert",3,3,73),(".corner_edge",3,3,74),("UVMap",6,3,75)];
                let rows: Vec<_> = all.iter().enumerate().map(|(i, &(_, kind, of, _))|
                    [("name",P(81+i as u64)),("data_type",I(kind)),("domain",I(of)),("data",P(91+i as u64))]).collect();
                self.row(b"DATA", "Attribute", 60, &rows.iter().map(|r| &r[..]).collect::<Vec<_>>());
                self.raw(80, *b"UVMap\0");
                for (i, (name, _, _, data)) in all.into_iter().enumerate() {
                    self.raw(81+i as u64, name.bytes().chain([0]));
                    self.data("AttributeArray", 91+i as u64, &[("data",P(data))]);
                }
            }
        }
        self.ints(59, &[0,4,8]);
        self.floats(70, &points);
        self.ints(71, &[0,1]);
        self.raw(72, [1,0]);
        self.ints(73, &corners);
        self.ints(74, &edges);
        self.floats(75, &uv);
    }

    fn colours(&mut self) {
        self.put(b"MA\0\0", "Material", 30, &[("r",F(&[1.]))]);
        self.put(b"MA\0\0", "Material", 31, &[("g",F(&[1.]))]);
    }
}

/// How the lists of a mesh are stored: rows of structures, layers with names, or attributes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum How { Rows, Layers, Storage }

fn one(how: How) -> Made {
    let mut made = Made::default();
    made.scene(&[(100,0x10)]);
    made.object(100, 200, &[]);
    made.mesh(200, how);
    made.colours();
    made
}

fn blend(bytes: Vec<u8>) -> anyhow::Result<Blend> { Blend::of(Bytes::Memory(bytes), &mut Room::default(), &Default::default()) }
fn open(bytes: Vec<u8>) -> anyhow::Result<Scene> { read(Path::new("m.blend"), &blend(bytes)?, Room::default(), &Default::default(), super::super::mesh::MAX) }
fn object(blend: &Blend) -> Item<'_> { blend.first(b"OB\0\0").unwrap() }

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rf-model-blend-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }
}
impl Drop for Dir { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

#[test]
fn blend_every_way_to_write_a_mesh_gives_the_same_model() {
    let scenes: Vec<Mesh> = [(How::Rows,283),(How::Layers,402),(How::Layers,502),(How::Storage,502)].iter().map(|&(how, version)| {
        let scene = open(one(how).file(version)).unwrap_or_else(|e| panic!("{how:?} {version}: {e}"));
        assert!(scene.left_out.is_empty() && !scene.broken);
        scene.mesh
    }).collect();
    for mesh in &scenes {
        assert_eq!(mesh.triangles.len(), 4);
        assert_eq!(mesh.triangles, scenes[0].triangles);
        assert_eq!(mesh.normals, scenes[0].normals);
        assert_eq!(mesh.uv, scenes[0].uv);
        let colour = |t: usize| mesh.materials[mesh.material[t] as usize].color;
        assert_eq!([colour(0),colour(3)], [[1.,0.,0.],[0.,1.,0.]]);
        // the first face is flat, the second one is not
        assert_eq!(mesh.normals.len(), 4);
        assert!(mesh.normals[0] == [0; 3] && mesh.normals[3] != [0; 3]);
        // (from the top of the picture)
        assert_eq!(mesh.uv[0], [[0.,1.],[1.,1.],[1.,0.]]);
    }
    // z is up: the first square lies on the ground, the second one stands
    let heights = |t: usize| scenes[0].triangles[t].map(|p| p[1]);
    assert!(heights(0) == [heights(0)[0]; 3] && heights(2)[2] > heights(0)[0]);
}

#[test]
fn blend_shows_what_the_scene_shows() {
    let mut made = Made::default();
    // seen, hidden, a collection in a collection, and a child of the first one
    made.scene(&[(100,0x10),(101,0x01),(102,0x10),(103,0x10)]);
    made.object(100, 200, &[("loc",F(&[5.,0.,0.]))]);
    made.object(101, 200, &[]);
    made.object(102, 0, &[("transflag",I(0x100)),("instance_collection",P(300)),("loc",F(&[0.,0.,7.]))]);
    let back = [1.,0.,0.,0., 0.,1.,0.,0., 0.,0.,1.,0., -5.,0.,0.,1.];
    made.object(103, 200, &[("parent",P(100)),("parentinv",F(&back)),("loc",F(&[0.,2.,0.]))]);
    made.object(104, 200, &[("loc",F(&[1.,1.,1.]))]);
    made.object(105, 200, &[("visibility_flag",I(1))]);
    made.mesh(200, How::Storage);
    made.colours();
    made.put(b"GR\0\0", "Collection", 300, &[("children.first",P(1)),("dupli_ofs",F(&[1.,1.,0.]))]);
    made.data("CollectionChild", 1, &[("next",P(2)),("collection",P(301))]);
    made.data("CollectionChild", 2, &[("collection",P(302))]);
    made.put(b"GR\0\0", "Collection", 301, &[("gobject.first",P(1))]);
    made.data("CollectionObject", 1, &[("next",P(2)),("ob",P(104))]);
    made.data("CollectionObject", 2, &[("ob",P(105))]);
    // (hidden as a whole)
    made.put(b"GR\0\0", "Collection", 302, &[("gobject.first",P(1)),("flag",I(1))]);
    made.data("CollectionObject", 1, &[("ob",P(104))]);
    let bytes = made.file(405);
    let file = blend(bytes.clone()).unwrap();
    let shown = visible(&file);
    assert_eq!(shown.iter().map(|o| o.address()).collect::<Vec<_>>(), [100,102,103]);
    let mut parts = super::Parts { shown: Vec::new(), left: 100, missing: Default::default() };
    for o in shown { let place = world(&o); parts.add(o, place, 9).unwrap(); }
    assert_eq!(parts.shown.iter().map(|p| p.place.t).collect::<Vec<_>>(), [[5.,0.,0.],[0.,0.,8.],[0.,2.,0.]]);
    assert_eq!(open(bytes).unwrap().mesh.triangles.len(), 12);
}

#[test]
fn blend_without_a_visible_mesh_keeps_its_picture() {
    let mut made = Made::default();
    made.scene(&[(100,0x10)]);
    made.object(100, 0, &[]);
    assert!(open(made.file(502)).err().unwrap().is::<Nothing>());
    // (what is visible was not written down before 2.80)
    assert!(open(one(How::Rows).file(279)).err().unwrap().is::<Nothing>());
    for head in ["BLENDER-v405","BLENDER_v279","BLENDER18-01v0502"] { assert!(open(head.into()).is_err()); }
}

#[test]
fn blend_objects_turn_in_every_way() {
    use std::f32::consts::{FRAC_1_SQRT_2 as H, FRAC_PI_2 as Q};
    let turned = |more: &[(&str, V)]| {
        let mut made = Made::default();
        made.object(100, 0, more);
        let file = blend(made.file(405)).unwrap();
        own(&object(&file)).point([0.,1.,0.]).map(|v| v.round() as i32)
    };
    // around x and then z, and the other way round
    assert_eq!(turned(&[("rot",F(&[Q,0.,Q]))]), [0,0,1]);
    assert_eq!(turned(&[("rot",F(&[Q,0.,Q])),("rotmode",I(6))]), [-1,0,0]);
    assert_eq!(turned(&[("quat",F(&[H,0.,0.,H])),("dquat",F(&[1.,0.,0.,0.])),("rotmode",I(0))]), [-1,0,0]);
    assert_eq!(turned(&[("rotAxis",F(&[0.,0.,2.])),("rotAngle",F(&[Q])),("rotmode",I(-1))]), [-1,0,0]);
    let all = [("size",F(&[1.,3.,1.])),("dscale",F(&[1.,2.,1.])),("loc",F(&[1.,0.,0.])),("dloc",F(&[1.,0.,4.])),("drot",F(&[0.,0.,Q]))];
    assert_eq!(turned(&all), [-4,0,4]);
}

#[test]
fn blend_names_only_the_modifiers_that_change_the_shape() {
    fn tree(made: &mut Made, address: u64, nodes: &[(&str, &str)]) {
        made.put(b"NT\0\0", "bNodeTree", address, &[("nodes.first",P(500))]);
        for (i, (node, socket)) in nodes.iter().enumerate() {
            let (at, next) = (500+i as u64, if i+1 < nodes.len() { 501+i as u64 } else { 0 });
            made.data("bNode", at, &[("next",P(next)),("idname",T(node)),("outputs.first",P(at+100))]);
            made.data("bNodeSocket", at+100, &[("idname",T(socket))]);
        }
    }
    let shown = ("modifier.mode",I(1));
    let mut made = Made::default();
    made.object(100, 200, &[("modifiers.first",P(1))]);
    made.data("SubsurfModifierData", 1, &[("modifier.next",P(2)),shown]);
    // (only in the render)
    made.data("BevelModifierData", 2, &[("modifier.next",P(3)),("modifier.mode",I(2))]);
    made.data("WeightedNormalModifierData", 3, &[("modifier.next",P(4)),shown]);
    made.data("NodesModifierData", 4, &[("modifier.next",P(5)),shown,("node_group",P(400)),("settings.properties",P(8))]);
    made.data("NodesModifierData", 5, &[("modifier.next",P(6)),shown,("node_group",P(401))]);
    made.data("SubsurfModifierData", 6, &[shown]);
    made.data("IDProperty", 8, &[("data.group.first",P(9))]);
    made.data("IDProperty", 9, &[("type",I(2)),("data.val",I(1f32.to_bits() as i64))]);
    tree(&mut made, 400, &[("NodeGroupInput","NodeSocketGeometry"),("GeometryNodeInputMeshEdgeAngle","NodeSocketFloat"),("GeometryNodeSetShadeSmooth","NodeSocketGeometry")]);
    tree(&mut made, 401, &[("NodeGroupInput","NodeSocketGeometry"),("GeometryNodeExtrudeMesh","NodeSocketGeometry")]);
    let file = blend(made.file(502)).unwrap();
    let found = modifiers(&object(&file));
    assert_eq!(found.left_out, ["Subdivision Surface","Geometry Nodes"]);
    let mut scene = one(How::Storage);
    assert!(!open(scene.file(502)).unwrap().scant);
    scene.blocks.retain(|b| b.3 != 100);
    scene.blocks.extend(made.blocks);
    let scene = open(scene.file(502)).unwrap();
    assert!(scene.scant && scene.missing.iter().eq([&More::Nodes]));
    assert_eq!(found.angle, Some(1.));
}

#[test]
fn blend_says_when_there_is_more_in_the_scene() {
    let with = |kind: i64, code: &[u8; 4], data: &[(&str, V)]| {
        let mut made = one(How::Storage);
        made.scene(&[(100,0x10),(101,0x10)]);
        // (the first scene is the one that counts)
        made.blocks.drain(..5);
        made.object(101, 0, &[("type",I(kind)),("data",P(400))]);
        made.put(code, if code == b"ID\0\0" { "ID" } else { "Curve" }, 400, data);
        open(made.file(502)).unwrap().missing.into_iter().collect::<Vec<_>>()
    };
    assert!(open(one(How::Storage).file(502)).unwrap().missing.is_empty());
    // a lamp, a path, a curve with thickness, a text, hair, a mesh from another file
    assert!(with(10, b"LA\0\0", &[]).is_empty() && with(2, b"CU\0\0", &[]).is_empty());
    assert_eq!([with(2, b"CU\0\0", &[("ext2",F(&[0.1]))]), with(4, b"CU\0\0", &[]), with(27, b"CV\0\0", &[]), with(1, b"ID\0\0", &[])], [[More::Curves],[More::Text],[More::Hair],[More::Elsewhere]]);
    let mut made = one(How::Storage);
    made.blocks.retain(|b| b.3 != 100);
    made.object(100, 200, &[("transflag",I(0x10))]);
    assert!(open(made.file(502)).unwrap().missing.contains(&More::Copies));
    // an object that is in another file itself
    let mut made = one(How::Storage);
    made.blocks.drain(..5);
    made.scene(&[(100,0x10),(101,0x10)]);
    made.put(b"ID\0\0", "ID", 101, &[]);
    assert!(open(made.file(502)).unwrap().missing.contains(&More::Elsewhere));
}

#[test]
fn blend_leaves_out_what_is_drawn_as_lines() {
    let with = |first: i64| {
        let mut made = one(How::Storage);
        made.blocks.drain(..5);
        made.scene(&[(100,0x10),(101,0x10)]);
        made.blocks.retain(|b| b.3 != 100);
        made.object(100, 200, &[("dt",I(first))]);
        made.object(101, 200, &[("dt",I(1))]);
        open(made.file(502)).unwrap().mesh.triangles.len()
    };
    assert_eq!([with(5),with(3)], [4,4]);
    // (if there is nothing else, it is shown)
    assert_eq!([with(2),with(1)], [8,8]);
}

/// The two squares, and a camera above them.
fn filmed(camera: &[(&str, V)], lens: &[(&str, V)], picture: &[(&str, V)]) -> Made {
    let mut made = one(How::Storage);
    let mut scene = vec![("view_layers.first",P(21)),("camera",P(110)),("r.xsch",I(200)),("r.ysch",I(100)),("r.xasp",F(&[1.])),("r.yasp",F(&[1.]))];
    scene.extend(picture);
    // (what belongs to a thing follows it, so the scene stays where it is and the camera's object comes last)
    let i = made.blocks.iter().position(|b| b.3 == 20).unwrap();
    made.put(b"SC\0\0", "Scene", 20, &scene);
    made.blocks.swap_remove(i);
    let mut data = vec![("lens",F(&[50.])),("sensor_x",F(&[40.])),("sensor_y",F(&[20.])),("clip_start",F(&[0.5])),("ortho_scale",F(&[4.])),("shiftx",F(&[0.1])),("shifty",F(&[0.2]))];
    data.extend(lens);
    made.put(b"CA\0\0", "Camera", 120, &data);
    let mut object = vec![("type",I(11)),("data",P(120)),("loc",F(&[0.5,0.5,10.]))];
    object.extend(camera);
    made.object(110, 0, &object);
    made
}

#[test]
fn blend_camera_says_what_it_sees() {
    let seen = |lens: &[(&str, V)], picture: &[(&str, V)]| {
        let c = camera(&blend(filmed(&[], lens, picture).file(502)).unwrap()).unwrap();
        [c.lens, c.shift[0], c.shift[1], c.tall, c.near].map(|v| (v*1000.).round()/1000.)
    };
    let upright = [("r.xsch",I(100)),("r.ysch",I(200))];
    assert_eq!(seen(&[], &[]), [1.25,0.1,0.2,0.5,0.5]);
    // the lens fills the longer side, or the one that the camera names
    assert_eq!(seen(&[], &upright), [2.5,0.2,0.4,2.,0.5]);
    assert_eq!(seen(&[("sensor_fit",I(1))], &upright), [1.25,0.1,0.2,2.,0.5]);
    assert_eq!(seen(&[("sensor_fit",I(2))], &[]), [1.25,0.05,0.1,0.5,0.5]);
    // pixels that are not square, and a camera without a vanishing point
    assert_eq!(seen(&[], &[("r.yasp",F(&[1.5]))]), [1.25,0.1,0.2,0.75,0.5]);
    assert_eq!(seen(&[("type",I(1))], &[]), [0.25,0.1,0.2,0.5,0.5]);

    let eye = |made: Made| open(made.file(502)).unwrap().eye.is_some();
    assert!(eye(filmed(&[], &[], &[])));
    // none; one that looks up, away from all there is; one that sees all around; a picture without a size
    assert!(!eye(one(How::Storage)) && !eye(filmed(&[("rot",F(&[3.,0.,0.]))], &[], &[])));
    assert!(!eye(filmed(&[], &[("type",I(2))], &[])) && !eye(filmed(&[], &[], &[("r.xsch",I(0))])) && !eye(filmed(&[], &[("lens",F(&[f32::NAN]))], &[])));
}

#[test]
fn blend_camera_looks_at_what_it_is_told_to() {
    let there = |flag: i64, kind: &str| {
        let mut made = filmed(&[("loc",F(&[3.,4.,0.])),("constraints.first",P(1))], &[], &[]);
        made.data("bConstraint", 1, &[("data",P(2)),("flag",I(flag)),("enforce",F(&[1.]))]);
        if !kind.is_empty() { made.data(kind, 2, &[("tar",P(111))]); }
        made.object(111, 0, &[("loc",F(&[0.,0.,0.]))]);
        camera(&blend(made.file(502)).unwrap()).unwrap().axes.map(|a| a.map(|v| (v*10.).round()/10.+0.))
    };
    // (z is up in the file and y here)
    assert_eq!(there(0,"bTrackToConstraint"), [[-0.8,0.,-0.6],[0.,1.,0.],[0.6,0.,-0.8]]);
    let own = [[1.,0.,0.],[0.,0.,-1.],[0.,1.,0.]];
    assert_eq!([there(0x200,"bTrackToConstraint"), there(0,"")], [own,own]);
    // (the shortest way there, from looking down)
    assert_eq!(there(0,"bDampTrackConstraint")[1..], [[-0.5,-0.8,-0.4],[0.6,0.,-0.8]]);
}

#[test]
fn blend_corners_are_round_up_to_an_angle() {
    // two faces that meet at a right angle
    let points = vec![[0.,0.,0.],[1.,0.,0.],[1.,1.,0.],[0.,1.,0.],[0.,0.,1.],[1.,0.,1.]];
    let shape = Shape { points, starts: vec![0,4,8], corners: vec![0,1,2,3,1,0,4,5], ..Default::default() };
    let edges = [0usize,1,2,3,0,4,5,6];
    let facing = |sharp: bool, angle: Option<f32>| shape.rounded(7, |i| edges[i], |_| true, |e| sharp && e == 0, angle.map(f32::cos), &mut Room::default()).unwrap();
    let round = facing(false, None);
    assert!(round[0] == round[5] && round[1] == round[4] && round[0] != round[3]);
    assert!(facing(false, Some(2.)) == round);
    for edged in [facing(true, None), facing(false, Some(1.))] { assert!(edged[0] == edged[2] && edged[0] != edged[5]); }
}

#[test]
fn blend_faces_with_dents_are_cut_inside_them() {
    let cut = |points: &[[f32; 2]]| {
        let flat = points.iter().map(|p| [p[0],p[1],0.]).collect();
        let shape = Shape { points: flat, starts: vec![0,points.len() as u32], corners: (0..points.len() as u32).collect(), ..Default::default() };
        let (mut out, mut work) = (Vec::new(), 10_000);
        shape.cut(0, &mut work, &mut out);
        assert_eq!(out.len(), points.len()-2);
        out.iter().map(|t| { let [a,b,c] = t.map(|k| points[k]); (b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0]) }).collect::<Vec<f32>>()
    };
    // an L that begins at a corner from which not all of it can be seen, and a comb
    let l = [[2.,0.],[2.,1.],[1.,1.],[1.,2.],[0.,2.],[0.,0.]];
    let comb = [[0.,0.],[5.,0.],[5.,3.],[4.,3.],[4.,1.],[3.,1.],[3.,3.],[2.,3.],[2.,1.],[1.,1.],[1.,3.],[0.,3.]];
    for (points, twice) in [(&l[..], 6.), (&comb[..], 22.)] {
        let areas = cut(points);
        assert!(areas.iter().all(|&a| a >= 0.) && (areas.iter().sum::<f32>()-twice).abs() < 1e-4, "{areas:?}");
    }
    // one that crosses itself is cut somehow
    cut(&[[0.,0.],[1.,1.],[1.,0.],[0.,1.]]);
    cut(&[[0.,0.]; 7]);
}

/// A material with one picture in it; the shader, and the socket that the picture goes into, are given.
fn painted(shader: &str, socket: &str) -> Made {
    let mut made = Made::default();
    made.put(b"MA\0\0", "Material", 30, &[("use_nodes",I(1)),("nodetree",P(1))]);
    made.data("bNodeTree", 1, &[("nodes.first",P(2)),("links.first",P(20))]);
    made.data("bNode", 2, &[("next",P(3)),("idname",T("ShaderNodeOutputMaterial")),("inputs.first",P(10))]);
    made.data("bNode", 3, &[("next",P(4)),("idname",T(shader)),("inputs.first",P(11)),("outputs.first",P(12))]);
    made.data("bNode", 4, &[("idname",T("ShaderNodeTexImage")),("id",P(40)),("outputs.first",P(13))]);
    made.data("bNodeSocket", 10, &[("name",T("Surface")),("idname",T("NodeSocketShader"))]);
    made.data("bNodeSocket", 11, &[("name",T(socket)),("idname",T("NodeSocketColor")),("default_value",P(15))]);
    made.data("bNodeSocket", 12, &[]);
    made.data("bNodeSocket", 13, &[]);
    made.data("bNodeSocketValueRGBA", 15, &[("value",F(&[0.25,0.5,1.,1.]))]);
    made.data("bNodeLink", 20, &[("next",P(21)),("fromsock",P(12)),("tosock",P(10))]);
    made.data("bNodeLink", 21, &[("fromsock",P(13)),("tosock",P(11))]);
    made.put(b"IM\0\0", "Image", 40, &[("source",I(1)),("packedfiles.first",P(41))]);
    made.data("ImagePackedFile", 41, &[("packedfile",P(42))]);
    made.data("PackedFile", 42, &[("size",I(3)),("data",P(43))]);
    made.raw(43, [1,2,3]);
    made
}

#[test]
fn blend_materials_give_their_colour_or_picture() {
    let read = |made: &Made| {
        let file = blend(made.file(502)).unwrap();
        let mut mesh = Mesh::default();
        let material = look::material(&file.first(b"MA\0\0").unwrap(), Path::new("m.blend"), &mut Default::default(), &mut mesh);
        (material.color, material.texture.is_some())
    };
    assert_eq!(read(&painted("ShaderNodeBsdfPrincipled","Base Color")), ([1.; 3],true));
    // a picture that says it is longer than it is
    let mut long = painted("ShaderNodeEmission","Color");
    long.instead("PackedFile", 42, &[("size",I(4)),("data",P(43))]);
    assert!(!read(&long).1);
    // no picture at all
    let mut plain = painted("ShaderNodeEmission","Color");
    plain.instead("bNodeLink", 21, &[]);
    assert_eq!(read(&plain), ([0.25,0.5,1.],false));
    // a mesh that does not say where its corners lie in the picture: the first corner of it everywhere
    let mut bare = one(How::Storage);
    bare.blocks.retain(|b| b.3 != 30);
    bare.blocks.extend(painted("ShaderNodeEmission","Color").blocks);
    let layers = bare.blocks.iter_mut().find(|b| b.3 == 60).unwrap();
    layers.2 -= 1;
    layers.4.truncate(layers.2 as usize*size("Attribute"));
    let mesh = open(bare.file(502)).unwrap().mesh;
    assert_eq!((mesh.sources.len(), &mesh.uv[..]), (1, &[[[0.; 2]; 3]; 4][..]));
    // two colours, a quarter of the second one in the first; or the first alone, if they are not simply mixed
    for (kind, expected) in [(0,[0.25,0.5,0.75]),(1,[0.25,0.5,1.])] {
        let mut mixed = painted("ShaderNodeEmission","Color");
        // (without the image, so that what follows belongs to the material)
        mixed.blocks.truncate(mixed.blocks.len()-4);
        mixed.instead("bNode", 4, &[("idname",T("ShaderNodeMix")),("inputs.first",P(50)),("outputs.first",P(13)),("storage",P(56))]);
        mixed.data("NodeShaderMix", 56, &[("blend_type",I(kind))]);
        mixed.data("bNodeSocket", 50, &[("next",P(51)),("name",T("Factor")),("idname",T("NodeSocketFloatFactor")),("default_value",P(53))]);
        mixed.data("bNodeSocket", 51, &[("next",P(52)),("name",T("A")),("idname",T("NodeSocketColor")),("default_value",P(15))]);
        mixed.data("bNodeSocket", 52, &[("name",T("B")),("idname",T("NodeSocketColor")),("default_value",P(54))]);
        mixed.data("bNodeSocketValueFloat", 53, &[("value",F(&[0.25]))]);
        mixed.data("bNodeSocketValueRGBA", 54, &[("value",F(&[0.25,0.5,0.,1.]))]);
        assert_eq!(read(&mixed), (expected,false));
    }
    // a picture inside a group, and a shader inside one with its colour from outside; each has another output before it
    let group = |made: &mut Made, inside: &str, id: u64| {
        made.put(b"NT\0\0", "bNodeTree", 600, &[("nodes.first",P(1)),("links.first",P(20))]);
        made.data("bNode", 1, &[("next",P(2)),("idname",T("NodeGroupOutput")),("inputs.first",P(10))]);
        made.data("bNode", 2, &[("next",P(3)),("idname",T(inside)),("id",P(id)),("inputs.first",P(12)),("outputs.first",P(13))]);
        made.data("bNode", 3, &[("idname",T("NodeGroupInput")),("outputs.first",P(14))]);
        made.data("bNodeSocket", 10, &[("next",P(11)),("identifier",T("other"))]);
        made.data("bNodeSocket", 11, &[("identifier",T("out"))]);
        made.data("bNodeSocket", 12, &[("name",T("Color")),("idname",T("NodeSocketColor"))]);
        made.data("bNodeSocket", 13, &[("identifier",T("out"))]);
        made.data("bNodeSocket", 14, &[("identifier",T("in"))]);
        made.data("bNodeLink", 20, &[("next",P(21)),("fromsock",P(13)),("tosock",P(11))]);
        made.data("bNodeLink", 21, &[("fromsock",P(14)),("tosock",P(12))]);
    };
    let mut inner = painted("ShaderNodeEmission","Color");
    inner.instead("bNode", 4, &[("idname",T("ShaderNodeGroup")),("id",P(600)),("outputs.first",P(13))]);
    inner.instead("bNodeSocket", 13, &[("identifier",T("out"))]);
    group(&mut inner, "ShaderNodeTexImage", 40);
    assert_eq!(read(&inner), ([1.; 3],true));
    let outer = |inside: &str, id: u64| {
        let mut made = painted("ShaderNodeGroup","Tint");
        made.instead("bNode", 3, &[("next",P(4)),("idname",T("ShaderNodeGroup")),("id",P(600)),("inputs.first",P(11)),("outputs.first",P(12))]);
        made.instead("bNodeSocket", 11, &[("identifier",T("in")),("idname",T("NodeSocketColor")),("default_value",P(15))]);
        made.instead("bNodeSocket", 12, &[("identifier",T("out"))]);
        made.instead("bNodeLink", 21, &[]);
        group(&mut made, inside, id);
        made
    };
    assert_eq!(read(&outer("ShaderNodeBsdfDiffuse", 0)), ([0.25,0.5,1.],false));
    // a group that is inside itself
    assert!(!read(&outer("ShaderNodeGroup", 600)).1);
    // a picture between nothing and a colour is the shape of it, but not between a colour and nothing
    for (first, second, shaped) in [("ShaderNodeBsdfTransparent","ShaderNodeEmission",true),("ShaderNodeEmission","ShaderNodeBsdfTransparent",false)] {
        let mut leaf = painted("ShaderNodeMixShader","Fac");
        let image = leaf.blocks.split_off(leaf.blocks.len()-4);
        leaf.instead("bNodeSocket", 11, &[("next",P(50)),("name",T("Fac")),("idname",T("NodeSocketFloatFactor"))]);
        leaf.instead("bNode", 4, &[("next",P(5)),("idname",T("ShaderNodeTexImage")),("id",P(40)),("outputs.first",P(13))]);
        leaf.instead("bNodeLink", 21, &[("next",P(22)),("fromsock",P(13)),("tosock",P(11))]);
        for (i, kind, next) in [(0,first,6),(1,second,0)] {
            leaf.data("bNodeSocket", 50+i, &[("next",P(if i == 0 { 51 } else { 0 })),("name",T("Shader")),("idname",T("NodeSocketShader"))]);
            leaf.data("bNode", 5+i, &[("next",P(next)),("idname",T(kind)),("inputs.first",P(60+i)),("outputs.first",P(70+i))]);
            leaf.data("bNodeSocket", 60+i, &[("name",T("Color")),("idname",T("NodeSocketColor")),("default_value",P(15))]);
            leaf.data("bNodeSocket", 70+i, &[]);
            leaf.data("bNodeLink", 22+i, &[("next",P(if i == 0 { 23 } else { 0 })),("fromsock",P(70+i)),("tosock",P(50+i))]);
        }
        leaf.blocks.extend(image);
        let file = blend(leaf.file(502)).unwrap();
        let mut mesh = Mesh::default();
        let material = look::material(&file.first(b"MA\0\0").unwrap(), Path::new("m.blend"), &mut Default::default(), &mut mesh);
        assert_eq!((material.color, material.texture.is_some(), mesh.sources.len()), ([0.25,0.5,1.],false,shaped as usize));
        assert_eq!(material.alpha == super::super::mesh::Alpha::Picture(0), shaped);
    }
    // a node that leads back to itself
    let mut circle = painted("ShaderNodeMixShader","Shader");
    circle.instead("bNodeSocket", 11, &[("name",T("Shader")),("idname",T("NodeSocketShader"))]);
    circle.instead("bNodeLink", 21, &[("next",P(20)),("fromsock",P(12)),("tosock",P(11))]);
    assert!(!read(&circle).1);
}

#[test]
fn blend_pictures_come_only_from_its_own_folder() {
    let dir = Dir::new("paths");
    let outside = dir.file("secret.png", b"x");
    dir.file("scene/deep/er/a.png", b"x");
    dir.file("scene/textures/b.png", b"x");
    let model = dir.file("scene/m.blend", b"x");
    let find = |name: &str| look::beside(name, &model, &mut None).map(|p| p.strip_prefix(&dir.0).unwrap().to_string_lossy().replace('\\', "/"));
    assert_eq!(find("//deep\\er\\a.png").as_deref(), Some("scene/deep/er/a.png"));
    // somebody else's disk: by its name, in the folders where pictures are
    for name in ["C:\\Users\\me\\b.png","/home/me/b.png","//..\\other\\b.png","\\\\server\\share\\b.png","//server/share/b.png"] {
        assert_eq!(find(name).as_deref(), Some("scene/textures/b.png"), "{name}");
    }
    for name in ["//../secret.png","//..\\secret.png","//deep/../../secret.png",outside.to_str().unwrap(),"//","","//deep","//m.blend:x"] {
        assert_eq!(find(name), None, "{name}");
    }
}

/// Packed as Blender does it: many frames and a list of them. `lie`: how long the last one is said to be, instead of what it is.
fn framed(bytes: &[u8], lie: impl Fn(u32) -> u32) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    let parts: Vec<_> = bytes.chunks(1000).collect();
    for (i, part) in parts.iter().enumerate() {
        let packed = zstd::bulk::compress(part, 1).unwrap();
        let open = part.len() as u32;
        list.extend((packed.len() as u32).to_le_bytes());
        list.extend((if i+1 == parts.len() { lie(open) } else { open }).to_le_bytes());
        out.extend(packed);
    }
    out.extend(0x184D_2A5Eu32.to_le_bytes());
    out.extend((list.len() as u32+9).to_le_bytes());
    out.extend(&list);
    out.extend((parts.len() as u32).to_le_bytes());
    out.push(0);
    out.extend(0x8F92_EAB1u32.to_le_bytes());
    out
}

#[test]
fn blend_packed_and_from_the_disk_it_is_the_same() {
    use std::io::Write;
    let dir = Dir::new("packed");
    let plain = one(How::Storage).file(502);
    let closed: Arc<AtomicBool> = Default::default();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    gzip.write_all(&plain).unwrap();
    let gzip = gzip.finish().unwrap();
    let single = zstd::bulk::compress(&plain, 1).unwrap();
    let whole = open(plain.clone()).unwrap().mesh.triangles;
    // (the last one has a list that cannot be right, so it is read from the beginning to the end)
    let (frames, odd) = (framed(&plain, |n| n), framed(&plain, |_| 1<<30));
    for (name, bytes, most) in [("plain",&plain,u64::MAX),("disk",&plain,0),("frames",&frames,1<<20),("pieces",&frames,0),("single",&single,0),("gzip",&gzip,0),("odd",&odd,0)] {
        let path = dir.file(name, bytes);
        let bytes = Bytes::open(&path, most, &closed).unwrap();
        assert_eq!(matches!(bytes, Bytes::Memory(..)), !["disk","pieces"].contains(&name));
        let file = Blend::of(bytes, &mut Room::default(), &closed).unwrap();
        assert_eq!(read(&path, &file, Room::default(), &closed, 100).unwrap().mesh.triangles, whole, "{name}");
    }
    // a list that says more or less than there is, and files that end early
    for bytes in [&framed(&plain, |n| n+1), &framed(&plain, |n| n-1), &frames[..frames.len()/2], &single[..single.len()/2], &gzip[..gzip.len()/2]] {
        for most in [0,1<<20] {
            let opened = Bytes::open(&dir.file("bad", bytes), most, &closed).and_then(|b| Blend::of(b, &mut Room::default(), &closed));
            assert!(opened.is_err());
        }
    }
}

#[test]
fn blend_unpacked_bytes_are_counted() {
    let closed = AtomicBool::new(false);
    assert_eq!(limited(&[7u8; 100][..], 100, &closed).unwrap().len(), 100);
    let bomb = zstd::bulk::compress(&vec![0; 1<<20], 1).unwrap();
    assert!(bomb.len() < 1000);
    let from = zstd::stream::read::Decoder::new(&bomb[..]).unwrap();
    assert!(limited(from, 1<<16, &closed).err().unwrap().is::<TooLarge>());
}

#[test]
fn blend_lists_that_lead_back_to_themselves_end() {
    // the object is its own parent and stands twice in the collection it shows; all lists go round
    let mut made = Made::default();
    made.scene(&[(100,0x10)]);
    made.instead("Base", 1000, &[("next",P(1000)),("object",P(100)),("flag",I(0x10))]);
    made.object(100, 0, &[("parent",P(100)),("transflag",I(0x100)),("instance_collection",P(300)),("modifiers.first",P(1))]);
    made.data("SubsurfModifierData", 1, &[("modifier.next",P(1)),("modifier.mode",I(1))]);
    made.put(b"GR\0\0", "Collection", 300, &[("gobject.first",P(1)),("children.first",P(3))]);
    made.data("CollectionObject", 1, &[("next",P(2)),("ob",P(100))]);
    made.data("CollectionObject", 2, &[("next",P(1)),("ob",P(100))]);
    made.data("CollectionChild", 3, &[("next",P(3)),("collection",P(300))]);
    assert_eq!(modifiers(&object(&blend(made.file(405)).unwrap())).left_out, ["Subdivision Surface"]);
    assert!(open(made.file(405)).err().unwrap().is::<TooLarge>());
}

#[test]
fn blend_damaged_files_do_not_end_the_program() {
    for (how, version) in [(How::Rows,283),(How::Storage,502)] {
        let whole = one(how).file(version);
        for n in (0..whole.len()).step_by(29) { assert!(open(whole[..n].to_vec()).is_err(), "{n}"); }
        for i in (0..whole.len()).step_by(7) { for v in [0xff,whole[i]^1] {
            let mut bytes = whole.clone();
            bytes[i] = v;
            let _ = open(bytes);
        } }
    }
}
