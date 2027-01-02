//! How long a model takes here in each quality, for Settings: a model made for it, read and drawn as the preview does it.
use super::{mesh::Mesh, raster::{self, Camera, Canvas, Quality}};
use crate::look::config::{ModelQuality, ModelTimes};
use std::{path::Path, time::Instant};

/// Squares along each side of the sample: half a million triangles.
const SIDE: usize = 512;
/// Of its picture.
const PIXELS: u32 = 4096;
/// The preview window as it opens, on a screen at 100%.
const WINDOW: (usize, usize) = (860, 600);

/// One for each of [`ModelQuality::ALL`]; None if the sample cannot be made. Takes a few seconds: never on the interface thread.
pub fn measure() -> Option<Vec<ModelTimes>> {
    let file = sample()?;
    // (the first reading also pays for what the later ones find ready)
    one(&file, ModelQuality::FAST)?;
    ModelQuality::ALL.into_iter().map(|q| one(&file, q)).collect()
}

fn one(file: &[u8], chosen: ModelQuality) -> Option<ModelTimes> {
    let quality = Quality::from(chosen);
    let mut canvas = Canvas::default();
    let mut draw = |mesh: &Mesh, yaw: f32, still: bool| {
        let began = Instant::now();
        raster::draw(mesh, Camera { yaw, ..Camera::default() }, WINDOW.0, WINDOW.1, still, &quality, &mut canvas);
        began.elapsed().as_secs_f32()*1000.
    };
    let began = Instant::now();
    let mesh = Mesh::read(Path::new("sample.glb"), "glb", file, Default::default(), quality.triangles).ok()?;
    mesh.finish(&quality);
    draw(&mesh, 0., true);
    let ready = began.elapsed().as_secs_f32()*1000.;
    const TURNS: usize = 16;
    let mut mean = |still| (0..TURNS).map(|i| draw(&mesh, i as f32*0.4, still)).sum::<f32>()/TURNS as f32;
    Some(ModelTimes { ready, turning: mean(false), still: mean(true), memory: (mesh.bytes() >> 20) as u32 })
}

/// A ring with waves, without normals, so that it is rounded here, and with a large picture: a GLB file.
pub(super) fn sample() -> Option<Vec<u8>> {
    let mut bin = Vec::new();
    let turn = std::f32::consts::TAU/SIDE as f32;
    for i in 0..=SIDE { for j in 0..=SIDE {
        let ((s,c), (t,d)) = ((i as f32*turn).sin_cos(), (j as f32*turn).sin_cos());
        let thick = 0.35+0.03*(i as f32*turn*24.).sin()*(j as f32*turn*9.).sin();
        for v in [(1.+thick*d)*c, thick*t, (1.+thick*d)*s] { bin.extend(v.to_le_bytes()); }
    } }
    let places = bin.len();
    for i in 0..=SIDE { for j in 0..=SIDE { for v in [i,j] { bin.extend((v as f32/SIDE as f32).to_le_bytes()); } } }
    let uvs = bin.len();
    let row = SIDE as u32+1;
    for i in 0..SIDE as u32 { for j in 0..SIDE as u32 {
        let at = i*row+j;
        for v in [at,at+1,at+row,at+row,at+1,at+row+1] { bin.extend(v.to_le_bytes()); }
    } }
    let ids = bin.len();
    // (tiles with some grain: a picture of one colour would be read much sooner than a real one)
    let picture = image::RgbImage::from_fn(PIXELS, PIXELS, |x, y| {
        let grain = (x.wrapping_mul(0x9E37_79B1)^y.wrapping_mul(0x85EB_CA77)).wrapping_mul(0xC2B2_AE3D)>>27;
        let base = if (x/256+y/256)%2 == 0 { [176,120,84] } else { [92,128,150] };
        image::Rgb(base.map(|v: u8| v+grain as u8))
    });
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bin, 88).encode_image(&picture).ok()?;
    let end = bin.len();
    while bin.len()%4 != 0 { bin.push(0); }
    let view = |from: usize, to: usize| serde_json::json!({ "buffer": 0, "byteOffset": from, "byteLength": to-from });
    let corners = (SIDE+1)*(SIDE+1);
    let mut json = serde_json::json!({
        "asset": { "version": "2.0" }, "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [view(0,places), view(places,uvs), view(uvs,ids), view(ids,end)],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": corners, "type": "VEC3" },
            { "bufferView": 1, "componentType": 5126, "count": corners, "type": "VEC2" },
            { "bufferView": 2, "componentType": 5125, "count": SIDE*SIDE*6, "type": "SCALAR" },
        ],
        "images": [{ "bufferView": 3, "mimeType": "image/jpeg" }], "textures": [{ "source": 0 }],
        "materials": [{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "indices": 2, "material": 0 }] }],
        "nodes": [{ "mesh": 0 }], "scenes": [{ "nodes": [0] }], "scene": 0,
    }).to_string().into_bytes();
    while json.len()%4 != 0 { json.push(b' '); }
    let mut file = Vec::with_capacity(28+json.len()+bin.len());
    file.extend(b"glTF");
    for v in [2, (28+json.len()+bin.len()) as u32, json.len() as u32, 0x4e4f_534a] { file.extend(v.to_le_bytes()); }
    file.extend(json);
    for v in [bin.len() as u32, 0x004e_4942] { file.extend(v.to_le_bytes()); }
    file.extend(bin);
    Some(file)
}
