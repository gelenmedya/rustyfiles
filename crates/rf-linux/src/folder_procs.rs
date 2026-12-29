//! The programs that run from an add-on's folder, found through `/proc` and ended before the folder is removed: Linux deletes the
//! files of a running program without a word, and the add-on went on running with nothing behind it (issue 6357). The Windows
//! layer's `folder_procs` is the same thing there.
//!
//! A program is known by the file it runs (`/proc/<pid>/exe`), never by its name. So a link in the folder to a program elsewhere
//! does not count, and neither does a script: what runs there is its interpreter.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a program that was ended by force may take to be gone.
const AFTER_FORCE: Duration = Duration::from_secs(2);

/// Whether `exe` lies inside `dir`. Pure.
pub fn lies_in(exe: &Path, dir: &Path) -> bool {
    !dir.as_os_str().is_empty() && exe != dir && exe.starts_with(dir)
}

/// `dir` as `/proc` names it, with the links on the way to it resolved. Not when it is a link itself (or `/`): it leads to a
/// folder that is not the add-on's, whose programs are none of ours.
fn real_folder(dir: &Path) -> Option<PathBuf> {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    Some(dir.parent()?.canonicalize().ok()?.join(dir.file_name()?))
}

/// The program file of process `pid` when it lies in `dir` (a [`real_folder`]) and the process is this user's. The system adds
/// " (deleted)" to a file that is gone (an add-on that was updated while it ran): it still lies in the folder.
fn program_in(pid: u32, dir: &Path) -> Option<PathBuf> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    // SAFETY: only reads this process's own user id.
    let me = unsafe { libc::geteuid() };
    // (an administrator can read everyone's)
    if pid == std::process::id() || std::fs::metadata(&proc).ok()?.uid() != me {
        return None;
    }
    std::fs::read_link(proc.join("exe")).ok().filter(|exe| lies_in(exe, dir))
}

/// The running processes of this user whose program file lies in `dir`: (process id, program). One that has ended but was not
/// asked for its result yet has no program file any more and is not among them.
pub fn running_in(dir: &Path) -> Vec<(u32, PathBuf)> {
    let Some(dir) = real_folder(dir) else { return Vec::new() };
    let Ok(all) = std::fs::read_dir("/proc") else { return Vec::new() };
    let pids = all.flatten().filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok());
    pids.filter_map(|pid| Some((pid, program_in(pid, &dir)?))).collect()
}

/// One process, held by a pidfd (Linux 5.3): it goes on meaning that process after it has ended, so a signal can never reach
/// another one that was given its number since.
struct Held(OwnedFd);

impl Held {
    fn open(pid: u32) -> std::io::Result<Held> {
        // SAFETY: the call takes no pointers; the descriptor it returns is new and owned here alone.
        unsafe {
            let fd = libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0);
            if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(Held(OwnedFd::from_raw_fd(fd as i32))) }
        }
    }

    /// Whether the signal was sent; not when the process has ended.
    fn signal(&self, signal: i32) -> bool {
        // SAFETY: a descriptor that is open here, and no signal details (a null pointer is allowed).
        unsafe { libc::syscall(libc::SYS_pidfd_send_signal, self.0.as_raw_fd(), signal, std::ptr::null::<libc::siginfo_t>(), 0) == 0 }
    }

    /// Waits for the process to end, at most until `until`. Whether it has.
    fn gone_by(&self, until: Instant) -> bool {
        loop {
            let left = until.saturating_duration_since(Instant::now()).as_millis().min(i32::MAX as u128) as i32;
            let mut fd = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one properly filled entry.
            match unsafe { libc::poll(&mut fd, 1, left) } {
                0 => return false,
                n if n > 0 => return true,
                _ if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {}
                _ => return false,
            }
        }
    }
}

/// Asks every process whose program lies in `dir` to close, waits up to `wait` for all of them together, and ends by force what is
/// still there. Returns how many are gone. Blocking: off the interface thread.
pub fn end_in(dir: &Path, wait: Duration) -> usize {
    let Some(real) = real_folder(dir) else { return 0 };
    let mut asked = Vec::new();
    for (pid, _) in running_in(dir) {
        let held = match Held::open(pid) {
            Ok(held) => held,
            Err(e) => {
                // (it may just have ended)
                log::info!("process {pid} was left alone: {e}");
                continue;
            }
        };
        // (looked at again now that it is held: until then the number could have passed to another process)
        let Some(exe) = program_in(pid, &real) else { continue };
        if held.signal(libc::SIGTERM) {
            asked.push((pid, exe, held));
        }
    }
    let until = Instant::now() + wait;
    let mut ended = 0;
    for (pid, exe, held) in asked {
        // (and once more before the force: it may have become another program, one that is not the add-on's)
        let gone = held.gone_by(until)
            || (program_in(pid, &real).is_some() && held.signal(libc::SIGKILL) && held.gone_by(Instant::now() + AFTER_FORCE));
        if gone {
            ended += 1;
            log::info!("ended {} ({pid}) before its folder is removed", exe.display());
        } else {
            log::warn!("{} ({pid}) is still running", exe.display());
        }
    }
    ended
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Child, Command, Stdio};

    /// A folder of this test's own with a copy of the shell at each of `programs`.
    fn folder(name: &str, programs: &[&str]) -> PathBuf {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!("rf-folder-procs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for p in programs {
            let to = root.join(p);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            // (`cp` and not a copy made here: another test's new process could hold the file open for writing, and it would not start)
            assert!(Command::new("cp").arg("/bin/sh").arg(&to).status().unwrap().success());
        }
        root
    }

    /// Starts `program` with a script that does `first` and then waits for input that never comes.
    fn start(program: &Path, first: &str) -> Child {
        let mut c = Command::new(program).args(["-c", &format!("{first}\necho ready; read x")]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(c.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n");
        c
    }

    fn pids(dir: &Path) -> Vec<u32> {
        let mut v: Vec<u32> = running_in(dir).into_iter().map(|r| r.0).collect();
        v.sort();
        v
    }

    fn stop(mut c: Child) {
        c.kill().unwrap();
        c.wait().unwrap();
    }

    #[test]
    fn a_program_lies_in_its_folder_and_not_in_a_folder_of_a_longer_name() {
        let dir = Path::new("/home/me/addons/demo");
        assert!(lies_in(Path::new("/home/me/addons/demo/1.0.0/demo"), dir));
        assert!(lies_in(Path::new("/home/me/addons/demo/1.0.0/demo (deleted)"), Path::new("/home/me/addons/demo/")));
        assert!(!lies_in(Path::new("/home/me/addons/demo2/1.0.0/demo"), dir));
        assert!(!lies_in(dir, dir));
        assert!(!lies_in(Path::new("/x"), Path::new("")));
    }

    #[test]
    fn only_the_programs_of_the_folder_are_asked_to_close() {
        let root = folder("only", &["demo/1.0.0/demo", "demo/2.0.0/demo", "demo2/1.0.0/demo", "elsewhere/demo"]);
        let dir = root.join("demo");
        std::os::unix::fs::symlink(root.join("elsewhere/demo"), dir.join("link")).unwrap();
        let mut old = start(&dir.join("1.0.0/demo"), "");
        let mut new = start(&dir.join("2.0.0/demo"), "");
        // (updated while it ran)
        std::fs::remove_dir_all(dir.join("1.0.0")).unwrap();
        let others = [start(&root.join("demo2/1.0.0/demo"), ""), start(&dir.join("link"), "")];
        let mut mine = vec![old.id(), new.id()];
        mine.sort();
        assert_eq!(pids(&dir), mine);
        // (a folder that is reached through a link is the same folder; one that is a link itself is not the add-on's)
        std::os::unix::fs::symlink(&root, root.join("way")).unwrap();
        assert_eq!(pids(&root.join("way/demo")), mine);
        std::os::unix::fs::symlink(&dir, root.join("demo3")).unwrap();
        assert_eq!((pids(&root.join("demo3")), end_in(&root.join("demo3"), Duration::ZERO)), (vec![], 0));

        assert_eq!(end_in(&dir, Duration::from_secs(10)), 2);
        assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGTERM), "asked, not forced");
        assert_eq!(new.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert_eq!(pids(&dir), Vec::<u32>::new());
        assert_eq!(end_in(&dir, Duration::from_secs(10)), 0);
        for mut c in others {
            assert!(c.try_wait().unwrap().is_none(), "a program of another folder goes on");
            stop(c);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_program_that_does_not_close_is_ended_by_force_after_the_wait() {
        let root = folder("force", &["demo/1.0.0/demo"]);
        let mut deaf = start(&root.join("demo/1.0.0/demo"), "trap '' TERM");
        let (began, wait) = (Instant::now(), Duration::from_millis(400));
        assert_eq!(end_in(&root.join("demo"), wait), 1);
        assert!(began.elapsed() >= wait, "it had its time to close");
        assert_eq!(deaf.wait().unwrap().signal(), Some(libc::SIGKILL));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_process_that_has_ended_gets_no_signal() {
        let root = folder("ended", &["demo/demo"]);
        let c = start(&root.join("demo/demo"), "");
        let (pid, held) = (c.id(), Held::open(c.id()).unwrap());
        assert!(!held.gone_by(Instant::now()));
        stop(c);
        assert!(held.gone_by(Instant::now()) && !held.signal(libc::SIGTERM));
        assert_eq!(program_in(pid, &root.join("demo")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
