use super::{Mesh, Camera, raster, thumbnail, Path};

fn read(path: &Path, ext: &str, bytes: &[u8]) -> anyhow::Result<Mesh> { Mesh::read(path,ext,bytes,Default::default(),super::mesh::MAX) }
/// Triangles as they are, in a picture as wide as the model is.
fn of(triangles: Vec<super::mesh::Triangle>) -> Mesh { Mesh { triangles, reach: [0.877,0.657], ..Default::default() } }
fn draw(mesh: &Mesh, cam: Camera) -> rf_win::thumbs::Bgra { raster::draw(mesh,cam,800,600,false,&Default::default(),&mut Default::default()).image }

#[test]
fn model_obj_negative_indices_and_depth() {
    let input = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf -4 -3 -2 -1";
    let mesh = read(Path::new("test.obj"),"obj",input).unwrap();
    assert_eq!(mesh.triangles.len(),2);
    let pixels = draw(&mesh, Camera::default());
    assert!(pixels.data.chunks_exact(4).filter(|p| p[3]!=0).count() > 50000);
}

#[test]
fn model_blend_thumbnail_flips_rows_and_swaps_channels() {
    let mut b = b"BLENDER-v400TEST".to_vec();
    b.resize(12+24,0);
    b.extend_from_slice(&[1,0,0,0,2,0,0,0,1,2,3,255,4,5,6,255]);
    assert_eq!(thumbnail(&b).unwrap().data,[6,5,4,255,3,2,1,255]);
    b.pop();
    assert!(thumbnail(&b).is_none());
}

#[test]
fn model_usd_is_ours_only_as_text() {
    use super::{ModelViewer, Probe, Viewer};
    let ours = |head: &[u8]| ModelViewer::default().can_handle(&Probe { path: "m.usd".into(), ext: "usd".into(), head: head.to_vec(), is_dir: false, exists: true });
    assert!(ours(b"#usda 1.0\n") && !ours(b"PXR-USDC\0\x08\0"));
}

#[test]
fn model_leaves_other_files_with_the_same_ending() {
    use super::{ModelViewer, Probe, Viewer};
    let ours = |ext: &str, head: &[u8]| ModelViewer::default().can_handle(&Probe { path: format!("m.{ext}").into(), ext: ext.into(), head: head.to_vec(), is_dir: false, exists: true });
    // what a C or C++ compiler writes
    assert!(ours("obj",b"# a cube\nv 0 0 0\n") && !ours("obj",b"\x64\x86\x04\0\xb9\x95\x40\xe3\xa6\x01\0\0\x0c\0\0\0"));
    // sheet music
    assert!(ours("abc",b"Ogawa\xff\0\x01\x30\0\0\0\0\0\0\0") && !ours("abc",b"X:1\nT:A tune\nM:4/4\nK:G\n"));
    // the log of a borehole, a Photo CD
    assert!(ours("las",b"LASF\0\0") && !ours("las",b"~Version Information\nVERS. 2.0\n"));
    assert!(ours("pcd",b"# .PCD v.7\nVERSION .7\nFIELDS x y z\n") && !ours("pcd",&[0; 64]));
    // the data of another program
    assert!(ours("vdb",b" BDV\0\0\0\0") && !ours("vdb",b"virus names"));
}

#[test]
fn model_fbx_and_usd_geometry() {
    let fbx = b"Objects: {\nGeometry: 1, \"Geometry::m\", \"Mesh\" {\nVertices: *9 { a: 0,0,0,1,0,0,0,1,0 }\nPolygonVertexIndex: *3 { a: 0,1,-3 }\n}\n}";
    let usd = b"def Mesh \"m\" { point3f[] points = [(0,0,0),(1,0,0),(0,1,0)]\nint[] faceVertexCounts = [3]\nint[] faceVertexIndices = [0,1,2] }";
    let ply = b"ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2";
    for (ext, bytes) in [("fbx",&fbx[..]),("usda",&usd[..]),("ply",&ply[..])] {
        assert_eq!(read(Path::new("mesh"),ext,bytes).unwrap().triangles.len(),1);
    }
}

#[test]
fn model_bad_data_is_rejected() {
    for ext in ["abc","stl","glb","obj","fbx","usda"] {
        for bytes in [&b"Ogawa\xff\x00\x01"[..],b"glTF",b"v 1 2 3\nf 1 2 3",b"Kaydara FBX Binary\x08Vertices"] {
            assert!(read(Path::new("mesh"),ext,bytes).is_err());
        }
    }
}

#[test]
fn model_glb_checks_buffer_bounds() {
    let mut json = br#"{"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#.to_vec();
    while json.len()%4 != 0 { json.push(b' '); }
    let mut glb = b"glTF".to_vec();
    for n in [2, 28+json.len() as u32+36, json.len() as u32, 0x4e4f534a] { glb.extend(n.to_le_bytes()); }
    glb.extend(json);
    glb.extend(36u32.to_le_bytes());
    glb.extend(b"BIN\0");
    for n in [0f32,0.,0.,1.,0.,0.,0.,1.,0.] { glb.extend(n.to_le_bytes()); }
    let glb_of = |b: &[u8]| read(Path::new("test.glb"),"glb",b);
    assert_eq!(glb_of(&glb).unwrap().triangles.len(),1);
    assert!(glb_of(&glb[..glb.len()-1]).is_err());
}

#[test]
fn model_ogawa_reads_first_mesh_sample() {
    fn block(b: &mut Vec<u8>, bytes: &[u8], data: bool) -> u64 {
        let offset = b.len() as u64;
        let size = if data { bytes.len() } else { bytes.len()/8 };
        b.extend((size as u64).to_le_bytes());
        b.extend(bytes);
        offset | if data { 1<<63 } else { 0 }
    }
    let mut file = b"Ogawa\xff\0\x01".to_vec();
    file.resize(16,0);
    let mut children = Vec::new();
    let mut names = Vec::new();
    for (name, values) in [("P",vec![0u32,0,0,1f32.to_bits(),0,0,0,1f32.to_bits(),0]),
                           (".faceIndices",vec![0,1,2]),(".faceCounts",vec![3])] {
        let mut sample = vec![0;16];
        for n in values { sample.extend(n.to_le_bytes()); }
        let addr = block(&mut file,&sample,true);
        children.extend(block(&mut file,&addr.to_le_bytes(),false).to_le_bytes());
        names.extend([2,0,0,0,1,name.len() as u8]);
        names.extend(name.as_bytes());
    }
    children.extend(block(&mut file,&names,true).to_le_bytes());
    let root = block(&mut file,&children,false);
    file[8..16].copy_from_slice(&root.to_le_bytes());
    assert_eq!(read(Path::new("test.abc"),"abc",&file).unwrap().triangles.len(),1);
}

#[test]
fn model_gltf_finds_its_file_in_its_folder_and_nowhere_else() {
    let dir = std::env::temp_dir().join(format!("rf-model-side-{}",std::process::id()));
    std::fs::create_dir_all(dir.join("in/data/more")).unwrap();
    std::fs::create_dir_all(dir.join("in/folder.bin")).unwrap();
    let bytes: Vec<u8> = [0f32,0.,0.,1.,0.,0.,0.,1.,0.].iter().flat_map(|n| n.to_le_bytes()).collect();
    std::fs::write(dir.join("in").join("a part.bin"),&bytes).unwrap();
    for name in ["in/data/chair.bin","in/data/more/a part.bin","other.bin"] { std::fs::write(dir.join(name),&bytes).unwrap(); }
    // a folder in the model's folder that is somewhere else in truth
    #[cfg(windows)]
    {
        rf_win::junction::point(&dir.join("in/link"),&dir).unwrap();
        assert!(dir.join("in/link/other.bin").is_file());
    }
    let read = |uri: &str| {
        let doc = format!(r#"{{"buffers":[{{"byteLength":36,"uri":"{uri}"}}],"bufferViews":[{{"buffer":0,"byteLength":36}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}]}}"#);
        read(&dir.join("in").join("m.gltf"),"gltf",doc.as_bytes()).is_ok()
    };
    let full = dir.join("other.bin").display().to_string().replace('\\',"/");
    let found = ["a part.bin","a%20part.bin","./a part.bin","data/chair.bin","./data/./chair.bin","data%2Fmore/a%20part.bin"].map(read);
    let outside = ["../other.bin","..%2Fother.bin","%2e%2e/other.bin","%2E%2E%2Fother.bin","data/../../other.bin","data/%2e%2e/%2e%2e/other.bin",
        ".. /other.bin",".../other.bin","..%5cother.bin","..\\\\other.bin","data\\\\chair.bin","C%3Aother.bin","C:other.bin",&full,"/other.bin",
        "//localhost/other.bin","%5c%5clocalhost%5cother.bin","link/other.bin","link/in/a part.bin","folder.bin","data//chair.bin","a part.bin/","data/chair.bin%00"].map(|uri| (uri,read(uri)));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(found,[true; 6]);
    assert!(outside.iter().all(|(_, found)| !found), "{outside:?}");
}

#[test]
fn model_gltf_text_has_a_limit() {
    // a triangle, and empty lists that nothing asks for
    let read = |n: usize| read(Path::new("m"),"gltf",format!(r#"{{"extras":[{}[]],"buffers":[{{"byteLength":36,"uri":"data:;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}}],"bufferViews":[{{"buffer":0,"byteLength":36}}],
        "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}]}}"#,"[],".repeat(n)).as_bytes()).is_ok();
    assert_eq!([read(1000),read(2_000_000)],[true,false]);
}

#[test]
fn model_stl_stands_upright() {
    // 1 wide along x, 2 high along z
    let m = read(Path::new("m"),"stl",b"solid a\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 0 2\nendsolid").unwrap();
    assert_eq!(m.triangles[0].map(|p| p[1]),[-0.5,-0.5,0.5]);
}

#[test]
fn model_usd_says_which_axis_is_up() {
    let read = |head: &str| read(Path::new("m"),"usda",format!("#usda 1.0\n({head})\ndef Mesh \"m\" {{ point3f[] points = [(0,0,0),(1,0,0),(0,0,2)]\n\
        int[] faceVertexCounts = [3]\nint[] faceVertexIndices = [0,1,2] }}").as_bytes()).unwrap().triangles;
    let tall = |t: &[[[f32; 3]; 3]], k: usize| t.iter().flatten().map(|p| p[k]).fold(f32::MIN,f32::max) - t.iter().flatten().map(|p| p[k]).fold(f32::MAX,f32::min);
    assert_eq!(tall(&read("upAxis = \"Z\""),1),1.);
    assert_eq!(tall(&read("upAxis = \"Y\""),1),0.);
}

const CUBE: [[f64; 3]; 8] = [[0.,0.,0.],[1.,0.,0.],[1.,1.,0.],[0.,1.,0.],[0.,0.,1.],[1.,0.,1.],[1.,1.,1.],[0.,1.,1.]];
const SIDES: [[usize; 4]; 6] = [[3,2,1,0],[4,5,6,7],[0,1,5,4],[2,3,7,6],[1,2,6,5],[3,0,4,7]];

fn obj(points: &[[f64; 3]], sides: &[[usize; 4]], turned: bool) -> String {
    let mut out: String = points.iter().map(|[x,y,z]| format!("v {x} {y} {z}\n")).collect();
    for s in sides {
        let mut s = s.map(|i| i+1);
        if turned { s.reverse(); }
        out += &format!("f {} {} {} {}\n", s[0], s[1], s[2], s[3]);
    }
    out
}

fn mesh(ext: &str, text: &str) -> Mesh { read(Path::new("test"),ext,text.as_bytes()).unwrap() }

/// A cube as FBX 7 text. `parts`: number, parent (0: the scene), properties. Every part shows the same cube.
fn fbx(parts: &[(i64, i64, &str)]) -> String {
    let list = |v: Vec<String>| format!("*{} {{ a: {} }}", v.len(), v.join(","));
    let points = list(CUBE.iter().flatten().map(|v| v.to_string()).collect());
    let sides = list(SIDES.iter().flat_map(|s| [s[0] as i64, s[1] as i64, s[2] as i64, !(s[3] as i64)]).map(|v| v.to_string()).collect());
    let mut objects = format!("Geometry: 1, \"Geometry::cube\", \"Mesh\" {{\nVertices: {points}\nPolygonVertexIndex: {sides}\n}}\n");
    let mut links = String::new();
    for (id, parent, properties) in parts {
        objects += &format!("Model: {id}, \"Model::part\", \"Mesh\" {{\nProperties70: {{\n{properties}\n}}\n}}\n");
        links += &format!("C: \"OO\",{id},{parent}\nC: \"OO\",1,{id}\n");
    }
    format!("; a comment\nObjects: {{\n{objects}}}\nConnections: {{\n{links}}}\n")
}

fn box_of(m: &Mesh) -> [[f32; 2]; 3] {
    std::array::from_fn(|k| m.triangles.iter().flatten().fold([f32::MAX,f32::MIN],|[lo,hi],p| [lo.min(p[k]),hi.max(p[k])]))
}

fn close(a: [[f32; 2]; 3], b: [[f32; 2]; 3]) -> bool { a.as_flattened().iter().zip(b.as_flattened()).all(|(a,b)| (a-b).abs() < 1e-3) }

fn same_picture(a: &Mesh, b: &Mesh) -> bool {
    let (a, b) = (draw(a,Camera::default()).data, draw(b,Camera::default()).data);
    // (a pixel on an edge may fall to the neighbour)
    a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a,b)| a.iter().zip(*b).any(|(a,b)| a.abs_diff(*b) > 2)).count() < 800
}

#[test]
fn model_faces_are_lit_from_both_sides() {
    assert!(same_picture(&mesh("obj",&obj(&CUBE,&SIDES,false)), &mesh("obj",&obj(&CUBE,&SIDES,true))));
    let plane = mesh("obj",&obj(&CUBE,&SIDES[..1],false));
    for yaw in [0.4, 0.4+std::f32::consts::PI] {
        let picture = draw(&plane,Camera { yaw, ..Default::default() }).data;
        let seen: Vec<_> = picture.chunks_exact(4).filter(|p| p[3] != 0).collect();
        assert!(seen.len() > 50_000 && seen.iter().all(|p| p[0] > 60));
    }
}

#[test]
fn model_parts_stand_where_their_parents_put_them() {
    // a cube at the origin, and one twice as big, 10 along x of a parent that is turned a quarter around z: 10 along y
    let turned = r#"P: "Lcl Rotation", "Lcl Rotation", "", "A",0,0,90"#;
    let moved = "P: \"Lcl Translation\", \"Lcl Translation\", \"\", \"A\",10,0,0\nP: \"Lcl Scaling\", \"Lcl Scaling\", \"\", \"A\",2,2,2";
    let m = mesh("fbx",&fbx(&[(2,0,turned),(3,2,moved)]));
    assert_eq!(m.triangles.len(),24);
    // x from -2 to 0, y from 0 to 12, z from 0 to 2: 12 is the size of the picture
    let want = [[-1./12.,1./12.],[-0.5,0.5],[-1./12.,1./12.]];
    assert!(close(box_of(&m),want),"{:?}",box_of(&m));

    let gltf = |nodes: &str| format!(r#"{{"scenes":[{{"nodes":[0]}}],"nodes":[{nodes}],
        "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],
        "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}}],"bufferViews":[{{"buffer":0,"byteLength":36}}],
        "buffers":[{{"byteLength":36,"uri":"data:;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}}]}}"#);
    // the same as above with a triangle (0,0,0) (1,0,0) (0,1,0); the turn as a quaternion, then as a matrix
    let child = r#"{"mesh":0,"translation":[10,0,0],"scale":[2,2,2]}"#;
    for turn in [r#""rotation":[0,0,0.70710678,0.70710678]"#, r#""matrix":[0,1,0,0,-1,0,0,0,0,0,1,0,0,0,0,1]"#] {
        let m = mesh("gltf",&gltf(&format!(r#"{{"mesh":0,"children":[1],{turn}}},{child}"#)));
        assert_eq!(m.triangles.len(),2);
        assert!(close(box_of(&m),[[-1./12.,1./12.],[-0.5,0.5],[0.,0.]]),"{:?}",box_of(&m));
    }
    // round in a circle
    let circle = gltf(r#"{"mesh":0,"children":[1]},{"children":[0]}"#);
    assert!(read(Path::new("x"),"gltf",circle.as_bytes()).is_err());
    assert!(read(Path::new("x"),"fbx",fbx(&[(2,3,""),(3,2,"")]).as_bytes()).is_err());
}

#[test]
fn model_fbx_from_blender_stands_upright() {
    // Blender's usual FBX names y as up, but keeps z up in the points and turns the object that shows them
    let list = |points: &[[f64; 3]]| points.iter().flatten().map(|v| v.to_string()).collect::<Vec<_>>().join(",");
    let head = "GlobalSettings: {\nProperties70: {\nP: \"UpAxis\", \"int\", \"Integer\", \"\",1\n}\n}\n";
    let turned = fbx(&[(2,0,r#"P: "Lcl Rotation", "Lcl Rotation", "", "A",-90,0,0"#)]).replace(&list(&CUBE),&list(&CUBE.map(|[x,y,z]| [x,y,z*2.])));
    let m = mesh("fbx",&format!("{head}{turned}"));
    assert!(close(box_of(&m),[[-0.25,0.25],[-0.5,0.5],[-0.25,0.25]]),"{:?}",box_of(&m));
}

#[test]
fn model_mirrored_part_looks_like_its_mirror_image() {
    let points = [[0.,0.,0.],[3.,0.,0.],[3.,1.,0.],[0.,2.,0.],[0.,0.,1.],[3.,0.,1.],[3.,1.,1.],[0.,2.,1.]];
    let mirrored = points.map(|[x,y,z]: [f64; 3]| [-x,y,z]);
    let plain = mesh("obj",&obj(&mirrored,&SIDES,false));
    let cube = CUBE.iter().flatten().map(|v| v.to_string()).collect::<Vec<_>>().join(",");
    let own = points.iter().flatten().map(|v| v.to_string()).collect::<Vec<_>>().join(",");
    let scaled = fbx(&[(2,0,r#"P: "Lcl Scaling", "Lcl Scaling", "", "A",-1,1,1"#)]).replace(&cube,&own);
    assert!(same_picture(&mesh("fbx",&scaled),&plain));
}

#[test]
fn model_hidden_parts_are_left_out() {
    let far = r#"P: "Lcl Translation", "Lcl Translation", "", "A",5,0,0"#;
    let hidden = r#"P: "Visibility", "Visibility", "", "A",0"#;
    assert_eq!(mesh("fbx",&fbx(&[(2,0,""),(3,0,&format!("{far}\n{hidden}"))])).triangles.len(),12);
    // with nothing else to show, it is shown
    assert_eq!(mesh("fbx",&fbx(&[(2,0,hidden)])).triangles.len(),12);
}

#[test]
fn model_stray_point_does_not_shrink_the_rest() {
    let cube = obj(&CUBE,&SIDES,false);
    for stray in ["v 9000 0 0\nv 9000 1 0\nv 9001 0 0\nf 9 10 11","v 9000 5000 0\nf 1 2 9","v nan 0 0\nf 1 2 9"] {
        let m = mesh("obj",&format!("{cube}{stray}\n"));
        assert!(close(box_of(&of(m.triangles[..12].to_vec())),[[-0.5,0.5]; 3]),"{stray}");
    }
    // two things of a scene are no stray points
    let two = mesh("fbx",&fbx(&[(2,0,""),(3,0,r#"P: "Lcl Translation", "Lcl Translation", "", "A",99,0,0"#)]));
    assert!(close(box_of(&two),[[-0.5,0.5],[-0.005,0.005],[-0.005,0.005]]));
}

#[test]
fn model_repeated_parts_have_a_limit() {
    let read = |nodes: &str, primitives: &str| read(Path::new("x"),"gltf",format!(r#"{{"scenes":[{{"nodes":[0]}}],"nodes":[{nodes}],
        "meshes":[{{"primitives":[{primitives}]}}],"accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}}],
        "bufferViews":[{{"buffer":0,"byteLength":36}}],"buffers":[{{"byteLength":36,"uri":"data:;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}}]}}"#).as_bytes());
    let one = r#"{"attributes":{"POSITION":0}}"#;
    assert_eq!(read(r#"{"children":[1,2]},{"mesh":0},{"mesh":0}"#,one).unwrap().triangles.len(),2);
    // the same child named three times, and more parts (of lines, which are not drawn) than any model has
    assert!(read(r#"{"children":[1,1,1]},{"mesh":0},{"mesh":0}"#,one).is_err());
    assert!(read(r#"{"mesh":0}"#,&format!("{one}{}",r#",{"mode":1}"#.repeat(super::mesh::PARTS))).is_err());
}

#[test]
fn model_fbx_text_may_stand_in_one_line() {
    // (this took minutes when every node looked for the end of its line)
    assert_eq!(mesh("fbx",&format!("{}{}","a:{}".repeat(400_000),fbx(&[(2,0,"")]))).triangles.len(),12);
}

#[test]
fn model_lists_share_one_limit() {
    use super::room::Room;
    let mut room = Room::of(100);
    assert!(room.list::<u32>(20).is_ok() && room.list::<u32>(6).is_err() && room.list::<u32>(5).is_ok() && room.take(1).is_err());
    assert!(Room::default().list::<u32>(usize::MAX/2).is_err());
    // one cube fits, and any number of them after each other; not its lists all at once
    let cube = |parts: &[(i64, i64, &str)], bytes| { let mut m = Mesh { room: Room::of(bytes), most: super::mesh::MAX, ..Mesh::default() }; super::fbx::read(Path::new("x"), fbx(parts).as_bytes(), &mut m).map(|_| m.triangles.len()) };
    assert_eq!(cube(&[(2,0,"")],928).unwrap(),12);
    assert!(cube(&[(2,0,"")],500).is_err());
    let many: Vec<_> = (2..100).map(|i| (i,0,"")).collect();
    assert_eq!(cube(&many,98*384+600).unwrap(),98*12);
}

#[test]
fn model_fbx_objects_count_and_not_their_names() {
    let read = |text: &str| Mesh::read(Path::new("x"),"fbx",text.as_bytes(),Default::default(),super::mesh::MAX).map(|m| m.triangles.len());
    let one = |more: &str| fbx(&[(2,0,"")]).replacen("Objects: {",&format!("Objects: {{{more}"),1);
    assert_eq!(read(&one(&"Model: 9 {}\n".repeat(100))).unwrap(),12);
    assert!(read(&one(&"Model: 9 {}\n".repeat(super::mesh::PARTS))).is_err());
    // a thousand geometries of one name, each named by a thousand links
    let links = "C: \"OO\",1,2\n".repeat(1000);
    let same = one(&"Geometry: 1 {}\n".repeat(1000)).replacen("Connections: {",&format!("Connections: {{{links}"),1);
    assert!(read(&same).is_err());
}

#[test]
fn model_dense_mesh_has_no_holes() {
    // a wall of 180 000 triangles, each smaller than a pixel, and the same wall of two: the same pixels are covered
    let n = 300;
    let mut wall = of(vec![]);
    let at = |i: usize, j: usize| [i as f32/n as f32-0.5, j as f32/n as f32-0.5, 0.];
    for i in 0..n { for j in 0..n {
        wall.triangles.push([at(i,j),at(i+1,j),at(i+1,j+1)]);
        wall.triangles.push([at(i,j),at(i+1,j+1),at(i,j+1)]);
    } }
    let plain = of(vec![[at(0,0),at(n,0),at(n,n)],[at(0,0),at(n,n),at(0,n)]]);
    for cam in [Camera::default(), Camera { zoom: 0.4, ..Default::default() }] {
        let (a, b) = (draw(&wall,cam).data, draw(&plain,cam).data);
        let covered = |d: &[u8]| d.chunks_exact(4).filter(|p| p[3] != 0).count();
        assert!(a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a,b)| a[3] != b[3]).count() < covered(&b)/500);
    }
}

#[test]
fn model_wireframe_has_no_broken_lines() {
    // squares of about ten pixels, cut in two and turned a little, so that no line runs along the pixels
    let n = 40;
    let (s, c) = 0.3f32.sin_cos();
    let at = |i: f32, j: f32| { let (x, y) = (i/n as f32-0.5, j/n as f32-0.5); [x*c-y*s, x*s+y*c, 0.] };
    let mut wall = of(vec![]);
    for i in 0..n { for j in 0..n {
        let (i, j) = (i as f32, j as f32);
        wall.triangles.push([at(i,j),at(i+1.,j),at(i+1.,j+1.)]);
        wall.triangles.push([at(i,j),at(i+1.,j+1.),at(i,j+1.)]);
    } }
    let d = draw(&wall,Camera { yaw: 0., pitch: 0., zoom: 1., wire: true }).data;
    let scale = 0.46*(800f32/wall.reach[0]).min(600./wall.reach[1]);
    let painted = |p: [f32; 3]| {
        let (x, y) = ((400.+p[0]*scale) as usize, (300.-p[1]*scale) as usize);
        [(x,y),(x-1,y),(x+1,y),(x,y-1),(x,y+1)].iter().any(|(x,y)| d[(y*800+x)*4+3] != 0)
    };
    // (from two pixels inside the wall: at its very edge a line has nothing on its other side)
    for step in 5..=995 {
        let q = step as f32*n as f32/1000.;
        assert!(painted(at(q,q)), "across, {q}");
        for i in 1..n { assert!(painted(at(i as f32,q)) && painted(at(q,i as f32)), "line {i}, {q}"); }
    }
    // and between the lines one sees through
    let shown = d.chunks_exact(4).filter(|p| p[3] != 0).count() as f32;
    assert!(shown < scale*scale*0.5, "{shown}");
}

#[test]
fn model_first_view_keeps_the_wireframe() {
    for wire in [true, false] {
        assert!(Camera { yaw: 2., pitch: 1., zoom: 3., wire }.first_view() == Camera { wire, ..Default::default() });
    }
}

#[test]
fn model_nearer_triangle_wins_in_any_order() {
    let at = |z: f32, s: f32| [[-s,-s,z],[s,-s,z],[0.,s,z]];
    let straight = Camera { yaw: 0., pitch: 0., ..Default::default() };
    let middle = |m: Mesh| { let d = draw(&m,straight).data; d[(300*800+400)*4..][..4].to_vec() };
    let slanted = |z: f32| [[-0.3,-0.3,z],[0.3,-0.3,z-0.4],[0.,0.3,z]];
    let near = middle(of(vec![slanted(0.4)]));
    assert_ne!(near, middle(of(vec![at(-0.2,0.3)])));
    for tris in [vec![slanted(0.4),at(-0.2,0.3)], vec![at(-0.2,0.3),slanted(0.4)]] {
        assert_eq!(middle(of(tris)), near);
    }
}

#[test]
fn model_too_much_work_is_said() {
    let full = of(vec![[[-9.,-9.,0.],[9.,-9.,0.],[0.,9.,0.]]; 60_000]);
    assert!(raster::draw(&full,Camera::default(),800,600,false,&Default::default(),&mut Default::default()).incomplete);
    assert!(!raster::draw(&of(full.triangles[..100].to_vec()),Camera::default(),800,600,true,&Default::default(),&mut Default::default()).incomplete);
}

#[test]
fn model_that_is_too_large_says_so() {
    let too_large = |ext: &str, text: String| read(Path::new("m"),ext,text.as_bytes()).err().unwrap().is::<super::mesh::TooLarge>();
    // (the header says enough)
    assert!(too_large("ply","ply\nformat ascii 1.0\nelement vertex 20000000\nproperty float x\nproperty float y\nproperty float z\nend_header\n".into()));
    assert!(too_large("gltf",format!(r#"{{"extras":"{}"}}"#,"A".repeat(33<<20))));
}

#[test]
fn model_reading_stops_when_the_preview_is_closed() {
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    assert!(super::read_all(&[1u8; 9][..],0,9,&closed).is_err());
    // (before the first triangle too: a file can hold a lot that comes before it, or no triangle at all)
    for (ext, text) in [("obj",obj(&CUBE,&SIDES,false)),("fbx","Objects: {}".into()),("gltf",r#"{"meshes":[{"primitives":[{"mode":1}]}]}"#.into())] {
        let e = Mesh::read(Path::new("x"),ext,text.as_bytes(),closed.clone(),super::mesh::MAX).err().unwrap();
        assert_eq!(e.to_string(),"closed","{ext}");
    }
    assert_eq!(super::read_all(&[1u8; 9][..],0,7,&Default::default()).unwrap(),[1; 7]);
}

#[test]
fn model_fills_the_picture_and_stays_inside_while_it_turns() {
    // a long low building: it filled less than half of the picture
    let points = CUBE.map(|[x,y,z]| [x*10.,y*2.,z*4.]);
    let m = mesh("obj",&obj(&points,&SIDES,false));
    let mut widest = 0;
    for i in 0..24 {
        let d = draw(&m,Camera { yaw: i as f32*0.262, ..Default::default() }).data;
        let shown: Vec<_> = (0..800).filter(|x| (0..600).any(|y| d[(y*800+x)*4+3] != 0)).collect();
        assert!(shown[0] > 10 && *shown.last().unwrap() < 789);
        widest = widest.max(shown.len());
    }
    assert!((720..=745).contains(&widest), "{widest}");
}

/// A picture of four fields: red and green above, blue and white below.
fn fields() -> Vec<u8> {
    const N: u32 = 64;
    let mut b = b"BM".to_vec();
    for n in [54+N*N*4, 0, 54, 40, N, N] { b.extend(n.to_le_bytes()); }
    for n in [1u16, 32] { b.extend(n.to_le_bytes()); }
    for n in [0, N*N*4, 2835, 2835, 0, 0] { b.extend(n.to_le_bytes()); }
    // (the lowest line first)
    for y in 0..N { for x in 0..N {
        b.extend(match (y < N/2, x < N/2) { (false,true) => [0,0,255,255], (false,false) => [0,255,0,255], (true,true) => [255,0,0,255], _ => [255; 4] });
    } }
    b
}

const FRONT: Camera = Camera { yaw: 0., pitch: 0., zoom: 1., wire: false };

/// The colours in the middle of the four fields, as red, green and blue; None where nothing is drawn.
fn four(m: &Mesh) -> [Option<[u8; 3]>; 4] {
    let d = draw(m,FRONT);
    let shown: Vec<_> = (0..480_000).filter(|i| d.data[i*4+3] != 0).map(|i| (i%800, i/800)).collect();
    let (l, r) = (shown.iter().map(|p| p.0).min().unwrap(), shown.iter().map(|p| p.0).max().unwrap());
    let (t, b) = (shown[0].1, shown[shown.len()-1].1);
    [(1,1),(3,1),(1,3),(3,3)].map(|(x,y)| {
        let p = &d.data[((t+(b-t)*y/4)*800+l+(r-l)*x/4)*4..][..4];
        (p[3] != 0).then(|| [p[2],p[1],p[0]])
    })
}

fn has_the_fields(m: &Mesh) -> bool {
    let bright = four(m).map(|p| p.unwrap().map(|v| v > 100));
    bright == [[true,false,false],[false,true,false],[false,false,true],[true; 3]]
}

struct Files(std::path::PathBuf);
impl Files {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("rf-model-{name}-{}",std::process::id()));
        std::fs::create_dir_all(folder.join("model/textures")).unwrap();
        Self(folder)
    }
    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) { std::fs::write(self.0.join(name),bytes).unwrap(); }
    fn open(&self, name: &str) -> Mesh {
        let path = self.0.join(name);
        let mesh = read(&path,path.extension().unwrap().to_str().unwrap(),&std::fs::read(&path).unwrap()).unwrap();
        mesh.finish(&Default::default());
        mesh
    }
}
impl Drop for Files { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

const WALL: &str = "mtllib wall.mtl\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl wall\nf 1/1 2/2 3/3 4/4\n";

#[test]
fn model_obj_pictures_come_from_its_own_folder_only() {
    let files = Files::new("obj");
    files.put("model/wall.obj",WALL);
    // a path on another computer: only the name counts, in capitals or not
    files.put("model/wall.mtl","newmtl wall\nKd 0 0 0\nmap_Kd -s 1 1 1 D:\\work\\Fields.BMP\n");
    files.put("model/textures/fields.bmp",fields());
    assert!(has_the_fields(&files.open("model/wall.obj")));
    // one that is there, but not in the model's folder
    files.put("outside.bmp",fields());
    let grey = four(&mesh("obj",WALL));
    for name in ["../outside.bmp".to_string(), files.0.join("outside.bmp").display().to_string()] {
        files.put("model/wall.mtl",format!("newmtl wall\nmap_Kd {name}\n"));
        let m = files.open("model/wall.obj");
        assert!(m.sources.is_empty() && four(&m) == grey, "{name}");
    }
    // no picture at all in the file with the picture's name
    files.put("model/textures/fields.bmp","nothing");
    files.put("model/wall.mtl","newmtl wall\nmap_Kd fields.bmp\n");
    assert_eq!(four(&files.open("model/wall.obj")),grey);
}

#[test]
fn model_cut_out_shows_what_is_behind() {
    // the shape is a picture of its own: bright is there. (Of the four fields green and white have the brightness it looks at.)
    let files = Files::new("cut");
    files.put("model/wall.obj",WALL);
    files.put("model/wall.mtl","newmtl wall\nKd 1 1 1\nmap_d -s 1 1 1 fields.bmp\nd 0.5\n");
    files.put("model/fields.bmp",fields());
    let m = files.open("model/wall.obj");
    let d = draw(&m,FRONT).data;
    let covered = d.chunks_exact(4).filter(|p| p[3] != 0).count();
    let whole = draw(&mesh("obj",WALL),FRONT).data.chunks_exact(4).filter(|p| p[3] != 0).count();
    assert!(covered.abs_diff(whole/2) < whole/50, "{covered} of {whole}");
}

#[test]
fn model_smaller_picture_leaves_out_what_cannot_be_seen() {
    let half = |data: Vec<u8>| super::texture::half(&rf_win::thumbs::Bgra { width: 2, height: 1, data }).data;
    // green, and black with an alpha of 0 beside it
    assert_eq!(half(vec![0,200,0,255, 0,0,0,0]),[0,200,0,127]);
    assert_eq!(half(vec![0,200,0,255, 0,0,0,255]),[0,100,0,255]);
    assert_eq!(half(vec![0,200,0,0, 0,0,0,0]),[0,100,0,0]);
}

#[test]
fn model_tiny_triangle_keeps_its_own_colour() {
    // four pixels wide in the middle of the red field, and much smaller than a pixel on the screen
    let t = super::texture::Texture::load(&super::texture::Source::bytes(fields()),64,&Default::default()).unwrap();
    let [r,g,b] = super::texture::color(t.level(1./256.,0.001),0.25,0.25);
    assert!(r > 0.9 && g < 0.1 && b < 0.1, "{r} {g} {b}");
}

#[test]
fn model_pictures_have_a_limit() {
    let mut m = Mesh::default();
    let name = |i: usize| super::texture::Source::File(format!("{i}.png").into());
    assert_eq!((0..5000).filter(|&i| m.picture(name(i)).is_some()).count(),4096);
    // one that is known already is no new one
    assert_eq!(m.picture(name(7)),Some(7));
    // the same bytes under fifty names are one picture, and a file of materials ends where their numbers do
    let list = |n: usize, one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<Vec<_>>().join(",");
    let m = mesh("gltf",&format!(r#"{{"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"material":0}}]}}],"accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}}],
        "bufferViews":[{{"buffer":0,"byteLength":36}}],"buffers":[{{"byteLength":36,"uri":"data:;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}}],"images":[{}],"textures":[{}],"materials":[{}]}}"#,
        list(50,&|_| r#"{"bufferView":0}"#.into()), list(50,&|i| format!(r#"{{"source":{i}}}"#)),
        list(70_000,&|i| format!(r#"{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":{}}}}}}}"#,i%60))));
    assert_eq!((m.triangles.len(),m.sources.len(),m.materials.len()),(1,1,1<<16));
}

#[test]
fn model_glb_picture_inside_the_file() {
    let picture = fields();
    let mut bin: Vec<u8> = Vec::new();
    for n in [0f32,0.,0., 1.,0.,0., 1.,1.,0., 0.,0.,0., 1.,1.,0., 0.,1.,0.] { bin.extend(n.to_le_bytes()); }
    // (counted from the top)
    for n in [0f32,1., 1.,1., 1.,0., 0.,1., 1.,0., 0.,0.] { bin.extend(n.to_le_bytes()); }
    bin.extend(&picture);
    let glb = |length: usize| {
        let mut json = format!(r#"{{"buffers":[{{"byteLength":{}}}],"bufferViews":[{{"buffer":0,"byteLength":72}},{{"buffer":0,"byteOffset":72,"byteLength":48}},{{"buffer":0,"byteOffset":120,"byteLength":{length}}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":6}},{{"bufferView":1,"componentType":5126,"type":"VEC2","count":6}}],
            "images":[{{"bufferView":2}}],"textures":[{{"source":0}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":0}}}}}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"TEXCOORD_0":1}},"material":0}}]}}]}}"#,bin.len()).into_bytes();
        while json.len()%4 != 0 { json.push(b' '); }
        let mut glb = b"glTF".to_vec();
        for n in [2, (28+json.len()+bin.len()) as u32, json.len() as u32, 0x4e4f534a] { glb.extend(n.to_le_bytes()); }
        glb.extend(json);
        glb.extend((bin.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(&bin);
        let m = read(Path::new("test.glb"),"glb",&glb).unwrap();
        m.finish(&Default::default());
        m
    };
    assert!(has_the_fields(&glb(picture.len())));
    // half a picture, or one that ends after the file: the model is still there
    for length in [picture.len()/2, picture.len()+1] { assert!(four(&glb(length)).iter().all(Option::is_some)); }
}

#[test]
fn model_gltf_skin_stands_where_its_joints_are() {
    // a triangle whose tip hangs half on a joint that has gone up by 2 since it was bound
    let mut bin: Vec<u8> = Vec::new();
    for n in [0f32,0.,0., 1.,0.,0., 0.,1.,0.] { bin.extend(n.to_le_bytes()); }
    bin.extend([0u8,0,0,0, 0,0,0,0, 0,1,0,0]);
    for n in [1f32,0.,0.,0., 1.,0.,0.,0., 0.5,0.5,0.,0.] { bin.extend(n.to_le_bytes()); }
    for up in [0f32,-1.] { for n in [1.,0.,0.,0., 0.,1.,0.,0., 0.,0.,1.,0., 0.,up,0.,1.] { bin.extend(n.to_le_bytes()); } }
    let glb = |skin: &str, scale: &str| {
        let mut json = format!(r#"{{"buffers":[{{"byteLength":{}}}],"bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":12}},{{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":128}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}},{{"bufferView":1,"componentType":5121,"type":"VEC4","count":3}},{{"bufferView":2,"componentType":5126,"type":"VEC4","count":3}},{{"bufferView":3,"componentType":5126,"type":"MAT4","count":2}}],
            "nodes":[{{"mesh":0,"scale":{scale}{skin}}},{{}},{{"translation":[0,3,0]}}],"scenes":[{{"nodes":[0,1,2]}}],"skins":[{{"joints":[1,2],"inverseBindMatrices":3}},{{"joints":[1,9]}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2}}}}]}}]}}"#,bin.len()).into_bytes();
        while json.len()%4 != 0 { json.push(b' '); }
        let mut glb = b"glTF".to_vec();
        for n in [2, (28+json.len()+bin.len()) as u32, json.len() as u32, 0x4e4f534a] { glb.extend(n.to_le_bytes()); }
        glb.extend(json);
        glb.extend((bin.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(&bin);
        box_of(&read(Path::new("test.glb"),"glb",&glb).unwrap())
    };
    // where its own node stands does not count
    assert!(close(glb(r#","skin":0"#,"[5,1,1]"), glb("","[1,2,1]")));
    // a joint that is not there: the mesh stays where its node is
    assert!(close(glb(r#","skin":1"#,"[5,1,1]"), glb("","[5,1,1]")));
}

#[test]
fn model_gltf_pictures_come_from_folders_inside_its_own_only() {
    let files = Files::new("gltf");
    for folder in ["model/data","model/skins/old","model/skins/new"] { std::fs::create_dir_all(files.0.join(folder)).unwrap(); }
    // six corners, and where they are in the picture (counted from the top)
    let bin: Vec<u8> = [0f32,0.,0., 1.,0.,0., 1.,1.,0., 0.,0.,0., 1.,1.,0., 0.,1.,0., 0.,1., 1.,1., 1.,0., 0.,1., 1.,0., 0.,0.].iter().flat_map(|n| n.to_le_bytes()).collect();
    files.put("model/data/wall.bin",&bin);
    files.put("model/skins/old/wall.bmp","nothing");
    files.put("model/skins/new/wall.bmp",fields());
    files.put("model/textures/other.bmp",fields());
    files.put("outside.bmp",fields());
    let open = |uri: &str| {
        files.put("model/wall.gltf",format!(r#"{{"buffers":[{{"byteLength":120,"uri":"data/wall.bin"}}],"bufferViews":[{{"buffer":0,"byteLength":72}},{{"buffer":0,"byteOffset":72,"byteLength":48}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":6}},{{"bufferView":1,"componentType":5126,"type":"VEC2","count":6}}],
            "images":[{{"uri":"{uri}"}}],"textures":[{{"source":0}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":0}}}}}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"TEXCOORD_0":1}},"material":0}}]}}]}}"#));
        files.open("model/wall.gltf")
    };
    // (the last one is in another folder than the model says)
    for uri in ["skins/new/wall.bmp","./skins/new/wall.bmp","skins%2Fnew/wall.bmp","textures/other.bmp","lost/other.bmp"] { assert!(has_the_fields(&open(uri)), "{uri}"); }
    // the one of the same name is no picture
    assert!(!has_the_fields(&open("skins/old/wall.bmp")));
    #[cfg(windows)]
    {
        rf_win::junction::point(&files.0.join("model/link"),&files.0).unwrap();
        assert!(files.0.join("model/link/outside.bmp").is_file());
    }
    let full = files.0.join("outside.bmp").display().to_string().replace('\\',"/");
    for uri in ["../outside.bmp","skins/../../outside.bmp","%2e%2e/outside.bmp","..%5coutside.bmp",full.as_str(),"//localhost/outside.bmp","link/outside.bmp"] {
        let m = open(uri);
        assert!(m.sources.is_empty() && m.triangles.len() == 2, "{uri}");
    }
}

#[test]
fn model_round_is_smooth_and_an_edge_stays() {
    let flat = |t: &super::mesh::Triangle| {
        let [u, v] = [1,2].map(|i| -> [f32; 3] { std::array::from_fn(|k| t[i][k]-t[0][k]) });
        super::mesh::unpack(super::mesh::pack([u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]]))
    };
    let dot = |a: [f32; 3], b: [f32; 3]| a[0]*b[0]+a[1]*b[1]+a[2]*b[2];
    let cube = mesh("obj",&obj(&CUBE,&SIDES,false)).triangles;
    for (t, n) in cube.iter().zip(super::smooth::normals(&cube,&Default::default())) {
        assert!(n.iter().all(|&n| dot(super::mesh::unpack(n),flat(t)) > 0.999));
    }
    // a pipe of 24 sides, each cut into two triangles
    let at = |i: usize, z: f32| { let a = (i%24) as f32*std::f32::consts::TAU/24.; [a.cos(),a.sin(),z] };
    let pipe: Vec<_> = (0..24).flat_map(|i| [[at(i,0.),at(i+1,0.),at(i+1,1.)],[at(i,0.),at(i+1,1.),at(i,1.)]]).collect();
    for (t, n) in pipe.iter().zip(super::smooth::normals(&pipe,&Default::default())) {
        // straight out from the axis, and not towards the side that was cut the other way
        for k in 0..3 {
            let n = super::mesh::unpack(n[k]);
            assert!((n[0]*t[k][1]-n[1]*t[k][0]).abs() < 0.01 && n[2].abs() < 0.01 && dot(n,t[k]) > 0.9, "{n:?} {:?}",t[k]);
        }
    }
}

#[test]
fn model_light_comes_from_above_and_edges_are_smooth() {
    let cube = mesh("obj",&obj(&CUBE,&SIDES,false));
    // the middle of the picture, seen from above, from the front and from below
    let [above, front, below] = [1.5,0.,-1.5].map(|pitch| {
        let d = draw(&cube,Camera { pitch, ..FRONT }).data;
        let p = &d[(300*800+400)*4..][..4];
        assert!(p[..3].iter().all(|v| v.abs_diff(p[1]) < 14), "no colour of its own: {p:?}");
        p[1]
    });
    assert!(above > front && below > 60 && above < 235, "{above} {front} {below}");
    let still = raster::draw(&cube,Camera::default(),800,600,true,&Default::default(),&mut Default::default()).image.data;
    assert!(still.chunks_exact(4).any(|p| p[3] != 0 && p[3] != 255));
    assert!(draw(&cube,Camera::default()).data.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255));
}

#[test]
fn model_soft_light_is_a_shadow_in_a_groove_and_no_line_along_an_edge() {
    let shown = |m: &Mesh, cam: Camera, still, smooth| -> Vec<[u8; 4]> {
        let quality = raster::Quality { smooth, ..Default::default() };
        raster::draw(m,cam,800,600,still,&quality,&mut Default::default()).image.data.chunks_exact(4).map(|p| p.try_into().unwrap()).collect()
    };
    // a plate seen at a slant: as bright beside the background as in its middle
    let plate = mesh("obj",&obj(&[[-1.,-1.,0.],[1.,-1.,0.],[1.,1.,0.],[-1.,1.,0.]],&[[0,1,2,3]],false));
    // a small plate far in front of a large one: they do not touch, so there is no shadow around it
    let two = [[-2.,-2.,0.],[2.,-2.,0.],[2.,2.,0.],[-2.,2.,0.],[-0.5,-0.5,2.],[0.5,-0.5,2.],[0.5,0.5,2.],[-0.5,0.5,2.]];
    let two = mesh("obj",&obj(&two,&[[0,1,2,3],[4,5,6,7]],false));
    for (m, cam) in [(&plate,Camera { yaw: 0.7, pitch: 0.5, ..FRONT }),(&two,Camera { yaw: 0.2, pitch: 0.2, ..FRONT })] {
        for still in [false,true] {
            let d = shown(m,cam,still,true);
            let bright: Vec<_> = d.iter().filter(|p| p[3] != 0).map(|p| p[1]).collect();
            let (low, high) = (*bright.iter().min().unwrap(), *bright.iter().max().unwrap());
            assert!(bright.len() > 50_000 && high-low <= 2, "{low} to {high}");
        }
    }
    // two walls that meet at the back: darkest where they meet, and from there lighter little by little
    let walls = [[-1.,-1.,1.],[0.,-1.,0.],[0.,1.,0.],[-1.,1.,1.],[1.,-1.,1.],[1.,1.,1.]];
    let walls = mesh("obj",&obj(&walls,&[[0,1,2,3],[1,4,5,2]],false));
    for still in [false,true] {
        let [soft, plain] = [true,false].map(|smooth| shown(&walls,FRONT,still,smooth)[300*800..][..800].iter().map(|p| p[1] as f32).collect::<Vec<_>>());
        let light: Vec<_> = (300..500).map(|x| soft[x]/plain[x]).collect();
        let (at, least) = light.iter().copied().enumerate().min_by(|a,b| a.1.total_cmp(&b.1)).unwrap();
        assert!((96..=103).contains(&at) && (0.6..0.9).contains(&least), "{at} {least}");
        assert!(light[..80].iter().chain(&light[120..]).all(|l| (l-1.).abs() < 0.02), "{light:?}");
        // (while it turns, two pixels beside each other have the same)
        let most = if still { 0.17 } else { 0.3 };
        assert!(light.windows(2).all(|l| (l[0]-l[1]).abs() < most), "{light:?}");
        let steps = light[80..=at].iter().map(|l| (l*50.) as u8).collect::<std::collections::BTreeSet<_>>().len();
        assert!(steps > 4, "{steps} {light:?}");
    }
}

#[test]
fn model_colours_come_from_the_file_beside_it() {
    let folder = std::env::temp_dir().join(format!("rf-model-colours-{}",std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Cube.mtl"),"newmtl red one\nKd 0.8 0 0\nnewmtl glass\nd 0.5\n").unwrap();
    let middle = |material: &str| {
        let text = format!("mtllib C:\\work\\cube.mtl\nusemtl {material}\n{}",obj(&CUBE,&SIDES,false));
        let d = draw(&read(&folder.join("cube.obj"),"obj",text.as_bytes()).unwrap(),FRONT).data;
        let covered = d.chunks_exact(4).filter(|p| p[3] != 0).count();
        let shown = d[(300*800+390)*4..][..80].chunks_exact(4).find(|p| p[3] != 0).unwrap().to_vec();
        (covered, shown)
    };
    let (red, plain, glass) = (middle("red one"), middle("none"), middle("glass"));
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(red.1[2] > 100 && red.1[1] == 0, "{red:?}");
    assert!(plain.1[2].abs_diff(plain.1[1]) < 14 && plain.0 == red.0, "{plain:?}");
    // (half of the front, and through it half of the back)
    assert!((red.0*5/10..red.0*9/10).contains(&glass.0), "{} of {}", glass.0, red.0);
}

#[test]
fn model_fbx_material_that_does_not_say_how_clear_it_is() {
    let alpha = |usual: &str, own: &str| {
        let text = fbx(&[(2,0,"")]).replacen("Objects: {",&format!("Definitions: {{\nObjectType: \"Material\" {{\nPropertyTemplate: \"FbxSurfacePhong\" {{\nProperties70: {{\n{usual}\n}}\n}}\n}}\n}}\n\
            Objects: {{\nMaterial: 9, \"Material::m\", \"\" {{\nProperties70: {{\nP: \"TransparentColor\", \"Color\", \"\", \"A\",1,1,1\n{own}\n}}\n}}"),1);
        mesh("fbx",&text).materials[1].alpha
    };
    let factor = |f: f32| format!("P: \"TransparencyFactor\", \"Number\", \"\", \"A\",{f}");
    use super::mesh::Alpha;
    // as Blender writes a solid one, and one that lets half of the light through
    assert!(matches!(alpha(&factor(0.),""), Alpha::None));
    assert!(matches!(alpha(&factor(0.),&factor(0.5)), Alpha::Glass(s) if s == 0.5));
    // nothing in the file says it: all of the colour counts
    assert!(matches!(alpha("",""), Alpha::Glass(s) if s == 0.));
}

#[test]
fn model_fbx_corners_say_no_more_than_there_are() {
    let faces = |n: usize| mesh("fbx",&fbx(&[(2,0,"")]).replace("PolygonVertexIndex:",&format!("LayerElementNormal: 0 {{\n\
        MappingInformationType: \"ByPolygonVertex\"\nReferenceInformationType: \"Direct\"\nNormals: *{} {{ a: {} }}\n}}\nPolygonVertexIndex:",n*3,vec!["0,1,0"; n].join(","))));
    // six sides of four corners; a list that is longer is left alone, and the cube is still there
    assert_eq!([24,25].map(|n| (faces(n).triangles.len(),faces(n).normals.len())),[(12,12),(12,0)]);
}

#[test]
fn model_fbx_layers_that_do_not_fit_cost_only_the_looks() {
    use super::room::Room;
    let text = fbx(&[(2,0,"")]).replacen("PolygonVertexIndex",&format!("LayerElementNormal: 0 {{\nMappingInformationType: \"AllSame\"\nReferenceInformationType: \"Direct\"\nNormals: *3 {{ a: 0,1,0{} }}\n}}\nPolygonVertexIndex",",0".repeat(60)),1);
    let read = |bytes| { let mut m = Mesh { room: Room::of(bytes), most: super::mesh::MAX, ..Mesh::default() }; super::fbx::read(Path::new("x"), text.as_bytes(),&mut m).map(|_| m.normals.len()) };
    assert_eq!(read(1328).unwrap(),12);
    assert_eq!(read(978).unwrap(),0);
    assert!(read(300).is_err());
}

#[test]
fn model_obj_names_in_any_encoding() {
    let m = read(Path::new("x"),"obj",b"o St\xfchle\r\nv 0 0 0\r\nv 1 0 0\r\nv 0 1 0\r\nusemtl \xfc\r\nf 1 2 3").unwrap();
    assert_eq!(m.triangles.len(),1);
}

/// A wall of points, red below and green above, as records and as text.
fn wall_points() -> Vec<([f32; 3], [u8; 3])> {
    (0..200).flat_map(|j| (0..200).map(move |i| ([i as f32/200.,0.,j as f32/200.], if j < 100 { [250,0,0] } else { [0,250,0] }))).collect()
}

fn cloud(name: &str, bytes: &[u8]) -> anyhow::Result<super::cloud::Cloud> {
    let files = Files::new(&format!("cloud-{name}"));
    files.put(name,bytes);
    let path = files.0.join(name);
    super::cloud::Cloud::open(&path,path.extension().unwrap().to_str().unwrap(),&Default::default(),None)
}

/// Seen from the front: green in the upper half, red in the lower, and no holes. (PLY does not say that z points up, so there the wall
/// lies on its back and is seen from below.)
fn is_the_wall(c: &super::cloud::Cloud, ply: bool) -> bool {
    let d = c.draw(Camera { pitch: if ply { -std::f32::consts::FRAC_PI_2 } else { 0. }, ..FRONT },800,600,false,&Default::default(),usize::MAX,&mut Default::default()).image.data;
    let row = |y: usize| d[(y*800+400-60)*4..][..480].chunks_exact(4).all(|p| p[3] != 0 && if y < 300 { p[1] > 150 && p[2] < 60 } else { p[2] > 150 && p[1] < 60 });
    c.shown == 40_000 && c.all == 40_000 && [150,220,380,450].into_iter().all(row)
}

#[test]
fn model_cloud_is_read_from_every_kind_of_file() {
    let wall = wall_points();
    let head = |form: &str, float: &str| format!("ply\nformat {form} 1.0\ncomment x\nelement vertex 40000\nproperty {float} x\nproperty {float} y\nproperty {float} z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n").into_bytes();
    let (mut little, mut big, mut text) = (head("binary_little_endian","float"), head("binary_big_endian","double"), head("ascii","float"));
    let mut list = b"40000\r\n".to_vec();
    let mut pcd = b"# .PCD v0.7\nVERSION 0.7\nFIELDS x y z rgb\nSIZE 4 4 4 4\nTYPE F F F F\nCOUNT 1 1 1 1\nWIDTH 40000\nHEIGHT 1\nPOINTS 40000\nDATA binary_compressed\n".to_vec();
    let mut las = vec![0u8; 227];
    las[..4].copy_from_slice(b"LASF");
    (las[24], las[25], las[104]) = (1, 2, 2);
    las[94..96].copy_from_slice(&227u16.to_le_bytes());
    las[96..100].copy_from_slice(&227u32.to_le_bytes());
    las[105..107].copy_from_slice(&26u16.to_le_bytes());
    las[107..111].copy_from_slice(&40_000u32.to_le_bytes());
    // (a place on a map: a float cannot tell its centimetres apart)
    for (k, v) in [0.001f64,0.001,0.001,500_000.,5_400_000.,100.].into_iter().enumerate() { las[131+k*8..139+k*8].copy_from_slice(&v.to_le_bytes()); }
    let mut columns: [Vec<u8>; 4] = Default::default();
    for (at, c) in &wall {
        for (k, v) in at.iter().enumerate() { little.extend(v.to_le_bytes()); big.extend((*v as f64).to_be_bytes()); columns[k].extend(v.to_le_bytes()); }
        little.extend(c); big.extend(c);
        columns[3].extend([c[2],c[1],c[0],0]);
        text.extend(format!("{} {} {} {} {} {}\n",at[0],at[1],at[2],c[0],c[1],c[2]).bytes());
        list.extend(format!("{}, {}, {}, 17.5, {}, {}, {}\r\n",at[0],at[1],at[2],c[0],c[1],c[2]).bytes());
        for v in at { las.extend(((v*1000.) as i32).to_le_bytes()); }
        las.extend([0; 8]);
        for v in c { las.extend((*v as u16*257).to_le_bytes()); }
    }
    // packed: new bytes only, and at the end a copy of what came before
    let all = columns.concat();
    let (new, copied) = all.split_at(all.len()-9);
    assert!(copied == &new[new.len()-8..new.len()].repeat(2)[..9]);
    let mut packed: Vec<u8> = new.chunks(32).flat_map(|c| [&[c.len() as u8-1][..],c].concat()).collect();
    packed.extend([7<<5,0,7]);
    pcd.extend((packed.len() as u32).to_le_bytes());
    pcd.extend((all.len() as u32).to_le_bytes());
    pcd.extend(packed);
    for (name, bytes) in [("little.ply",&little),("text.ply",&text),("list.xyz",&list),("list.pts",&list),("scan.las",&las),("packed.pcd",&pcd)] {
        assert!(is_the_wall(&cloud(name,bytes).unwrap(),name.ends_with("ply")), "{name}");
    }
    assert!(is_the_wall(&cloud("big.ply",&big).unwrap(),true));
    // grey with an alpha of 255, as the Point Cloud Library writes it: no number as a float
    let mut grey = b"FIELDS x y z rgb\nSIZE 4 4 4 4\nTYPE F F F F\nPOINTS 40000\nDATA binary\n".to_vec();
    for (at, _) in &wall { for v in at { grey.extend(v.to_le_bytes()); } grey.extend([130,130,130,255]); }
    let d = cloud("grey.pcd",&grey).unwrap().draw(FRONT,800,600,false,&Default::default(),usize::MAX,&mut Default::default()).image.data;
    let seen: Vec<_> = d.chunks_exact(4).filter(|p| p[3] != 0).collect();
    assert!(seen.len() > 50_000 && seen.iter().all(|p| p[0] == p[1] && p[1] == p[2]));
    assert!(super::cloud::is_cloud(&little) && super::cloud::is_list(&list));
}

#[test]
fn model_cloud_that_is_damaged_or_something_else() {
    // atoms, and a table with a date
    assert!(!super::cloud::is_list(b"3\nwater\nO 0 0 0\nH 0 0 1\nH 0 1 0\n"));
    assert!(!super::cloud::is_list(b"2024-01-01 1 2 3\n2024-01-02 1 2 3\n2024-01-03 1 2 3\n2024-01-04 1 2 3\n"));
    // cut off in the middle: what is there is shown
    let head = b"ply\nformat binary_little_endian 1.0\nelement vertex 4000000000\nproperty float x\nproperty float y\nproperty float z\nend_header\n".to_vec();
    let some: Vec<u8> = wall_points().iter().take(2000).flat_map(|p| p.0).flat_map(f32::to_le_bytes).collect();
    let c = cloud("cut.ply",&[&head[..],&some,&[1,2,3]].concat()).unwrap();
    assert_eq!((c.shown, c.all), (2000, 4_000_000_000));
    // points that are nowhere
    let c = cloud("nan.xyz",b"nan 0 0\n0 0 0\n1 0 1\ninf 1 1\n1 1 0\n").unwrap();
    assert_eq!(c.shown,3);
    for (name, bytes) in [("a.ply",&head[..]),("b.las",&[b'L',b'A',b'S',b'F'][..]),("c.las",&[&b"LASF"[..],&[255; 300]].concat()),("d.pcd",b"FIELDS x y z\nSIZE 0 0 0\nTYPE F F F\nPOINTS 9\nDATA binary_compressed\n\0\0\0\0\0\0\0\0"),
        ("e.pcd",b"FIELDS x y z\nSIZE 4 4 4\nTYPE F F F\nPOINTS 99999999999999999\nDATA binary\nabc"),("f.pcd",b"FIELDS x y z\nSIZE 4 4 4\nTYPE F F F\nPOINTS 1\nDATA binary_compressed\n\x03\0\0\0\x0c\0\0\0\xff\xff\xff"),
        ("g.xyz",b""),("h.xyz",b"nan nan nan\n"),("i.pcd",b"DATA ascii\n1 2 3\n")] {
        assert!(cloud(name,bytes).is_err(), "{name}");
    }
}

#[test]
fn model_binary_ply_mesh() {
    let mut b = b"ply\nformat binary_big_endian 1.0\nelement vertex 4\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nelement face 1\nproperty list uchar int vertex_indices\nproperty uchar flags\nend_header\n".to_vec();
    for p in [[0f32,0.,0.],[1.,0.,0.],[1.,1.,0.],[0.,1.,0.]] { for v in p { b.extend(v.to_be_bytes()); } b.push(9); }
    b.push(4);
    for i in 0..4i32 { b.extend(i.to_be_bytes()); }
    b.push(0);
    assert!(!super::cloud::is_cloud(&b));
    let m = read(Path::new("a"),"ply",&b).unwrap();
    assert_eq!((m.triangles.len(),m.uv.len(),m.normals.len()),(2,0,0));
    assert!(read(Path::new("a"),"ply",&b[..b.len()-4]).is_err());
    // the points stand in one list, and one that says more than the file can hold is not made room for
    let text = |head: &str, body: &str| read(Path::new("a"),"ply",format!("ply\nformat ascii 1.0\n{head}element face 1\nproperty list uchar int vertex_indices\nend_header\n{body}3 0 1 2\n").as_bytes()).map(|m| m.triangles.len());
    let list = |n: usize| format!("element vertex {n}\nproperty float x\nproperty float y\nproperty float z\n");
    let three = "0 0 0\n1 0 0\n0 1 0\n";
    assert_eq!(text(&list(3),three).unwrap(),1);
    assert!(text(&list(3).repeat(2),&three.repeat(2)).is_err() && text(&list(9_000_000),three).is_err());
}

#[test]
fn model_cloud_colours_as_shares_in_text() {
    // the wall again, with 0 to 1 instead of 0 to 255
    let mut text = b"ply\nformat ascii 1.0\nelement vertex 40000\nproperty float x\nproperty float y\nproperty float z\nproperty float red\nproperty float green\nproperty float blue\nend_header\n".to_vec();
    for (at, c) in wall_points() { text.extend(format!("{} {} {} {} {} 0\n",at[0],at[1],at[2],c[0] as f32/250.,c[1] as f32/250.).bytes()); }
    assert!(is_the_wall(&cloud("shares.ply",&text).unwrap(),true));
}

#[test]
fn model_cloud_keeps_no_more_than_it_may() {
    // the first lines are long and say that there are few of them; then come many short ones
    let mut list: Vec<u8> = (0..1100).flat_map(|i| format!("{i} 0 1 {}\n"," ".repeat(1000)).into_bytes()).collect();
    for i in 0..400_000 { list.extend(format!("{} {} 0\n",i%1000,i/1000).bytes()); }
    let c = cloud("many.xyz",&list).unwrap();
    assert!((60_000..=80_000).contains(&c.shown) && c.all == 401_100, "{} of {}",c.shown,c.all);
}

/// Three splats in a row, from left to right: a red ball, a green one that is flat and turned by 45 degrees, and a blue one half seen
/// through. Each: place, size, turn (w first), colour.
const ROW: [([f32; 3], [f32; 3], [f32; 4], [u8; 4]); 3] = [
    ([-1.,0.,0.],[0.25,0.25,0.25],[1.,0.,0.,0.],[255,0,0,255]),
    ([0.,0.,0.],[0.5,0.06,0.06],[0.923_88,0.,0.,0.382_683],[0,255,0,255]),
    ([1.,0.,0.],[0.25,0.25,0.25],[1.,0.,0.,0.],[0,0,255,128]),
];

fn splats(name: &str, bytes: &[u8]) -> anyhow::Result<super::splat::Splats> {
    let files = Files::new(&format!("splat-{name}"));
    files.put(name,bytes);
    let path = files.0.join(name);
    super::splat::Splats::open(&path,path.extension().unwrap().to_str().unwrap(),&Default::default())
}

/// The usual files have y pointing down, so the green one, which rises there, falls on the screen; `up` is for SPZ, where it rises.
fn is_the_row(s: &super::splat::Splats, up: bool) -> bool {
    let d = s.draw(FRONT,600,600,1.,&Default::default()).image.data;
    let colour = |x: i32, y: i32| { let p = &d[((300+y)*600+300+x) as usize*4..][..4]; [p[2],p[1],p[0]].map(|v| v > 180) };
    let there = |x: i32, y: i32| d[((300+y)*600+300+x) as usize*4+3];
    // where the red one and the blue one are
    let mid = |k: usize| { let xs: Vec<i32> = (-300..300).filter(|&x| there(x,0) > 60 && d[(300*600+300+x) as usize*4+k] > 180).collect(); (xs[0]+xs[xs.len()-1])/2 };
    let (red, blue) = (mid(2), mid(0));
    let rise = if up { -1 } else { 1 };
    s.all == 3 && red < -80 && (red+blue).abs() < 20 && colour(red,0) == [true,false,false] && colour(blue,0) == [false,false,true] && colour(0,0) == [false,true,false]
        && there(red,0) > 225 && (90..170).contains(&there(blue,0)) && there(35,35*rise) > 200 && there(35,-35*rise) < 20
}

fn log_and_first(v: &[u8; 4]) -> [f32; 4] {
    let first = |c: u8| (c as f32/255.-0.5)/0.282_094_8;
    let solid = (v[3] as f32/255.).clamp(0.001,0.999);
    [first(v[0]),first(v[1]),first(v[2]),(solid/(1.-solid)).ln()]
}

#[test]
fn model_splats_are_read_from_every_kind_of_file() {
    let mut ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 3\n".to_vec();
    for name in ["x","y","z","nx","ny","nz","f_dc_0","f_dc_1","f_dc_2","f_rest_0","opacity","scale_0","scale_1","scale_2","rot_0","rot_1","rot_2","rot_3"] { ply.extend(format!("property float {name}\n").bytes()); }
    ply.extend(b"end_header\n");
    let mut plain = Vec::new();
    for (at, size, turn, colour) in &ROW {
        let [r,g,b,solid] = log_and_first(colour);
        for v in at.iter().chain(&[0.; 3]).chain(&[r,g,b,0.3,solid]).copied().chain(size.map(f32::ln)).chain(turn.map(|v| v*3.)) { ply.extend(v.to_le_bytes()); }
        for v in at.iter().chain(size) { plain.extend(v.to_le_bytes()); }
        plain.extend(colour);
        plain.extend(turn.map(|v| (v*128.+128.).round().min(255.) as u8));
    }
    assert!(super::splat::is_splat(&ply) && !super::splat::is_splat(b"ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n"));
    assert!(is_the_row(&splats("a.ply",&ply).unwrap(),false));
    assert!(is_the_row(&splats("a.splat",&plain).unwrap(),false));

    // SuperSplat's
    let mut packed = b"ply\nformat binary_little_endian 1.0\nelement chunk 1\n".to_vec();
    for name in ["min_x","min_y","min_z","max_x","max_y","max_z","min_scale_x","min_scale_y","min_scale_z","max_scale_x","max_scale_y","max_scale_z"] { packed.extend(format!("property float {name}\n").bytes()); }
    packed.extend(b"element vertex 3\nproperty uint packed_position\nproperty uint packed_rotation\nproperty uint packed_scale\nproperty uint packed_color\nend_header\n");
    for v in [-1f32,-1.,-1.,1.,1.,1.,-4.,-4.,-4.,0.,0.,0.] { packed.extend(v.to_le_bytes()); }
    let part = |v: f32, bits: u32| (v.clamp(0.,1.)*((1u32<<bits)-1) as f32).round() as u32;
    for (at, size, turn, colour) in &ROW {
        let three = |v: [f32; 3]| part(v[0],11)<<21|part(v[1],10)<<11|part(v[2],11);
        // (w is the largest in all of them)
        let small = |v: f32| part(v/std::f32::consts::SQRT_2+0.5,10);
        for v in [three(at.map(|v| v/2.+0.5)),small(turn[1])<<20|small(turn[2])<<10|small(turn[3]),three(size.map(|v| v.ln()/4.+1.)),u32::from_be_bytes(*colour)] { packed.extend(v.to_le_bytes()); }
    }
    assert!(super::splat::is_splat(&packed));
    assert!(is_the_row(&splats("packed.ply",&packed).unwrap(),false));

    // SPZ: all places, then all alphas, colours, sizes and turns
    let parts = |version: u32| -> [Vec<u8>; 5] {
        let mut p: [Vec<u8>; 5] = Default::default();
        for (at, size, turn, colour) in &ROW {
            for v in at { p[0].extend(&((v*4096.) as i32).to_le_bytes()[..3]); }
            p[1].push(colour[3]);
            p[2].extend(log_and_first(colour)[..3].iter().map(|v| ((v*0.15+0.5)*255.).round() as u8));
            p[3].extend(size.map(|v| ((v.ln()+10.)*16.).round() as u8));
            if version == 2 { p[4].extend([1,2,3].map(|k| ((turn[k]+1.)*127.5).round() as u8)); } else {
                let small = |v: f32| part(v.abs()*std::f32::consts::SQRT_2,9)|u32::from(v < 0.)<<9;
                p[4].extend((3u32<<30|small(turn[1])<<20|small(turn[2])<<10|small(turn[3])).to_le_bytes());
            }
        }
        p
    };
    let head = |version: u32, last: u8| -> Vec<u8> { [&b"NGSP"[..],&version.to_le_bytes(),&3u32.to_le_bytes(),&[0,12,0,last]].concat() };
    for version in [2,3] {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::fast());
        gz.write_all(&[head(version,0),parts(version).concat()].concat()).unwrap();
        assert!(is_the_row(&splats("a.spz",&gz.finish().unwrap()).unwrap(),true), "version {version}");
    }
    let own = parts(4);
    let small = own.each_ref().map(|p| zstd::bulk::compress(p,1).unwrap());
    let mut four = [head(4,5),32u32.to_le_bytes().to_vec(),vec![0; 12]].concat();
    for (s, o) in small.iter().zip(&own) { four.extend((s.len() as u64).to_le_bytes()); four.extend((o.len() as u64).to_le_bytes()); }
    four.extend(small.concat());
    assert!(is_the_row(&splats("b.spz",&four).unwrap(),true));

    // cut off, or with numbers that cannot be: what is whole is shown, and nothing ends the program
    assert_eq!(splats("cut.splat",&plain[..70]).unwrap().shown(),2);
    for (name, file) in [("c.ply",&ply),("c.splat",&plain),("p.ply",&packed),("c.spz",&four)] {
        for at in (0..file.len()).step_by(7) {
            let mut bad = file.clone();
            bad[at] ^= 0xff;
            if let Ok(s) = splats(name,&bad) { s.draw(FRONT,64,48,1.,&Default::default()); }
            let _ = splats(name,&file[..at]);
        }
    }
}

#[test]
fn model_splat_that_reaches_past_the_eye_covers_nothing() {
    let mut file = Vec::new();
    let mut put = |at: [f32; 3], size: [f32; 3], colour: [u8; 4]| { for v in at.iter().chain(&size) { file.extend(v.to_le_bytes()); } file.extend(colour); file.extend([255,128,128,128]); };
    for i in 0..400 { put([(i%20) as f32*0.1-1.,(i/20) as f32*0.1-1.,0.],[0.08; 3],[255,0,0,255]); }
    put([0.,0.,-1.5],[0.3,0.3,60.],[90,90,90,255]);
    let d = splats("needle.splat",&file).unwrap().draw(FRONT,300,300,1.,&Default::default()).image.data;
    let p = &d[(150*300+150)*4..][..4];
    assert!(p[2] > 200 && p[1] < 40, "{p:?}");
}

#[test]
fn model_splats_that_are_all_alike_keep_the_edge_of_the_scene_while_it_turns() {
    let mut file = Vec::new();
    for i in 0..6400 { for v in [(i%80) as f32*0.025-1.,(i/80) as f32*0.025-1.,0.,0.02,0.02,0.02] { file.extend(v.to_le_bytes()); } file.extend([255,255,255,255,255,128,128,128]); }
    let s = splats("alike.splat",&file).unwrap();
    let wide = |part| { let d = s.draw(FRONT,300,300,part,&Default::default()).image.data; let xs: Vec<usize> = (0..300).filter(|x| (0..300).any(|y| d[(y*300+x)*4+3] > 60)).collect(); xs[xs.len()-1]-xs[0] };
    let (all, half) = (wide(1.), wide(0.5));
    assert!(all > 100 && all-half < 5, "{half} of {all}");
}

#[test]
fn model_splats_are_thinned_as_they_are_read_and_reading_stops() {
    let open = std::sync::atomic::AtomicBool::new(false);
    // records of three bytes with their number in them, more of them than are read at a time
    let file: Vec<u8> = (0..100_000u32).flat_map(|i| i.to_le_bytes()[..3].to_vec()).collect();
    for step in [1,2,7] {
        let kept = super::splat::thinned(&file[..],3,100_000,step,&open).unwrap();
        assert!(kept.chunks_exact(3).eq(file.chunks_exact(3).step_by(step)), "every {step}th");
    }
    assert!(super::splat::thinned(&file[..],3,100_001,2,&open).is_err(), "cut off");
    open.store(true,std::sync::atomic::Ordering::Relaxed);
    assert!(super::splat::thinned(&file[..],3,100_000,2,&open).is_err(), "closed");
}

#[test]
fn model_splats_that_all_fill_the_window_have_a_limit() {
    // each of them lies in every square of the picture, as hardly a splat of a real place does
    let mut file = Vec::new();
    for i in 0..4000 {
        for v in [(i%10) as f32*0.1,(i/10%10) as f32*0.1,(i/100) as f32*0.02,3.,3.,0.001] { file.extend(v.to_le_bytes()); }
        file.extend([200,100,50,12,255,128,128,128]);
    }
    let s = splats("wide.splat",&file).unwrap();
    let drawn = s.draw(FRONT,600,600,1.,&Default::default());
    assert!(drawn.incomplete && drawn.image.data[(300*600+300)*4+3] > 200);
    assert!(!s.draw(FRONT,600,600,0.1,&Default::default()).incomplete);
    // nobody looks any more
    assert!(s.draw(FRONT,600,600,1.,&true.into()).image.data.iter().all(|&v| v == 0));
}

#[test]
fn model_quality_changes_the_looks_and_not_the_place() {
    use crate::look::config::ModelQuality;
    let file = super::measure::sample().unwrap();
    let of = |q: ModelQuality| {
        let quality = raster::Quality::from(q);
        let mesh = Mesh::read(Path::new("a.glb"),"glb",&file,Default::default(),quality.triangles).unwrap();
        mesh.finish(&quality);
        let picture = raster::draw(&mesh,Camera::default(),400,300,true,&quality,&mut Default::default());
        let there: Vec<bool> = picture.image.data.chunks_exact(4).map(|p| p[3] > 127).collect();
        let light = picture.image.data.chunks_exact(4).filter(|p| p[3] == 255).map(|p| (p[0] as f64+p[1] as f64+p[2] as f64)/3.);
        let (sum, n) = light.fold((0.,0.),|(s,n),v| (s+v,n+1.));
        (there, sum/n, mesh.bytes())
    };
    let [fast, balanced, high] = ModelQuality::ALL.map(of);
    for other in [&fast, &high] {
        let moved = other.0.iter().zip(&balanced.0).filter(|(a,b)| a != b).count();
        assert!(moved < 400*300/200, "{moved} pixels");
        assert!((other.1-balanced.1).abs() < 6., "{} and {}", other.1, balanced.1);
    }
    assert!(fast.2 < balanced.2 && balanced.2 < high.2);
    // more triangles than the setting allows, and numbers that only a damaged settings file has
    assert!(Mesh::read(Path::new("a.glb"),"glb",&file,Default::default(),100_000).err().unwrap().is::<super::mesh::TooLarge>());
    for n in [0,3,u32::MAX] { let q = raster::Quality::from(ModelQuality { edges: n, texture: n, soft: true, triangles: n }); assert!((1_000_000..=super::mesh::MAX).contains(&q.triangles)); }
}
