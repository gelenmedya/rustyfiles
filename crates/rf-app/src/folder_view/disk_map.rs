//! The map follows the folder's listing. A tile points at a visible row, so the list owns selection and opening files.
use super::*;
use rf_core::treemap::{Rect, squarify};
use rf_win::diskusage::{DiskTree, Metric};

#[derive(Clone)]
struct ResizeMap(EntityId);

#[derive(Default)]
pub(super) struct DiskMap {
    prefs: DiskMapPrefs,
    expanded: bool,
    options: bool,
    focus_kind: Option<usize>,
    elapsed: Duration,
    data: Overview,
    area: Size<Pixels>,
    root: Option<PathBuf>,
    tree: Option<Arc<DiskTree>>,
    scan: Option<Task<()>>,
    progress: (u64, u64),
    started: Option<Instant>,
    measured: Option<PathBuf>,
    listing: Option<(PathBuf, u64, u64)>,
    layout: Option<Task<()>>,
    ready: bool,
    hover: Option<usize>,
}

mod layout;
mod controls;
use crate::settings::{DiskMapPrefs, MapColor};
use layout::Overview;
mod paint;

impl DiskMap {
    fn start(&mut self, path: PathBuf, cx: &mut Context<FolderView>) {
        *self = Self { prefs: self.prefs, expanded: self.expanded, options: self.options, area: self.area, root: Some(path.clone()), ..Default::default() };
        // Dropping the task also drops DiskScan, which cancels the walk.
        self.started = Some(Instant::now());
        let scan = rf_win::diskusage::DiskScan::start_with(path, crate::admin_helper::fast_tree);
        self.scan = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let done = view.update(cx, |v, cx| {
                    let Some(map) = &mut v.disk_map else { return true };
                    map.progress = scan.progress();
                    map.tree = scan.take().map(Arc::new);
                    cx.notify();
                    map.tree.is_some()
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        }));
    }
}

impl FolderView {
    pub(crate) fn can_show_disk_map(&self, cx: &App) -> bool {
        let Location::Path(path) = self.location() else { return false };
        !rf_core::hyperdrive::is_cloud(path) && !crate::archive_view::is_browsable_path_by_name(path)
            && self.sizes_allowed_on_this_place(cx)
    }

    pub(crate) fn disk_map_open(&self) -> bool {
        self.disk_map.is_some()
    }

    pub(crate) fn toggle_disk_map(&mut self, cx: &mut Context<Self>) {
        if self.disk_map.take().is_none() {
            let mut prefs = cx.global::<crate::settings::Settings>().disk_map;
            prefs.depth = prefs.depth.clamp(1, 5);
            prefs.height = if prefs.height.is_finite() { prefs.height.clamp(150., 2400.) } else { 312. };
            self.disk_map = Some(DiskMap { prefs, ..Default::default() });
        }
        cx.notify();
    }

    pub(super) fn refresh_disk_map(&mut self) {
        if let Some(map) = &mut self.disk_map {
            *map = DiskMap { prefs: map.prefs, expanded: map.expanded, options: map.options, area: map.area, ..Default::default() };
        }
    }

    fn prepare_map(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let map = self.disk_map.as_mut().unwrap();
        if !map.root.as_ref().is_some_and(|root| path.starts_with(root)) {
            map.start(path.clone(), cx);
        }
        let key = (path.clone(), self.view_gen, self.entries_gen);
        if map.listing.as_ref() == Some(&key) {
            return;
        }
        map.data = Overview::default();
        map.hover = None;
        map.layout = None;
        map.ready = false;
        let Some(tree) = map.tree.clone().filter(|_| !self.loading) else { return };
        let measure = map.measured.as_ref() != Some(&path);
        map.listing = Some(key.clone());
        let prefs = map.prefs;
        let metric = if prefs.allocated { Metric::OnDisk } else { Metric::Logical };
        let visible = self.visible.clone();
        let entries = self.entries.clone();
        // Matching by name also excludes hidden files, filtered rows and folded groups.
        map.layout = Some(cx.spawn(async move |view, cx| {
            let folder = path.clone();
            let tiles = cx.background_executor().spawn(async move {
                let id = tree.find(&folder)?;
                let rows = visible.iter().map(|&ei| entries[ei as usize].name.clone()).collect();
                let sizes = measure.then(|| tree.children(id).filter(|&c| tree.is_dir(c)).map(|c| {
                    let size = rf_win::foldersize::FolderSize {
                        bytes: tree.size(c), allocated: Some(tree.allocated(c)), files: u64::from(tree.files(c)), ..Default::default()
                    };
                    (folder.join(tree.name(c)), DirSize::Done(size))
                }).collect::<Vec<_>>());
                Some((layout::overview(&tree, id, rows, prefs, metric), sizes))
            }).await;
            let _ = view.update(cx, |v, cx| {
                if v.location().path() != Some(path.as_path()) || (v.view_gen, v.entries_gen) != (key.1, key.2) {
                    return;
                }
                let Some(map) = &mut v.disk_map else { return };
                match tiles {
                    Some((tiles, sizes)) => {
                        map.data = tiles;
                        if let Some(started) = map.started.take() {
                            map.elapsed = started.elapsed();
                            log::info!("disk map: first layout {:?}", map.elapsed);
                        }
                        map.ready = true;
                        // Sorting may move the rows. The next layout matches them again without walking the disk.
                        if let Some(sizes) = sizes {
                            map.measured = Some(path);
                            v.folder_sizes.extend(sizes);
                            v.resort_for_sizes(cx);
                        }
                    }
                    // A new folder or a junction can be absent from the parent scan.
                    None => map.start(path, cx),
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn with_disk_map(&mut self, content: AnyElement, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if self.disk_map.is_none() {
            return content;
        }
        let Some(path) = self.location().path().filter(|_| self.can_show_disk_map(cx)) else {
            self.refresh_disk_map();
            return content;
        };
        self.prepare_map(path.to_path_buf(), cx);
        let map = self.disk_map.as_ref().unwrap();
        let height = map.prefs.height;
        let (w, h) = (f32::from(map.area.width), f32::from(map.area.height));
        let view = cx.entity();
        let probe = canvas(move |bounds, window, cx| {
            view.update(cx, |v, cx| {
                if let Some(map) = &mut v.disk_map && map.area != bounds.size {
                    map.area = bounds.size;
                    cx.notify();
                    window.request_animation_frame();
                }
            });
        }, |_, _, _, _| {}).absolute().size_full();
        let mut body = div().id("map-body").relative().size_full().overflow_hidden().child(probe)
            .on_mouse_up(MouseButton::Right, cx.listener(|v, _, window, cx| {
                if v.right_press.take().is_some() {
                    v.show_context_menu(false, window, cx);
                }
            }));
        body = self.paint_tiles(body, map, p, w, h, cx);
        let header = self.map_controls(map, p, w, cx);
        let divider = div().id("map-divider").h(px(5.)).flex_shrink_0().cursor_row_resize()
            .border_t_1().border_color(p.divider).hover(|s| s.bg(p.accent))
            .on_drag(ResizeMap(cx.entity_id()), |_, _, _, cx| cx.new(|_| ColumnGhost));
        v_flex().size_full().overflow_hidden()
            .on_drag_move(cx.listener(|v, e: &DragMoveEvent<ResizeMap>, _, cx| {
                if e.drag(cx).0 == cx.entity_id() && let Some(map) = &mut v.disk_map {
                    let max = (f32::from(e.bounds.size.height) * 0.80).max(150.);
                    map.prefs.height = f32::from(e.bounds.bottom() - e.event.position.y).clamp(150., max);
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|v, drag: &ResizeMap, _, cx| {
                if drag.0 == cx.entity_id() && let Some(map) = &v.disk_map {
                    let height = map.prefs.height;
                    crate::settings::update(cx, |s| s.disk_map.height = height);
                }
            }))
            .when(!map.expanded, |d| d.child(div().relative().flex_1().min_h_0().overflow_hidden().child(content)))
            .child(v_flex().when(map.expanded, |d| d.h_full())
                .when(!map.expanded, |d| d.h(px(if map.options { height.max(314.) } else { height })).max_h(relative(0.80)).child(divider))
                .flex_shrink_0().overflow_hidden().child(header).child(div().relative().flex_1().min_h_0().mx_1().mb_1().child(body)))
            .into_any_element()
    }

    pub(super) fn map_highlights(&self, vi: usize) -> bool {
        self.disk_map.as_ref().is_some_and(|map| map.hover == Some(vi))
    }

    pub(super) fn map_touched(&mut self, touched: &rf_core::touched::Touched, cx: &mut Context<Self>) {
        if self.disk_map.as_ref().and_then(|m| m.root.as_ref()).is_some_and(|root| touched.inside(root)) {
            self.refresh_disk_map();
            cx.notify();
        }
    }

    pub(super) fn map_hover(&mut self, vi: usize, on: bool, cx: &mut Context<Self>) {
        if let Some(map) = &mut self.disk_map && (on || map.hover == Some(vi)) {
            map.hover = on.then_some(vi);
            cx.notify();
        }
    }
}
