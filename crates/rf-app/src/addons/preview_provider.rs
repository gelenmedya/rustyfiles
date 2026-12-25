//! PreviewProvider v1. One private child for the user's chosen add-on.
//! Only the selected path crosses the boundary, after a local-file check.
//! The pane drops interest without waiting for a process, disk or socket.

use parking_lot::Mutex;
use rf_win::preview_files::{SessionDir, local, random_hex};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::os::windows::{fs::MetadataExt, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering}, mpsc};
use std::time::{Duration, Instant};

const MAX_BODY: u64 = 65536;
const MAX_IMAGE: u64 = 16 * 1024 * 1024;
const START: Duration = Duration::from_secs(3);
const WAIT: Duration = Duration::from_millis(250);
static SERVICE: Mutex<Option<Arc<Session>>> = Mutex::new(None);
static EPOCH: AtomicU64 = AtomicU64::new(0);
static CALL: AtomicU64 = AtomicU64::new(0);

pub fn epoch() -> u64 { EPOCH.load(Ordering::Acquire) }

// Ordinary add-ons never need this lock. Exclude launches only while a
// provider's files and installed.json are being replaced.
pub fn changing(id: &str) -> Option<impl Drop> {
    super::installed(id)?.preview_provider?;
    let mut slot = SERVICE.lock();
    if slot.as_ref().is_some_and(|s| s.id == id) {
        EPOCH.fetch_add(1, Ordering::AcqRel);
        if let Some(old) = slot.take() { old.stop(); }
    }
    Some(slot)
}

pub fn shutdown() {
    let old = EPOCH.fetch_add(1, Ordering::AcqRel);
    std::thread::spawn(move || stop_through(old));
}

fn session_root() -> Option<PathBuf> {
    Some(crate::settings::local_data_dir()?.join("preview-sessions"))
}

pub fn clean_sessions() {
    if let Some(root) = session_root() { rf_win::preview_files::clean_sessions(&root); }
}

pub fn after_run() {
    // A detached cleanup can be cut off as soon as main returns.
    stop_through(EPOCH.fetch_add(1, Ordering::AcqRel));
}

fn stop_through(old: u64) {
    let mut slot = SERVICE.lock();
    if slot.as_ref().is_some_and(|s| s.epoch <= old) && let Some(s) = slot.take() { s.stop(); }
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        self.0.stdin.take();
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            if let Ok(Some(_)) = self.0.try_wait() { return; }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Session {
    id: String,
    exe: PathBuf,
    epoch: u64,
    process: Mutex<Option<Process>>,
    cache: SessionDir,
    agent: ureq::Agent,
    endpoint: String,
    auth: String,
}

impl Session {
    fn stop(&self) { self.process.lock().take(); }

    fn running(&self) -> bool {
        self.process.lock().as_mut().is_some_and(|p| matches!(p.0.try_wait(), Ok(None)))
    }

    fn start(id: &str, exe: PathBuf, root: &Path, epoch: u64) -> Option<Self> {
        let end = Instant::now() + START;
        let cache = SessionDir::create(root)?;
        let session = cache.path().file_name()?.to_str()?;
        let token = random_hex(32)?;
        let init = json!({"protocolMajor":1, "session":session, "token":token, "cacheDir":cache.path()});
        let init = format!("{init}\n");
        if init.len() as u64 > MAX_BODY { return None; }
        let mut process = Process(Command::new(&exe).arg("preview-provider")
            .creation_flags(0x08000000).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?);
        // The child can stall on either pipe. Keep both operations inside
        // the handshake timeout, returning stdin to hold the session open.
        let mut input = process.0.stdin.take()?;
        let out = process.0.stdout.take()?;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            let mut line = Vec::new();
            if input.write_all(init.as_bytes()).is_ok()
                && BufReader::new(out).take(MAX_BODY + 1).read_until(b'\n', &mut line).is_ok()
                && line.len() <= MAX_BODY as usize && line.last() == Some(&b'\n')
            {
                let _ = tx.send((line, input));
            }
        }).ok()?;
        let (line, input) = rx.recv_timeout(end.checked_duration_since(Instant::now())?).ok()?;
        process.0.stdin = Some(input);
        let hello: Value = serde_json::from_slice(&line).ok()?;
        if hello["session"] != session || hello["protocolMajor"] != 1 { return None; }
        let port = u16::try_from(hello["port"].as_u64()?).ok()?;
        if port == 0 { return None; }
        let client = Self {
            id: id.to_owned(), exe, epoch, process: Mutex::new(Some(process)), cache,
            agent: ureq::Agent::config_builder().proxy(None).max_redirects(0).build().into(),
            endpoint: format!("http://127.0.0.1:{port}/rpc"), auth: format!("Bearer {token}"),
        };
        let caps = client.call("capabilities", json!({"protocolMajor":1}), end)?;
        (caps["protocolMajor"] == 1 && !caps["version"].as_str()?.is_empty()
            && caps["formats"].as_array()?.iter().any(|f| f == "image/jpeg")).then_some(client)
    }

    fn call(&self, method: &str, params: Value, end: Instant) -> Option<Value> {
        let id = format!("call-{}", CALL.fetch_add(1, Ordering::Relaxed));
        let body = json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}).to_string();
        if body.len() as u64 > MAX_BODY { return None; }
        let timeout = end.checked_duration_since(Instant::now())?.min(Duration::from_millis(1500));
        let response = self.agent.post(&self.endpoint).config().timeout_global(Some(timeout)).build()
            .header("Authorization", &self.auth)
            .header("Content-Type", "application/json").header("Accept-Encoding", "identity")
            .send(body).ok()?;
        if response.status() != 200
            || !response.headers().get("Content-Type")?.to_str().ok()?.split(';').next()?.trim().eq_ignore_ascii_case("application/json")
        { return None; }
        let data = response.into_body().into_with_config().limit(MAX_BODY).read_to_vec().ok()?;
        let reply: Value = serde_json::from_slice(&data).ok()?;
        if reply["jsonrpc"] != "2.0" || reply["id"] != id || reply.get("error").is_some() { return None; }
        reply.get("result").cloned()
    }

    fn preview(&self, path: &Path, pane: u64, seq: u64, cancelled: &AtomicBool, end: Instant) -> Option<image::RgbaImage> {
        let ticket = random_hex(16)?;
        let mut params = json!({"pane":pane.to_string(), "seq":seq, "ticket":ticket});
        let cancel = params.clone();
        params["path"] = json!(path.to_str()?);
        params["mode"] = json!("static");
        params["formats"] = json!(["image/jpeg"]);

        if cancelled.load(Ordering::Acquire) || self.epoch != epoch() { return None; }
        let result = (|| {
            if self.call("preview.submit", params, end)?["accepted"] != true { return None; }
            let mut after = 0;
            while !cancelled.load(Ordering::Acquire) && epoch() == self.epoch && Instant::now() < end {
                let wait = json!({"ticket":ticket, "after":after, "waitMs":WAIT.as_millis()});
                let state = self.call("preview.wait", wait, end)?;
                if cancelled.load(Ordering::Acquire) || self.epoch != epoch() || Instant::now() >= end { return None; }
                match status(&state, &ticket, seq, after)? {
                    Status::Pending(rev) => after = rev,
                    Status::Ready(artifact) => return artifact.decode_jpeg(&self.cache.read(&artifact.relative_path, MAX_IMAGE)?),
                }
            }
            None
        })();
        let _ = self.call("preview.cancel", cancel, Instant::now() + WAIT);
        result
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Artifact {
    relative_path: String,
    format: String,
    width: u32,
    height: u32,
}

enum Status { Pending(u64), Ready(Artifact) }

fn status(v: &Value, ticket: &str, seq: u64, after: u64) -> Option<Status> {
    if v["ticket"] != ticket || v["seq"].as_u64()? != seq || seq > (1 << 53) - 1 { return None; }
    let rev = v["rev"].as_u64()?;
    if rev < after || rev > (1 << 53) - 1 { return None; }
    match v["state"].as_str()? {
        "queued" | "running" if v["final"] == false && v["artifact"].is_null() => Some(Status::Pending(rev)),
        "ready" if rev > after && v["final"] == true => {
            let a: Artifact = serde_json::from_value(v["artifact"].clone()).ok()?;
            if a.format != "image/jpeg" || !(1..=8192).contains(&a.width) || !(1..=8192).contains(&a.height)
                || u64::from(a.width) * u64::from(a.height) > MAX_IMAGE
                || !rf_win::preview_files::asset_name(&a.relative_path) || !a.relative_path.ends_with(".jpg")
            { return None; }
            Some(Status::Ready(a))
        }
        _ => None,
    }
}

impl Artifact {
    fn decode_jpeg(&self, bytes: &[u8]) -> Option<image::RgbaImage> {
        if !bytes.ends_with(&[0xff, 0xd9]) { return None; }
        let jpeg = image::ImageFormat::Jpeg;
        if image::ImageReader::with_format(Cursor::new(bytes), jpeg).into_dimensions().ok()? != (self.width, self.height) {
            return None;
        }
        Some(image::load_from_memory_with_format(bytes, jpeg).ok()?.into_rgba8())
    }
}

/// Resolve the installed version again for each selection. A previous
/// version's consent never enables new extensions or another add-on.
pub fn load(choice: &crate::settings::PreviewChoice, path: &Path, pane: u64, seq: u64, generation: u64, cancelled: &AtomicBool) -> Option<image::RgbaImage> {
    let end = Instant::now() + Duration::from_secs(8);
    let active = || !cancelled.load(Ordering::Acquire) && epoch() == generation && Instant::now() < end;
    let ext = path.extension()?.to_str()?;
    if !choice.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)) || !active() { return None; }
    let version = local(path)?;
    let session = {
        let mut slot = SERVICE.try_lock_until(end)?;
        if !active() { return None; }
        let id = &choice.id;
        let installed = super::installed(id)?;
        let provider = installed.preview_provider?;
        if !provider.matches(choice) || installed.exe != format!("{id}.exe") { return None; }
        let exe = super::dir_of(id)?.join(installed.version).join(installed.exe);
        if !exe.is_absolute() || std::fs::symlink_metadata(&exe).ok()?.file_attributes() & rf_core::attrs::REPARSE_POINT != 0 { return None; }
        if !slot.as_ref().is_some_and(|s| s.epoch == generation && s.id == *id && s.exe == exe && s.running()) {
            if let Some(old) = slot.take() { old.stop(); }
            let root = session_root()?;
            *slot = Some(Arc::new(Session::start(id, exe, &root, generation)?));
        }
        slot.clone()?
    };
    if !active() { return None; }
    let result = session.preview(path, pane, seq, cancelled, end)?;
    (active() && local(path)? == version).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a local preview add-on package and a matching RF_PREVIEW_SAMPLE"]
    fn a_local_package_can_supply_a_picture_and_release_it_on_removal() {
        use crate::addons;
        let env_path = |key| PathBuf::from(std::env::var_os(key).unwrap());
        let profile = env_path("RUSTYFILES_CONFIG_DIR");
        assert!(profile.is_absolute() && profile.file_name().unwrap().to_string_lossy().starts_with("rf-preview-test-"));
        assert_eq!(addons::root(), Some(profile.join("addons")));
        assert!(!profile.join("addons").exists());
        assert!(env_path("RUSTYFILES_ADDONS_MANIFEST").is_file());
        let manifest = addons::fetch_manifest().unwrap();
        let [info] = manifest.addons.as_slice() else { panic!("use a one-add-on local list") };
        assert!(Path::new(&info.file().unwrap().url).is_absolute());
        let installed = addons::install(info, &|_, _| {}, &|| false).unwrap();
        let extensions = installed.preview_provider.unwrap().extensions;
        let choice = crate::settings::PreviewChoice { id: info.id.clone(), extensions };
        let file = env_path("RF_PREVIEW_SAMPLE");
        let cancelled = AtomicBool::new(true);
        let request = |seq| load(&choice, &file, 1, seq, epoch(), &cancelled);
        assert!(request(1).is_none());
        cancelled.store(false, Ordering::Release);
        assert!(request(2).is_some());
        let dir = SERVICE.lock().as_ref().unwrap().cache.path().to_owned();
        let generation = epoch();
        let other = changing("unrelated");
        assert!(SERVICE.try_lock().is_some());
        assert_eq!(generation, epoch());
        drop(other);
        assert!(request(3).is_some());
        assert_eq!(SERVICE.lock().as_ref().unwrap().cache.path(), dir);
        addons::remove(&info.id).unwrap();
        assert!(!dir.exists());
        assert!(request(4).is_none());
    }

    #[test]
    fn replies_are_bound_to_the_request_and_the_session_artifact_folder() {
        let ready = json!({"seq":7, "ticket":"job", "rev":2, "state":"ready", "final":true,
            "artifact":{"format":"image/jpeg","relativePath":"assets/a/preview.jpg","width":800,"height":500}});
        assert!(matches!(status(&ready, "job", 7, 1), Some(Status::Ready(_))));
        assert!(status(&ready, "other", 7, 1).is_none());
        assert!(status(&ready, "job", 8, 1).is_none());
        assert!(status(&ready, "job", 7, 2).is_none());
        for path in ["/tmp/a.jpg", "assets/../a.jpg", "assets/a./b.jpg", "assets//a.jpg",
            "assets/a:b.jpg", r"assets/..\b.jpg", "other/a.jpg", "assets/a.png"] {
            let mut reply = ready.clone();
            reply["artifact"]["relativePath"] = json!(path);
            assert!(status(&reply, "job", 7, 1).is_none(), "{path}");
        }
        for (key, bad) in [("width", json!(0)), ("height", json!(9000)), ("format", json!("image/png"))] {
            let mut reply = ready.clone();
            reply["artifact"][key] = bad;
            assert!(status(&reply, "job", 7, 1).is_none());
        }
    }
}
