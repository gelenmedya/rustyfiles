//! Keep the process-wide jobs directory out of the other file operation tests.
#![cfg(target_os = "linux")]

use rf_linux::fastcopy::{self, Resolve, Verify};
use rf_linux::fileops::{Tracker, Transfer};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::Ordering};

fn tracker() -> Tracker {
    Tracker::new(Box::new(|_, _, _| {}), Arc::new(Default::default()))
}

fn scratch(test: impl FnOnce(&Path, &Path)) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("rf-recovery-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let (src, dst) = (dir.join("from"), dir.join("to"));
    fs::create_dir_all(&src).unwrap();
    fs::create_dir(&dst).unwrap();
    fastcopy::set_journal_dir(dir.join("jobs"));
    test(&src, &dst);
    fs::remove_dir_all(dir).unwrap();
}

// Unwind out of the worker without its normal finish, just after the first file.
fn interrupt(kind: Transfer, sources: Vec<PathBuf>, dst: &Path) -> fastcopy::Interrupted {
    let mut t = tracker();
    t.set_verify(Verify::Full);
    t.ask = Some(Box::new(|list| Some(vec![Resolve::KeepBoth; list.len()])));
    t.on_progress = Box::new(|_, done, _| {
        if done == 1 {
            assert!(fastcopy::interrupted().is_empty(), "another window must not offer a running job");
            panic!("worker stopped");
        }
    });
    let dst = dst.to_owned();
    let worker = std::thread::spawn(move || fastcopy::transfer(kind, &sources, &dst, Arc::new(t)));
    assert_eq!(worker.join().unwrap_err().downcast_ref::<&str>(), Some(&"worker stopped"));
    let mut jobs = fastcopy::interrupted();
    assert_eq!(jobs.len(), 1);
    jobs.remove(0)
}

#[test]
fn resuming_checks_the_first_file_and_copies_only_the_rest() {
    scratch(|src, dst| {
        fs::write(src.join("a"), b"first").unwrap();
        fs::write(src.join("b"), b"next").unwrap();
        fs::write(dst.join("a"), b"old").unwrap();
        let job = interrupt(Transfer::Copy, vec![src.join("a"), src.join("b")], dst);
        assert_eq!((job.done, job.files, job.verify), (1, 2, Verify::Full));
        let first = dst.join("a (2)");
        let time = first.metadata().unwrap().modified().unwrap();
        fs::write(&first, b"other").unwrap();
        fs::File::open(&first).unwrap().set_modified(time).unwrap();
        assert!(fastcopy::resume(&job.journal, Arc::new(tracker())).is_err());
        assert_eq!(fs::read(&first).unwrap(), b"other");
        assert!(!dst.join("b").exists());
        assert_eq!(fastcopy::interrupted().len(), 1);
        fs::write(&first, b"first").unwrap();
        let t = Arc::new(tracker());
        assert!(fastcopy::resume(&job.journal, t.clone()).unwrap());
        assert_eq!(t.bytes.get(), (4, 4));
        assert_eq!(t.verify_mode(), Verify::Full);
        assert_eq!(fs::read(dst.join("a")).unwrap(), b"old");
        assert_eq!(fs::read(dst.join("b")).unwrap(), b"next");
        assert!(fastcopy::interrupted().is_empty());
    });
}

#[test]
fn a_resumed_move_leaves_files_added_after_the_interruption() {
    scratch(|src, dst| {
        let dir = src.join("photos");
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dst.join("photos")).unwrap();
        fs::write(dir.join("first"), b"original").unwrap();
        fs::write(dir.join("second"), b"second").unwrap();
        // Merge folders so a move has to copy even on one drive.
        let mut t = tracker();
        t.on_progress = Box::new(|_, done, _| {
            if done == 2 { panic!("after the first child") }
        });
        let first = dir.clone();
        let to = dst.to_owned();
        let worker = std::thread::spawn(move || fastcopy::transfer(Transfer::Move, &[first], &to, Arc::new(t)));
        assert!(worker.join().is_err());
        let job = fastcopy::interrupted().remove(0);
        fs::write(dir.join("new"), b"later").unwrap();
        assert!(fastcopy::resume(&job.journal, Arc::new(tracker())).unwrap());
        assert_eq!(fs::read(dir.join("new")).unwrap(), b"later");
        assert!(!dst.join("photos/new").exists());
        for name in ["first", "second"] {
            assert!(!dir.join(name).exists());
            assert!(dst.join("photos").join(name).is_file());
        }
    });
}

#[test]
fn cancelling_or_discarding_keeps_completed_files_and_forgets_the_job() {
    scratch(|src, dst| {
        for name in ["a", "b"] { fs::write(src.join(name), b"data").unwrap(); }
        let job = interrupt(Transfer::Copy, vec![src.join("a"), src.join("b")], dst);
        fastcopy::discard(&job.journal);
        assert!(fastcopy::interrupted().is_empty());
        assert_eq!(fs::read(dst.join("a")).unwrap(), b"data");
        let mut t = tracker();
        let stop = t.cancel.clone();
        t.on_progress = Box::new(move |_, _, _| stop.store(true, Ordering::Relaxed));
        assert!(!fastcopy::transfer(Transfer::Copy, &[src.join("b")], dst, Arc::new(t)).unwrap());
        assert!(fastcopy::interrupted().is_empty());
        assert!(!dst.join("b").exists());
    });
}

#[test]
fn a_different_volume_at_either_end_keeps_the_job_for_the_right_drive() {
    scratch(|src, dst| {
        for name in ["a", "b"] { fs::write(src.join(name), b"data").unwrap(); }
        let job = interrupt(Transfer::Copy, vec![src.join("a"), src.join("b")], dst);
        let saved = fs::read_to_string(&job.journal).unwrap();
        let (head, progress) = saved.split_once('\n').unwrap();
        for drive in [0, 1] {
            // Same paths and files, but the saved drive is a different one.
            let mut plan: serde_json::Value = serde_json::from_str(head).unwrap();
            plan["drives"][drive]["id"] = serde_json::json!({"Uuid": ["other", null]});
            fs::write(&job.journal, format!("{plan}\n{progress}")).unwrap();
            let error = fastcopy::resume(&job.journal, Arc::new(tracker())).unwrap_err();
            assert!(error.is::<fastcopy::WrongDrive>() && error.is::<fastcopy::Pending>());
            assert_eq!(fastcopy::interrupted().len(), 1);
            assert!(!dst.join("b").exists());
        }
        // The last progress record was cut short. Its prefix must not count as a completed file.
        fs::write(&job.journal, format!("{saved}1")).unwrap();
        assert_eq!(fastcopy::interrupted()[0].done, 1);
        assert!(fastcopy::resume(&job.journal, Arc::new(tracker())).unwrap());
        assert_eq!(fs::read(dst.join("b")).unwrap(), b"data");
    });
}
