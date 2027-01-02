use super::*;

pub(super) const KINDS: usize = 8;
type Totals = [u64; KINDS];

#[derive(Default)]
pub(super) struct Overview {
    pub tiles: Vec<Tile>,
    pub shown: u64,
    pub total: u64,
    pub files: u32,
    pub kinds: Totals,
}

#[derive(Default)]
pub(super) struct Tile {
    pub id: Option<u32>,
    pub row: Option<usize>,
    pub bytes: u64,
    pub children: Vec<Tile>,
    pub kinds: Totals,
}

fn kind(name: &str) -> usize {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    match icons::category_for_ext(&ext.to_ascii_lowercase()) {
        Category::Image => 0,
        Category::Video => 1,
        Category::Audio => 2,
        Category::Archive => 3,
        Category::Code => 4,
        Category::Document | Category::Spreadsheet | Category::Pdf | Category::Text => 5,
        Category::Executable => 6,
        _ => 7,
    }
}

fn add(to: &mut Totals, from: &Totals) {
    for (a, b) in to.iter_mut().zip(from) { *a += b; }
}

// Only the type view visits files below the last level drawn. Walk each branch once, off the UI thread.
fn count(t: &DiskTree, id: u32, metric: Metric, totals: &mut Totals) {
    let mut stack = vec![id];
    while let Some(i) = stack.pop() {
        if t.is_dir(i) {
            for c in t.children(i) {
                if t.is_dir(c) { stack.push(c); }
                else { totals[kind(t.name(c))] += t.weight(c, metric); }
            }
        } else {
            totals[kind(t.name(i))] += t.weight(i, metric);
        }
    }
}

struct Builder<'a> {
    tree: &'a DiskTree,
    metric: Metric,
    types: bool,
    minimum: u64,
    total: u64,
}

impl Builder<'_> {
    fn level(&self, parent: u32, rows: Option<&HashMap<Arc<str>, usize>>, depth: u8, limit: usize) -> Vec<Tile> {
        let t = self.tree;
        let mut items = Vec::new();
        let mut other = Tile::default();
        for id in t.children(parent) {
            let bytes = t.weight(id, self.metric);
            if bytes == 0 { continue; }
            let row = rows.and_then(|r| r.get(t.name(id))).copied();
            if rows.is_some() && row.is_none() { continue; }
            if bytes < self.minimum {
                other.bytes += bytes;
                if self.types { count(t, id, self.metric, &mut other.kinds); }
            } else {
                items.push((id, row, bytes));
            }
        }
        let cmp = |a: &(u32, Option<usize>, u64), b: &(u32, Option<usize>, u64)| b.2.cmp(&a.2)
            .then_with(|| t.name(a.0).cmp(t.name(b.0)));
        if items.len() > limit {
            items.select_nth_unstable_by(limit, cmp);
            for (id, _, bytes) in items.drain(limit..) {
                other.bytes += bytes;
                if self.types { count(t, id, self.metric, &mut other.kinds); }
            }
        }
        items.sort_unstable_by(cmp);
        let mut result = Vec::new();
        for (id, row, bytes) in items {
            let mut tile = Tile { id: Some(id), row, bytes, ..Default::default() };
            // Bound the number of rectangles at each depth by the share of the whole map.
            let budget = (bytes as f64 / self.total.max(1) as f64 * 240.) as usize;
            if depth > 1 && budget >= 2 && t.is_dir(id) {
                tile.children = self.level(id, None, depth - 1, budget.min(100));
            }
            if self.types {
                if tile.children.is_empty() { count(t, id, self.metric, &mut tile.kinds); }
                else { for child in &tile.children { add(&mut tile.kinds, &child.kinds); } }
            }
            result.push(tile);
        }
        if other.bytes > 0 {
            let at = result.partition_point(|t| t.bytes >= other.bytes);
            result.insert(at, other);
        }
        result
    }
}

pub(super) fn overview(tree: &DiskTree, id: u32, rows: Vec<Arc<str>>, prefs: DiskMapPrefs, metric: Metric) -> Overview {
    let rows: HashMap<_, _> = rows.into_iter().enumerate().map(|(i, name)| (name, i)).collect();
    let mut data = Overview { total: tree.weight(id, metric), files: tree.files(id), ..Default::default() };
    let builder = Builder { tree, metric, total: data.total, types: prefs.color == MapColor::Type,
        minimum: u64::from(prefs.minimum_mb) * 1024 * 1024 };
    let depth = if prefs.color == MapColor::Modified { 1 } else { prefs.depth };
    data.tiles = builder.level(id, Some(&rows), depth, 160);
    for tile in &data.tiles {
        data.shown += tile.bytes;
        add(&mut data.kinds, &tile.kinds);
    }
    data
}

pub(super) struct Cell<'a> {
    pub tile: &'a Tile,
    pub rect: Rect,
    pub head: bool,
    pub row: Option<usize>,
    pub group: usize,
    pub level: usize,
}

pub(super) fn cells<'a>(items: &'a [Tile], bounds: Rect, parent: Option<(usize, usize)>, level: usize, out: &mut Vec<Cell<'a>>) {
    let weights: Vec<_> = items.iter().map(|t| t.bytes).collect();
    for (i, (tile, rect)) in items.iter().zip(squarify(&weights, bounds)).enumerate() {
        let r = rect.inset(1.);
        if r.w < 2. || r.h < 2. { continue; }
        let row = tile.row.or_else(|| parent.map(|p| p.0));
        let group = parent.map_or(i, |p| p.1);
        let head = !tile.children.is_empty() && r.w >= 115. && r.h >= 74. && row.is_some();
        let area = if head { Rect::new(r.x, r.y, r.w, 22.) } else { r };
        out.push(Cell { tile, rect: area, head, row, group, level });
        if head {
            let inner = Rect::new(r.x + 2., r.y + 22., r.w - 4., r.h - 23.);
            cells(&tile.children, inner, row.map(|vi| (vi, group)), level + 1, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DiskMapPrefs, MapColor, DiskTree, AtomicBool, now_ms, overview, Metric, cells, Rect, Tile};
    use rf_win::diskusage::Progress;

    #[test]
    fn folders_keep_their_rows_and_type_totals_after_filtering() {
        let path = std::env::temp_dir().join(format!("rf-map-fixture-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir(&path).unwrap();
        std::fs::create_dir(path.join("album")).unwrap();
        std::fs::write(path.join("album/photo.JPG"), [1u8; 42]).unwrap();
        std::fs::write(path.join("notes.txt"), [2u8; 7]).unwrap();
        std::fs::write(path.join("hidden.bin"), [3u8; 13]).unwrap();
        let tree = DiskTree::build(&path, &AtomicBool::new(false), &Progress::default());
        std::fs::remove_file(path.join("album/photo.JPG")).unwrap();
        std::fs::remove_file(path.join("notes.txt")).unwrap();
        std::fs::remove_file(path.join("hidden.bin")).unwrap();
        std::fs::remove_dir(path.join("album")).unwrap();
        std::fs::remove_dir(path).unwrap();
        let rows = vec!["notes.txt".into(), "album".into()];
        let prefs = DiskMapPrefs { color: MapColor::Type, ..Default::default() };
        let data = overview(&tree, 0, rows.clone(), prefs, Metric::Logical);
        assert_eq!((data.shown, data.total), (49, 62));
        assert_eq!(data.tiles[0].row, Some(1));
        assert_eq!(data.tiles[1].row, Some(0));
        assert_eq!(data.kinds[0], 42);
        assert_eq!(data.kinds.iter().sum::<u64>(), data.shown);
        let mut rects = Vec::new();
        cells(&data.tiles, Rect::new(0., 0., 950., 270.), None, 0, &mut rects);
        assert!(rects.iter().any(|c| c.level == 1 && c.row == Some(1) && c.tile.row.is_none()));
        let flat = overview(&tree, 0, rows.clone(), DiskMapPrefs { depth: 1, ..prefs }, Metric::Logical);
        assert!(flat.tiles.iter().all(|tile| tile.children.is_empty()));
        let grouped = overview(&tree, 0, rows, DiskMapPrefs { minimum_mb: 1, ..prefs }, Metric::Logical);
        assert_eq!(grouped.tiles.len(), 1);
        assert_eq!(grouped.tiles[0].row, None);
        assert_eq!(grouped.tiles[0].bytes, data.shown);
        assert_eq!(grouped.kinds, data.kinds);
    }

    #[test]
    fn a_collapsed_group_does_not_select_an_unrelated_row() {
        let tiles = vec![Tile { bytes: 42, ..Default::default() }];
        let mut rects = Vec::new();
        cells(&tiles, Rect::new(0., 0., 320., 120.), None, 0, &mut rects);
        assert_eq!(rects[0].row, None);
        assert_eq!(rects[0].tile.id, None);
    }
}
