//! A torrent that is being shared moves to another folder and goes on sharing from there: hyperdownload has no command for it, so it
//! is taken off its list, its files are moved, and it is added again where they are now. When anything goes wrong on the way the
//! files go back and it shares from the old place again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rf_win::fileops::Tracker;
use serde_json::{Value, json};

use crate::hyperdownload::Rpc;
use crate::t;

/// The torrent as it is before the move.
pub struct Moving {
    rpc: Rpc,
    gid: String,
    pub name: String,
    /// Where its files lie, by their paths in the torrent.
    dir: PathBuf,
    /// The chosen files' numbers, from 0, and their whole paths.
    chosen: Vec<(usize, PathBuf)>,
    /// Files in the torrent, those that were not chosen included.
    count: usize,
    torrent: Vec<u8>,
    trackers: Option<Value>,
}

/// What a file's path in the torrent is on the disk; `None` for one that would lead out of the folder. Pure.
fn below(dir: &Path, inside: &str) -> Option<PathBuf> {
    let mut path = dir.to_path_buf();
    for part in inside.split(['/', '\\']).filter(|p| !p.is_empty()) {
        if part == "." || part == ".." || part.contains(':') {
            return None;
        }
        path.push(part);
    }
    (path != dir).then_some(path)
}

impl Moving {
    /// Looks up what the move needs, or says why it cannot be done. Blocking.
    pub fn of(rpc: Rpc, gid: String) -> Result<Moving, String> {
        let no = || t!("Bu torrent taşınamıyor: bilgileri okunamadı").to_string();
        let v = rpc.call("aria2.tellStatus", vec![json!(gid)])?;
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let dir = text(&v["dir"]).map(PathBuf::from).filter(|d| d.is_absolute()).ok_or_else(no)?;
        let name = v.pointer("/bittorrent/info/name").and_then(text).ok_or_else(no)?;
        let hash = text(&v["infoHash"]).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(no)?;
        let files = v["files"].as_array().ok_or_else(no)?;
        let mut chosen = Vec::new();
        for (i, f) in files.iter().enumerate().filter(|(_, f)| f["selected"] != "false") {
            let path = f["path"].as_str().and_then(|p| below(&dir, p)).ok_or_else(no)?;
            if !path.is_file() {
                return Err(format!("{}: {}", t!("Dosya bulunamadı"), path.display()));
            }
            chosen.push((i, path));
        }
        if chosen.is_empty() {
            return Err(no());
        }
        // (hyperdownload keeps the .torrent: with it nothing has to be asked of other peers first, as a magnet link would)
        let kept = crate::hyperdownload::data_dir().ok_or_else(no)?.join("torrent").join("session").join(format!("{hash}.torrent"));
        let torrent = std::fs::read(kept).map_err(|_| no())?;
        let trackers = rpc.call("hd.trackers", vec![json!(gid)]).ok().filter(|t| t.as_array().is_some_and(|a| !a.is_empty()));
        Ok(Moving { rpc, gid, name, dir, chosen, count: files.len(), torrent, trackers })
    }

    /// Adds it again for the files in `dir`: they are checked, and it goes on sharing from there.
    fn share_from(&self, dir: &Path) -> Result<(), String> {
        let mut options = torrent_dir_options(dir, &self.name, self.count);
        options["hd-ask-files"] = json!("false");
        options["select-file"] = json!(self.chosen.iter().map(|(i, _)| (i + 1).to_string()).collect::<Vec<_>>().join(","));
        let gid = self.rpc.call("aria2.addTorrent", vec![json!(crate::hyperdownload::base64(&self.torrent)), json!([]), options])?;
        // (trackers added by hand can be given back once it has become a torrent; an older hyperdownload cannot take them)
        for _ in 0..self.trackers.iter().len() * 25 {
            match self.rpc.call("hd.addTrackers", vec![gid.clone(), self.trackers.clone().unwrap_or_default()]) {
                Err(e) if !e.contains("No such method") => std::thread::sleep(Duration::from_millis(200)),
                _ => break,
            }
        }
        Ok(())
    }

    /// Moves it to `dest`. `Ok(None)`: cancelled, everything is where it was. The old and the new place come back for the list of
    /// finished downloads. Blocking.
    pub fn run(self, dest: &Path, t: &Arc<Tracker>) -> anyhow::Result<Option<(PathBuf, PathBuf)>> {
        let files: Vec<PathBuf> = self.chosen.iter().map(|(_, p)| p.clone()).collect();
        let (moves, new_dir) = torrent_moves(&files, &self.dir, &self.name, self.count, dest).ok_or_else(|| anyhow::anyhow!("no place in {}", dest.display()))?;
        // Looked at before anything is moved: a torrent that went on without the file whose name was taken would write over the other
        // file of that name.
        if let Some((_, taken)) = moves.iter().find(|(_, to)| std::fs::symlink_metadata(to).is_ok()) {
            anyhow::bail!("{}: {}", taken.display(), t!("zaten var"));
        }
        self.rpc.call("aria2.remove", vec![json!(self.gid)]).map_err(anyhow::Error::msg)?;
        // (until it is off the list it holds its files)
        for _ in 0..50 {
            if self.rpc.call("aria2.tellStatus", vec![json!(self.gid)]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        let mut moved: Vec<&(PathBuf, PathBuf)> = Vec::new();
        let mut trouble = None;
        for one in &moves {
            if t.cancel.load(Ordering::Relaxed) {
                trouble = Some(None);
                break;
            }
            if let Err(e) = move_one_item(&one.0, &one.1, t) {
                trouble = Some((!t.cancel.load(Ordering::Relaxed)).then_some(e));
                break;
            }
            moved.push(one);
            (t.on_progress)(moves.len() as u32, moved.len() as u32, None);
        }
        if let Some(why) = trouble {
            let back = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
            for (from, to) in moved.into_iter().rev() {
                if let Err(e) = move_one_item(to, from, &back) {
                    log::warn!("{} did not go back: {e:#}", to.display());
                }
            }
            if let Err(e) = self.share_from(&self.dir) {
                log::warn!("the torrent does not share again: {e}");
            }
            return why.map_or(Ok(None), Err);
        }
        // (folders that are empty now go; one that holds something else stays)
        for file in &files {
            for folder in file.ancestors().skip(1).take_while(|f| f.starts_with(&self.dir) && (*f != self.dir || new_dir != dest)) {
                if std::fs::remove_dir(folder).is_err() {
                    break;
                }
            }
        }
        self.share_from(&new_dir).map_err(anyhow::Error::msg)?;
        // (the list has a torrent by its folder, or by its one file)
        Ok(Some(if self.count > 1 && new_dir != dest { (self.dir.clone(), new_dir) } else { moves[0].clone() }))
    }
}

/// The options that put the files of the torrent `name` (it has `count`) into `root` itself. hyperdownload gives a torrent of several
/// files a folder with its name in the one it is told, so a `root` of that name was made twice, `name\name`.
fn torrent_dir_options(root: &Path, name: &str, count: usize) -> Value {
    if count > 1 {
        if root.file_name().is_some_and(|n| n == name)
            && let Some(parent) = root.parent()
        {
            return json!({ "dir": parent.display().to_string() });
        }
        return json!({ "dir": root.display().to_string(), "hd-own-folder": "false" });
    }
    json!({ "dir": root.display().to_string() })
}

/// Where the files `srcs` of the torrent `name` (it has `count`, and lies in `dir`) go when it is moved to `dest`: each move, and the
/// folder the torrent then lies in. Every file keeps its place in the torrent, and a folder with the torrent's name goes along:
/// hyperdownload looks for the files there, and downloads again what it does not find.
fn torrent_moves(srcs: &[PathBuf], dir: &Path, name: &str, count: usize, dest: &Path) -> Option<(Vec<(PathBuf, PathBuf)>, PathBuf)> {
    let own_folder = count > 1 && dir.file_name().is_some_and(|n| n == name);
    let root = if own_folder { dest.join(name) } else { dest.to_path_buf() };
    let moves = srcs.iter().map(|s| Some((s.clone(), root.join(s.strip_prefix(dir).ok()?)))).collect::<Option<Vec<_>>>()?;
    Some((moves, root))
}

fn is_same_or_inside(src: &Path, dest: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy();
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
        s.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
    };
    let s_canon = std::fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    let d_canon = std::fs::canonicalize(dest).or_else(|_| {
        dest.parent()
            .and_then(|p| std::fs::canonicalize(p).ok())
            .map(|mut p| {
                if let Some(n) = dest.file_name() {
                    p.push(n);
                }
                p
            })
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no parent"))
    }).unwrap_or_else(|_| dest.to_path_buf());
    let s = norm(&s_canon);
    let d = norm(&d_canon);
    d == s || d.starts_with(&format!("{s}\\"))
}

/// Moves one item, keeping its name. The rename is tried a few times first: right after a torrent was taken off, Windows may still
/// hold its files. Another drive goes through the app's own copy, with its progress and Cancel.
fn move_one_item(src: &Path, dest: &Path, t: &Arc<Tracker>) -> anyhow::Result<()> {
    anyhow::ensure!(!is_same_or_inside(src, dest), "cannot move a folder into itself");
    anyhow::ensure!(std::fs::symlink_metadata(dest).is_err(), "{}: {}", dest.display(), t!("zaten var"));
    let folder = dest.parent().ok_or_else(|| anyhow::anyhow!("no folder"))?;
    std::fs::create_dir_all(folder)?;
    for attempt in 0..4u64 {
        match std::fs::rename(src, dest) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 3 && matches!(e.raw_os_error(), Some(5 | 32)) => std::thread::sleep(Duration::from_millis(50 * (attempt + 1))),
            Err(_) => break,
        }
    }
    let whole = rf_win::fileops::transfer_tracked(rf_win::fileops::Transfer::Move, &[src.to_path_buf()], folder, t.clone())?;
    anyhow::ensure!(whole && std::fs::symlink_metadata(src).is_err(), "{}: {}", src.display(), t!("taşınamadı"));
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_moved_torrent_is_found_where_it_was_moved_to() {
        let dest = Path::new(r"E:\New");
        let moved = |srcs: &[&str], dir: &str, count| {
            let srcs: Vec<PathBuf> = srcs.iter().map(PathBuf::from).collect();
            let (moves, root) = torrent_moves(&srcs, Path::new(dir), "Show", count, dest).unwrap();
            // hyperdownload looks for each file at its old place in the torrent, below the new folder
            for (src, to) in &moves {
                assert_eq!(root.join(src.strip_prefix(dir).unwrap()), *to);
            }
            (moves[0].1.display().to_string(), torrent_dir_options(&root, "Show", count))
        };
        let adds_name = json!({ "dir": r"E:\New" });
        assert_eq!(moved(&[r"D:\Show\s1\a.mkv"], r"D:\Show", 3), (r"E:\New\Show\s1\a.mkv".into(), adds_name.clone()));
        // files that lie loose, and a torrent of one file
        assert_eq!(moved(&[r"D:\a.mkv", r"D:\b\c.mkv"], r"D:\", 3), (r"E:\New\a.mkv".into(), json!({ "dir": r"E:\New", "hd-own-folder": "false" })));
        assert_eq!(moved(&[r"D:\a.mkv"], r"D:\", 1), (r"E:\New\a.mkv".into(), adds_name));
    }

    #[test]
    fn a_file_that_leads_out_of_the_folder_is_not_moved() {
        let dir = Path::new(r"D:\Show");
        assert_eq!(below(dir, "s1/a.mkv"), Some(PathBuf::from(r"D:\Show\s1\a.mkv")));
        for bad in ["", "../a.mkv", r"s1\..\..\a", r"C:\Windows\a", "a:stream"] {
            assert_eq!(below(dir, bad), None, "{bad}");
        }
    }

    #[test]
    fn a_folder_does_not_go_into_itself_and_nothing_is_written_over() {
        let dir = std::env::temp_dir().join(format!("rf-hd-move-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("x"), "1").unwrap();
        std::fs::write(dir.join("y"), "2").unwrap();
        let t = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
        assert!(move_one_item(&dir.join("a"), &dir.join("a").join("b"), &t).is_err());
        assert!(move_one_item(&dir.join("x"), &dir.join("y"), &t).is_err());
        assert_eq!(std::fs::read(dir.join("y")).unwrap(), b"2");
        move_one_item(&dir.join("x"), &dir.join("n").join("x"), &t).unwrap();
        assert_eq!(std::fs::read(dir.join("n").join("x")).unwrap(), b"1");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
