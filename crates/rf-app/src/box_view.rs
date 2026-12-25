//! The desktop collection box page (`Location::Box`): what is still on the desktop and what the collection library holds,
//! by category.
//!
//! The rules, classification and every physical move are `rf_box` (the data layer ported from DCX's organizer). The box is not
//! a folder of its own: collecting a file moves it into the library folder (default `Documents\dcx收纳`), releasing moves it
//! back to the desktop. A light rescan runs while the page is on screen so a file dropped on the desktop in Explorer shows up
//! on its own; every move runs on a worker and the page adopts the fresh scan when it lands.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::*;
use rf_box::{CategoryCount, Config, Entry, Organizer, SortKey};
use rf_core::entry::{Entry as CoreEntry, EntryKind};
use rf_core::format;
use rf_ui::input::{InputEvent, InputState};
use rf_ui::scrollbar::Scrollbar;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, tokens::icon, v_flex};

use crate::actions::{DeleteItems, DeletePermanently, SelectAll};
use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::image_cache::ImageCache;
use crate::theme::{self, Palette};
use crate::t;

/// How often the page looks at the desktop and the library again while it is shown.
const EVERY: Duration = Duration::from_millis(1200);

/// What the page asks of its host (the file view): go to an item's folder with it selected.
pub enum BoxEvent {
    Reveal(PathBuf),
}
impl EventEmitter<BoxEvent> for BoxView {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tab {
    Desktop,
    All,
    /// One configured category by key.
    Cat(String),
}

/// The result of one scan on a worker.
struct Scanned {
    org: Organizer,
    desktop: Vec<Entry>,
    items: Vec<Entry>,
    counts: Vec<CategoryCount>,
}

/// `box.toml` in the app's config folder (`RUSTYFILES_CONFIG_DIR` moves it with everything else of a test copy).
fn config_path() -> Option<PathBuf> {
    rf_settings::app_dir().map(|d| d.join("box.toml"))
}

/// First run only: DCX's own `organizer.toml`, so an existing library, categories and manual choices carry over. A test copy
/// (`RUSTYFILES_CONFIG_DIR`) never reads the user's real DCX files.
fn legacy_dcx_config() -> Option<PathBuf> {
    if std::env::var_os("RUSTYFILES_CONFIG_DIR").is_some_and(|d| !d.is_empty()) {
        return None;
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("dcx").join("organizer.toml")).filter(|p| p.is_file())
}

/// A scratch desktop and library for trying the box without touching the real desktop: `RUSTYFILES_BOX_DESKTOP` and
/// `RUSTYFILES_BOX_LIBRARY` (the library defaults to a `box-library` folder beside the scratch desktop).
fn scratch_roots() -> Option<(PathBuf, PathBuf)> {
    let desktop = std::env::var_os("RUSTYFILES_BOX_DESKTOP").filter(|v| !v.is_empty()).map(PathBuf::from)?;
    let library = std::env::var_os("RUSTYFILES_BOX_LIBRARY")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| desktop.parent().map(|p| p.join("box-library")).unwrap_or_else(|| desktop.join("box-library")));
    Some((library, desktop))
}

fn open_organizer() -> Organizer {
    let path = config_path();
    let (cfg, ok, target) = match &path {
        Some(p) if p.is_file() => {
            let (cfg, ok) = Config::load_from(p);
            (cfg, ok, Some(p.clone()))
        }
        Some(p) => match legacy_dcx_config() {
            Some(legacy) => {
                // (a damaged DCX document falls back to defaults here; it counts as read-only there, not as a blocker for ours)
                let (cfg, ok) = Config::load_from(&legacy);
                if ok {
                    (cfg, true, Some(p.clone()))
                } else {
                    let mut cfg = Config::default();
                    cfg.repair();
                    (cfg, true, Some(p.clone()))
                }
            }
            None => {
                let mut cfg = Config::default();
                cfg.repair();
                (cfg, true, Some(p.clone()))
            }
        },
        None => {
            let mut cfg = Config::default();
            cfg.repair();
            (cfg, true, None)
        }
    };
    if let Some((library, desktop)) = scratch_roots() {
        return Organizer::with_roots(cfg, library, desktop).with_config_path(target);
    }
    Organizer::open(cfg, target, !ok)
}

fn scan(mut org: Organizer) -> Scanned {
    let snapshot = org.snapshot();
    // (drops manual keys of files that stayed gone for a few scans — a deleted item's category does not linger in box.toml)
    org.prune();
    let desktop = org.desktop_items();
    Scanned { org, desktop, items: snapshot.items, counts: snapshot.counts }
}

fn open_path(path: &Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        if let Err(e) = rf_win::shell::open(&path) {
            log::warn!("box: could not open {path:?}: {e:#}");
        }
    });
}

fn row_icon(e: &Entry) -> L {
    if e.is_dir {
        return crate::icons::icon_for(crate::icons::Category::Folder);
    }
    crate::icons::icon_for(crate::icons::category_for_ext(&e.ext))
}

fn sort_label(k: SortKey) -> &'static str {
    match k {
        SortKey::Name => t!("Name"),
        SortKey::Size => t!("Size"),
        SortKey::Modified => t!("Modified"),
        SortKey::Type => t!("Type"),
    }
}

pub struct BoxView {
    images: Entity<ImageCache>,
    org: Organizer,
    tab: Tab,
    desktop: Vec<Entry>,
    items: Vec<Entry>,
    counts: Vec<CategoryCount>,
    /// The rows shown right now: the active tab, filtered by the search box and sorted.
    rows: Vec<Entry>,
    query: String,
    search: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    selected: BTreeSet<PathBuf>,
    anchor: Option<usize>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// The last action's answer, and whether it is a problem.
    status: Option<(String, bool)>,
    /// A move is in flight: the buttons wait and scans started meanwhile are dropped.
    busy: bool,
    /// Bumped whenever something may have changed; a scan started under an older value is stale.
    serial: u64,
    took_focus: bool,
    _watch: Task<()>,
}

impl BoxView {
    pub fn new(images: Entity<ImageCache>, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let org = open_organizer();
        let watch = cx.spawn(async move |this, cx| {
            loop {
                let Ok((org, serial)) = this.update(cx, |v, _| (v.org.clone(), v.serial)) else { break };
                let scanned = cx.background_executor().spawn(async move { scan(org) }).await;
                let _ = this.update(cx, |v, cx| {
                    if v.serial == serial && !v.busy {
                        v.adopt(scanned, cx);
                    }
                });
                cx.background_executor().timer(EVERY).await;
            }
        });
        BoxView {
            images,
            org,
            tab: Tab::All,
            desktop: Vec::new(),
            items: Vec::new(),
            counts: Vec::new(),
            rows: Vec::new(),
            query: String::new(),
            search: None,
            _search_sub: None,
            selected: BTreeSet::new(),
            anchor: None,
            focus,
            scroll: UniformListScrollHandle::new(),
            status: None,
            busy: false,
            serial: 0,
            took_focus: false,
            _watch: watch,
        }
    }

    fn adopt(&mut self, s: Scanned, cx: &mut Context<Self>) {
        self.org = s.org;
        self.desktop = s.desktop;
        self.items = s.items;
        self.counts = s.counts;
        if let Tab::Cat(key) = &self.tab {
            if !self.counts.iter().any(|c| &c.key == key) {
                self.tab = Tab::All;
            }
        }
        self.rebuild_rows();
        self.selected.retain(|p| self.rows.iter().any(|e| &e.path == p));
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        let show_folders = self.org.cfg.show_folders;
        let base: Vec<Entry> = match &self.tab {
            Tab::Desktop => self.desktop.clone(),
            Tab::All => self.items.clone(),
            Tab::Cat(key) => self.items.iter().filter(|e| &e.category == key).cloned().collect(),
        };
        let mut rows: Vec<Entry> = base.into_iter().filter(|e| show_folders || !e.is_dir).collect();
        if !self.query.trim().is_empty() {
            rows = rf_box::filter_entries(&rows, &self.query);
        }
        rf_box::sort_entries(&mut rows, self.org.cfg.sort_by, self.org.cfg.sort_desc);
        self.rows = rows;
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.selected.clear();
        self.anchor = None;
        self.rebuild_rows();
        cx.notify();
    }

    /// Runs one data-layer change on a worker, saves the document there and turns the result into the status line.
    fn start_op<F>(&mut self, cx: &mut Context<Self>, op: F)
    where
        F: FnOnce(&mut Organizer) -> Result<String, String> + Send + 'static,
    {
        if self.busy {
            return;
        }
        self.busy = true;
        self.serial += 1;
        let serial = self.serial;
        let org = self.org.clone();
        cx.spawn(async move |this, cx| {
            let (org, result, save_err) = cx
                .background_executor()
                .spawn(async move {
                    let mut org = org;
                    let result = op(&mut org);
                    let save_err = org.save().err();
                    (org, result, save_err)
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.busy = false;
                if v.serial == serial {
                    v.org = org;
                }
                v.serial += 1;
                v.status = Some(match (result, save_err) {
                    (Ok(msg), None) => (msg, false),
                    (Ok(msg), Some(e)) => (format!("{msg} · {e}"), true),
                    (Err(e), _) => (e, true),
                });
                v.rebuild_rows();
                v.selected.retain(|p| v.rows.iter().any(|e| &e.path == p));
                v.refresh_now(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.serial += 1;
        let serial = self.serial;
        let org = self.org.clone();
        cx.spawn(async move |this, cx| {
            let scanned = cx.background_executor().spawn(async move { scan(org) }).await;
            let _ = this.update(cx, |v, cx| {
                if v.serial == serial && !v.busy {
                    v.adopt(scanned, cx);
                }
            });
        })
        .detach();
    }

    /// Library items the 「还原桌面」 action moves back: what the view shows, as DCX's restore does (a category tab restores
    /// that category; 「全部」 the whole library; a search the rows it matched).
    fn restore_targets(&self) -> Vec<PathBuf> {
        if self.tab == Tab::Desktop {
            return Vec::new();
        }
        self.rows.iter().filter(|e| self.org.contains(&e.path)).map(|e| e.path.clone()).collect()
    }

    fn click_row(&mut self, i: usize, ev: &ClickEvent, cx: &mut Context<Self>) {
        if ev.click_count() >= 2 {
            if let Some(e) = self.rows.get(i) {
                open_path(&e.path);
            }
            return;
        }
        let Some(e) = self.rows.get(i) else { return };
        let path = e.path.clone();
        let m = ev.modifiers();
        if m.control {
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
            self.anchor = Some(i);
        } else if m.shift {
            match self.anchor {
                Some(a) => {
                    let (lo, hi) = if a <= i { (a, i) } else { (i, a) };
                    self.selected.clear();
                    for row in &self.rows[lo..=hi] {
                        self.selected.insert(row.path.clone());
                    }
                }
                None => {
                    self.selected.insert(path);
                    self.anchor = Some(i);
                }
            }
        } else {
            self.selected.clear();
            self.selected.insert(path);
            self.anchor = Some(i);
        }
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected = self.rows.iter().map(|e| e.path.clone()).collect();
        cx.notify();
    }

    fn search_box(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        match &self.search {
            Some(s) => s.clone(),
            None => {
                let s = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search the box")));
                self._search_sub = Some(cx.subscribe(&s, |this, _, ev: &InputEvent, cx| {
                    if let InputEvent::Change = ev {
                        this.query = this.search.as_ref().map(|s| s.read(cx).value().to_string()).unwrap_or_default();
                        this.rebuild_rows();
                        this.selected.retain(|p| this.rows.iter().any(|e| &e.path == p));
                        cx.notify();
                    }
                }));
                self.search = Some(s.clone());
                s
            }
        }
    }

    /// Files dropped from Explorer: into the library, under the open category tab when one is open, else by the extension
    /// rules.
    fn drop_external(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() || self.busy {
            return;
        }
        let accepted: Vec<PathBuf> =
            paths.into_iter().filter(|p| rf_box::drop_refusal(p, self.org.root(), self.org.desktop()).is_none()).collect();
        if accepted.is_empty() {
            self.status = Some((t!("These files cannot be collected").to_string(), true));
            cx.notify();
            return;
        }
        let key = match &self.tab {
            Tab::Cat(k) => Some(k.clone()),
            _ => None,
        };
        self.start_op(cx, move |org| {
            let (n, moved) = match key {
                Some(k) => {
                    let (tagged, moved) = org.absorb(&accepted, &k);
                    (tagged, moved)
                }
                None => org.absorb_auto(&accepted),
            };
            Ok(if moved > 0 { format!("{}: {} ({moved} → {})", t!("Collected"), n, t!("library")) } else { format!("{}: {}", t!("Collected"), n) })
        });
    }

    fn assign(&mut self, paths: Vec<PathBuf>, key: String, cx: &mut Context<Self>) {
        if self.busy || paths.is_empty() {
            return;
        }
        let label = self.org.cfg.category(&key).map(|c| c.label.clone()).unwrap_or_else(|| key.clone());
        self.start_op(cx, move |org| {
            let (n, _) = org.absorb(&paths, &key);
            Ok(format!("{}: {n} → {label}", t!("Category updated")))
        });
    }

    fn auto_collect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let paths: Vec<PathBuf> = self.desktop.iter().map(|e| e.path.clone()).collect();
        if paths.is_empty() {
            return;
        }
        let lib_name = self
            .org
            .root()
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.org.root().display().to_string());
        let body = t!("{n} item(s) on the desktop will be moved into \"{name}\".").replace("{n}", &paths.len().to_string()).replace("{name}", &lib_name);
        let me = cx.entity().downgrade();
        crate::prompt::show(
            t!("Collect desktop items?"),
            Some(body),
            None,
            vec![
                crate::prompt::Button::new(t!("Collect"), crate::prompt::Kind::Primary, move |_, _, cx| {
                    let paths = paths.clone();
                    let _ = me.update(cx, |v, cx| {
                        v.start_op(cx, move |org| {
                            let (n, moved) = org.absorb_auto(&paths);
                            Ok(format!("{}: {n} ({moved} → {})", t!("Collected"), t!("library")))
                        });
                    });
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    fn restore(&mut self, targets: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let targets: Vec<PathBuf> = targets.into_iter().filter(|p| self.org.contains(p)).collect();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let body = t!("{n} item(s) will move back to the desktop and appear there again.").replace("{n}", &n.to_string());
        let me = cx.entity().downgrade();
        crate::prompt::show(
            t!("Restore to desktop?"),
            Some(body),
            None,
            vec![
                crate::prompt::Button::new(t!("Restore"), crate::prompt::Kind::Primary, move |_, _, cx| {
                    let targets = targets.clone();
                    let _ = me.update(cx, |v, cx| {
                        v.start_op(cx, move |org| {
                            let back = org.move_to_desktop(&targets);
                            Ok(format!("{}: {}", t!("Restored to desktop"), back.len()))
                        });
                    });
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    fn delete_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let targets: Vec<PathBuf> = self.rows.iter().filter(|e| self.selected.contains(&e.path)).map(|e| e.path.clone()).collect();
        if targets.is_empty() {
            return;
        }
        let me = cx.entity().downgrade();
        if !self.org.cfg.confirm_delete {
            crate::status_center::delete(cx, targets, false);
            self.selected.clear();
            self.serial += 1;
            cx.notify();
            return;
        }
        let body = t!("{n} item(s) will be moved to the Recycle Bin.").replace("{n}", &targets.len().to_string());
        let targets2 = targets.clone();
        crate::prompt::show(
            t!("Move to Recycle Bin?"),
            Some(body),
            None,
            vec![
                crate::prompt::Button::new(t!("Delete"), crate::prompt::Kind::Danger, move |_, _, cx| {
                    crate::status_center::delete(cx, targets2.clone(), false);
                    let _ = me.update(cx, |v, cx| {
                        v.selected.clear();
                        v.serial += 1;
                        cx.notify();
                    });
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    fn rename_dialog(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.rows.iter().find(|e| e.path == path).cloned() else { return };
        let me = cx.entity().downgrade();
        let body = t!("New name for \"{name}\"?").replace("{name}", &e.name);
        let old = path.clone();
        crate::prompt::show(
            t!("Rename"),
            Some(body),
            Some((e.name.clone(), String::new())),
            vec![
                crate::prompt::Button::new(t!("Rename"), crate::prompt::Kind::Primary, move |name, _, cx| {
                    let Some(name) = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else {
                        return Err(t!("Enter a name").to_string());
                    };
                    let old = old.clone();
                    let _ = me.update(cx, |v, cx| {
                        v.start_op(cx, move |org| org.rename(&old, &name).map(|_| t!("Renamed").to_string()).map_err(|e| e.to_string()));
                    });
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    fn set_sort(&mut self, by: SortKey, desc: Option<bool>, cx: &mut Context<Self>) {
        // (a move in flight already holds a copy of the document: changing it now would be overwritten by the move's result)
        if self.busy {
            return;
        }
        let desc = desc.unwrap_or(self.org.cfg.sort_desc);
        if self.org.cfg.sort_by == by && self.org.cfg.sort_desc == desc {
            return;
        }
        self.org.cfg.sort_by = by;
        self.org.cfg.sort_desc = desc;
        // (a scan that read the old order is stale now)
        self.serial += 1;
        let org = self.org.clone();
        cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .spawn(async move {
                    let mut org = org;
                    let _ = org.save();
                })
                .await;
        })
        .detach();
        self.rebuild_rows();
        cx.notify();
    }

    fn sort_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        let (sort_by, desc) = (self.org.cfg.sort_by, self.org.cfg.sort_desc);
        let mut items = Vec::new();
        for k in SortKey::ALL {
            let me = me.clone();
            items.push(
                Item::action(sort_label(k), MenuIcon::None, move |_, cx: &mut App| {
                    let _ = me.update(cx, |v, cx| v.set_sort(k, None, cx));
                })
                .checked(sort_by == k),
            );
        }
        items.push(Item::Separator);
        for d in [false, true] {
            let me = me.clone();
            let label = if d { t!("Descending") } else { t!("Ascending") };
            items.push(
                Item::action(label, MenuIcon::None, move |_, cx: &mut App| {
                    let _ = me.update(cx, |v, cx| v.set_sort(v.org.cfg.sort_by, Some(d), cx));
                })
                .checked(desc == d),
            );
        }
        fluent_menu::show(Menu { quick: Vec::new(), items }, at, window, cx);
    }

    fn row_menu(&mut self, i: usize, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.rows.get(i).cloned() else { return };
        if !self.selected.contains(&e.path) {
            self.selected.clear();
            self.selected.insert(e.path.clone());
            cx.notify();
        }
        let targets: Vec<PathBuf> = self.rows.iter().filter(|r| self.selected.contains(&r.path)).map(|r| r.path.clone()).collect();
        let in_lib = self.org.contains(&e.path);
        let me = cx.entity().downgrade();
        let mut items: Vec<Item> = Vec::new();
        {
            let p = e.path.clone();
            items.push(Item::action(t!("Open"), MenuIcon::Lucide(L::FolderOpen), move |_, _| open_path(&p)));
        }
        {
            let me = me.clone();
            let p = e.path.clone();
            items.push(Item::action(t!("Show in folder"), MenuIcon::Lucide(L::ExternalLink), move |_, cx: &mut App| {
                let _ = me.update(cx, |_, cx| cx.emit(BoxEvent::Reveal(p.clone())));
            }));
        }
        items.push(Item::Separator);
        {
            let mut sub = Vec::new();
            for cat in self.org.cfg.categories.clone() {
                let me = me.clone();
                let key = cat.key.clone();
                let paths = targets.clone();
                let checked = targets.len() == 1 && e.category == cat.key;
                sub.push(
                    Item::action(cat.label.clone(), MenuIcon::None, move |_, cx: &mut App| {
                        let paths = paths.clone();
                        let key = key.clone();
                        let _ = me.update(cx, |v, cx| v.assign(paths, key, cx));
                    })
                    .checked(checked),
                );
            }
            let label = if in_lib { t!("Move to category") } else { t!("Collect into category") };
            items.push(Item::sub(label, MenuIcon::Lucide(L::FolderInput), sub));
        }
        let lib_targets: Vec<PathBuf> = targets.iter().filter(|p| self.org.contains(p)).cloned().collect();
        if !lib_targets.is_empty() {
            let me = me.clone();
            items.push(Item::action(t!("Restore to desktop"), MenuIcon::Lucide(L::Undo2), move |window, cx: &mut App| {
                let lib_targets = lib_targets.clone();
                let _ = me.update(cx, |v, cx| v.restore(lib_targets, window, cx));
            }));
        }
        items.push(Item::Separator);
        if targets.len() == 1 {
            let me = me.clone();
            let p = e.path.clone();
            items.push(Item::action(t!("Rename…"), MenuIcon::None, move |window, cx: &mut App| {
                let _ = me.update(cx, |v, cx| v.rename_dialog(p.clone(), window, cx));
            }));
        }
        {
            let me = me.clone();
            let paths = targets.clone();
            items.push(Item::action(t!("Move to Recycle Bin"), MenuIcon::Lucide(L::Trash), move |window, cx: &mut App| {
                let _ = me.update(cx, |v, cx| {
                    v.selected = paths.iter().cloned().collect();
                    v.delete_confirm(window, cx);
                });
            }));
        }
        fluent_menu::show(Menu { quick: Vec::new(), items }, at, window, cx);
    }

    fn blank_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        let mut items = Vec::new();
        {
            let me = me.clone();
            items.push(Item::action(t!("Refresh"), MenuIcon::Lucide(L::RefreshCw), move |_, cx: &mut App| {
                let _ = me.update(cx, |v, cx| v.refresh_now(cx));
            }));
        }
        items.push(Item::Separator);
        {
            let me = me.clone();
            let enabled = !self.desktop.is_empty() && !self.busy;
            items.push(
                Item::action(t!("Collect all"), MenuIcon::Lucide(L::Inbox), move |window, cx: &mut App| {
                    let _ = me.update(cx, |v, cx| v.auto_collect(window, cx));
                })
                .enabled(enabled),
            );
        }
        {
            let me = me.clone();
            let enabled = !self.restore_targets().is_empty() && !self.busy;
            items.push(
                Item::action(t!("Restore to desktop"), MenuIcon::Lucide(L::Undo2), move |window, cx: &mut App| {
                    let _ = me.update(cx, |v, cx| {
                        let targets = v.restore_targets();
                        v.restore(targets, window, cx);
                    });
                })
                .enabled(enabled),
            );
        }
        fluent_menu::show(Menu { quick: Vec::new(), items }, at, window, cx);
    }
}

fn button(id: &'static str, icon: L, label: impl Into<SharedString>, enabled: bool, primary: bool, p: &Palette) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(30.))
        .px_3()
        .gap_2()
        .items_center()
        .rounded(theme::RADIUS_SM)
        .text_sm()
        .when(primary, |d| d.bg(p.accent).text_color(p.accent_text))
        .when(!primary, |d| d.bg(p.hover))
        .when(enabled, |d| d.hover(|s| s.bg(if primary { p.accent } else { p.pressed })).cursor_pointer())
        .when(!enabled, |d| d.opacity(0.5))
        .child(Icon::new(icon).size(icon::SM))
        .child(label.into())
}

fn tab_chip(id: impl Into<ElementId>, label: String, active: bool, p: &Palette) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(26.))
        .px_2()
        .items_center()
        .rounded(theme::RADIUS_SM)
        .text_xs()
        .cursor_pointer()
        .when(active, |d| d.bg(p.accent).text_color(p.accent_text))
        .when(!active, |d| d.bg(p.hover).hover(|s| s.bg(p.pressed)).text_color(p.text_secondary))
        .child(label)
}

impl Render for BoxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let search = self.search_box(window, cx);
        let total_bytes: u64 = self.rows.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
        let busy = self.busy;
        let restore_enabled = !self.restore_targets().is_empty() && !busy;
        let collect_enabled = !self.desktop.is_empty() && !busy;

        let summary = if self.query.trim().is_empty() {
            format!("{} · {}", crate::i18n::items(self.rows.len()), format::size(total_bytes))
        } else {
            format!("{} / {} · {}", self.rows.len(), match &self.tab {
                Tab::Desktop => self.desktop.len(),
                Tab::All => self.items.len(),
                Tab::Cat(k) => self.counts.iter().find(|c| &c.key == k).map(|c| c.count).unwrap_or(0),
            }, format::size(total_bytes))
        };

        let header = h_flex()
            .px_4()
            .py_3()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(p.divider)
            .child(Icon::new(L::Inbox).size(icon::LG).text_color(p.accent))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Collection box")))
                    .child(div().text_xs().text_color(p.text_secondary).child(summary))
                    .children(self.status.as_ref().map(|(s, bad)| {
                        div().text_xs().text_color(if *bad { p.danger } else { p.text_secondary }).overflow_hidden().text_ellipsis().whitespace_nowrap().child(s.clone())
                    })),
            )
            .child(crate::text_menu::bin_search(&search, &p))
            .child(
                button("box-collect", L::Inbox, t!("Collect all"), collect_enabled, true, &p)
                    .when(collect_enabled, |b| b.on_click(cx.listener(|this, _, window, cx| this.auto_collect(window, cx)))),
            )
            .child(
                button("box-restore", L::Undo2, t!("Restore to desktop"), restore_enabled, false, &p)
                    .when(restore_enabled, |b| {
                        b.on_click(cx.listener(|this, _, window, cx| {
                            let targets = this.restore_targets();
                            this.restore(targets, window, cx);
                        }))
                    }),
            )
            .child(
                button("box-sort", L::ArrowUpDown, sort_label(self.org.cfg.sort_by), true, false, &p)
                    .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| this.sort_menu(ev.position(), window, cx))),
            )
            .child(button("box-refresh", L::RefreshCw, t!("Refresh"), true, false, &p).on_click(cx.listener(|this, _, _, cx| this.refresh_now(cx))));

        let mut tabs = h_flex().id("box-tabs").px_4().py_2().gap_1().items_center().flex_wrap().border_b_1().border_color(p.divider);
        tabs = tabs.child(
            tab_chip("box-tab-desktop", format!("{} · {}", t!("Desktop"), self.desktop.len()), self.tab == Tab::Desktop, &p)
                .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Desktop, cx))),
        );
        tabs = tabs.child(
            tab_chip("box-tab-all", format!("{} · {}", t!("All"), self.items.len()), self.tab == Tab::All, &p)
                .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::All, cx))),
        );
        for (ix, c) in self.counts.clone().into_iter().enumerate() {
            let active = self.tab == Tab::Cat(c.key.clone());
            let key = c.key.clone();
            tabs = tabs.child(
                tab_chip(("box-tab-cat", ix), format!("{} · {}", c.label, c.count), active, &p).on_click(cx.listener(move |this, _, _, cx| {
                    this.set_tab(Tab::Cat(key.clone()), cx);
                })),
            );
        }

        let body: AnyElement = if self.rows.is_empty() {
            let msg: String = if !self.query.trim().is_empty() {
                t!("No matching items").to_string()
            } else {
                match &self.tab {
                    Tab::Desktop => t!("Everything on the desktop is already in the box").to_string(),
                    Tab::All => t!("The library is empty — switch to Desktop and collect items, or use Collect all").to_string(),
                    Tab::Cat(_) => t!("Nothing in this category yet").to_string(),
                }
            };
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .text_sm()
                .text_center()
                .text_color(p.text_secondary)
                .child(msg)
                .into_any_element()
        } else {
            let n = self.rows.len();
            let list = uniform_list("box-rows", n, cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let p = Palette::for_window(window);
                let images = this.images.clone();
                let hide_ext = this.org.cfg.hide_ext;
                let show_size = this.org.cfg.show_size;
                let show_time = this.org.cfg.show_time;
                let on_desktop_tab = this.tab == Tab::Desktop;
                range
                    .filter_map(|i| {
                        let e = this.rows.get(i)?.clone();
                        let sel = this.selected.contains(&e.path);
                        let dir = e.path.parent().unwrap_or(Path::new("")).to_path_buf();
                        let attrs = (if e.attrs_hidden { 0x2 } else { 0 }) | (if e.attrs_system { 0x4 } else { 0 });
                        let core = CoreEntry::new(
                            &e.name,
                            if e.is_dir { EntryKind::Dir } else { EntryKind::File },
                            e.size,
                            e.modified as i64 * 1000,
                            e.created as i64 * 1000,
                            attrs,
                        );
                        let shell_icon = images.update(cx, |c, cx| c.icon(&dir, &core, cx));
                        let cat_label = this.org.cfg.category(&e.category).map(|c| c.label.clone()).unwrap_or_default();
                        let size_text: String = if e.is_dir { t!("Folder").to_string() } else { format::size(e.size) };
                        let time_text = rf_box::fmt_time(e.modified);
                        Some(
                            h_flex()
                                .id(("box-row", i))
                                .w_full()
                                .h(theme::ROW_H)
                                .px_3()
                                .gap_2()
                                .items_center()
                                .rounded(theme::RADIUS_SM)
                                .text_sm()
                                .when(sel, |d| d.bg(theme::selected_item(&p, cx)).child(theme::selection_pill(&p)))
                                .when(!sel, |d| d.hover(|s| s.bg(p.hover)).cursor_pointer())
                                .child(
                                    div()
                                        .size(px(20.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(match shell_icon {
                                            Some(im) => img(im).size(px(16.)).flex_shrink_0().into_any_element(),
                                            None => Icon::new(row_icon(&e))
                                                .size(icon::MD)
                                                .text_color(if e.is_dir {
                                                    p.accent
                                                } else {
                                                    theme::kind_color(crate::icons::category_for_ext(&e.ext), p.dark)
                                                })
                                                .into_any_element(),
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(crate::rtl::display_text(&e.display_name(hide_ext))),
                                )
                                .when(on_desktop_tab && !cat_label.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .w(px(52.))
                                            .flex_shrink_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .text_xs()
                                            .text_color(p.text_tertiary)
                                            .child(cat_label),
                                    )
                                })
                                .when(show_size, |d| {
                                    d.child(
                                        div()
                                            .w(px(72.))
                                            .flex_shrink_0()
                                            .flex()
                                            .justify_end()
                                            .text_xs()
                                            .text_color(p.text_secondary)
                                            .child(size_text),
                                    )
                                })
                                .when(show_time, |d| {
                                    d.child(div().w(px(92.)).flex_shrink_0().text_xs().text_color(p.text_secondary).child(time_text))
                                })
                                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                    window.focus(&this.focus, cx);
                                    this.click_row(i, ev, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        window.focus(&this.focus, cx);
                                        this.row_menu(i, ev.position, window, cx);
                                    }),
                                )
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }))
            .track_scroll(&self.scroll)
            .size_full()
            .p_1p5();
            div()
                .id("box-list")
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.blank_menu(ev.position, window, cx);
                    }),
                )
                .child(list)
                .child(Scrollbar::list("box-scrollbar", &self.scroll, crate::folder_view::scrollbar_mode()))
                .into_any_element()
        };

        if !self.took_focus {
            self.took_focus = true;
            window.focus(&self.focus, cx);
        }

        let footer = h_flex()
            .px_4()
            .py_1p5()
            .gap_2()
            .items_center()
            .border_t_1()
            .border_color(p.divider)
            .text_xs()
            .text_color(p.text_tertiary)
            .child(format!("{} · {}", crate::i18n::items(self.rows.len()), format::size(total_bytes)))
            .child(div().flex_1())
            .child(t!("Drag files here to collect them into the box"));

        let drop_fill = p.selection;
        let drop_line = p.accent;
        v_flex()
            .id("box-view")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &DeleteItems, window, cx| this.delete_confirm(window, cx)))
            .on_action(cx.listener(|this, _: &DeletePermanently, window, cx| this.delete_confirm(window, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop_fill).border_color(drop_line))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.drop_external(paths.paths().to_vec(), cx)))
            .border_2()
            .border_color(gpui::transparent_black())
            .child(header)
            .child(tabs)
            .child(body)
            .child(footer)
    }
}
