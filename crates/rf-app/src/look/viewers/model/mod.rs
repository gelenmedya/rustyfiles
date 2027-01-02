//! DirectLook geometry previews (#2764). Read data only, never launch a DCC or run scene scripts.
mod mesh;
mod motion;
mod play;
mod place;
mod eye;
mod room;
mod folder;
mod smooth;
mod texture;
mod fbx;
mod gltf;
mod raster;
mod ogawa;
mod ply;
mod cloud;
mod splat;
mod volume;
mod blend;
pub(crate) mod measure;
#[cfg(test)]
mod tests;

use std::{io::Read, path::Path, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering::Relaxed}}, time::{Duration, Instant}};
use gpui::*;
use rf_ui::{Icon, IconName as L, h_flex, v_flex};
use crate::{look::viewer::{Prepared, Probe, Viewer, looks_like_text}, t};
use rf_win::thumbs::Bgra;
use super::image::render_image_owned;
use cloud::Cloud;
use mesh::{Mesh, TooLarge};
use motion::{Motion, Moving};
use play::Play;
use eye::Eye;
use raster::{Camera, Canvas, Quality};
use splat::Splats;

fn thumbnail(data: &[u8]) -> Option<Bgra> {
    if !data.starts_with(b"BLENDER") { return None; }
    let size = match data.get(7)? { b'_' => 20, b'-' => 24, b'1' => 32, _ => return None };
    // TEST precedes the scene blocks. Check the dimensions before allocating.
    for (at, code) in data.windows(4).take(1<<20).enumerate() {
        if code != b"TEST" { continue; }
        let start = at+size;
        let w = mesh::u32_at(data,start).ok()?;
        let h = mesh::u32_at(data,start+4).ok()?;
        if !(1..=2048).contains(&w) || !(1..=2048).contains(&h) { continue; }
        let bytes = data.get(start+8..start+8+(w*h*4) as usize)?;
        let mut pixels = Vec::with_capacity(bytes.len());
        for row in bytes.rchunks_exact(w as usize*4) {
            for p in row.chunks_exact(4) { pixels.extend_from_slice(&[p[2],p[1],p[0],p[3]]); }
        }
        return Some(Bgra { width: w, height: h, data: pixels });
    }
    None
}

/// The picture that Blender saves at the beginning of a file.
fn saved(path: &Path) -> anyhow::Result<Bgra> {
    use std::io::{BufRead, BufReader};
    let mut input = BufReader::with_capacity(ply::HEAD,std::fs::File::open(path)?);
    let head = input.fill_buf()?;
    let mut stream: Box<dyn Read> = if head.starts_with(&[0x28,0xb5,0x2f,0xfd]) {
        let mut decoder = zstd::stream::read::Decoder::with_buffer(input)?;
        decoder.window_log_max(26)?;
        Box::new(decoder)
    } else if head.starts_with(&[0x1f,0x8b]) {
        Box::new(flate2::read::GzDecoder::new(input))
    } else { Box::new(input) };
    let mut bytes = Vec::new();
    stream.by_ref().take(18<<20).read_to_end(&mut bytes)?;
    thumbnail(&bytes).ok_or_else(|| anyhow::anyhow!("TEST"))
}

/// The most bytes read from a model.
const FILE: u64 = 512 << 20;

/// Piece by piece: a slow disk does not keep a closed preview at work. `size`: what the file says it has.
fn read_all(mut from: impl Read, size: u64, most: u64, closed: &AtomicBool) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(size.min(most) as usize);
    loop {
        anyhow::ensure!(!closed.load(Relaxed), "closed");
        let piece = (most-bytes.len() as u64).min(4<<20);
        if from.by_ref().take(piece).read_to_end(&mut bytes)? == 0 { return Ok(bytes); }
    }
}

/// (A mesh in whose file something moves comes with the file: the motion is read from it later.)
enum Asset { Geometry(Mesh, Option<Vec<u8>>), Cloud(Cloud), Splats(Splats), Scene(blend::Scene), Volume(Sparse) }

/// What an OpenVDB file shows, what the window says about it, and whether a better picture is still to come.
struct Sparse { thing: Option<Thing>, status: String, quick: bool }

/// An OpenVDB file. `quick`: of a large cloud only its shape, which is there at once.
fn sparse(path: &Path, quality: &Quality, quick: bool, closed: &Arc<AtomicBool>) -> anyhow::Result<Sparse> {
    // (as fine as the pictures of a model: both say how much detail is worth the memory)
    let side = quality.texture.min(4096) as usize;
    let limits = volume::Limits { cells: (side*side*12).clamp(2_000_000, 100_000_000), triangles: quality.triangles };
    let v = volume::open(path, limits, quick, closed).map_err(|e| if e.is::<volume::vdb::TooLarge>() { TooLarge.into() } else { e })?;
    let mut status = v.names.iter().take(6).map(|n| n.chars().take(40).collect::<String>()).collect::<Vec<_>>().join(", ");
    if v.names.len() > 6 { status += ", …"; }
    if v.active > 0 { status += &format!(" • {} × {} × {} • {}", v.size[0], v.size[1], v.size[2], t!("{n} aktif voksel").replace("{n}",&v.active.to_string())); }
    if v.quick { status += " • "; status += t!("İlk görünüm: değerler okunuyor…"); }
    else if v.reduced() > 1 { status += " • "; status += &t!("Çözünürlüğün 1/{n} kadarı gösteriliyor").replace("{n}",&v.reduced().to_string()); }
    if v.straightened { status += " • "; status += t!("Kamera biçimli ızgara düz gösteriliyor"); }
    if v.broken() { status += " • "; status += t!("Dosyanın bir kısmı okunamadı"); }
    let (z_up, quick) = (v.z_up, v.quick);
    let thing = match v.shown {
        volume::Shown::Fog(fog) => Some(Thing::Fog(Arc::new(fog), status.clone().into())),
        volume::Shown::Surface(volume::surface::Surface { mut triangles, mut normals, .. }) => {
            if z_up { for p in triangles.iter_mut().chain(&mut normals).flatten() { *p = [p[0],p[2],-p[1]]; } }
            Some(Thing::Mesh(Arc::new(Mesh::of(triangles, normals, closed.clone(), quality.triangles)?)))
        }
        volume::Shown::Nothing => { if v.active == 0 { status += " • "; status += t!("Burada gösterilebilecek bir şey yok"); } None }
    };
    Ok(Sparse { thing, status, quick })
}

/// Files that hold Gaussian splats.
fn is_splat(ext: &str, head: &[u8]) -> bool {
    match ext { "ply" => splat::is_splat(head), "splat" | "spz" => true, _ => false }
}

/// Files that hold points and nothing else. (A las can also be the log of a borehole, and a pcd a Photo CD.)
fn is_cloud(ext: &str, head: &[u8]) -> bool {
    match ext { "ply" => cloud::is_cloud(head), "las" => head.starts_with(b"LASF"), "pcd" => head.windows(6).any(|w| w == b"FIELDS"), "xyz" | "pts" => cloud::is_list(head), _ => false }
}

fn read(path: &Path, ext: &str, closed: Arc<AtomicBool>, quality: &Quality) -> anyhow::Result<Asset> {
    use std::io::{BufRead, BufReader};
    // (of any size: it is read piece by piece)
    if ext == "vdb" { return Ok(Asset::Volume(sparse(path,quality,true,&closed)?)); }
    if ext == "blend" { return Ok(Asset::Scene(blend::open(path,&closed,quality.triangles)?)); }
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut input = BufReader::with_capacity(ply::HEAD,file);
    // (of any size: only a part of a very large one is kept)
    if is_splat(ext, input.fill_buf()?) { return Ok(Asset::Splats(Splats::open(path,ext,&closed)?)); }
    if is_cloud(ext, input.fill_buf()?) { return Ok(Asset::Cloud(Cloud::open(path,ext,&closed,None)?)); }
    anyhow::ensure!(size <= FILE, TooLarge);
    let bytes = read_all(input,size,FILE,&closed)?;
    let mesh = Mesh::read(path,ext,&bytes,closed,quality.triangles)?;
    let moves = mesh.shown.is_some();
    Ok(Asset::Geometry(mesh, moves.then_some(bytes)))
}

/// The same model as `mesh` with what moves in it, or `None` if nothing does. `bytes`: its file.
fn moving(mesh: &Mesh, path: &Path, ext: &str, bytes: Vec<u8>, quality: &Quality) -> anyhow::Result<Option<Moving>> {
    let mut room = room::Room::of(motion::ROOM);
    let shown = mesh.shown.as_deref().unwrap_or_default();
    let count = mesh.triangles.len();
    let motion: Option<Motion> = match ext {
        "fbx" => fbx::motion::read(&bytes, shown, count, &mesh.closed, &mut room)?,
        _ => gltf::motion::read(path, &bytes, shown, count, &mesh.closed, &mut room)?,
    };
    drop(bytes);
    motion.map(|m| Moving::of(m, mesh, quality, &mut room)).transpose()
}

#[derive(Default)]
pub struct ModelViewer(Option<Entity<Model>>);

impl Viewer for ModelViewer {
    fn name(&self) -> &'static str { "model" }
    fn priority(&self) -> i32 { 2 }
    fn can_handle(&self, f: &Probe) -> bool {
        // (an obj that is not text comes from a compiler, and an abc that is text is sheet music)
        let text = looks_like_text(&f.head);
        if f.ext == "obj" && !text || f.ext == "abc" && text { return false; }
        // (a list of atoms has the same ending as a list of points, and stays a text)
        // (a usd that is not text stays with F3D, `crate::f3d`)
        f.is_file() && !f.head.starts_with(b"PXR-USDC") && (matches!(f.ext.as_str(),"obj"|"ply"|"stl"|"fbx"|"gltf"|"glb"|"usd"|"usda"|"abc"|"blend") || f.ext == "vdb" && f.head.starts_with(b" BDV") || is_splat(&f.ext,&f.head) || is_cloud(&f.ext,&f.head))
    }
    fn prepare(&mut self, f: &Probe, cx: &mut App) -> Prepared {
        let (path, ext) = (f.path.clone(), f.ext.clone());
        let quality = Quality::from(crate::look::config::get(cx).model_quality());
        self.0 = Some(cx.new(|cx| {
            let closed = Arc::new(AtomicBool::new(false));
            let stop = closed.clone();
            let work = cx.background_spawn({ let (path, ext) = (path.clone(), ext.clone()); async move { read(&path,&ext,stop,&quality) } });
            if ext == "blend" { Model::first_picture(path.clone(), cx); }
            let stop = closed.clone();
            cx.spawn(async move |this: WeakEntity<Model>, cx| {
                let result = work.await;
                let _ = this.update(cx, |v, cx| {
                    match result {
                        Ok(Asset::Geometry(mesh, bytes)) => {
                            v.status = format!("{} {}", mesh.triangles.len(), t!("üçgen"));
                            let mesh = Arc::new(mesh);
                            v.thing = Some(Thing::Mesh(mesh.clone()));
                            v.awaited = bytes.is_some();
                            v.draw(cx);
                            if let Some(bytes) = bytes {
                                let (mesh, path, ext) = (mesh.clone(), path.clone(), ext.clone());
                                v.set_moving(cx.background_spawn(async move { moving(&mesh, &path, &ext, bytes, &quality) }), cx);
                            }
                            let work = cx.background_spawn(async move { mesh.finish(&quality).then_some(Thing::Mesh(mesh)) });
                            v.finish(work, cx);
                        }
                        Ok(Asset::Cloud(cloud)) => {
                            v.status = points(&cloud);
                            let cloud = Arc::new(cloud);
                            v.thing = Some(Thing::Cloud(cloud.clone()));
                            v.draw(cx);
                            if cloud.partial {
                                let work = cx.background_spawn(async move { Cloud::open(&path,&ext,&stop,Some(&cloud)).ok().map(|c| Thing::Cloud(Arc::new(c))) });
                                v.finish(work, cx);
                            }
                        }
                        Ok(Asset::Splats(splats)) => {
                            v.status = if splats.shown() >= splats.all { format!("{} {}", splats.all, t!("splat")) }
                                else { t!("{all} splatın {shown} tanesi gösteriliyor").replace("{all}",&splats.all.to_string()).replace("{shown}",&splats.shown().to_string()) };
                            v.thing = Some(Thing::Splats(Arc::new(splats)));
                            v.draw(cx);
                        }
                        Ok(Asset::Volume(Sparse { thing, status, quick })) => {
                            v.status = status;
                            v.thing = thing;
                            v.draw(cx);
                            if quick && let Some(Thing::Fog(shape,_)) = v.thing.clone() {
                                let work = cx.background_spawn(async move { match sparse(&path,&quality,false,&stop) {
                                    Ok(s) => s.thing,
                                    // (the shape stays, and the window no longer promises more)
                                    Err(_) => Some(Thing::Fog(shape, t!("Dosyanın bir kısmı okunamadı").into())),
                                } });
                                v.finish(work, cx);
                            }
                        }
                        Ok(Asset::Scene(blend::Scene { mesh, left_out, broken, missing, scant, eye })) => {
                            v.status = format!("{} {}", mesh.triangles.len(), t!("üçgen"));
                            if !missing.is_empty() {
                                let list: Vec<&str> = missing.into_iter().map(name_of).collect();
                                v.missing = Some(t!("Gösterilmeyen: {list}").replace("{list}",&list.join(", ")).into());
                            }
                            if !left_out.is_empty() {
                                let more = if left_out.len() > 3 { ", …" } else { "" };
                                v.status += " • ";
                                v.status += &t!("Değiştiricilerden önce: {list}").replace("{list}",&(left_out[..left_out.len().min(3)].join(", ")+more));
                            }
                            if broken { v.status += " • "; v.status += t!("Dosyanın bir kısmı okunamadı"); }
                            let mesh = Arc::new(mesh);
                            v.thing = Some(Thing::Mesh(mesh.clone()));
                            // (somebody chose this view, and the picture that the file has of itself is often the same one)
                            v.eye = eye;
                            (v.scant, v.instead) = (scant, scant);
                            v.look_through(eye.is_some());
                            v.draw(cx);
                            let work = cx.background_spawn(async move { mesh.finish(&quality).then_some(Thing::Mesh(mesh)) });
                            v.finish(work, cx);
                        }
                        // (a saved picture stays, or is still to come, and the window says why there is no more)
                        Err(e) => {
                            v.failed = Some(e.is::<TooLarge>());
                            v.say_why();
                        }
                    }
                    cx.notify();
                });
            }).detach();
            let ends = closed.clone();
            cx.on_release(move |v: &mut Model, cx| {
                closed.store(true,Relaxed);
                for image in [v.image.take(), v.saved.take()].into_iter().flatten() { cx.drop_image(image,None); }
            }).detach();
            Model { status: t!("Yükleniyor…").into(), part: 1., quality, closed: ends, ..Default::default() }
        }));
        let mut p = Prepared::new((860.,660.), super::file_name(&f.path));
        p.drag_by_body = false;
        p
    }
    fn render(&mut self, _: &mut Window, _: &mut App) -> AnyElement {
        self.0.as_ref().map_or_else(|| div().into_any_element(), |v| v.clone().into_any_element())
    }
    fn keys(&self, cx: &App) -> Vec<&'static str> {
        // (Home and End stay the list's own when the keys come from there)
        if self.0.as_ref().is_some_and(|v| v.read(cx).play.is_some()) { vec!["k"] } else { Vec::new() }
    }
    fn on_key(&mut self, key: &str, mods: &Modifiers, _: &mut Window, cx: &mut App) -> bool {
        !mods.modified() && self.0.as_ref().is_some_and(|v| v.update(cx, |v, cx| v.key(key,cx)))
    }
    fn cleanup(&mut self) { self.0 = None; }
}

/// What a picture may take while the model turns, in seconds: 60 a second.
const FRAME: f32 = 0.016;
/// Most models are there before this, and the picture that the file has of itself would only flash. Once it is shown, it stays as long
/// again, for the same reason.
const SOON: Duration = Duration::from_millis(300);
/// The model stands still: time for the full picture.
const STILL: Duration = Duration::from_millis(100);

/// What is drawn.
#[derive(Clone)]
enum Thing { Mesh(Arc<Mesh>), Moving(Arc<Mutex<Moving>>), Cloud(Arc<Cloud>), Splats(Arc<Splats>), Fog(Arc<volume::fog::Fog>, SharedString) }

/// How many points are drawn, and of how many.
fn points(cloud: &Cloud) -> String {
    if cloud.shown >= cloud.all { return format!("{} {}", cloud.shown, t!("nokta")); }
    t!("{all} noktanın {shown} tanesi gösteriliyor").replace("{all}",&cloud.all.to_string()).replace("{shown}",&cloud.shown.to_string())
}

/// What a scene shows and the preview does not.
fn name_of(kind: blend::More) -> &'static str {
    use blend::More::*;
    match kind {
        Nodes => "Geometry Nodes",
        Particles => t!("parçacıklar"),
        Hair => t!("saç"),
        Curves => t!("eğriler"),
        Surfaces => t!("eğri yüzeyler"),
        Text => t!("metinler"),
        Metaballs => t!("metaball nesneleri"),
        Pencil => "Grease Pencil",
        Points => t!("nokta bulutları"),
        Volumes => t!("hacimler"),
        Copies => t!("tekrarlanan nesneler"),
        Elsewhere => t!("başka dosyalardaki nesneler"),
    }
}

/// So many points are drawn at first while a cloud turns; then as many as there is time for.
const POINTS: f32 = 1_500_000.;

#[derive(Default)]
struct Model {
    status: String,
    thing: Option<Thing>,
    camera: Camera,
    /// What the scene shows and the preview does not, for whoever asks.
    missing: Option<SharedString>,
    /// The camera of the scene, and whether the picture is what it sees.
    eye: Option<Eye>,
    through: bool,
    drag: Option<Point<Pixels>>,
    busy: bool,
    /// In the screen's pixels, known once the window is laid out.
    size: (usize, usize),
    incomplete: bool,
    canvas: Canvas,
    /// How much of the width and height is drawn while the model turns.
    part: f32,
    /// Waits until the model has stopped turning.
    still: Option<Task<()>>,
    quality: Quality,
    closed: Arc<AtomicBool>,
    /// Its pictures came after the last drawing began.
    changed: bool,
    image: Option<Arc<RenderImage>>,
    /// The picture that the file has of itself, shown until there is one of the model.
    saved: Option<Arc<RenderImage>>,
    /// Whether the file has one is known.
    asked: bool,
    /// There is hardly a model without what is missing, and so that picture is shown instead of it for now.
    scant: bool,
    instead: bool,
    /// It is time to show that one.
    waited: bool,
    /// It has only just come, so the model waits.
    held: bool,
    /// No model will come; true if it is too large.
    failed: Option<bool>,
    /// The time of a model that moves.
    play: Option<Play>,
    /// Its motion is still being read. The bar for the time has its place from the first picture on, so that the model keeps its size.
    awaited: bool,
    /// While it moves: there is time for smooth edges too.
    smooth: bool,
}

impl Model {
    /// The picture that a file has of itself is there long before a large model is read.
    fn first_picture(path: std::path::PathBuf, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async move { saved(&path).ok().and_then(render_image_owned) });
        let wait = cx.background_executor().timer(SOON);
        cx.spawn(async move |this, cx| {
            let picture = work.await;
            let ready = this.update(cx, |v, cx| {
                v.asked = true;
                v.saved = picture;
                v.say_why();
                cx.notify();
                v.saved.is_some()
            });
            if !ready.unwrap_or(false) { return; }
            wait.await;
            let _ = this.update(cx, |v, cx| {
                v.waited = true;
                v.held = v.image.is_none();
                if v.thing.is_none() && v.failed.is_none() { v.status = t!("Kaydedilmiş önizleme, model okunuyor…").into(); }
                cx.notify();
            });
            cx.background_executor().timer(SOON).await;
            let _ = this.update(cx, |v, cx| { v.held = false; cx.notify(); });
        }).detach();
    }

    /// The picture that the file has of itself is shown, or awaited, although there is a model.
    fn shows_saved(&self) -> bool { self.instead && (self.saved.is_some() || !self.asked) }

    /// Through the scene's camera, or from outside with all of the model in the picture.
    fn look_through(&mut self, through: bool) {
        self.through = through;
        self.first_view();
    }

    /// Whether the picture is exactly what the scene's camera sees, and nobody has turned it or come nearer since.
    fn as_filmed(&self) -> bool { self.through && self.camera == Camera { wire: self.camera.wire, ..Eye::START } }

    fn first_view(&mut self) {
        self.camera = if self.through { Camera { wire: self.camera.wire, ..Eye::START } } else { self.camera.first_view() };
    }

    fn say_why(&mut self) {
        self.status = match self.failed {
            None => return,
            Some(true) => t!("Model önizleme için çok büyük"),
            Some(false) if self.saved.is_some() => t!("Kaydedilmiş önizleme"),
            Some(false) => t!("Okunabilir bir ağ veya önizleme bulunamadı"),
        }.into();
    }

    fn draw(&mut self, cx: &mut Context<Self>) {
        // (the size comes with the first layout, and with it the first picture)
        if self.busy || self.size == (0,0) { return; }
        let Some(thing) = self.thing.clone() else { return };
        self.still = None;
        // (the first picture has nothing to keep up with)
        self.paint(thing, self.image.is_none(), cx);
    }

    /// The model is shown first; its pictures and rounded shapes, or the rest of the points, come when they are ready.
    fn finish(&mut self, work: Task<Option<Thing>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let Some(thing) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                // (the model that moves shares its pictures with this one, which has done its work)
                let thing = v.thing.take_if(|now| matches!(now,Thing::Moving(_))).unwrap_or(thing);
                match &thing {
                    Thing::Cloud(cloud) => v.status = points(cloud),
                    Thing::Fog(_, status) => v.status = status.to_string(),
                    _ => {}
                }
                v.thing = Some(thing);
                v.changed = true;
                v.dress(cx);
            });
        }).detach();
    }

    /// The motion comes after the model is shown, in the place of the model that stands still.
    fn set_moving(&mut self, work: Task<anyhow::Result<Option<Moving>>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |v, cx| {
                v.awaited = false;
                match result {
                    Ok(None) => {}
                    Ok(Some(moving)) => {
                        let play = Play::new(moving.motion.takes.clone(), moving.motion.rate);
                        v.thing = Some(Thing::Moving(Arc::new(Mutex::new(moving))));
                        v.changed = true;
                        v.plays(play, cx);
                    }
                    Err(e) => {
                        v.status += " • ";
                        v.status += if e.is::<TooLarge>() { t!("Hareketi önizleme için çok büyük, model duruyor") } else { t!("Hareketi okunamadı, model duruyor") };
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    /// What [`Play::moment`] says, if the model can move.
    fn moment(&self) -> Option<(usize, f64, f32)> { self.play.as_ref().map(Play::moment) }

    /// Draws what has just come at full quality, so a model that stands still does not blink.
    fn dress(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.size == (0,0) || !std::mem::take(&mut self.changed) { return; }
        let Some(thing) = self.thing.clone() else { return };
        self.still = None;
        self.paint(thing, self.drag.is_none(), cx);
    }

    /// While the model turns, a plain picture; once it stands still, the same one with smooth edges.
    fn paint(&mut self, thing: Thing, fine: bool, cx: &mut Context<Self>) {
        self.busy = true;
        let (cam, size, mut quality) = (self.camera, self.size, self.quality);
        let eye = self.eye.filter(|_| self.through);
        let (moment, moves) = (self.moment(), self.play.as_ref().is_some_and(Play::moves));
        // (while the model moves by itself, there is the time until the next picture; half of it, as other programs want some too)
        let time = self.play.as_ref().filter(|p| p.moves() && self.drag.is_none()).map_or(FRAME, |p| (p.time()*0.5).max(FRAME));
        let fine = if moves { self.smooth } else { fine };
        // (a very large window is sharp enough without, and four times its pixels would take 100 MB)
        if size.0*size.1 > 2_500_000 { quality.samples = 1; }
        // a picture that takes too long is made smaller while the model turns
        let part = if fine { 1. } else { self.part };
        let mut canvas = std::mem::take(&mut self.canvas);
        let closed = self.closed.clone();
        let task = cx.background_spawn({
            async move {
                let began = Instant::now();
                let picture = match thing {
                    Thing::Mesh(mesh) => raster::through(&mesh,eye.as_ref(),cam,(size.0 as f32*part) as usize,(size.1 as f32*part) as usize,fine,&quality,&mut canvas),
                    Thing::Moving(moving) => {
                        let mut moving = moving.lock().unwrap();
                        let shown = moment.map_or(Ok(()), |(take,time,near)| moving.show(take,time,near));
                        if let Err(e) = shown { log::debug!("3D motion: {e:#}"); }
                        raster::through(&moving.mesh,eye.as_ref(),cam,(size.0 as f32*part) as usize,(size.1 as f32*part) as usize,fine,&quality,&mut canvas)
                    }
                    // (fewer points are quicker, fewer pixels hardly)
                    Thing::Cloud(cloud) => cloud.draw(cam,size.0,size.1,fine,&quality,(POINTS*part*part*part) as usize,&mut canvas),
                    // (while it turns the most visible ones, on fewer pixels)
                    Thing::Splats(splats) => splats.draw(cam,(size.0 as f32*part) as usize,(size.1 as f32*part) as usize,if fine { 1. } else { part*part*0.5 },&closed),
                    // (smoke is soft: more pixels than these only take longer)
                    Thing::Fog(fog,_) => {
                        let part = if fine { (1_000_000./(size.0*size.1) as f32).sqrt().min(1.) } else { part*(400_000./(size.0*size.1) as f32).sqrt().min(1.) };
                        let (w, h) = (((size.0 as f32*part) as usize).max(1), ((size.1 as f32*part) as usize).max(1));
                        let data = fog.draw((cam.yaw,cam.pitch,cam.zoom),w,h,fine,if quality.samples > 1 { 400. } else { 200. },&closed);
                        raster::Picture { image: Bgra { width: w as u32, height: h as u32, data }, incomplete: false }
                    }
                };
                (render_image_owned(picture.image), picture.incomplete, canvas, began.elapsed())
            }
        });
        cx.spawn(async move |this, cx| {
            let (image, incomplete, canvas, took) = task.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(old) = v.image.take() { cx.drop_image(old,None); }
                v.image = image;
                v.incomplete = incomplete;
                v.canvas = canvas;
                v.busy = false;
                crate::look::trace::mark("3D");
                cx.notify();
                if cam != v.camera || eye.is_some() != v.through || size != v.size || moment != v.moment() { v.changed = false; v.draw(cx); } else { v.dress(cx); }
                let took = took.as_secs_f32().max(0.001);
                // (smooth edges take about four times as long)
                if moves { v.smooth = if fine { took < time } else { v.part >= 1. && took*6. < time }; }
                if fine { return; }
                // half as many pixels take about half the time, so the side goes with the root
                v.part = (v.part*(time/took).sqrt().clamp(0.7,1.2)).clamp(0.5,1.);
                if v.busy || v.play.as_ref().is_some_and(Play::moves) { return; }
                v.still = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(STILL).await;
                    let _ = this.update(cx, |v, cx| if !v.busy && let Some(thing) = v.thing.clone() { v.paint(thing, true, cx); });
                }));
            });
        }).detach();
    }
}

impl Render for Model {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut scene = div().id("geometry").w_full().flex_1().min_h_0().flex().items_center().justify_center()
            .on_mouse_down(MouseButton::Left, cx.listener(|v, e: &MouseDownEvent, _, cx| {
                if v.shows_saved() { return; }
                if e.click_count == 2 { v.first_view(); v.draw(cx); }
                v.drag = Some(e.position);
            }))
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button != Some(MouseButton::Left) || v.shows_saved() { v.drag = None; return; }
                if let Some(p) = v.drag.replace(e.position) {
                    v.camera.yaw += f32::from(e.position.x-p.x)*0.012;
                    v.camera.pitch += f32::from(e.position.y-p.y)*0.012;
                    v.draw(cx);
                }
            }))
            .on_scroll(cx.listener(|v, e: &ScrollEvent, _, cx| {
                if v.shows_saved() { return; }
                let n = match e.delta { ScrollDelta::Pixels(p) => f32::from(p.y)/100., ScrollDelta::Lines(p) => p.y/3. };
                v.camera.zoom = (v.camera.zoom * 1.15f32.powf(n)).clamp(0.1,8.);
                v.draw(cx);
            }));
        let me = cx.entity().downgrade();
        scene = scene.relative().child(canvas(move |b, window, cx| {
            // a 4K window has more pixels than a preview needs: above 1440p the picture is stretched
            let (w, h) = (f32::from(b.size.width)*window.scale_factor(), f32::from(b.size.height)*window.scale_factor());
            let k = (3_700_000./(w*h).max(1.)).sqrt().min(1.);
            let size = ((w*k) as usize, (h*k) as usize);
            let _ = me.update(cx, |v, cx| if size.0 > 0 && size.1 > 0 && v.size != size { v.size = size; v.draw(cx); });
        }, |_, _, _, _| {}).absolute().size_full());
        let saved = self.saved.as_ref().filter(|_| self.waited || self.failed.is_some());
        if self.shows_saved() {
            // (it is small, and larger than this it would only be a blur)
            const LARGER: f32 = 3.;
            scene = scene.children(self.saved.as_ref().map(|image| {
                let size = image.size(0);
                img(image.clone()).size_full().max_w(px(size.width.0 as f32*LARGER)).max_h(px(size.height.0 as f32*LARGER)).object_fit(ObjectFit::Contain)
            }));
        } else if let Some(image) = saved.filter(|_| self.held).or(self.image.as_ref()).or(saved) {
            scene = scene.child(img(image.clone()).size_full().object_fit(ObjectFit::Contain));
        } else if self.thing.is_none() { scene = scene.child(self.status.clone()); }
        let mut bar = h_flex().w_full().px_4().py_2().gap_3().bg(rgb(0x202833)).text_xs()
            // (in a narrow window the texts are cut short, and never the buttons)
            .child(div().min_w_0().truncate().child(if self.shows_saved() { t!("Kaydedilmiş önizleme").to_string() } else { self.status.clone() }));
        if let Some(missing) = self.missing.clone() {
            bar = bar.child(div().id("missing").flex_none().child(t!("Sahnenin bir kısmı gösterilmiyor")).tooltip(move |_, cx| rf_ui::tooltip::text(missing.clone(), cx)));
        }
        let switch = (self.scant && self.saved.is_some()).then(|| div().id("saved").flex_none().cursor_pointer().text_color(rgb(0xe3eaf2))
            .child(if self.instead { t!("Modeli göster") } else { t!("Kaydedilmiş önizleme") })
            .on_click(cx.listener(|v, _, _, cx| { v.instead = !v.instead; cx.notify(); })));
        if self.incomplete { bar = bar.child(t!("Çok yoğun: modelin bir kısmı çizilmedi")); }
        if let Some(thing) = self.thing.as_ref().filter(|_| !self.shows_saved()) {
            let mesh = matches!(thing,Thing::Mesh(_) | Thing::Moving(_));
            bar = bar.child(div().flex_1().min_w_0().truncate().text_color(rgb(0xb6c8dc)).child(t!("Döndürmek için sürükleyin • Yakınlaştırmak için kaydırın")))
                .children(switch)
                .children(self.eye.map(|_| h_flex().id("camera").flex_none().gap_1().cursor_pointer()
                    .text_color(if self.as_filmed() { rgb(0x85d6ff) } else { rgb(0xe3eaf2) })
                    .child(Icon::new(L::Camera).size(px(16.))).child(t!("Kamera"))
                    .on_click(cx.listener(|v, _, _, cx| { v.look_through(!v.as_filmed()); v.draw(cx); }))))
                .children(mesh.then(|| h_flex().id("wire").flex_none().gap_1().cursor_pointer()
                    .text_color(if self.camera.wire { rgb(0x85d6ff) } else { rgb(0xe3eaf2) })
                    .child(Icon::new(L::Grid2x2).size(px(16.))).child(t!("Tel kafes"))
                    .on_click(cx.listener(|v, _, _, cx| { v.camera.wire = !v.camera.wire; v.draw(cx); }))))
                .child(div().id("reset").flex_none().cursor_pointer().child(Icon::new(L::RotateCcw).size(px(16.)))
                    .on_click(cx.listener(|v, _, _, cx| { v.first_view(); v.draw(cx); })));
        } else { bar = bar.child(div().flex_1()).children(switch); }
        v_flex().size_full().bg(rgb(0x131a24)).text_color(white()).child(scene).children(self.time_bar(cx)).child(bar)
    }
}
