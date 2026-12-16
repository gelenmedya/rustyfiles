    use std::time::Duration;

    pub mod bare {
        use std::sync::Mutex;

        use rf_core::desktop::cover::bare::{self, Fix, State};
        use rf_core::desktop::cover::zorder;

        pub trait CoverZ {
            fn shell_window(&self) -> Option<isize>;
            fn visible_order(&self) -> Vec<isize>;
            fn covers(&self) -> Vec<isize>;
            fn raised(&self) -> bool;
            fn place_all_again(&mut self);
        }

        #[derive(Debug)]
        pub struct ZKeeper {
            state: State,
        }

        impl ZKeeper {
            pub fn new(state: State) -> ZKeeper {
                ZKeeper { state }
            }

            pub fn state(&self) -> State {
                self.state
            }

            pub fn sync(&mut self, z: &mut dyn CoverZ) -> (State, bool) {
                let shell = z.shell_window();
                let now = bare::state_of(shell);
                let covers = z.covers();
                let in_place = covers.is_empty() || z.raised() || zorder::is_in_place(&z.visible_order(), &covers, shell);
                let fix = bare::fix_after(self.state, now, in_place);
                let before = std::mem::replace(&mut self.state, now);
                if before != now {
                    log::info!("cover: the shell's desktop window {} - the desktop windows go {}", if now == State::Bare { "is gone" } else { "is there" }, if now == State::Bare { "to the bottom" } else { "above it" });
                }
                let placed = fix == Fix::PlaceAgain && !covers.is_empty();
                if placed {
                    z.place_all_again();
                }
                (now, placed)
            }
        }

        pub struct SystemZ;

        impl CoverZ for SystemZ {
            fn shell_window(&self) -> Option<isize> {
                None
            }

            fn visible_order(&self) -> Vec<isize> {
                super::cover::visible_order()
            }

            fn covers(&self) -> Vec<isize> {
                super::cover::all()
            }

            fn raised(&self) -> bool {
                super::cover::is_raised()
            }

            fn place_all_again(&mut self) {
                super::cover::reinsert_all();
            }
        }

        static KEEPER: Mutex<Option<ZKeeper>> = Mutex::new(None);

        fn keeper() -> std::sync::MutexGuard<'static, Option<ZKeeper>> {
            KEEPER.lock().unwrap_or_else(|p| p.into_inner())
        }

        pub fn begin() {
            *keeper() = Some(ZKeeper::new(bare::state_of(SystemZ.shell_window())));
        }

        pub fn end() {
            *keeper() = None;
        }

        pub fn shell_changed() -> bool {
            let mut g = keeper();
            let Some(k) = g.as_mut() else { return false };
            k.sync(&mut SystemZ).1
        }

        pub fn state_now() -> State {
            bare::state_of(SystemZ.shell_window())
        }
    }

    pub mod binwatch {
        use std::path::PathBuf;

        pub fn fixed_letters(mask: u32, is_fixed: impl Fn(char) -> bool) -> Vec<char> {
            (0..26u32).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i as u8) as char).filter(|c| is_fixed(*c)).collect()
        }

        pub fn bin_dirs(letters: &[char], sid: &str) -> Vec<PathBuf> {
            letters.iter().map(|l| PathBuf::from(format!("{l}:\\$Recycle.Bin\\{sid}"))).collect()
        }

        pub fn pluggable(bus: Option<crate::drives::Bus>, removable: bool) -> bool {
            use crate::drives::Bus;
            removable || matches!(bus, Some(Bus::Usb | Bus::Sd))
        }

        pub fn existing_bin_dirs() -> Vec<PathBuf> {
            Vec::new()
        }
    }

    pub mod cornerpatch {
        use rf_core::desktop::geom::Rect;

        pub fn is_patch(_hwnd: isize) -> bool { false }

        pub fn of(_owner: isize) -> Vec<Rect> { Vec::new() }

        pub fn unchanged(have: &[Rect], want: &[Rect]) -> bool {
            have == want
        }

        pub fn set(_owner: isize, _rects: &[Rect]) {}
    }

    pub mod cover {
        use std::sync::atomic::{AtomicBool, Ordering};

        use rf_core::desktop::cover::zorder::{Desktop, Neighbour};
        use rf_core::desktop::geom::Rect;

        static RAISED: AtomicBool = AtomicBool::new(false);

        pub fn has_covers() -> bool { false }

        pub fn is_cover(_hwnd: isize) -> bool { false }

        pub fn is_marked_cover(_hwnd: isize) -> bool { false }

        pub fn all() -> Vec<isize> { Vec::new() }

        pub fn is_raised() -> bool {
            RAISED.load(Ordering::Relaxed)
        }

        pub fn set_raised(on: bool) {
            RAISED.store(on, Ordering::Relaxed);
        }

        pub fn set_hot_regions(_hwnd: isize, _rects: &[Rect]) {}

        pub fn is_ours(_hwnd: isize) -> bool { false }

        pub fn desktop_view() -> Desktop {
            Desktop { window: None, above: None }
        }

        pub const COVER_STYLE: u32 = 0x8000_0000 | 0x0400_0000 | 0x0200_0000;

        pub fn cover_ex_style(ex: u32) -> u32 {
            const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
            const WS_EX_APPWINDOW: u32 = 0x0004_0000;
            const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
            (ex | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW & !WS_EX_NOACTIVATE
        }

        pub fn prepare(_hwnd: isize) -> anyhow::Result<()> { Ok(()) }

        pub fn place(_hwnd: isize, _monitor: Rect) -> bool { false }

        pub fn outer_for_client(client: Rect, insets: [i32; 4]) -> Rect {
            Rect::new(client.left - insets[0], client.top - insets[1], client.right + insets[2], client.bottom + insets[3])
        }

        pub fn visible_order() -> Vec<isize> { Vec::new() }

        pub fn reinsert_if_needed() -> bool { false }

        pub fn reinsert_all() {}

        pub fn activate(_hwnd: isize) {}

        pub fn make_not_topmost(_hwnd: isize) {}

        pub struct ZWatch {
            thread: u32,
        }

        impl ZWatch {
            pub fn start(_on_event_cb: impl Fn() + Send + 'static) -> anyhow::Result<ZWatch> {
                Ok(ZWatch { thread: 0 })
            }
        }

        #[allow(dead_code)]
        fn _unused_neighbour(_: Neighbour) {}
    }

    pub mod import {
        use std::path::{Path, PathBuf};

        use rf_core::desktop::import::{ImportFailure, RawPosition};
        use rf_core::desktop::items::{FolderOrigin, ItemId};
        use rf_core::desktop::virtuals::VirtualKind;
        use rf_core::desktop::wallpaper::normalise_path;

        #[derive(Debug, Clone, PartialEq, Eq, Default)]
        pub struct ExplorerPositions {
            pub positions: Vec<RawPosition>,
            pub total: usize,
            pub unmapped: usize,
            pub spacing: Option<(i32, i32)>,
            pub icon_px: Option<i32>,
        }

        pub fn classify(parsing: &str, user_dir: Option<&Path>, public_dir: Option<&Path>) -> Option<ItemId> {
            let p = parsing.trim();
            if p.starts_with("::{") {
                return VirtualKind::from_clsid(p).map(ItemId::virtual_item);
            }
            let path = PathBuf::from(p.replace('/', "\\"));
            let parent = normalise_path(path.parent()?).trim_end_matches('\\').to_string();
            let name = path.file_name()?.to_str()?;
            for (origin, dir) in [(FolderOrigin::User, user_dir), (FolderOrigin::Public, public_dir)] {
                if let Some(d) = dir
                    && normalise_path(d).trim_end_matches('\\') == parent
                {
                    return Some(ItemId::file(origin, name));
                }
            }
            None
        }

        pub fn read_explorer_positions(_user_dir: Option<PathBuf>, _public_dir: Option<PathBuf>) -> Result<ExplorerPositions, ImportFailure> {
            Err(ImportFailure::NoExplorerDesktop)
        }

        pub fn explorer_is_the_shell() -> bool { false }
    }

    pub mod items {
        use std::path::{Path, PathBuf};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        use rf_core::desktop::items::{DesktopFile, DesktopItem, DesktopModel, FolderOrigin, ItemChange, VirtualState, Visibility};
        use rf_core::desktop::registry::RegRead;
        use rf_core::desktop::virtuals::{self, VirtualSettings};

        pub trait Folders: Send + Sync {
            fn dir(&self, origin: FolderOrigin) -> Option<PathBuf>;
            fn list(&self, origin: FolderOrigin) -> Result<Vec<DesktopFile>, String>;
            fn stat(&self, origin: FolderOrigin, name: &str) -> Option<DesktopFile>;
        }

        pub trait VirtualSource: Send + Sync {
            fn settings(&self) -> VirtualSettings;
            fn recycle_full(&self) -> bool;
        }

        pub fn profile_dir() -> Option<PathBuf> {
            crate::known::KnownFolder::Profile.path()
        }

        pub fn user_desktop_dir() -> Option<PathBuf> {
            crate::known::KnownFolder::Desktop.path()
        }

        pub fn public_desktop_dir() -> Option<PathBuf> {
            None
        }

        pub struct SystemFolders {
            user: Mutex<Option<PathBuf>>,
            public: Mutex<Option<PathBuf>>,
        }

        impl SystemFolders {
            pub fn new() -> Self {
                SystemFolders { user: Mutex::new(user_desktop_dir()), public: Mutex::new(public_desktop_dir()) }
            }
            fn lookup(&self, origin: FolderOrigin) -> Option<PathBuf> {
                let (slot, ask) = match origin {
                    FolderOrigin::User => (&self.user, user_desktop_dir as fn() -> Option<PathBuf>),
                    FolderOrigin::Public => (&self.public, public_desktop_dir as fn() -> Option<PathBuf>),
                };
                let mut known = slot.lock().unwrap_or_else(|p| p.into_inner());
                if known.is_none() {
                    *known = ask();
                }
                known.clone()
            }
        }

        impl Default for SystemFolders {
            fn default() -> Self {
                Self::new()
            }
        }

        pub struct PathFolders {
            pub user: Option<PathBuf>,
            pub public: Option<PathBuf>,
        }

        fn list_path(dir: &Path) -> Result<Vec<DesktopFile>, String> {
            let mut out = Vec::new();
            crate::list_dir(dir, 512, &|| false, &mut |batch| out.extend(batch.iter().map(DesktopFile::from_entry))).map_err(|e| e.to_string())?;
            Ok(out)
        }

        fn stat_path(dir: &Path, name: &str) -> Option<DesktopFile> {
            crate::stat_entry(dir, name).ok().flatten().map(|e| DesktopFile::from_entry(&e))
        }

        impl Folders for PathFolders {
            fn dir(&self, origin: FolderOrigin) -> Option<PathBuf> {
                match origin {
                    FolderOrigin::User => self.user.clone(),
                    FolderOrigin::Public => self.public.clone(),
                }
            }
            fn list(&self, origin: FolderOrigin) -> Result<Vec<DesktopFile>, String> {
                list_dir_of(self.dir(origin), origin)
            }
            fn stat(&self, origin: FolderOrigin, name: &str) -> Option<DesktopFile> {
                stat_path(&self.dir(origin)?, name)
            }
        }

        impl Folders for SystemFolders {
            fn dir(&self, origin: FolderOrigin) -> Option<PathBuf> {
                self.lookup(origin)
            }
            fn list(&self, origin: FolderOrigin) -> Result<Vec<DesktopFile>, String> {
                list_dir_of(self.lookup(origin), origin)
            }
            fn stat(&self, origin: FolderOrigin, name: &str) -> Option<DesktopFile> {
                stat_path(&self.lookup(origin)?, name)
            }
        }

        fn list_dir_of(dir: Option<PathBuf>, origin: FolderOrigin) -> Result<Vec<DesktopFile>, String> {
            match dir {
                Some(d) => list_path(&d),
                None => Err(format!("the {origin:?} desktop folder is not known (the system did not say where it is)")),
            }
        }

        #[derive(Default)]
        pub struct LastKnown(AtomicBool);

        impl LastKnown {
            pub fn settle(&self, answer: Option<bool>) -> bool {
                match answer {
                    Some(full) => {
                        self.0.store(full, Ordering::SeqCst);
                        full
                    }
                    None => self.0.load(Ordering::SeqCst),
                }
            }
        }

        pub struct SystemVirtuals {
            pub registry: Arc<dyn RegRead + Send + Sync>,
            last: LastKnown,
            ask: Arc<dyn Fn() -> Option<bool> + Send + Sync>,
        }

        impl SystemVirtuals {
            pub fn new(registry: Arc<dyn RegRead + Send + Sync>) -> Self {
                SystemVirtuals { registry, last: LastKnown::default(), ask: Arc::new(crate::recycle::is_full) }
            }
            pub fn with_asker(registry: Arc<dyn RegRead + Send + Sync>, ask: Arc<dyn Fn() -> Option<bool> + Send + Sync>) -> Self {
                SystemVirtuals { registry, last: LastKnown::default(), ask }
            }
        }

        impl VirtualSource for SystemVirtuals {
            fn settings(&self) -> VirtualSettings {
                virtuals::read(self.registry.as_ref())
            }
            fn recycle_full(&self) -> bool {
                self.last.settle((self.ask)())
            }
        }

        pub struct ChosenVirtuals {
            pub inner: Arc<dyn VirtualSource>,
            pub choices: Arc<dyn Fn() -> virtuals::Choices + Send + Sync>,
        }

        impl VirtualSource for ChosenVirtuals {
            fn settings(&self) -> VirtualSettings {
                virtuals::apply(self.inner.settings(), &(self.choices)())
            }
            fn recycle_full(&self) -> bool {
                self.inner.recycle_full()
            }
        }

        struct State {
            model: DesktopModel,
        }

        pub struct DesktopItems {
            state: Arc<Mutex<State>>,
            folders: Arc<dyn Folders>,
            virtuals: Arc<dyn VirtualSource>,
            on_change: Arc<dyn Fn(Vec<ItemChange>) + Send + Sync>,
        }

        fn virtual_state(v: &dyn VirtualSource) -> VirtualState {
            let s = v.settings();
            let shown = s.shown();
            let recycle_full = shown.contains(&virtuals::VirtualKind::RecycleBin) && v.recycle_full();
            VirtualState { shown, recycle_full, disabled: s.desktop_disabled() }
        }

        impl DesktopItems {
            pub fn start(
                folders: Arc<dyn Folders>,
                virtuals: Arc<dyn VirtualSource>,
                visibility: Visibility,
                _watch_registry: bool,
                on_change: impl Fn(Vec<ItemChange>) + Send + Sync + 'static,
            ) -> DesktopItems {
                let mut model = DesktopModel::new(visibility);
                for o in [FolderOrigin::User, FolderOrigin::Public] {
                    match folders.list(o) {
                        Ok(files) => {
                            model.set_files(o, files);
                        }
                        Err(e) => log::warn!("desktop folder {o:?} not listed: {e}"),
                    }
                }
                let first = virtual_state(virtuals.as_ref());
                model.set_virtuals(first);
                let state = Arc::new(Mutex::new(State { model }));
                let on_change: Arc<dyn Fn(Vec<ItemChange>) + Send + Sync> = Arc::new(on_change);
                DesktopItems { state, folders, virtuals, on_change }
            }

            pub fn watch_recycle_bin(&self) {}

            pub fn listing(&self) -> rf_core::desktop::layout::OwnedListing {
                self.state.lock().unwrap_or_else(|p| p.into_inner()).model.listing()
            }

            pub fn items(&self) -> Vec<DesktopItem> {
                self.state.lock().unwrap_or_else(|p| p.into_inner()).model.items()
            }

            pub fn set_visibility(&self, v: Visibility) {
                let changes = self.state.lock().unwrap_or_else(|p| p.into_inner()).model.set_visibility(v);
                if !changes.is_empty() {
                    (self.on_change)(changes);
                }
            }

            pub fn refresh_virtuals(&self) {
                let vs = virtual_state(self.virtuals.as_ref());
                let changes = self.state.lock().unwrap_or_else(|p| p.into_inner()).model.set_virtuals(vs);
                if !changes.is_empty() {
                    (self.on_change)(changes);
                }
            }

            pub fn rescan(&self) {
                let mut all = Vec::new();
                for o in [FolderOrigin::User, FolderOrigin::Public] {
                    if let Ok(files) = self.folders.list(o) {
                        all.extend(self.state.lock().unwrap_or_else(|p| p.into_inner()).model.set_files(o, files));
                    }
                }
                if !all.is_empty() {
                    (self.on_change)(all);
                }
            }
        }
    }

    pub mod monitors {
        use rf_core::desktop::geom::{Rect, Size};
        use rf_core::desktop::layout::MonitorSpec;

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct MonitorInfo {
            pub device_key: String,
            pub adapter_name: String,
            pub rect: Rect,
            pub work: Rect,
            pub primary: bool,
            pub dpi: u32,
            pub scale_percent: u32,
        }

        impl MonitorInfo {
            pub fn spec(&self) -> MonitorSpec {
                MonitorSpec {
                    device: self.device_key.clone(),
                    size: Size::new(self.rect.width().max(0) as u32, self.rect.height().max(0) as u32),
                    scale_percent: self.scale_percent,
                    work: self.work.offset(-self.rect.left, -self.rect.top).intersect(&Rect::from_size(0, 0, self.rect.width().max(0) as u32, self.rect.height().max(0) as u32)),
                    primary: self.primary,
                    rect: self.rect,
                }
            }
        }

        pub fn make_process_per_monitor_aware() -> bool { false }

        pub fn ensure_unique_keys(monitors: &mut [MonitorInfo]) {
            let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
            for m in monitors.iter_mut() {
                let count = seen.entry(m.device_key.clone()).or_insert(0);
                *count += 1;
                if *count > 1 {
                    m.device_key = format!("{}#{}", m.device_key, m.adapter_name);
                    let count2 = seen.entry(m.device_key.clone()).or_insert(0);
                    *count2 += 1;
                    if *count2 > 1 {
                        m.device_key = format!("{}#{count2}", m.device_key);
                    }
                }
            }
        }

        pub fn list() -> Vec<MonitorInfo> {
            Vec::new()
        }

        pub fn device_rects(ms: &[MonitorInfo]) -> Vec<(String, Rect)> {
            ms.iter().map(|m| (m.device_key.clone(), m.rect)).collect()
        }
    }

    pub mod regnotify {
        use std::sync::Arc;

        pub struct RegWatch;

        pub fn watch_keys(keys: &[&'static str], on_change: Arc<dyn Fn(&'static str) + Send + Sync>) -> RegWatch {
            watch_keys_with(keys, true, on_change)
        }

        pub fn watch_keys_with(_keys: &[&'static str], _subtree: bool, _on_change: Arc<dyn Fn(&'static str) + Send + Sync>) -> RegWatch {
            RegWatch
        }
    }

    pub mod registry {
        use rf_core::desktop::registry::{Hive, RegRead};

        pub struct SystemRegistry;

        impl RegRead for SystemRegistry {
            fn string(&self, _hive: Hive, _key: &str, _name: &str) -> Option<String> { None }
            fn dword(&self, _hive: Hive, _key: &str, _name: &str) -> Option<u32> { None }
            fn binary(&self, _hive: Hive, _key: &str, _name: &str) -> Option<Vec<u8>> { None }
            fn subkeys(&self, _hive: Hive, _key: &str) -> Vec<String> { Vec::new() }
        }
    }

    pub mod render {
        use std::path::Path;
        use std::sync::Arc;

        use rf_core::desktop::geom::{Rect, Rgb};
        use rf_core::desktop::placement::{Plan, TileAnchor};
        use rf_core::desktop::wallpaper::{Stamper, Wallpaper};

        use super::wallcache::DiskCache;
        use crate::thumbs::Bgra;

        pub trait Decoder {
            fn decode(&self, path: &Path) -> anyhow::Result<Bgra>;
        }

        pub struct ImageDecoder;

        impl Decoder for ImageDecoder {
            fn decode(&self, path: &Path) -> anyhow::Result<Bgra> {
                let d = crate::look::decode::decode_full(path, 16384)?;
                let (first, _) = d.frames.into_iter().next().ok_or_else(|| anyhow::anyhow!("no frame"))?;
                Ok(first)
            }
        }

        pub fn compose(_picture: Option<&Bgra>, plan: &Plan, bg: Rgb) -> Bgra {
            let (w, h) = (plan.target.w, plan.target.h);
            let mut data = vec![0u8; w as usize * h as usize * 4];
            for px in data.chunks_exact_mut(4) {
                px.copy_from_slice(&[bg.2, bg.1, bg.0, 255]);
            }
            Bgra { width: w, height: h, data }
        }

        #[derive(Clone)]
        pub struct MonitorBitmap {
            pub device: String,
            pub rect: Rect,
            pub bitmap: Arc<Bgra>,
            pub from_cache: bool,
            pub note: Option<String>,
        }

        pub struct RenderOptions<'a> {
            pub anchor: TileAnchor,
            pub cache: Option<&'a DiskCache>,
        }

        pub fn render_all(wp: &Wallpaper, _opts: &RenderOptions, _decoder: &dyn Decoder, _stamper: &dyn Stamper) -> Vec<MonitorBitmap> {
            wp.monitors
                .iter()
                .map(|m| {
                    let p = Plan::solid(m.rect.size());
                    MonitorBitmap {
                        device: m.device.clone(),
                        rect: m.rect,
                        bitmap: Arc::new(compose(None, &p, wp.background)),
                        from_cache: false,
                        note: None,
                    }
                })
                .collect()
        }

        pub fn spawn(wp: Wallpaper, anchor: TileAnchor, cache: Option<DiskCache>, done: impl FnOnce(Vec<MonitorBitmap>) + Send + 'static) -> std::io::Result<std::thread::JoinHandle<()>> {
            std::thread::Builder::new().name("rf-wallpaper".into()).spawn(move || {
                let r = render_all(&wp, &RenderOptions { anchor, cache: cache.as_ref() }, &ImageDecoder, &super::wallpaper::DiskStamper);
                done(r);
            })
        }
    }

    pub mod shared_delete {
        use std::path::{Component, Path, PathBuf};

        pub const ARG: &str = "--delete-shared-desktop";

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Outcome {
            Done,
            Declined,
            Failed,
        }

        pub fn is_direct_child(path: &Path, dir: &Path) -> bool {
            let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_start_matches(r"\\?\").trim_end_matches('\\').to_lowercase();
            let (p, d) = (norm(path), norm(dir));
            let Some(rest) = p.strip_prefix(&d) else { return false };
            let Some(name) = rest.strip_prefix('\\') else { return false };
            if name.is_empty() || name.contains('\\') || name == "." || name == ".." {
                return false;
            }
            !Path::new(&p).components().any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        }

        pub fn command_line(paths: &[PathBuf]) -> Option<String> {
            let mut line = String::from(ARG);
            for p in paths {
                let s = p.to_string_lossy();
                if s.is_empty() || s.contains('"') || s.ends_with('\\') {
                    return None;
                }
                line.push_str(" \"");
                line.push_str(&s);
                line.push('"');
            }
            Some(line)
        }

        pub fn delete_elevated(_paths: &[PathBuf]) -> Outcome {
            Outcome::Failed
        }

        pub fn helper_main(_args: &[String]) -> i32 { 0 }
    }

    pub mod showdesktop {
        use rf_core::desktop::cover::Hwnd;
        use rf_core::desktop::cover::showdesktop::{Action, Now, State, Win};

        pub trait WindowOps {
            fn z_order(&self) -> Vec<Win>;
            fn now(&self, windows: &[Hwnd]) -> Vec<Now>;
            fn minimize(&self, hwnd: Hwnd);
            fn restore(&self, hwnd: Hwnd);
            fn order(&self, top_to_bottom: &[Hwnd]);
            fn raise_desktop(&self, raised: bool);
        }

        pub struct Driver<O: WindowOps> {
            pub ops: O,
            state: State,
        }

        impl<O: WindowOps> Driver<O> {
            pub fn new(ops: O) -> Driver<O> {
                Driver { ops, state: State::default() }
            }

            pub fn showing(&self) -> bool {
                self.state.showing()
            }

            fn run(&self, action: Action) {
                match action {
                    Action::Minimize { windows, raise_desktop } => {
                        for h in windows {
                            self.ops.minimize(h);
                        }
                        if raise_desktop {
                            self.ops.raise_desktop(true);
                        }
                    }
                    Action::Restore { windows, lower_desktop } => {
                        if lower_desktop {
                            self.ops.raise_desktop(false);
                        }
                        for &h in &windows {
                            self.ops.restore(h);
                        }
                        let top_to_bottom: Vec<Hwnd> = windows.iter().rev().copied().collect();
                        if !top_to_bottom.is_empty() {
                            self.ops.order(&top_to_bottom);
                        }
                    }
                    Action::Nothing => {}
                }
            }

            pub fn toggle_show_desktop(&mut self) {
                let z = self.ops.z_order();
                let now = self.ops.now(self.state.remembered());
                let action = self.state.toggle_show_desktop(&z, &now);
                self.run(action);
            }

            pub fn minimize_all(&mut self) {
                let z = self.ops.z_order();
                let action = self.state.minimize_all(&z);
                self.run(action);
            }

            pub fn undo_minimize_all(&mut self) {
                let now = self.ops.now(self.state.remembered());
                let action = self.state.undo(&now);
                self.run(action);
            }
        }

        pub fn explorer_running() -> bool { false }

        pub fn explorer_toggle_desktop() -> windows::core::Result<()> {
            Err(windows::core::Error)
        }

        pub struct SystemOps;

        impl WindowOps for SystemOps {
            fn z_order(&self) -> Vec<Win> { Vec::new() }
            fn now(&self, _windows: &[Hwnd]) -> Vec<Now> { Vec::new() }
            fn minimize(&self, _hwnd: Hwnd) {}
            fn restore(&self, _hwnd: Hwnd) {}
            fn order(&self, _top_to_bottom: &[Hwnd]) {}
            fn raise_desktop(&self, _raised: bool) {}
        }

        pub fn order_now(_top_to_bottom: &[Hwnd]) {}
    }

    pub mod themewall {
        use std::path::{Path, PathBuf};

        #[derive(Clone, Debug, PartialEq, Eq, Default)]
        pub struct ThemeWallpaper {
            pub path: String,
            pub style: Option<String>,
            pub tile: Option<String>,
        }

        pub fn decode(bytes: &[u8]) -> String {
            if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
                let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                return String::from_utf16_lossy(&units);
            }
            let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            String::from_utf8_lossy(bytes).into_owned()
        }

        pub fn wallpaper_of(text: &str) -> Option<ThemeWallpaper> {
            let mut inside = false;
            let mut w = ThemeWallpaper::default();
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    inside = line.eq_ignore_ascii_case(r"[Control Panel\Desktop]");
                    continue;
                }
                if !inside || line.starts_with(';') {
                    continue;
                }
                let Some((key, value)) = line.split_once('=') else { continue };
                let (key, value) = (key.trim(), value.trim().trim_matches('"').to_string());
                if key.eq_ignore_ascii_case("Wallpaper") {
                    w.path = value;
                } else if key.eq_ignore_ascii_case("WallpaperStyle") {
                    w.style = Some(value);
                } else if key.eq_ignore_ascii_case("TileWallpaper") {
                    w.tile = Some(value);
                }
            }
            (!w.path.is_empty()).then_some(w)
        }

        pub fn expand(s: &str, var: &dyn Fn(&str) -> Option<String>) -> String {
            let mut out = String::new();
            let mut rest = s;
            while let Some(start) = rest.find('%') {
                out.push_str(&rest[..start]);
                let after = &rest[start + 1..];
                match after.find('%') {
                    Some(end) if end > 0 => {
                        let name = &after[..end];
                        match var(name) {
                            Some(v) => out.push_str(&v),
                            None => {
                                out.push('%');
                                out.push_str(name);
                                out.push('%');
                            }
                        }
                        rest = &after[end + 1..];
                    }
                    _ => {
                        out.push('%');
                        rest = after;
                    }
                }
            }
            out.push_str(rest);
            out
        }

        pub fn current_theme() -> Option<PathBuf> {
            None
        }

        pub fn apply(_theme: &Path) -> Result<PathBuf, String> {
            Err("themes are not applied on Linux yet".into())
        }
    }

    pub mod wallcache {
        use std::hash::{Hash, Hasher};
        use std::path::PathBuf;

        use rf_core::desktop::wallpaper::CacheKey;

        use crate::thumbs::Bgra;

        #[derive(Debug, Clone)]
        pub struct DiskCache {
            dir: PathBuf,
            max_entries: usize,
        }

        impl DiskCache {
            pub fn new(dir: PathBuf, max_entries: usize) -> Self {
                DiskCache { dir, max_entries: max_entries.max(1) }
            }

            pub fn dir(&self) -> &std::path::Path {
                &self.dir
            }

            pub fn file_for(&self, key: &CacheKey) -> PathBuf {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                key.canonical().hash(&mut h);
                self.dir.join(format!("{:016x}.rfwall", h.finish()))
            }

            pub fn get(&self, _key: &CacheKey) -> Option<Bgra> {
                None
            }

            pub fn put(&self, _key: &CacheKey, _b: &Bgra) -> std::io::Result<()> {
                Ok(())
            }

            pub fn prune(&self) {}
        }
    }

    pub mod wallhost {
        use rf_core::desktop::cover::zorder::{HWND_BOTTOM, HWND_TOP};
        use rf_core::desktop::geom::Rect;

        pub const WIN11_24H2_BUILD: u32 = 26_100;
        pub const WM_SPAWN_WORKER: u32 = 0x052C;

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum HostLayout {
            ChildWorkerW,
            SiblingWorkerW,
        }

        pub fn parse_build_number(build: &str) -> Option<u32> {
            build.trim().split('.').next()?.parse::<u32>().ok()
        }

        pub fn layout_for_build(build: Option<u32>) -> HostLayout {
            match build {
                Some(b) if b >= WIN11_24H2_BUILD => HostLayout::ChildWorkerW,
                _ => HostLayout::SiblingWorkerW,
            }
        }

        pub fn should_run(enabled: bool, has_shell_window: bool, foreign_progman: bool) -> bool {
            enabled && !has_shell_window && !foreign_progman
        }

        pub fn progman_ex_style() -> u32 {
            const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
            const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
            const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP
        }

        pub fn worker_sibling_ex_style() -> u32 {
            const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
            const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
        }

        pub fn worker_rect(layout: HostLayout, virtual_screen: Rect) -> Rect {
            match layout {
                HostLayout::ChildWorkerW => Rect::new(0, 0, virtual_screen.width(), virtual_screen.height()),
                HostLayout::SiblingWorkerW => virtual_screen,
            }
        }

        pub fn is_shell_app_runtime(program: &str) -> bool {
            program.eq_ignore_ascii_case("ShellAppRuntime.exe")
        }

        pub fn insert_above_floor(floor_prev: Option<(isize, bool)>, me: isize) -> Option<isize> {
            match floor_prev {
                None => Some(HWND_TOP),
                Some((prev, false)) if prev == me => None,
                Some((_, true)) => Some(HWND_TOP),
                Some((prev, false)) => Some(prev),
            }
        }

        pub fn z_target_progman(
            raised: bool,
            lowest_cover: Option<isize>,
            below_exists: bool,
            below_prev: Option<(isize, bool)>,
            me: isize,
        ) -> Option<isize> {
            if raised && let Some(cover) = lowest_cover {
                return Some(cover);
            }
            if below_exists {
                return insert_above_floor(below_prev, me);
            }
            Some(HWND_BOTTOM)
        }

        pub fn z_target_sibling_worker(
            raised: bool,
            progman: Option<isize>,
            floor_exists: bool,
            floor_prev: Option<(isize, bool)>,
            me: isize,
        ) -> Option<isize> {
            if raised && let Some(p) = progman {
                return Some(p);
            }
            if floor_exists {
                return insert_above_floor(floor_prev, me);
            }
            Some(HWND_BOTTOM)
        }

        pub fn monitor_has_live_wallpaper(monitor: Rect, child_rects: &[Rect]) -> bool {
            let mon_area = i64::from(monitor.width().max(0)) * i64::from(monitor.height().max(0));
            if mon_area <= 0 {
                return false;
            }
            child_rects.iter().any(|r| {
                let il = monitor.left.max(r.left);
                let it = monitor.top.max(r.top);
                let ir = monitor.right.min(r.right);
                let ib = monitor.bottom.min(r.bottom);
                let overlap = i64::from((ir - il).max(0)) * i64::from((ib - it).max(0));
                overlap * 2 >= mon_area
            })
        }

        pub fn anchor_hwnd() -> Option<isize> { None }

        pub fn is_running() -> bool { false }

        pub fn spawn_epoch() -> u64 { 0 }

        pub fn active_wallpaper_rects() -> Vec<Rect> { Vec::new() }

        pub fn explorer_desktop_anchor(shell_hwnd: isize) -> isize {
            shell_hwnd
        }

        pub fn sync(_enabled: bool) -> bool { false }

        pub fn stop() {}

        pub fn sync_zorder(_raised: bool, _lowest_cover: Option<isize>) {}

        pub fn sync_geometry() {}

        pub fn wallpaper_app_of(exe_name: &str) -> Option<&'static str> {
            let e = exe_name.to_ascii_lowercase();
            if e == "wallpaper32.exe" || e == "wallpaper64.exe" {
                Some("Wallpaper Engine")
            } else if e.starts_with("lively") && e.ends_with(".exe") {
                Some("Lively")
            } else {
                None
            }
        }

        pub fn wallpaper_app_running() -> Option<&'static str> {
            None
        }
    }

    pub mod wallpaper {
        use std::path::{Path, PathBuf};

        use anyhow::Context;
        use rf_core::desktop::geom::{Rect, Rgb};
        use rf_core::desktop::placement::Position;
        use rf_core::desktop::registry::RegRead;
        use rf_core::desktop::wallpaper::{
            BackgroundKind, FileStamp, KEY_WALLPAPERS, MonitorWallpaper, SlideshowInfo, Source, Stamper, Wallpaper, read_registry, virtual_desktops,
        };

        pub trait DesktopWallpaperApi {
            fn monitor_count(&self) -> anyhow::Result<u32>;
            fn monitor_path(&self, index: u32) -> anyhow::Result<String>;
            fn monitor_rect(&self, path: &str) -> anyhow::Result<Rect>;
            fn wallpaper(&self, path: &str) -> anyhow::Result<String>;
            fn position(&self) -> anyhow::Result<i32>;
            fn background(&self) -> anyhow::Result<u32>;
            fn slideshow(&self) -> anyhow::Result<(i32, i32, u32)>;
        }

        pub fn read_from_api(api: &dyn DesktopWallpaperApi, registry: &dyn RegRead) -> anyhow::Result<Wallpaper> {
            let n = api.monitor_count().context("GetMonitorDevicePathCount")?;
            let mut monitors = Vec::new();
            for i in 0..n {
                let path = api.monitor_path(i).with_context(|| format!("GetMonitorDevicePathAt({i})"))?;
                let Ok(rect) = api.monitor_rect(&path) else { continue };
                let picture = api.wallpaper(&path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).map(PathBuf::from);
                monitors.push(MonitorWallpaper { device: path, rect, picture });
            }
            anyhow::ensure!(n == 0 || !monitors.is_empty(), "GetMonitorRECT failed for all {n} monitor(s)");
            let fallback = read_registry(registry, &[]);
            let (position, position_assumed) = match api.position().ok().and_then(Position::from_dwpos) {
                Some(p) => (p, false),
                None => (fallback.position, fallback.position_assumed),
            };
            inherit_span_pictures(&mut monitors, position);
            let slideshow = api.slideshow().ok().map(|(state, options, tick)| SlideshowInfo::from_com(state, options, tick));
            let mut kind = BackgroundKind::from_registry(registry.dword(rf_core::desktop::registry::Hive::CurrentUser, KEY_WALLPAPERS, "BackgroundType"));
            if kind == BackgroundKind::Picture && slideshow.is_some_and(|s| s.running) {
                kind = BackgroundKind::Slideshow;
            }
            Ok(Wallpaper {
                source: Source::DesktopWallpaperCom,
                monitors,
                position,
                position_assumed,
                background: api.background().map(Rgb::from_colorref).unwrap_or(fallback.background),
                kind,
                slideshow,
                per_desktop: virtual_desktops(registry),
            })
        }

        fn inherit_span_pictures(monitors: &mut [MonitorWallpaper], position: Position) {
            if position != Position::Span {
                return;
            }
            let Some(shared) = monitors.iter().find_map(|m| m.picture.clone()) else {
                return;
            };
            for m in monitors {
                if m.picture.is_none() {
                    m.picture = Some(shared.clone());
                }
            }
        }

        pub fn next_slideshow_picture() -> anyhow::Result<()> {
            Ok(())
        }

        pub fn read_com(_registry: std::sync::Arc<dyn RegRead + Send + Sync>) -> anyhow::Result<Wallpaper> {
            anyhow::bail!("IDesktopWallpaper is not available on Linux")
        }

        pub fn current(registry: std::sync::Arc<dyn RegRead + Send + Sync>, monitors: &[(String, Rect)]) -> Wallpaper {
            read_registry(registry.as_ref(), monitors)
        }

        pub fn current_via(route: rf_core::desktop::cover::bare::Route, registry: std::sync::Arc<dyn RegRead + Send + Sync>, monitors: &[(String, Rect)]) -> Wallpaper {
            use rf_core::desktop::cover::bare::Route;
            match route {
                Route::ComThenRegistry => current(registry, monitors),
                Route::RegistryOnly => read_registry(registry.as_ref(), monitors),
            }
        }

        pub struct DiskStamper;

        impl Stamper for DiskStamper {
            fn stamp(&self, path: &Path) -> Option<FileStamp> {
                let md = std::fs::metadata(path).ok()?;
                let ms = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
                Some(FileStamp { modified_ms: ms, size: md.len() })
            }
        }

        pub fn file_type(path: &Path) -> Option<&'static str> {
            use std::io::Read;
            let mut head = [0u8; 16];
            let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
            rf_core::desktop::wallpaper::sniff_format(&head[..n])
        }
    }

    pub mod wallwatch {
        use std::path::PathBuf;
        use std::sync::Arc;
        use std::time::Duration;

        pub use rf_core::desktop::wallpaper::{Cause, Changed, is_wallpaper_setting_change};
        use rf_core::desktop::wallpaper::{Stamper, Wallpaper};

        pub trait WallpaperWatch {
            fn start(&self, notify: Arc<dyn Fn(Cause) + Send + Sync>) -> Box<dyn Send>;
        }

        pub trait WallpaperReader: Send + Sync {
            fn read(&self) -> Wallpaper;
        }

        pub struct SystemWatch {
            pub themes_dir: Option<PathBuf>,
        }

        impl SystemWatch {
            pub fn standard() -> Self {
                SystemWatch { themes_dir: std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Themes")).filter(|p| p.is_dir()) }
            }
        }

        impl WallpaperWatch for SystemWatch {
            fn start(&self, _notify: Arc<dyn Fn(Cause) + Send + Sync>) -> Box<dyn Send> {
                Box::new(())
            }
        }

        pub struct Follower {
            _guard: Box<dyn Send>,
        }

        impl Follower {
            pub fn start(
                watch: &dyn WallpaperWatch,
                _reader: Arc<dyn WallpaperReader>,
                _stamper: Arc<dyn Stamper + Send + Sync>,
                _debounce: Duration,
                _on_change: impl Fn(Wallpaper, Changed) + Send + Sync + 'static,
            ) -> Follower {
                let guard = watch.start(Arc::new(|_| {}));
                Follower { _guard: guard }
            }

            pub fn poke(&self, _cause: Cause) {}
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum GateError {
        Busy,
        TimedOut,
    }

    pub struct Gate(std::sync::atomic::AtomicBool);

    impl Gate {
        pub const fn new() -> Self {
            Gate(std::sync::atomic::AtomicBool::new(false))
        }

        pub fn call<R: Send + 'static>(&'static self, limit: Duration, f: impl FnOnce() -> R + Send + 'static) -> Result<R, GateError> {
            use std::sync::atomic::Ordering;
            if self.0.swap(true, Ordering::AcqRel) {
                return Err(GateError::Busy);
            }
            struct Open(&'static Gate);
            impl Drop for Open {
                fn drop(&mut self) {
                    self.0.0.store(false, Ordering::Release);
                }
            }
            let guard = Open(self);
            match crate::sta::call(limit, move || {
                let _open = guard;
                f()
            }) {
                Some(r) => Ok(r),
                None => Err(GateError::TimedOut),
            }
        }
    }

    impl Default for Gate {
        fn default() -> Self {
            Self::new()
        }
    }

    pub mod explorer_icons {
        //! Explorer's desktop icons are Explorer's own: hiding them or giving them back does nothing on Linux.
        use std::path::Path;

        pub const RECORD_FILE: &str = "explorer-icons-hidden.txt";
        pub fn hide(_record: Option<&Path>) {}
        pub fn show_back(_record: Option<&Path>) {}
        pub fn show_back_now() -> bool { false }
        pub fn recover(_record: &Path) {}
    }
