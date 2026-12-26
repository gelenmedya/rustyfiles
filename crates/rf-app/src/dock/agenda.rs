//! The user's own to-dos and events (`dock_agenda`), kept in `agenda.json` beside the settings: this PC only, nothing is sent. What a
//! typed line means and what the list does are `rf_core::agenda`; `cal_view.rs` draws them in the clock's panel.
//!
//! The file is read once and written after each change on a thread of its own, in order, beside itself and then put in its place. A
//! file that is there and cannot be read is moved aside (`agenda.broken.json`) before the first write, never lost.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};

use parking_lot::RwLock;
use rf_core::agenda::{self, Item, List};
use rf_core::ical::Occurrence;

static ON: AtomicBool = AtomicBool::new(false);
static LIST: RwLock<Option<List>> = RwLock::new(None);

/// Whether its switch is on.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

fn file() -> Option<PathBuf> {
    Some(crate::settings::app_dir()?.join("agenda.json"))
}

/// The settings were read.
pub fn sync(on: bool) {
    ON.store(on, Ordering::Relaxed);
    if on && LIST.read().is_none() {
        *LIST.write() = Some(load());
    }
}

fn load() -> List {
    let Some(path) = file() else { return List::default() };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return List::default(),
        Err(e) => {
            log::warn!("agenda: not read: {e}");
            String::new()
        }
    };
    List::read(&text).unwrap_or_else(|| {
        log::warn!("agenda: the file is no list; it is kept as agenda.broken.json");
        let _ = std::fs::rename(&path, path.with_file_name("agenda.broken.json"));
        List::default()
    })
}

/// Changes the list and has it written.
fn change<R>(f: impl FnOnce(&mut List) -> R) -> Option<R> {
    let mut list = LIST.write();
    let list = list.as_mut()?;
    let before = list.clone();
    let out = f(list);
    if *list != before {
        save(list.write());
    }
    Some(out)
}

fn save(text: String) {
    static WRITER: OnceLock<Sender<String>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let (tx, rx) = channel::<String>();
        let spawned = std::thread::Builder::new().name("rf-agenda".into()).spawn(move || {
            for text in rx {
                let Some(path) = file() else { continue };
                let new = path.with_extension("new");
                if let Err(e) = std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, &path)) {
                    log::warn!("agenda: not saved: {e}");
                }
            }
        });
        if let Err(e) = spawned {
            log::warn!("agenda: cannot be saved: {e}");
        }
        tx
    });
    let _ = writer.send(text);
}

/// A typed line was entered. The day it is an event on; `None` for a to-do and for an empty line.
pub fn add(typed: &str) -> Option<chrono::NaiveDate> {
    let now = chrono::Local::now().naive_local();
    let line = agenda::parse(typed, now)?;
    let day = line.day;
    change(|l| l.add(line, now.date()));
    day
}

pub fn toggle(id: u64) {
    change(|l| l.toggle(id));
}

/// The panel closed: what was ticked goes.
pub fn sweep() {
    change(List::sweep);
}

/// The to-dos, those still open first.
pub fn todos() -> Vec<Item> {
    let list = LIST.read();
    let mut all: Vec<Item> = list.iter().flat_map(|l| l.todos()).cloned().collect();
    all.sort_by_key(|i| i.done);
    all
}

/// The user's events in a stretch of days, as a calendar's.
pub fn events(from: chrono::NaiveDate, to: chrono::NaiveDate) -> Vec<Occurrence> {
    let list = LIST.read();
    let mut all: Vec<Occurrence> =
        list.iter().flat_map(|l| l.events(from, to)).filter_map(|i| Some(Occurrence { day: i.day()?, time: i.time(), summary: i.text.clone(), location: String::new() })).collect();
    all.sort_by_key(|o| (o.day, o.time.is_some(), o.time));
    all
}

/// Takes an event of the user's off the list (the cross on its line).
pub fn remove(event: &Occurrence) {
    change(|l| {
        let id = l.events(event.day, event.day).find(|i| i.time() == event.time && i.text == event.summary).map(|i| i.id);
        if let Some(id) = id {
            l.remove(id);
        }
    });
}
