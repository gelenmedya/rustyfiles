//! Pure sort / filter / group view computation, aligned with the upstream
//! `crates/rf-app/src/folder_view.rs:645-710` (`compute_view` / `view_from_sorted`)
//! and `rf-core/src/sort.rs`.
//!
//! Everything here is pure: it works on `EntryId` (u64) lists over plain
//! [`Entry`] values and never touches the system clock, the filesystem, or
//! any platform API. Date grouping takes "now" from an injected [`Clock`], so
//! tests assert against fixed instants instead of the machine's time.
//!
//! English-only per ADR 0002: the upstream Turkish group labels become the
//! English strings from `crates/rf-app/src/i18n_en.rs` (e.g. "Folders",
//! "Today"); the calendar day heading keeps the upstream fallback format
//! "DD.MM.YYYY" (`rf-core/src/format.rs:33-35`) since an adapter may replace
//! it with the system short date later.

pub use crate::selection::EntryId;

use std::cmp::Ordering;
use std::collections::HashMap;

/// One item in a listing. The parent path (if any) lives outside the entry,
/// exactly as on [`rf_core::entry::Entry`]: an entry only carries its own
/// name, which keeps 100k-item folders compact. `id` is the stable identity
/// assigned by the data source (never a position in this slice); `NONE`
/// (0) means unassigned and is only used before data sources give ids.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: EntryId,
    pub name: String,
    /// Lower-case extension without the dot ("" for none / directories).
    pub ext: String,
    pub is_dir: bool,
    pub size: u64,
    /// Unix time in milliseconds (0 = unknown).
    pub modified_ms: i64,
    pub created_ms: i64,
    pub hidden: bool,
    pub system: bool,
    /// The name Explorer shows for a folder with a localized name. The real
    /// name stays in `name`.
    pub label: Option<String>,
    /// Sync state rank: 0 = online-only, 1 = available, 2 = always here
    /// (upstream `sortkeys::sync_rank` order).
    pub sync: u8,
}

impl Entry {
    /// Mirrors [`rf_core::entry::Entry::new`]: the extension comes from the
    /// name, lower-cased, and a leading dot is not an extension.
    pub fn new(name: &str, is_dir: bool, size: u64, modified_ms: i64, created_ms: i64) -> Self {
        let ext = match name.rfind('.') {
            Some(i) if !is_dir && i > 0 && i + 1 < name.len() => name[i + 1..].to_lowercase(),
            _ => String::new(),
        };
        Self { id: EntryId::NONE, name: name.into(), ext, is_dir, size, modified_ms, created_ms, hidden: false, system: false, label: None, sync: 1 }
    }

    /// The name to show (and sort by): the localized one when there is one.
    pub fn shown(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }
}

/// Visibility filter applied on top of a listing. Mirrors
/// [`rf_core::entry::Filter`]; an adapter with glob patterns can hand them
/// out through [`Filter::patterns`] and the pattern match below.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub show_hidden: bool,
    pub show_system: bool,
    /// Names starting with "." count as hidden.
    pub dot_hidden: bool,
    /// Case-insensitive substring on the name; empty = no filter.
    pub query: String,
    /// Open/Save patterns ("*.txt;*.md"); empty = all. Folders always show.
    pub patterns: String,
    /// Open/Save picking a folder: files are hidden.
    pub folders_only: bool,
}

impl Filter {
    /// [`rf_core::entry::Filter::accepts`], minus the extension-word parsing
    /// (`namefilter`): here the query is a plain case-insensitive substring.
    pub fn accepts(&self, e: &Entry) -> bool {
        if !self.show_hidden && (e.hidden || (self.dot_hidden && e.name.starts_with('.'))) {
            return false;
        }
        if !self.show_system && e.system && e.hidden {
            return false;
        }
        // (a shortcut is kept whatever the type filter: it may lead to a
        // folder, and Windows' own dialog shows it; upstream issue 1298)
        let shortcut = e.ext == "lnk";
        if !e.is_dir && (self.folders_only || (!self.patterns.is_empty() && !shortcut && !matches_patterns(&self.patterns, &e.name))) {
            return false;
        }
        if !self.query.is_empty() {
            let found = |name: &str| {
                if self.query.contains(['*', '?']) {
                    matches_patterns(&self.query, name)
                } else {
                    contains_ignore_case(name, &self.query)
                }
            };
            if !found(&e.name) && !e.label.as_deref().is_some_and(found) {
                return false;
            }
        }
        true
    }
}

/// Case-insensitive glob *run* check for one of the ";"-separated patterns,
/// as upstream `matches_patterns` does.
pub fn matches_patterns(spec: &str, name: &str) -> bool {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    spec.split(';')
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .any(|p| p == "*" || p == "*.*" || glob(&p.chars().collect::<Vec<_>>(), &name))
}

/// '*' any run, '?' one character (upstream `glob`).
fn glob(p: &[char], s: &[char]) -> bool {
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_ascii() && haystack.is_ascii() {
        let n = needle.as_bytes();
        haystack.as_bytes().windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
    } else {
        haystack.to_lowercase().contains(&needle.to_lowercase())
    }
}

/// The sort column (upstream `SortKey`): the first five an entry answers
/// alone, then the ranked/derived ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Created,
    Size,
    Type,
    /// By tag order (Settings): needs one rank per entry (`sort_ext`).
    Tag,
    /// By the folder the item lies in, then its name (search results).
    Path,
    /// By the sync column's state (from the entry's own `sync` rank).
    Sync,
}

impl SortKey {
    /// The key needs one rank per entry made before the sort (upstream
    /// `sortkeys::SortKey::needs_ranks`).
    pub fn needs_ranks(self) -> bool {
        matches!(self, SortKey::Tag | SortKey::Path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

impl SortDir {
    pub fn flip(self) -> Self {
        match self {
            SortDir::Asc => SortDir::Desc,
            SortDir::Desc => SortDir::Asc,
        }
    }
}

/// One sort: the primary key, its direction, and whether folders (or files)
/// stay above the key comparison. Mirrors upstream [`rf_core::sort::SortSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SortSpec {
    pub key: SortKey,
    pub dir: SortDir,
    pub dirs_first: bool,
    /// Files before folders; both false = mixed.
    pub files_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self { key: SortKey::Name, dir: SortDir::Asc, dirs_first: true, files_first: false }
    }
}

impl SortSpec {
    /// Clicking a column header: same key flips direction, new key starts
    /// ascending (except dates/size, which read newest/biggest first).
    pub fn toggled(self, key: SortKey) -> Self {
        if self.key == key {
            Self { dir: self.dir.flip(), ..self }
        } else {
            let dir = match key {
                SortKey::Modified | SortKey::Created | SortKey::Size => SortDir::Desc,
                _ => SortDir::Asc,
            };
            Self { key, dir, ..self }
        }
    }

    /// Folders before files (or the reverse) when the spec asks; `None` =
    /// the key alone decides.
    fn folder_order(&self, a: &Entry, b: &Entry) -> Option<Ordering> {
        if self.dirs_first && a.is_dir != b.is_dir {
            return Some(if a.is_dir { Ordering::Less } else { Ordering::Greater });
        }
        if self.files_first && a.is_dir != b.is_dir {
            return Some(if a.is_dir { Ordering::Greater } else { Ordering::Less });
        }
        None
    }

    fn directed(&self, ord: Ordering) -> Ordering {
        match self.dir {
            SortDir::Asc => ord,
            SortDir::Desc => ord.reverse(),
        }
    }

    /// Compares two entries by their own fields. The keys that need a value
    /// made beforehand (tag, path) fall back to the name here.
    pub fn compare(&self, a: &Entry, b: &Entry) -> Ordering {
        if let Some(o) = self.folder_order(a, b) {
            return o;
        }
        let primary = match self.key {
            SortKey::Name | SortKey::Tag | SortKey::Path => Ordering::Equal,
            SortKey::Modified => a.modified_ms.cmp(&b.modified_ms),
            SortKey::Created => a.created_ms.cmp(&b.created_ms),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Type => a.ext.cmp(&b.ext),
            SortKey::Sync => a.sync.cmp(&b.sync),
        };
        self.directed(primary.then_with(|| natural_cmp(a.shown(), b.shown())))
    }

    /// [`compare`](Self::compare) by the key alone, without breaking ties by
    /// name: entries the key cannot tell apart compare equal, so a second
    /// sort can order them (inside one group of a grouped list).
    pub fn compare_key(&self, a: &Entry, b: &Entry) -> Ordering {
        if let Some(o) = self.folder_order(a, b) {
            return o;
        }
        let primary = match self.key {
            SortKey::Name | SortKey::Tag | SortKey::Path => natural_cmp(a.shown(), b.shown()),
            SortKey::Modified => a.modified_ms.cmp(&b.modified_ms),
            SortKey::Created => a.created_ms.cmp(&b.created_ms),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Type => a.ext.cmp(&b.ext),
            SortKey::Sync => a.sync.cmp(&b.sync),
        };
        self.directed(primary)
    }

    /// [`compare`](Self::compare) for keys sorting by a rank made beforehand
    /// (one `u32` per entry). A tag sort keeps untagged entries last in both
    /// directions, the way folders stay first; ties break by name.
    pub fn compare_ranked(&self, a: &Entry, ra: u32, b: &Entry, rb: u32) -> Ordering {
        if !self.key.needs_ranks() {
            return self.compare(a, b);
        }
        if self.key == SortKey::Path {
            // The folder of the hit comes first, so every folder's hits stay
            // one run; folders-first then applies inside a folder.
            let by_folder = self.directed(ra.cmp(&rb));
            if by_folder != Ordering::Equal {
                return by_folder;
            }
            return self.folder_order(a, b).unwrap_or_else(|| self.directed(natural_cmp(a.shown(), b.shown())));
        }
        if let Some(o) = self.folder_order(a, b) {
            return o;
        }
        if self.key == SortKey::Tag {
            match (ra == NO_RANK, rb == NO_RANK) {
                (true, false) => return Ordering::Greater,
                (false, true) => return Ordering::Less,
                _ => {}
            }
        }
        self.directed(ra.cmp(&rb).then_with(|| natural_cmp(a.shown(), b.shown())))
    }

    /// Sorts `idx` (entry ids) by looking each id up in `entries`.
    /// Resolution is by `Entry::id` lookup, never by positional cast, so
    /// a reordered source cannot silently rebind an id to another row.
    pub fn sort_indices(&self, entries: &[Entry], idx: &mut [EntryId]) {
        let by_id: std::collections::HashMap<EntryId, &Entry> = entries.iter().map(|e| (e.id, e)).collect();
        idx.sort_unstable_by(|&x, &y| match (by_id.get(&x), by_id.get(&y)) {
            (Some(a), Some(b)) => self.compare(a, b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => x.cmp(&y),
        });
    }

    /// [`sort_indices`](Self::sort_indices) with one rank per entry (a
    /// missing rank counts as none).
    pub fn sort_indices_ranked(&self, entries: &[Entry], ranks: &[u32], idx: &mut [EntryId]) {
        if !self.key.needs_ranks() {
            return self.sort_indices(entries, idx);
        }
        // Ranks are keyed by entry id, not by position.
        let rank_of = |i: EntryId| {
            ranks
                .iter()
                .zip(entries.iter())
                .find(|(_, e)| e.id == i)
                .map(|(r, _)| *r)
                .unwrap_or(NO_RANK)
        };
        let by_id: std::collections::HashMap<EntryId, &Entry> = entries.iter().map(|e| (e.id, e)).collect();
        idx.sort_unstable_by(|&x, &y| match (by_id.get(&x), by_id.get(&y)) {
            (Some(a), Some(b)) => self.compare_ranked(a, rank_of(x), b, rank_of(y)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => x.cmp(&y),
        });
    }

    /// [`compare`](Self::compare) with the keys of `then` breaking ties of
    /// the spec's own key, in order. Entries equal in every key are ordered
    /// by name ascending, so the order is the same on every sort.
    pub fn compare_then(&self, then: &SortThen, a: &Entry, b: &Entry) -> Ordering {
        if then.is_empty() {
            return self.compare(a, b);
        }
        let mut o = self.compare_key(a, b);
        for (key, dir) in then.to_list() {
            if o != Ordering::Equal {
                return o;
            }
            // (no folder preference here: the first comparison applied it)
            let next = SortSpec { key, dir, dirs_first: false, files_first: false };
            o = next.compare_key(a, b);
        }
        o.then_with(|| natural_cmp(a.shown(), b.shown()))
    }

    /// [`sort_indices`](Self::sort_indices) with `then`. A key that needs
    /// ranks has no chain (`SortThen::from_list` drops it).
    pub fn sort_indices_then(&self, then: &SortThen, entries: &[Entry], idx: &mut [EntryId]) {
        if then.is_empty() || self.key.needs_ranks() {
            return self.sort_indices(entries, idx);
        }
        let by_id: std::collections::HashMap<EntryId, &Entry> = entries.iter().map(|e| (e.id, e)).collect();
        idx.sort_unstable_by(|&x, &y| match (by_id.get(&x), by_id.get(&y)) {
            (Some(a), Some(b)) => self.compare_then(then, a, b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => x.cmp(&y),
        });
    }
}

/// How many keys come after the first one (four columns at most).
pub const MAX_THEN: usize = 3;

/// The keys that break a tie of the [`SortSpec`]'s own key, in order
/// (Shift+click on more column headers in Details). Only keys an entry
/// alone can answer are kept (no tag or path: they need ranks), each once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SortThen {
    keys: [Option<(SortKey, SortDir)>; MAX_THEN],
}

impl SortThen {
    pub const NONE: SortThen = SortThen { keys: [None; MAX_THEN] };

    /// Builds from a saved list: keys that cannot be a second key, repeats,
    /// the spec's own key, and the ones past the limit are dropped.
    pub fn from_list(first: SortKey, list: &[(SortKey, SortDir)]) -> Self {
        let mut out = SortThen::NONE;
        let mut n = 0;
        for &(k, d) in list {
            if k.needs_ranks() || k == first || out.position(k).is_some() || n == MAX_THEN {
                continue;
            }
            out.keys[n] = Some((k, d));
            n += 1;
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.keys[0].is_none()
    }

    pub fn len(&self) -> usize {
        self.keys.iter().flatten().count()
    }

    pub fn to_list(&self) -> Vec<(SortKey, SortDir)> {
        self.keys.iter().flatten().copied().collect()
    }

    fn position(&self, key: SortKey) -> Option<usize> {
        self.keys.iter().position(|k| k.is_some_and(|(x, _)| x == key))
    }
}

/// "No value" rank for a ranked sort: an untagged entry sorts after every
/// real rank in both directions (upstream `sortkeys::NO_RANK`).
pub const NO_RANK: u32 = u32::MAX;

/// Explorer-like logical order: case-insensitive, digit runs as numbers
/// ("file2" < "file10"). Mirrors [`rf_core::sort::natural_cmp`] without the
/// platform collator / Turkish weights, which the core does not own (they
/// are installed by a platform adapter at startup).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return natural_ascii(a.as_bytes(), b.as_bytes()).then_with(|| a.cmp(b));
    }
    // Non-ASCII: case-fold once and walk chars; digit runs here are ASCII
    // digits too (the upstream rank weights put them below letters).
    let (la, lb) = (a.to_lowercase(), b.to_lowercase());
    natural_ascii(la.as_bytes(), lb.as_bytes()).then_with(|| a.cmp(b))
}

fn digit_end(s: &[u8], mut i: usize) -> usize {
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    i
}

/// Numeric comparison of two digit runs of any length (no overflow), then
/// shorter run first.
fn cmp_digits(x: &[u8], y: &[u8]) -> Ordering {
    let tx = &x[x.iter().take_while(|&&c| c == b'0').count()..];
    let ty = &y[y.iter().take_while(|&&c| c == b'0').count()..];
    tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty)).then_with(|| x.len().cmp(&y.len()))
}

/// ASCII fast path (upstream `natural_ascii`), with the rank of a byte as
/// upstream puts it (symbols before digits before letters). Digit runs
/// compare as numbers; two names equal this way fall back to byte order so
/// the order stays total and stable.
fn natural_ascii(a: &[u8], b: &[u8]) -> Ordering {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (ca, cb) = (a[i], b[j]);
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let (ea, eb) = (digit_end(a, i), digit_end(b, j));
            let o = cmp_digits(&a[i..ea], &b[j..eb]);
            if o != Ordering::Equal {
                return o;
            }
            i = ea;
            j = eb;
        } else {
            let (la, lb) = (byte_rank(ca), byte_rank(cb));
            if la != lb {
                return la.cmp(&lb);
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

/// Case-insensitive sort weight of one byte (the ASCII part of upstream
/// `sort::rank`): symbols keep their low ASCII values, digits follow, then
/// letters — so "_test" stands above "1_test" above "a".
fn byte_rank(c: u8) -> u32 {
    const DIGITS: u32 = 0x100;
    const LETTERS: u32 = 0x1000;
    match c.to_ascii_lowercase() {
        b'a'..=b'z' => LETTERS + (c.to_ascii_lowercase() as u32 - 'a' as u32) * 4,
        b'0'..=b'9' => DIGITS + c as u32,
        _ => c as u32,
    }
}

/// Grouping key (upstream `GroupBy`). Details and Grid draw group headers;
/// Columns walks the tree and does not group (see [`ViewMode::allows_grouping`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    None,
    Type,
    Modified,
    Size,
    Name,
    Created,
    /// Modified date by calendar year / month / day (newest first).
    Year,
    Month,
    Day,
    /// The item's first tag (needs the tag store).
    Tag,
    /// The folder the item is in (search results).
    Folder,
    /// The value of a Windows property column. Needs the values read first,
    /// so the groups come from the property state (see [`GroupBy::needs_extra`]).
    Property,
}

impl GroupBy {
    /// Stored in folder layouts and (by name) in settings. Note the special
    /// case: [`GroupBy::Property`] is NOT in `ALL`. Upstream keeps it out on
    /// purpose — it is not remembered with a folder's layout because the
    /// property it groups by is not part of the layout, and the values must
    /// be read before any groups can be formed. (Upstream test
    /// `prop_cols.rs`: `GroupBy::ALL.iter().all(|(g, _)| *g != GroupBy::Property)`.)
    pub const ALL: [(GroupBy, &'static str); 11] = [
        (GroupBy::None, "none"),
        (GroupBy::Name, "name"),
        (GroupBy::Type, "type"),
        (GroupBy::Modified, "modified"),
        (GroupBy::Size, "size"),
        (GroupBy::Created, "created"),
        (GroupBy::Year, "year"),
        (GroupBy::Month, "month"),
        (GroupBy::Day, "day"),
        (GroupBy::Tag, "tag"),
        (GroupBy::Folder, "folder"),
    ];

    /// Position in [`ALL`] (0 when not stored, i.e. [`GroupBy::Property`]).
    pub fn index(self) -> u8 {
        Self::ALL.iter().position(|(g, _)| *g == self).unwrap_or(0) as u8
    }

    pub fn from_index(i: u8) -> GroupBy {
        Self::ALL.get(i as usize).map_or(GroupBy::None, |(g, _)| *g)
    }

    /// Keys that need more than the entry itself (see [`Extra`]).
    pub fn needs_extra(self) -> bool {
        matches!(self, GroupBy::Tag | GroupBy::Folder | GroupBy::Property)
    }
}

/// An injected clock: the only way date grouping learns "now". Nothing in
/// this module reads the system clock; a UI adapter hands in the real one,
/// tests hand in [`FixedClock`].
pub trait Clock {
    fn now_ms(&self) -> i64;
    /// Local offset from UTC in minutes (the adapter's time zone). Defaults
    /// to UTC so a clock that only gives instants stays deterministic.
    fn local_offset_minutes(&self) -> i32 {
        0
    }
}

/// The real clock (the UI adapter is the one that installs it; the core
/// itself never calls it directly — only a passed-in `&dyn Clock` does).
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
}

/// A fixed instant, for tests and screenshots.
pub struct FixedClock {
    pub now_ms: i64,
    pub offset_minutes: i32,
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.now_ms
    }
    fn local_offset_minutes(&self) -> i32 {
        self.offset_minutes
    }
}

/// A local calendar day (proleptic Gregorian, the `chrono` civil date).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

/// "Now" resolved once per view computation from the injected clock:
/// the instant, its local civil day, and its ISO week number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub ms: i64,
    pub civil: Civil,
    pub iso_week: u32,
}

impl Now {
    pub fn of(clock: &dyn Clock) -> Self {
        let ms = clock.now_ms();
        let civil = civil_of(ms, clock.local_offset_minutes());
        Self { ms, civil, iso_week: iso_week_of(civil) }
    }
}

/// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
fn days_from_civil_r(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) as i64 + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Days since 1970-01-01 for a civil date (public for adapters that build
/// fixed instants for tests/screenshots).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    days_from_civil_r(y, m, d)
}

fn civil_of(ms: i64, offset_minutes: i32) -> Civil {
    let local_ms = ms + i64::from(offset_minutes) * 60_000;
    let days = local_ms.div_euclid(86_400_000);
    // Civil from days (Hinnant's inverse).
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    Civil { year: if m <= 2 { y + 1 } else { y }, month: m, day: d }
}

/// ISO-8601 week number of a civil day (Thursday rule: a week belongs to
/// the year of its Thursday, week 1 contains the year's first Thursday).
fn iso_week_of(c: Civil) -> u32 {
    let days = days_from_civil_r(c.year, c.month, c.day);
    // 1970-01-01 was a Thursday; this maps it to weekday 3 (0 = Monday).
    let weekday = (days + 3).rem_euclid(7);
    let thursday = days + (3 - weekday);
    let thursday_civil = civil_of(thursday * 86_400_000, 0);
    let year_start = days_from_civil_r(thursday_civil.year, 1, 1);
    ((thursday - year_start) / 7 + 1) as u32
}

/// The calendar day of an instant in the clock's local zone. `None` for a
/// missing (non-positive) time, like upstream's `timestamp_millis_opt`.
fn civil_day_of_ms(ms: i64, offset: i32) -> Option<Civil> {
    (ms > 0).then(|| civil_of(ms, offset))
}

/// "Today / yesterday / this week / last week …" of a time, newest first
/// (upstream `relative_day`, discussion 1095 — with English labels per
/// ADR 0002). `Now` carries the clock's local day, so no assertion ever
/// reads the system clock.
pub fn relative_day(ms: i64, now: &Now) -> (u32, String) {
    relative_day_in(ms, now, 0)
}

fn relative_day_in(ms: i64, now: &Now, offset_minutes: i32) -> (u32, String) {
    let Some(t) = civil_day_of_ms(ms, offset_minutes) else {
        return (10, "Unknown".into());
    };
    let days = days_from_civil_r(now.civil.year, now.civil.month, now.civil.day) - days_from_civil_r(t.year, t.month, t.day);
    let last_week_start = days_from_civil_r(now.civil.year, now.civil.month, now.civil.day) - 7;
    let last_week = iso_week_of(civil_of(last_week_start * 86_400_000, 0));
    let this_week = now.iso_week;
    let (last_month_year, last_month) = if now.civil.month == 1 { (now.civil.year - 1, 12) } else { (now.civil.year, now.civil.month - 1) };
    let t_week = iso_week_of(t);
    match days {
        d if d < 0 => (0, "In the future".into()),
        0 => (1, "Today".into()),
        1 => (2, "Yesterday".into()),
        d if d < 7 && t_week == this_week => (3, "This week".into()),
        d if d < 14 && t_week == last_week => (4, "Last week".into()),
        _ if t.year == now.civil.year && t.month == now.civil.month => (5, "This month".into()),
        _ if t.year == last_month_year && t.month == last_month => (6, "Last month".into()),
        _ if t.year == now.civil.year => (7, "This year".into()),
        _ if t.year == now.civil.year - 1 => (8, "Last year".into()),
        _ => (9, "Older".into()),
    }
}

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
];

/// The calendar year, month or day of a time; the order puts newest first.
/// Dates fall back to the upstream "DD.MM.YYYY" short form (see the module
/// doc); the instant's local day is resolved at offset 0 unless a caller
/// passes a [`Now`] built from a clock with an offset — grouping always
/// goes through [`group_key`], which resolves through the injected clock.
pub fn calendar_key(group: GroupBy, ms: i64) -> (u32, String) {
    calendar_key_at(group, ms, 0)
}

fn calendar_key_at(group: GroupBy, ms: i64, offset_minutes: i32) -> (u32, String) {
    let Some(t) = civil_day_of_ms(ms, offset_minutes) else {
        return (u32::MAX, "Unknown".into());
    };
    let (y, m, d) = (t.year.clamp(0, 9999) as u32, t.month, t.day);
    match group {
        GroupBy::Year => (10_000 - y, y.to_string()),
        GroupBy::Month => ((10_000 - y) * 12 + (12 - m), format!("{} {y}", MONTHS[(m as usize).saturating_sub(1).min(11)])),
        // (the day alone, in the system's own short date: a split on the
        // space of the full date-time would cut "17 Nov 2026" to "17")
        _ => ((10_000 - y) * 372 + (12 - m) * 31 + (31 - d), format!("{:02}.{:02}.{:04}", d, m, t.year)),
    }
}

/// A file's size group: the ranks Explorer's "Group by › Size" has. Its
/// limits are inclusive upwards (1 MB, 128 MB and 1 GB exactly stay in the
/// group below) and 4 GB has a group of its own (upstream issue 1372).
/// Labels are the English strings from `i18n_en.rs`.
pub fn size_group(size: u64) -> (u32, &'static str) {
    match size {
        0 => (1, "Empty"),
        s if s < 16 * 1024 => (2, "Tiny (< 16 KB)"),
        s if s <= 1024 * 1024 => (3, "Small (\u{2264} 1 MB)"),
        s if s <= 128 * 1024 * 1024 => (4, "Medium (\u{2264} 128 MB)"),
        s if s <= 1024 * 1024 * 1024 => (5, "Large (\u{2264} 1 GB)"),
        s if s <= 4 * 1024 * 1024 * 1024 => (6, "Huge (\u{2264} 4 GB)"),
        _ => (7, "Gigantic (> 4 GB)"),
    }
}

/// A name's group under Group by › Name: its first letter as a capital.
/// English-only (ADR 0002): the Turkish "i → İ / ı → I" special case
/// upstream (issue 1372) drops out, so plain uppercase applies.
pub fn name_initial(c: char) -> String {
    c.to_uppercase().collect()
}

/// What a file is called in its header / type column (upstream
/// `icons::type_label_of`, English labels).
pub fn type_label(e: &Entry) -> String {
    type_label_of(e.is_dir, &e.ext)
}

fn type_label_of(is_dir: bool, ext: &str) -> String {
    if is_dir {
        return "File folder".into();
    }
    match ext {
        "" => "File".into(),
        "exe" => "Application".into(),
        "lnk" => "Shortcut".into(),
        "txt" => "Text Document".into(),
        "pdf" => "PDF Document".into(),
        "zip" => "Compressed (zipped) folder".into(),
        other => format!("{} file", other.to_uppercase()),
    }
}

/// The group of one entry (upstream `group_key`). `now` is the view's
/// injected instant; `Tag` / `Folder` / `Property` need [`Extra`] and put
/// everything in one nameless group without it.
pub fn group_key(group: GroupBy, e: &Entry, now: &Now) -> (u32, String) {
    group_key_at(group, e, now, 0)
}

fn group_key_at(group: GroupBy, e: &Entry, now: &Now, offset_minutes: i32) -> (u32, String) {
    match group {
        GroupBy::None | GroupBy::Tag | GroupBy::Folder | GroupBy::Property => (0, String::new()),
        GroupBy::Created => relative_day_in(e.created_ms, now, offset_minutes),
        GroupBy::Year | GroupBy::Month | GroupBy::Day => calendar_key_at(group, e.modified_ms, offset_minutes),
        GroupBy::Type => {
            if e.is_dir {
                (0, "Folders".into())
            } else {
                (1, type_label(e))
            }
        }
        GroupBy::Modified => relative_day_in(e.modified_ms, now, offset_minutes),
        GroupBy::Size => {
            if e.is_dir {
                return (0, "Folders".into());
            }
            let (rank, label) = size_group(e.size);
            (rank, label.into())
        }
        GroupBy::Name => {
            let c = e.name.chars().next().unwrap_or('#');
            if c.is_alphabetic() {
                (1, name_initial(c))
            } else {
                (0, "#".into())
            }
        }
    }
}

/// One line of the list when grouping is on.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Header(String, usize),
    Item(usize),
}

/// What a view was computed with (discarded when the user changed any of
/// these meanwhile).
#[derive(Debug, Clone, PartialEq)]
pub struct ViewSpec {
    pub filter: Filter,
    pub sort: SortSpec,
    pub group: GroupBy,
    pub then: SortThen,
}

/// Filter + sort + grouping result over `EntryId`s, computable on any thread.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    /// Accepted entries, in display order (sorted, then grouped).
    pub visible: Vec<EntryId>,
    /// Every entry in sort order (filter applied after): a filter change
    /// reuses it, no re-sort.
    pub sorted: Vec<EntryId>,
    /// Headers + items when grouping; empty = identity with `visible`.
    pub rows: Vec<Row>,
    /// For each visible index, the row its item stands in.
    pub row_of_vi: Vec<usize>,
    pub spec: ViewSpec,
    pub len: usize,
}

/// The group of an entry (by id) for keys the entry alone cannot give: its
/// tag, its folder, its property value. Without it such a grouping puts
/// everything in one nameless group (upstream `Extra`).
pub type Extra<'a> = Option<&'a dyn Fn(EntryId) -> (u32, String)>;

/// [`compute_view`] over `EntryId`s: sort every entry, then filter, then
/// group (upstream `compute_view`, ENTRY indices replaced by ENTRY ids).
pub fn compute_view(entries: &[Entry], filter: &Filter, sort: SortSpec, then: SortThen, group: GroupBy, extra: Extra, clock: &dyn Clock) -> View {
    compute_view_ranked(entries, filter, sort, then, group, extra, None, clock)
}

/// [`compute_view`] for sort keys that sort by a rank made beforehand (tag,
/// path). Without the ranks the view is sorted by name and says so in its
/// `spec` (it is then not taken for the wanted sort).
pub fn compute_view_ranked(
    entries: &[Entry],
    filter: &Filter,
    sort: SortSpec,
    then: SortThen,
    group: GroupBy,
    extra: Extra,
    ranks: Option<&[u32]>,
    clock: &dyn Clock,
) -> View {
    // Ids come from the entries themselves, never cast from positions.
    let mut all: Vec<EntryId> = entries.iter().map(|e| e.id).collect();
    let sort = if sort.key.needs_ranks() && ranks.is_none() { SortSpec { key: SortKey::Name, ..sort } } else { sort };
    match ranks {
        Some(r) => sort.sort_indices_ranked(entries, r, &mut all),
        None => sort.sort_indices_then(&then, entries, &mut all),
    }
    view_from_sorted(entries, all, filter, sort, then, group, extra, clock)
}

/// [`compute_view`] from entries already in sort order: filtering only
/// (typing in the filter box of a 100,000-file folder costs a pass over the
/// names, not a sort per keystroke).
pub fn view_from_sorted(entries: &[Entry], sorted: Vec<EntryId>, filter: &Filter, sort: SortSpec, then: SortThen, group: GroupBy, extra: Extra, clock: &dyn Clock) -> View {
    let by_id: std::collections::HashMap<EntryId, &Entry> = entries.iter().map(|e| (e.id, e)).collect();
    let mut v: Vec<EntryId> = sorted
        .iter()
        .copied()
        .filter(|&i| by_id.get(&i).is_some_and(|e| filter.accepts(e)))
        .collect();
    let mut rows = Vec::new();
    let mut row_of_vi = Vec::new();
    if group != GroupBy::None {
        let now = Now::of(clock);
        let offset = clock.local_offset_minutes();
        let keys: HashMap<EntryId, (u32, String)> = v
            .iter()
            .map(|&i| match extra {
                Some(f) if group.needs_extra() => (i, f(i)),
                _ => {
                    let e = by_id.get(&i).copied().unwrap_or(&entries[0]);
                    (i, group_key_at(group, e, &now, offset))
                }
            })
            .collect();
        // stable: keeps the sort order inside each group
        if group == GroupBy::Name {
            v.sort_by(|a, b| {
                let (ka, kb) = (&keys[a], &keys[b]);
                ka.0.cmp(&kb.0).then_with(|| natural_cmp(&ka.1, &kb.1))
            });
        } else {
            v.sort_by(|a, b| keys[a].cmp(&keys[b]));
        }
        let mut current: Option<(u32, String)> = None;
        let mut header_ix = 0;
        row_of_vi = Vec::with_capacity(v.len());
        for (vi, i) in v.iter().enumerate() {
            let k = &keys[i];
            if current.as_ref() != Some(k) {
                current = Some(k.clone());
                header_ix = rows.len();
                rows.push(Row::Header(k.1.clone(), 0));
            }
            if let Row::Header(_, n) = &mut rows[header_ix] {
                *n += 1;
            }
            row_of_vi.push(rows.len());
            rows.push(Row::Item(vi));
        }
    }
    View { visible: v, sorted, rows, row_of_vi, spec: ViewSpec { filter: filter.clone(), sort, group, then }, len: entries.len() }
}

/// The three ways a folder is shown. Only the enum and the predicate
/// functions live here; the drawing is the view module's job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Details,
    Grid,
    /// Finder-style Miller columns.
    Columns,
}

impl ViewMode {
    /// Group headers are drawn in Details and Grid (upstream `grouped` /
    /// `grid_grouped`); Columns walks a tree, so it has no groups.
    pub fn allows_grouping(self) -> bool {
        matches!(self, ViewMode::Details | ViewMode::Grid)
    }

    pub fn is_details(self) -> bool {
        self == ViewMode::Details
    }

    pub fn is_grid(self) -> bool {
        self == ViewMode::Grid
    }

    pub fn is_columns(self) -> bool {
        self == ViewMode::Columns
    }
}

/// Whether the folder is shown grouped: the mode allows it and the computed
/// rows actually hold a header (upstream `FolderView::grouped`).
pub fn is_grouped(view_mode: ViewMode, rows: &[Row]) -> bool {
    view_mode.allows_grouping() && rows.iter().any(|r| matches!(r, Row::Header(..)))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixed "today": Saturday 5 December 2026, noon UTC (offset 0 keeps this
    // deterministic on any machine; nothing here reads the system clock).
    fn clock() -> FixedClock {
        FixedClock { now_ms: days_from_civil(2026, 12, 5) * 86_400_000 + 12 * 3_600_000, offset_minutes: 0 }
    }

    fn file(name: &str) -> Entry {
        Entry::new(name, false, 0, 0, 0)
    }

    fn dir(name: &str) -> Entry {
        Entry::new(name, true, 0, 0, 0)
    }

    fn with_ms(name: &str, modified_ms: i64, created_ms: i64) -> Entry {
        Entry::new(name, false, 0, modified_ms, created_ms)
    }

    /// Assigns ids 1..=n in slice order. Tests never cast positions to ids
    /// in production code; they stamp ids explicitly like a data source.
    fn stamped(mut entries: Vec<Entry>) -> Vec<Entry> {
        for (i, e) in entries.iter_mut().enumerate() {
            e.id = EntryId::new((i + 1) as u64);
        }
        entries
    }

    fn noon(y: i64, m: u32, d: u32) -> i64 {
        days_from_civil(y, m, d) * 86_400_000 + 12 * 3_600_000
    }

    fn names(entries: &[Entry], ids: &[EntryId]) -> Vec<String> {
        let by_id: std::collections::HashMap<EntryId, &Entry> = entries.iter().map(|e| (e.id, e)).collect();
        ids.iter().map(|&i| by_id.get(&i).map(|e| e.name.clone()).unwrap_or_default()).collect()
    }

    #[test]
    fn sorts_by_name_dirs_first_with_natural_numbers() {
        let entries = stamped(vec![file("file10.txt"), dir("zdir"), file("file2.txt"), file("a.txt")]);
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["zdir", "a.txt", "file2.txt", "file10.txt"]);
        assert_eq!(v.sorted, v.visible);
        assert_eq!(v.len, 4);
        assert!(v.rows.is_empty());
        assert!(v.row_of_vi.is_empty());
    }

    #[test]
    fn sorts_by_size_descending_with_name_tiebreak() {
        let mut entries = stamped(vec![file("b.bin"), file("a.bin"), file("c.bin")]);
        entries[0].size = 10;
        entries[1].size = 10;
        entries[2].size = 99;
        let sort = SortSpec { key: SortKey::Size, dir: SortDir::Desc, ..SortSpec::default() };
        // Desc reverses the whole comparison, name tie-break included
        // (upstream `directed`): the bigger file leads, then names descending.
        let v = compute_view(&entries, &Filter::default(), sort, SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["c.bin", "b.bin", "a.bin"]);
    }

    #[test]
    fn filters_hidden_dotfiles_and_query() {
        let mut hidden = file(".hidden");
        hidden.hidden = true;
        let dot = file(".dotfile");
        let entries = stamped(vec![hidden, dot, file("report.pdf"), file("other.txt")]);
        // `dot_hidden` is the app's own setting (upstream `!prefs.show_dot_files`,
        // default on there): the default Filter leaves dot files alone.
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), [".dotfile", "other.txt", "report.pdf"]);
        let no_dots = Filter { dot_hidden: true, ..Filter::default() };
        let v = compute_view(&entries, &no_dots, SortSpec::default(), SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["other.txt", "report.pdf"]);
        // Showing hidden brings them back; the query keeps only matches.
        let show = Filter { show_hidden: true, query: "REPORT".into(), ..Filter::default() };
        let v = compute_view(&entries, &show, SortSpec::default(), SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["report.pdf"]);
    }

    #[test]
    fn folders_only_and_patterns_keep_dirs_and_matches() {
        let entries = stamped(vec![dir("docs"), file("a.txt"), file("b.pdf"), file("c.txt")]);
        let f = Filter { folders_only: true, ..Filter::default() };
        let v = compute_view(&entries, &f, SortSpec::default(), SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["docs"]);
        let f = Filter { patterns: "*.txt".into(), ..Filter::default() };
        let v = compute_view(&entries, &f, SortSpec::default(), SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["docs", "a.txt", "c.txt"]);
    }

    #[test]
    fn then_chain_breaks_ties_of_the_first_key() {
        let mut entries = stamped(vec![file("c.txt"), file("a.txt"), file("b.txt"), file("d.txt")]);
        entries[0].size = 5;
        entries[1].size = 9;
        entries[2].size = 5;
        entries[3].size = 1;
        let sort = SortSpec { key: SortKey::Size, ..SortSpec::default() };
        let then = SortThen::from_list(SortKey::Size, &[(SortKey::Name, SortDir::Asc)]);
        let v = compute_view(&entries, &Filter::default(), sort, then, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["d.txt", "b.txt", "c.txt", "a.txt"]);
        let then = SortThen::from_list(SortKey::Size, &[(SortKey::Name, SortDir::Desc)]);
        let v = compute_view(&entries, &Filter::default(), sort, then, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["d.txt", "c.txt", "b.txt", "a.txt"]);
    }

    #[test]
    fn files_first_mixed_and_dirs_first() {
        let entries = stamped(vec![file("big.bin"), dir("zdir"), dir("adir")]);
        let entries: Vec<Entry> = entries
            .into_iter()
            .map(|mut e| {
                e.size = if e.is_dir { 0 } else { 100 };
                e
            })
            .collect();
        let base = SortSpec { key: SortKey::Size, dir: SortDir::Desc, ..SortSpec::default() };
        // Files-first: files lead, dirs follow. Within each group the key
        // decides: the file by size, the dirs (both size 0) by the name the
        // key comparison reverses under Desc — "zdir" before "adir".
        let files = SortSpec { dirs_first: false, files_first: true, ..base };
        let v = compute_view(&entries, &Filter::default(), files, SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["big.bin", "zdir", "adir"]);
        // Mixed: the key alone (the file is biggest, so it leads too).
        let mixed = SortSpec { dirs_first: false, ..base };
        let v = compute_view(&entries, &Filter::default(), mixed, SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["big.bin", "zdir", "adir"]);
    }

    #[test]
    fn ranked_key_without_ranks_falls_back_to_name_and_says_so() {
        let entries = stamped(vec![file("z.txt"), file("a.txt")]);
        let sort = SortSpec { key: SortKey::Tag, ..SortSpec::default() };
        let v = compute_view(&entries, &Filter::default(), sort, SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["a.txt", "z.txt"]);
        assert_eq!(v.spec.sort.key, SortKey::Name, "the view records the sort it actually used");
    }

    #[test]
    fn ranked_tag_puts_untagged_last_in_both_directions() {
        let entries = stamped(vec![file("a.txt"), file("b.txt"), file("c.txt")]);
        // a.txt: rank 1, b.txt: no rank, c.txt: rank 0.
        let ranks = [1u32, NO_RANK, 0u32];
        let sort = SortSpec { key: SortKey::Tag, ..SortSpec::default() };
        let v = compute_view_ranked(&entries, &Filter::default(), sort, SortThen::NONE, GroupBy::None, None, Some(&ranks), &clock());
        assert_eq!(names(&entries, &v.visible), ["c.txt", "a.txt", "b.txt"]);
        let sort = SortSpec { key: SortKey::Tag, dir: SortDir::Desc, ..SortSpec::default() };
        let v = compute_view_ranked(&entries, &Filter::default(), sort, SortThen::NONE, GroupBy::None, None, Some(&ranks), &clock());
        assert_eq!(names(&entries, &v.visible), ["a.txt", "c.txt", "b.txt"], "untagged stay last even descending");
    }

    #[test]
    fn groups_by_size_with_folders_in_their_own_first_group() {
        let mut entries = stamped(vec![dir("docs"), file("big.bin"), file("empty.bin"), file("tiny.bin")]);
        entries[1].size = 2 * 1024 * 1024 * 1024;
        entries[2].size = 0;
        entries[3].size = 100;
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::Size, None, &clock());
        let headers: Vec<&str> = v.rows.iter().filter_map(|r| match r { Row::Header(s, _) => Some(s.as_str()), _ => None }).collect();
        assert_eq!(headers, ["Folders", "Empty", "Tiny (< 16 KB)", "Huge (\u{2264} 4 GB)"]);
        assert_eq!(v.rows, vec![Row::Header("Folders".into(), 1), Row::Item(0), Row::Header("Empty".into(), 1), Row::Item(1), Row::Header("Tiny (< 16 KB)".into(), 1), Row::Item(2), Row::Header("Huge (\u{2264} 4 GB)".into(), 1), Row::Item(3)]);
        assert_eq!(v.row_of_vi, [1, 3, 5, 7]);
    }

    #[test]
    fn size_group_boundaries_match_explorer_ranks() {
        assert_eq!(size_group(0), (1, "Empty"));
        assert_eq!(size_group(16 * 1024 - 1), (2, "Tiny (< 16 KB)"));
        assert_eq!(size_group(16 * 1024), (3, "Small (\u{2264} 1 MB)"));
        assert_eq!(size_group(1024 * 1024), (3, "Small (\u{2264} 1 MB)"));
        assert_eq!(size_group(1024 * 1024 + 1), (4, "Medium (\u{2264} 128 MB)"));
        assert_eq!(size_group(128 * 1024 * 1024), (4, "Medium (\u{2264} 128 MB)"));
        assert_eq!(size_group(128 * 1024 * 1024 + 1), (5, "Large (\u{2264} 1 GB)"));
        assert_eq!(size_group(1024 * 1024 * 1024), (5, "Large (\u{2264} 1 GB)"));
        assert_eq!(size_group(1024 * 1024 * 1024 + 1), (6, "Huge (\u{2264} 4 GB)"));
        assert_eq!(size_group(4 * 1024 * 1024 * 1024), (6, "Huge (\u{2264} 4 GB)"));
        assert_eq!(size_group(4 * 1024 * 1024 * 1024 + 1), (7, "Gigantic (> 4 GB)"));
    }

    #[test]
    fn groups_by_name_initial_keeps_sort_order_inside_each_group() {
        let entries = stamped(vec![file("banana.txt"), file("apple.txt"), file("1st.txt"), file("avocado.txt")]);
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::Name, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["1st.txt", "apple.txt", "avocado.txt", "banana.txt"]);
        let headers: Vec<(String, usize)> = v.rows.iter().filter_map(|r| match r { Row::Header(s, n) => Some((s.clone(), *n)), _ => None }).collect();
        assert_eq!(headers, [("#".to_string(), 1), ("A".to_string(), 2), ("B".to_string(), 1)]);
    }

    #[test]
    fn groups_by_type_puts_folders_first_then_type_labels() {
        let entries = stamped(vec![file("x.exe"), dir("docs"), file("y.txt"), file("z.zzz")]);
        // Extensions order txt < zzz, so "Text Document" precedes "ZZZ file".
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::Type, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["docs", "x.exe", "y.txt", "z.zzz"]);
        let headers: Vec<String> = v.rows.iter().filter_map(|r| match r { Row::Header(s, _) => Some(s.clone()), _ => None }).collect();
        assert_eq!(headers, ["Folders", "Application", "Text Document", "ZZZ file"]);
    }

    #[test]
    fn groups_by_modified_relative_days_newest_first() {
        // Upstream discussion 1095 cases, with the injected clock (no system time).
        let entries = stamped(vec![
            with_ms("old.txt", noon(2020, 3, 1), 0),
            with_ms("today.txt", noon(2026, 12, 5), 0),
            with_ms("future.txt", noon(2026, 12, 9), 0),
            with_ms("lastmonth.txt", noon(2026, 11, 20), 0),
            with_ms("thisweek.txt", noon(2026, 12, 1), 0),
        ]);
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::Modified, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["future.txt", "today.txt", "thisweek.txt", "lastmonth.txt", "old.txt"]);
        let headers: Vec<String> = v.rows.iter().filter_map(|r| match r { Row::Header(s, _) => Some(s.clone()), _ => None }).collect();
        assert_eq!(headers, ["In the future", "Today", "This week", "Last month", "Older"]);
    }

    #[test]
    fn groups_by_created_uses_created_ms_not_modified() {
        let entries = stamped(vec![
            Entry::new("a.txt", false, 0, noon(2020, 1, 1), noon(2026, 12, 5)),
            Entry::new("b.txt", false, 0, noon(2026, 12, 5), noon(2020, 1, 1)),
        ]);
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::Created, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["a.txt", "b.txt"]);
        let headers: Vec<String> = v.rows.iter().filter_map(|r| match r { Row::Header(s, _) => Some(s.clone()), _ => None }).collect();
        assert_eq!(headers, ["Today", "Older"]);
    }

    #[test]
    fn groups_by_year_and_month_put_newest_first() {
        let entries = stamped(vec![with_ms("a.txt", noon(2024, 6, 1), 0), with_ms("b.txt", noon(2026, 1, 1), 0)]);
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::Year, None, &clock());
        assert_eq!(names(&entries, &v.visible), ["b.txt", "a.txt"]);
        let headers: Vec<String> = v.rows.iter().filter_map(|r| match r { Row::Header(s, _) => Some(s.clone()), _ => None }).collect();
        assert_eq!(headers, ["2026", "2024"]);
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::Month, None, &clock());
        let headers: Vec<String> = v.rows.iter().filter_map(|r| match r { Row::Header(s, _) => Some(s.clone()), _ => None }).collect();
        assert_eq!(headers, ["January 2026", "June 2024"]);
    }

    #[test]
    fn calendar_key_unknown_for_missing_time_and_day_label_is_a_date() {
        let now = Now::of(&clock());
        assert_eq!(calendar_key(GroupBy::Year, 0).1, "Unknown");
        assert_eq!(calendar_key(GroupBy::Day, noon(2026, 12, 5)).1, "05.12.2026");
        assert_eq!(group_key(GroupBy::Modified, &with_ms("a.txt", 0, 0), &now).1, "Unknown");
    }

    #[test]
    fn extra_supplies_keys_that_entries_alone_cannot_give() {
        let entries = stamped(vec![file("a.txt"), file("b.txt"), file("c.txt")]);
        let extra = |id: EntryId| (id.0 as u32, format!("Tag {}", id.0));
        let v = compute_view(&entries, &Filter::default(), SortSpec::default(), SortThen::NONE, GroupBy::Tag, Some(&extra), &clock());
        let headers: Vec<String> = v.rows.iter().filter_map(|r| match r { Row::Header(s, _) => Some(s.clone()), _ => None }).collect();
        assert_eq!(headers, ["Tag 1", "Tag 2", "Tag 3"]);
        assert!(GroupBy::Tag.needs_extra());
        assert!(GroupBy::Folder.needs_extra());
        assert!(GroupBy::Property.needs_extra());
        assert!(!GroupBy::Size.needs_extra());
    }

    #[test]
    fn property_is_not_in_all_and_index_roundtrips() {
        assert_eq!(GroupBy::ALL.len(), 11);
        assert!(GroupBy::ALL.iter().all(|(g, _)| *g != GroupBy::Property), "Property is not stored in layouts");
        // The special case, named in the upstream definition: a property grouping needs
        // the values read first, so it is not remembered with a folder's layout.
        assert_eq!(GroupBy::Property.index(), 0);
        for (i, (g, _)) in GroupBy::ALL.iter().enumerate() {
            assert_eq!(GroupBy::from_index(i as u8), *g);
            assert_eq!(g.index(), i as u8);
        }
        assert_eq!(GroupBy::from_index(99), GroupBy::None);
    }

    #[test]
    fn view_mode_predicates_align_with_grouped() {
        assert!(ViewMode::Details.allows_grouping());
        assert!(ViewMode::Grid.allows_grouping());
        assert!(!ViewMode::Columns.allows_grouping());
        assert!(ViewMode::Details.is_details());
        assert!(ViewMode::Grid.is_grid());
        assert!(ViewMode::Columns.is_columns());
        let rows = vec![Row::Header("Today".into(), 1), Row::Item(0)];
        assert!(is_grouped(ViewMode::Details, &rows));
        assert!(is_grouped(ViewMode::Grid, &rows));
        assert!(!is_grouped(ViewMode::Columns, &rows));
        assert!(!is_grouped(ViewMode::Details, &[]));
    }

    #[test]
    fn sort_spec_toggled_flips_same_key_and_starts_dates_descending() {
        let s = SortSpec::default();
        assert_eq!(s.toggled(SortKey::Name).dir, SortDir::Desc);
        assert_eq!(s.toggled(SortKey::Name).toggled(SortKey::Name).dir, SortDir::Asc);
        assert_eq!(s.toggled(SortKey::Modified).dir, SortDir::Desc);
        assert_eq!(s.toggled(SortKey::Size).dir, SortDir::Desc);
        assert_eq!(s.toggled(SortKey::Type).dir, SortDir::Asc);
        assert_eq!(SortDir::Asc.flip(), SortDir::Desc);
        assert_eq!(SortDir::Desc.flip(), SortDir::Asc);
    }

    #[test]
    fn entry_ext_and_shown_follow_upstream() {
        assert_eq!(file("Photo.JPG").ext, "jpg");
        assert_eq!(dir("docs").ext, "");
        assert_eq!(file(".hidden").ext, "", "a leading dot is not an extension");
        let mut e = file("real.txt");
        e.label = Some("Shown".into());
        assert_eq!(e.shown(), "Shown");
        assert_eq!(file("real.txt").shown(), "real.txt");
    }

    #[test]
    fn name_initial_is_english_uppercase_without_turkish_specials() {
        // ADR 0002 (English only): the Turkish i/ı handling upstream drops out.
        assert_eq!(name_initial('i'), "I");
        assert_eq!(name_initial('b'), "B");
        assert_eq!(name_initial('\u{00e9}'), "\u{00c9}");
    }

    #[test]
    fn view_from_sorted_filters_without_resorting() {
        let entries = stamped(vec![file("b.txt"), file("a.txt")]);
        let sorted = vec![entries[1].id, entries[0].id]; // already sorted by name
        let f = Filter { query: "a.txt".into(), ..Filter::default() };
        let v = view_from_sorted(&entries, sorted.clone(), &f, SortSpec::default(), SortThen::NONE, GroupBy::None, None, &clock());
        assert_eq!(v.visible, [entries[1].id]);
        assert_eq!(v.sorted, sorted);
    }

    #[test]
    fn relative_days_cover_the_upstream_buckets_newest_first() {
        // Every relative bucket, via the injected clock (no system time).
        let now = Now::of(&clock());
        let cases = [
            (noon(2026, 12, 9), "In the future"),
            (noon(2026, 12, 5), "Today"),
            (noon(2026, 12, 4), "Yesterday"),
            (noon(2026, 12, 1), "This week"),
            (noon(2026, 11, 26), "Last week"),
            (noon(2026, 11, 20), "Last month"),
            (noon(2026, 6, 1), "This year"),
            (noon(2025, 3, 1), "Last year"),
            (noon(2020, 3, 1), "Older"),
        ];
        let ranks: Vec<u32> = cases.iter().map(|(ms, _)| relative_day(*ms, &now).0).collect();
        for (ms, want) in cases {
            assert_eq!(relative_day(ms, &now).1, want, "ms={ms}");
        }
        assert!(ranks.windows(2).all(|w| w[0] < w[1]), "{ranks:?}");
        // A January "now": last month is December of the year before.
        let jan = FixedClock { now_ms: noon(2027, 1, 20), offset_minutes: 0 };
        assert_eq!(relative_day(noon(2026, 12, 20), &Now::of(&jan)).1, "Last month");
    }
}
