//! The AI limits' readout (`dock_ai_limits`): what is left of the Claude Code and Codex plans, the window that ends first on the button
//! and all of them in the tip. What the tools' texts mean is `rf_core::ai_limits`.
//!
//! WHERE THE FIGURES COME FROM. Codex writes them into its session files (`%USERPROFILE%\\.codex\\sessions`, or `CODEX_HOME`): only the end
//! of the newest ones is read, and nothing of a conversation is kept. Claude Code tells them only to a status line command, so the user
//! connects it once: a click copies the lines for its `settings.json`, whose command is this program with [`STATUS_LINE_ARG`]. It keeps
//! the two windows in `claude-limits.json` beside the settings and prints them for Claude Code to show. Nothing is asked over the network
//! and no key is read. Claude Code's own settings are never changed from here: they may have a status line of the user's already.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gpui::{App, ClipboardItem, Context, Task};
use rf_core::ai_limits::{self, Window};
use rf_win::dock::status_order::Readout;

use super::readout::Shown;
use super::right::RightIsland;
use crate::t;

/// The command line that Claude Code's status line runs.
pub const STATUS_LINE_ARG: &str = "--claude-status-line";

const EVERY: Duration = Duration::from_secs(60);
/// How often the button looks whether there is something new to say.
const LOOK: Duration = Duration::from_secs(2);
/// The lines for Claude Code were copied: the tip says where they go.
static COPIED: AtomicBool = AtomicBool::new(false);
/// How many of Codex's newest session files are looked into (one that has just begun has no figures yet).
const SESSIONS: usize = 4;
/// How much of a session file's end is read.
const TAIL: u64 = 512 * 1024;
/// The most Claude Code's text can be.
const MAX_INPUT: u64 = 1024 * 1024;

fn claude_file() -> Option<PathBuf> {
    Some(crate::settings::app_dir()?.join("claude-limits.json"))
}

/// `rustyfiles --claude-status-line`: reads Claude Code's JSON, keeps the limits in it and prints them.
pub fn status_line() -> i32 {
    let mut text = String::new();
    if std::io::stdin().take(MAX_INPUT).read_to_string(&mut text).is_err() {
        return 1;
    }
    // (before the first answer there is nothing to keep, and the last figures stay)
    let Some(windows) = ai_limits::claude(&text) else { return 0 };
    if let Some(file) = claude_file() {
        // (several sessions may write at the same moment: each its own file, put in place whole)
        let new = file.with_extension(format!("{}.new", std::process::id()));
        let kept = serde_json::to_string(&windows).map_err(std::io::Error::other).and_then(|t| std::fs::write(&new, t)).and_then(|()| std::fs::rename(&new, &file));
        if kept.is_err() {
            let _ = std::fs::remove_file(new);
        }
    }
    crate::state_api::write_out(&ai_limits::line(&windows, chrono::Utc::now().timestamp()));
    0
}

fn read_claude() -> Option<Vec<Window>> {
    serde_json::from_str(&std::fs::read_to_string(claude_file()?).ok()?).ok()
}

fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("USERPROFILE")?).join(".codex")))
}

/// The newest session files, newest first. The folders are `YYYY/MM/DD`: from the last day back, until there are enough.
fn newest_sessions(root: &Path, count: usize) -> Vec<PathBuf> {
    let sorted = |dir: &Path| {
        let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        all
    };
    let mut found: Vec<(SystemTime, PathBuf)> = Vec::new();
    // (a session goes on in the folder of the day it began: the days before the last one are looked at too)
    let mut days = 0;
    'days: for year in sorted(root) {
        for month in sorted(&year) {
            for day in sorted(&month) {
                let files = std::fs::read_dir(&day).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"));
                found.extend(files.filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))));
                days += 1;
                if days >= 7 {
                    break 'days;
                }
            }
        }
    }
    found.sort_unstable_by(|a, b| b.cmp(a));
    found.into_iter().take(count).map(|(_, p)| p).collect()
}

fn tail(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    f.take(TAIL).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_codex() -> Option<Vec<Window>> {
    newest_sessions(&codex_home()?.join("sessions"), SESSIONS).iter().find_map(|p| ai_limits::codex(&tail(p)?))
}

pub fn follow(cx: &mut Context<RightIsland>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut last: Option<(Instant, Option<Vec<Window>>, Option<Vec<Window>>)> = None;
        loop {
            let Ok(seen) = this.update(cx, |me, cx| me.seen(cx)) else { break };
            if seen {
                if last.as_ref().is_none_or(|(at, ..)| at.elapsed() >= EVERY) {
                    let (claude, codex) = cx.background_executor().spawn(async { (read_claude(), read_codex()) }).await;
                    last = Some((Instant::now(), claude, codex));
                }
                // (told between two readings as well: a window starts over, or the settings' lines were just copied)
                let (_, claude, codex) = last.as_ref().expect("just read");
                let shown = shown(claude.as_deref(), codex.as_deref(), chrono::Utc::now().timestamp(), COPIED.load(Ordering::Relaxed));
                if this.update(cx, |me, cx| me.set_readout(Readout::AiLimits, Some(shown), cx)).is_err() {
                    break;
                }
            }
            cx.background_executor().timer(LOOK).await;
        }
    })
}

fn shown(claude: Option<&[Window]>, codex: Option<&[Window]>, now: i64, copied: bool) -> Shown {
    let (mut lines, mut tip) = (Vec::new(), Vec::new());
    for (name, windows) in [("Claude", claude), ("Codex", codex)] {
        let Some((windows, least)) = windows.and_then(|w| Some((w, ai_limits::least(w, now)?))) else { continue };
        lines.push(format!("{name} {least}%"));
        tip.push(name.to_string());
        for w in windows {
            // (a window that has started over: whole, and the next end is not known before the next answer)
            tip.push(if w.resets_at <= now {
                format!("{}: 100%", w.length())
            } else {
                t!("{w}: %{p} kaldı, {t} sıfırlanır")
                    .replace("{w}", &w.length())
                    .replace("{p}", &w.left(now).to_string())
                    .replace("{t}", &rf_core::format::datetime_full(w.resets_at.saturating_mul(1000)))
            });
        }
    }
    if lines.is_empty() {
        lines.push("–".into());
        tip.push(t!("Henüz bir değer yok").to_string());
    }
    if claude.is_none() {
        let words = if copied { t!("Kopyalandı: Claude Code'un settings.json dosyasına yapıştırın") } else { t!("Claude Code bağlı değil: ayar satırını kopyalamak için tıklayın") };
        tip.push(words.to_string());
    }
    Shown { lines, tip: tip.join("\n") }
}

/// The lines for Claude Code's `settings.json`. It runs the command through Git Bash or PowerShell, and Git Bash takes a backslash
/// for an escape: the path is written with forward slashes, which Windows takes as well.
fn settings_line(exe: &Path) -> String {
    let command = format!("\"{}\" {STATUS_LINE_ARG}", exe.display().to_string().replace('\\', "/"));
    format!("\"statusLine\": {}", serde_json::json!({ "type": "command", "command": command }))
}

/// The click: while Claude Code is not connected, the lines for its settings are copied. (Connected, there is nothing to do.)
pub fn click(cx: &mut App) {
    if claude_file().is_some_and(|f| f.exists()) {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        cx.write_to_clipboard(ClipboardItem::new_string(settings_line(&exe)));
        COPIED.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports keep GPUI's test attribute from shadowing #[test].
    use super::{Path, Window, newest_sessions, settings_line, shown};

    #[test]
    fn the_button_has_what_ends_first_and_the_tip_every_window() {
        let w = |minutes, used, resets_at| Window { minutes, used, resets_at };
        let s = shown(Some(&[w(300, 20.0, 500), w(10_080, 60.0, 9000)]), Some(&[w(300, 99.0, 100)]), 200, false);
        assert_eq!(s.lines, ["Claude 40%", "Codex 100%"], "Codex' window has started over");
        assert_eq!(s.tip.lines().count(), 5);
        let none = shown(None, None, 0, false);
        assert_eq!((none.lines.len(), none.tip.lines().count()), (1, 2));
    }

    #[test]
    fn the_line_for_claude_code_is_json_with_no_backslash_in_the_path() {
        let line = settings_line(Path::new(r"C:\Program Files\rf\rustyfiles.exe"));
        let v: serde_json::Value = serde_json::from_str(&format!("{{{line}}}")).unwrap();
        assert_eq!(v["statusLine"]["command"], r#""C:/Program Files/rf/rustyfiles.exe" --claude-status-line"#);
    }

    #[test]
    fn the_newest_sessions_come_from_the_last_days() {
        let root = std::env::temp_dir().join(format!("rf-ai-limits-{}", std::process::id()));
        for (dir, file) in [("2026/11/30", "rollout-a.jsonl"), ("2026/12/01", "rollout-b.jsonl"), ("2026/12/01", "notes.txt")] {
            let d = root.join(dir);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(file), "x").unwrap();
        }
        assert_eq!(newest_sessions(&root, 9).len(), 2, "only sessions");
        assert_eq!(newest_sessions(&root, 1).len(), 1);
        assert!(newest_sessions(&root.join("none"), 1).is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}
