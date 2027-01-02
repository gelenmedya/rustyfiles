use super::{Mesh, Camera, raster, thumbnail, Path};

#[test]
fn model_obj_negative_indices_and_depth() {
    let input = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf -4 -3 -2 -1";
    let mesh = Mesh::read(Path::new("test.obj"),"obj",input).unwrap();
    assert_eq!(mesh.0.len(),2);
    let pixels = raster::draw(&mesh, Camera::default());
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
}

#[test]
fn model_fbx_and_usd_geometry() {
    let fbx = b"Vertices: *9 { a: 0,0,0,1,0,0,0,1,0 }\nPolygonVertexIndex: *3 { a: 0,1,-3 }";
    let usd = b"def Mesh \"m\" { point3f[] points = [(0,0,0),(1,0,0),(0,1,0)]\nint[] faceVertexCounts = [3]\nint[] faceVertexIndices = [0,1,2] }";
    let ply = b"ply\nformat ascii 1.0\nelement vertex 3\nelement face 1\nend_header\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2";
    for (ext, bytes) in [("fbx",&fbx[..]),("usda",&usd[..]),("ply",&ply[..])] {
        assert_eq!(Mesh::read(Path::new("mesh"),ext,bytes).unwrap().0.len(),1);
    }
}

#[test]
fn model_bad_data_is_rejected() {
    for ext in ["abc","stl","glb","obj","fbx","usda"] {
        for bytes in [&b"Ogawa\xff\x00\x01"[..],b"glTF",b"v 1 2 3\nf 1 2 3",b"Kaydara FBX Binary\x08Vertices"] {
            assert!(Mesh::read(Path::new("mesh"),ext,bytes).is_err());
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
    let read = |b| Mesh::read(Path::new("test.glb"),"glb",b);
    assert_eq!(read(&glb).unwrap().0.len(),1);
    assert!(read(&glb[..glb.len()-1]).is_err());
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
    assert_eq!(Mesh::read(Path::new("test.abc"),"abc",&file).unwrap().0.len(),1);
}

#[test]
fn model_gltf_finds_its_file_beside_it_and_nowhere_else() {
    let dir = std::env::temp_dir().join(format!("rf-model-side-{}",std::process::id()));
    std::fs::create_dir_all(dir.join("in")).unwrap();
    let bytes: Vec<u8> = [0f32,0.,0.,1.,0.,0.,0.,1.,0.].iter().flat_map(|n| n.to_le_bytes()).collect();
    std::fs::write(dir.join("in").join("a part.bin"),&bytes).unwrap();
    std::fs::write(dir.join("other.bin"),&bytes).unwrap();
    let read = |uri: &str| {
        let doc = format!(r#"{{"buffers":[{{"byteLength":36,"uri":"{uri}"}}],"bufferViews":[{{"buffer":0,"byteLength":36}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}]}}"#);
        Mesh::read(&dir.join("in").join("m.gltf"),"gltf",doc.as_bytes()).is_ok()
    };
    let found = [read("a part.bin"), read("a%20part.bin")];
    let outside = [read("../other.bin"), read("..%2Fother.bin"), read("..%5cother.bin"), read("C%3Aother.bin")];
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!((found,outside),([true; 2],[false; 4]));
}

#[test]
fn model_gltf_text_has_a_limit() {
    // a triangle, and empty lists that nothing asks for
    let read = |n: usize| Mesh::read(Path::new("m"),"gltf",format!(r#"{{"extras":[{}[]],"buffers":[{{"byteLength":36,"uri":"data:;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}}],"bufferViews":[{{"buffer":0,"byteLength":36}}],
        "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}]}}"#,"[],".repeat(n)).as_bytes()).is_ok();
    assert_eq!([read(1000),read(2_000_000)],[true,false]);
}

#[test]
fn model_stl_stands_upright() {
    // 1 wide along x, 2 high along z
    let m = Mesh::read(Path::new("m"),"stl",b"solid a\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 0 2\nendsolid").unwrap();
    assert_eq!(m.0[0].map(|p| p[1]),[-0.5,-0.5,0.5]);
}

#[test]
fn model_usd_says_which_axis_is_up() {
    let read = |head: &str| Mesh::read(Path::new("m"),"usda",format!("#usda 1.0\n({head})\ndef Mesh \"m\" {{ point3f[] points = [(0,0,0),(1,0,0),(0,0,2)]\n\
        int[] faceVertexCounts = [3]\nint[] faceVertexIndices = [0,1,2] }}").as_bytes()).unwrap().0;
    let tall = |t: &[[[f32; 3]; 3]], k: usize| t.iter().flatten().map(|p| p[k]).fold(f32::MIN,f32::max) - t.iter().flatten().map(|p| p[k]).fold(f32::MAX,f32::min);
    assert_eq!(tall(&read("upAxis = \"Z\""),1),1.);
    assert_eq!(tall(&read("upAxis = \"Y\""),1),0.);
}
