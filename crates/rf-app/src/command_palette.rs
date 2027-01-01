//! Command palette (Ctrl+Shift+P / F1): fuzzy-filter every command and the folders visited before (`folder_history`, unless
//! `palette_folder_history` is off), or type a path to jump. Opened by Ctrl+P (`SearchFolderHistory`) it lists past folders only;
//! opened by Ctrl+Shift+A (`SearchTabs`) the window's open tabs and the ones closed recently (issue 79, as FilePilot's tab search).

use std::path::PathBuf;

use rf_ui::input::{InputEvent, InputState};
use rf_ui::scrollbar::{Scrollbar, ScrollbarMode};
use rf_ui::{Icon, IconName as L, tokens::icon};
use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, v_flex};

use crate::actions::*;
use crate::theme::{self, Palette};

struct Cmd {
    label: &'static str,
    /// The label as written here, in Turkish: what its English is looked up by ([`english_name`]).
    source: &'static str,
    keys: &'static str,
    icon: L,
    action: fn() -> Box<dyn Action>,
}

impl Cmd {
    // Settings still needs the built-in shortcut to restore it. Show the current one only in the palette (issue 6326).
    fn shown_keys(&self, bindings: &crate::settings::keybindings::Keybindings) -> SharedString {
        match bindings.keys_of((self.action)().name()) {
            Some(keys) if crate::keymap_editor::is_cleared(keys) => SharedString::default(),
            Some(keys) => crate::keymap_editor::pretty(keys).into(),
            None => self.keys.into(),
        }
    }
}

macro_rules! cmd {
    ($label:expr, $keys:expr, $icon:expr, $act:expr) => {
        Cmd { label: crate::i18n::t($label), source: $label, keys: $keys, icon: $icon, action: || Box::new($act) }
    };
}

/// The commands the palette offers: the two terminal ones only where a terminal can start (`ctx_menu::can_open_terminal`).
fn offered(mut cmds: Vec<Cmd>, terminal: bool) -> Vec<Cmd> {
    if !terminal {
        let ours = [crate::i18n::t("Terminalde aç"), crate::i18n::t("Terminalde yönetici olarak aç")];
        cmds.retain(|c| !ours.contains(&c.label));
    }
    // (Linux has no administrator terminal to open: see `ctx_menu::with_admin_terminal`)
    if cfg!(target_os = "linux") {
        let admin = crate::i18n::t("Terminalde yönetici olarak aç");
        cmds.retain(|c| c.label != admin);
    }
    cmds
}

fn commands() -> Vec<Cmd> {
    vec![
        cmd!("Yeni sekme", "Ctrl+T", L::Plus, NewTab),
        cmd!("Yeni pencere", "Ctrl+N", L::AppWindow, NewWindow),
        cmd!("Sekmeyi kapat", "Ctrl+W", L::X, CloseTab),
        // (in the list so that Settings › Keyboard shortcuts shows them and they can be given other keys: issue 1066)
        cmd!("Sonraki sekme", "Ctrl+Tab", L::ChevronRight, NextTab),
        cmd!("Önceki sekme", "Ctrl+Shift+Tab", L::ChevronLeft, PrevTab),
        // (no key of their own: whoever wants them on Ctrl+Tab gives them the keys in Settings, issue 5967)
        cmd!("Son kullanım sırasına göre sonraki sekme", "", L::ChevronRight, NextRecentTab),
        cmd!("Son kullanım sırasına göre önceki sekme", "", L::ChevronLeft, PrevRecentTab),
        cmd!("Sekmeyi çoğalt", "Ctrl+Shift+K", L::Copy, DuplicateTab),
        cmd!("Sekmeyi yeniden adlandır", "", L::Pencil, RenameTab),
        cmd!("Sekmeyi sabitle veya sabitlemeyi kaldır", "", L::Pin, ToggleTabPin),
        cmd!("Sekmeyi yeni pencereye taşı", "", L::AppWindow, MoveTabToNewWindow),
        cmd!("Yinelenen sekmeleri kapat", "", L::X, CloseDuplicateTabs),
        cmd!("Diğer sekmeleri kapat", "", L::X, CloseOtherTabs),
        cmd!("Tüm sekmeleri kapat", "", L::X, CloseAllTabs),
        // (no key of their own: in the list so that Settings › Keyboard shortcuts can give them one, issue 3950)
        cmd!("Sağdaki sekmeleri kapat", "", L::X, CloseTabsToRight),
        cmd!("Soldaki sekmeleri kapat", "", L::X, CloseTabsToLeft),
        cmd!("Kapatılan sekmeyi yeniden aç", "Ctrl+Shift+T", L::RotateCcw, ReopenClosedTab),
        cmd!("Yeni klasör", "Ctrl+Shift+N", L::FolderPlus, NewFolder),
        cmd!("Yeni metin belgesi", "", L::FilePlus, NewTextFile),
        cmd!("Bağlantıdan indir…", "", L::Download, DownloadFromLink),
        cmd!("Yenile", "F5", L::RotateCw, Refresh),
        cmd!("Ağ sürücüsüne bağlan…", "", L::Network, MapNetworkDrive),
        cmd!("rustyfiles'ı yeniden başlat", "Ctrl+Alt+Shift+R", L::RotateCw, RestartApp),
        cmd!("Oturumu kaydet…", "", L::Save, SaveSession),
        cmd!("Ağ sürücüsü bağlantısını kes…", "", L::Network, DisconnectNetworkDrive),
        cmd!("Geri", "Alt+←", L::ArrowLeft, GoBack),
        cmd!("İleri", "Alt+→", L::ArrowRight, GoForward),
        cmd!("Üst klasör", "Alt+↑", L::ArrowUp, GoUp),
        cmd!("Ana sayfa", "Alt+Home", L::House, GoHome),
        cmd!("Ayarlar", "Ctrl+,", L::Settings, GoSettings),
        cmd!("Geri dönüşüm kutusu", "", L::Trash, GoRecycleBin),
        cmd!("Adres çubuğuna git", "Ctrl+L", L::TextCursorInput, FocusAddress),
        cmd!("Ara", "Ctrl+F", L::Search, FocusSearch),
        cmd!("Bu klasörü filtrele", "Ctrl+Shift+F", L::ListFilter, ToggleFilter),
        cmd!("Gizli öğeleri göster/gizle", "Ctrl+H", L::Eye, ToggleHidden),
        // The View menu's switches can be given keys in Settings (issue 8033).
        cmd!("Dosya uzantıları", "", L::FileType, ToggleFileExtensions),
        cmd!("Küçük resimler", "", L::Image, ToggleThumbnails),
        cmd!("Detay görünümü", "Ctrl+Shift+1", L::List, ViewDetails),
        cmd!("Izgara görünümü", "Ctrl+Shift+2", L::LayoutGrid, ViewGrid),
        cmd!("Sütun görünümü", "Ctrl+Shift+3", L::Columns3, ViewColumns),
        cmd!("Kart görünümü", "Ctrl+Shift+4", L::LayoutList, ViewCards),
        cmd!("Liste görünümü", "Ctrl+Shift+5", L::TextAlignJustify, ViewList),
        cmd!("Fotoğraf görünümü", "Ctrl+Shift+6", L::Images, ViewPhotos),
        cmd!("Simgeleri büyüt", "Ctrl+=", L::ZoomIn, ZoomIn),
        cmd!("Rafa ekle", "Ctrl+Shift+S", L::Inbox, AddToShelf),
        cmd!("Rafı göster/gizle", "", L::Inbox, ToggleShelf),
        cmd!("Yer imleri çubuğunu göster/gizle", "", L::Bookmark, ToggleBookmarksBar),
        cmd!("Tam ekran", "F11", L::Maximize, ToggleFullscreen),
        cmd!("Her zaman üstte", "", L::Pin, ToggleAlwaysOnTop),
        cmd!("Kompakt görünüm", "", L::PictureInPicture2, ToggleCompactOverlay),
        cmd!("Tek tıklama ile açmayı değiştir", "", L::MousePointer, ToggleSingleClick),
        cmd!("Klasör takma adına git", "@", L::AtSign, GoToFolderAlias),
        cmd!("Geçmiş klasörlerde ara", "Ctrl+P", L::Clock, SearchFolderHistory),
        cmd!("Sekmelerde ara", "Ctrl+Shift+A", L::PanelTop, SearchTabs),
        cmd!("Quick jump", "Ctrl+G", L::FolderOpen, QuickJump),
        cmd!("Sağa döndür", "", L::RotateCwSquare, RotateRight),
        cmd!("Sola döndür", "", L::RotateCcwSquare, RotateLeft),
        cmd!("Simgeleri küçült", "Ctrl+-", L::ZoomOut, ZoomOut),
        cmd!("Ada göre sırala, A'dan Z'ye", "", L::ArrowUpDown, SortNameAToZ),
        cmd!("Ada göre sırala, Z'den A'ya", "", L::ArrowUpDown, SortNameZToA),
        cmd!("Değiştirme tarihine göre sırala, en yeni önce", "", L::ArrowUpDown, SortModifiedNewestFirst),
        cmd!("Değiştirme tarihine göre sırala, en eski önce", "", L::ArrowUpDown, SortModifiedOldestFirst),
        cmd!("Oluşturma tarihine göre sırala, en yeni önce", "", L::ArrowUpDown, SortCreatedNewestFirst),
        cmd!("Oluşturma tarihine göre sırala, en eski önce", "", L::ArrowUpDown, SortCreatedOldestFirst),
        cmd!("Türe göre sırala, A'dan Z'ye", "", L::ArrowUpDown, SortTypeAToZ),
        cmd!("Türe göre sırala, Z'den A'ya", "", L::ArrowUpDown, SortTypeZToA),
        cmd!("Boyuta göre sırala, en büyük önce", "", L::ArrowUpDown, SortSizeLargestFirst),
        cmd!("Boyuta göre sırala, en küçük önce", "", L::ArrowUpDown, SortSizeSmallestFirst),
        cmd!("Çift panel aç/kapat", "Ctrl+Shift+D", L::Columns2, ToggleDualPane),
        cmd!("Panel değiştir", "F6", L::ArrowLeftRight, SwitchPane),
        cmd!("Panelleri karşılaştır", "Shift+F2", L::GitCompareArrows, ComparePanes),
        cmd!("Sol panelin sürücüsünü seç", "Alt+F1", L::HardDrive, DrivePickerLeft),
        cmd!("Sağ panelin sürücüsünü seç", "Alt+F2", L::HardDrive, DrivePickerRight),
        cmd!("Panellerin içeriklerini de karşılaştır", "", L::FileDiff, CompareContents),
        cmd!("Alt klasörleri de karşılaştır aç/kapat", "", L::FolderTree, CompareSubfolders),
        cmd!("Farklı olanları seç", "", L::ListChecks, SelectCompareDifferences),
        cmd!("Bölmeyi yan yana böl", "", L::Columns2, SplitPaneSideBySide),
        cmd!("Bölmeyi üst üste böl", "", L::Rows2, SplitPaneStacked),
        cmd!("Etkin bölmeyi kapat", "Ctrl+Shift+W", L::X, CloseActivePane),
        cmd!("Klasörü diğer panelde göster", "", L::Columns2, ShowInOtherPane),
        cmd!("Seçili klasörü diğer panelde aç", "", L::Columns2, OpenSelectedInOtherPane),
        cmd!("Önizleme paneli", "Alt+P", L::PanelRight, TogglePreview),
        cmd!("Kenar çubuğu", "Ctrl+B", L::PanelLeft, ToggleSidebar),
        cmd!("Terminalde aç", "Ctrl+Shift+`", L::SquareTerminal, OpenTerminal),
        cmd!("Terminalde yönetici olarak aç", "", L::ShieldCheck, OpenTerminalAdmin),
        cmd!("Düzenleyicide aç", "", L::Code, OpenInIde),
        cmd!("Metin düzenleyicide düzenle", "F4", L::FilePen, EditFiles),
        cmd!("Klasörü düzenle", "", L::WandSparkles, OrganizeFolder),
        cmd!("Açık / koyu tema", "Ctrl+Alt+T", L::SunMoon, ToggleTheme),
        cmd!("Yeni pencerede aç", "Ctrl+Alt+Enter", L::AppWindow, OpenInNewWindow),
        cmd!("Yeni sekmede aç", "Shift+Enter", L::SquarePlus, OpenSelectedInNewTab),
        cmd!("Tümünü seç", "Ctrl+A", L::SquareCheck, SelectAll),
        cmd!("Aynı türdekileri seç", "", L::Files, SelectSameType),
        cmd!("Seçimi tersine çevir", "", L::ArrowLeftRight, InvertSelection),
        cmd!("Tüm grupları daralt / genişlet", "Ctrl+Shift+G", L::ChevronsDownUp, ToggleAllGroups),
        cmd!("Öğeyi seç/bırak", "Ctrl+Space", L::SquareCheck, ToggleSelection),
        cmd!("Kopyala", "Ctrl+C", L::Copy, CopyItems),
        cmd!("Kes", "Ctrl+X", L::Scissors, CutItems),
        cmd!("Yapıştır", "Ctrl+V", L::ClipboardPaste, PasteItems),
        cmd!("Seçili klasöre yapıştır", "Ctrl+Shift+V", L::ClipboardPaste, PasteIntoSelected),
        cmd!("Kısayol olarak yapıştır", "", L::Link, PasteShortcut),
        cmd!("Geri dönüşüm kutusuna taşı", "Del", L::Trash, DeleteItems),
        cmd!("Kalıcı olarak sil", "Shift+Del", L::TrashOff, DeletePermanently),
        cmd!("Yeniden adlandır", "F2", L::Pencil, RenameItem),
        cmd!("Çoğalt", "Ctrl+Alt+D", L::CopyPlus, DuplicateItems),
        cmd!("Diğer panele kopyala", "Shift+F5", L::CopyPlus, CopyToOtherPane),
        cmd!("Diğer panele taşı", "Shift+F6", L::MoveRight, MoveToOtherPane),
        cmd!("Geri al", "Ctrl+Z", L::Undo2, Undo),
        cmd!("Yolu kopyala", "Ctrl+Shift+C", L::Link, CopyPath),
        cmd!("Adı kopyala", "", L::ClipboardCopy, CopyName),
        cmd!("Adı uzantısız kopyala", "", L::TextCursorInput, CopyNameWithoutExtension),
        cmd!("Birlikte aç…", "", L::AppWindow, OpenWith),
        cmd!("Özellikler", "Alt+Enter", L::Info, Properties),
        cmd!("Sağ tık menüsü", "Shift+F10", L::Menu, ShowContextMenu),
    ]
}

// Settings also lists actions that do not belong in the palette itself, such as opening it (issue 6322).
fn shortcut_commands() -> impl Iterator<Item = Cmd> {
    commands().into_iter().chain([
        cmd!("Komut paleti", "F1", L::Command, ToggleCommandPalette),
        cmd!("DirectLook'ta aç", "Ctrl+Enter", L::Eye, OpenInDirectLook),
        cmd!("Yinele", "Ctrl+Y", L::Redo2, Redo),
        cmd!("Tırnak içinde kopyala", "Ctrl+Alt+C", L::ClipboardCopy, CopyPathQuoted),
        cmd!("Araç çubuğu", "Ctrl+Shift+B", L::PanelTop, ToggleToolbar),
    ])
}

/// Every command for the shortcut editor: (label, default keys, action short name).
pub fn shortcut_entries() -> Vec<(&'static str, &'static str, String)> {
    shortcut_commands()
        .map(|c| {
            let name = (c.action)().name().rsplit("::").next().unwrap_or_default().to_string();
            (c.label, c.keys, name)
        })
        .collect()
}

/// A command's English name, by its action's short name. (not `i18n::english_of` its label: in German "Aktualisieren" is both Refresh
/// and Update, and that one gives either)
pub fn english_name(action: &str) -> &'static str {
    static NAMES: std::sync::LazyLock<std::collections::HashMap<String, &'static str>> = std::sync::LazyLock::new(|| {
        let english: std::collections::HashMap<_, _> = rf_i18n::i18n_en::EN.iter().copied().collect();
        shortcut_commands()
            .map(|c| ((c.action)().name().rsplit("::").next().unwrap_or_default().to_string(), english.get(c.source).copied().unwrap_or("")))
            .collect()
    });
    NAMES.get(action).copied().unwrap_or("")
}

pub enum PaletteEvent {
    Dismiss,
    Run(Box<dyn Action>),
    Navigate(PathBuf),
    /// A tab of the tab search: an open one to switch to, or a closed one to open again (`TabEntry::id`).
    Tab { closed: bool, id: usize },
    /// Quick Jump actions when the unified palette is in Quick Jump mode (`#` or `:`).
    JumpFolder(PathBuf),
    JumpFile { path: PathBuf, reveal_only: bool },
    JumpTypedPath(String),
}

/// One tab the tab search lists.
#[derive(Clone, Debug, PartialEq)]
pub struct TabEntry {
    pub label: String,
    /// The tab's place, written out (its path), matched as well.
    pub detail: String,
    pub closed: bool,
    /// The open tab's index in the window, or the closed one's in the window's list of closed tabs.
    pub id: usize,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

/// What the palette lists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaletteMode {
    /// Commands, and past folders once something is typed (when the setting allows).
    Commands { with_folders: bool },
    /// Past folders only (Ctrl+P).
    Folders,
    /// The window's tabs, open and recently closed (Ctrl+Shift+A).
    Tabs,
}

/// Active mode of the unified command palette (`palette_unified`, issue 7551).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnifiedMode {
    /// Default (no prefix): past folders.
    Folders,
    /// `>`: commands (and past folders once typing, if `palette_folder_history` is on).
    Commands,
    /// `#` or `:`: Quick Jump across open windows, bookmarks, recent folders and indexed drives.
    QuickJump,
    /// `@` or `t:`: open and recently closed tabs.
    Tabs,
}

impl UnifiedMode {
    pub const ALL: [UnifiedMode; 4] = [UnifiedMode::Folders, UnifiedMode::Commands, UnifiedMode::QuickJump, UnifiedMode::Tabs];

    pub fn prefix(self) -> &'static str {
        match self {
            UnifiedMode::Folders => "",
            UnifiedMode::Commands => ">",
            UnifiedMode::QuickJump => "#",
            UnifiedMode::Tabs => "@",
        }
    }

    pub fn next(self) -> Self {
        match self {
            UnifiedMode::Folders => UnifiedMode::Commands,
            UnifiedMode::Commands => UnifiedMode::QuickJump,
            UnifiedMode::QuickJump => UnifiedMode::Tabs,
            UnifiedMode::Tabs => UnifiedMode::Folders,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            UnifiedMode::Folders => UnifiedMode::Tabs,
            UnifiedMode::Commands => UnifiedMode::Folders,
            UnifiedMode::QuickJump => UnifiedMode::Commands,
            UnifiedMode::Tabs => UnifiedMode::QuickJump,
        }
    }

    fn icon(self) -> L {
        match self {
            UnifiedMode::Folders => L::Clock,
            UnifiedMode::Commands => L::Command,
            UnifiedMode::QuickJump => L::Search,
            UnifiedMode::Tabs => L::PanelTop,
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            UnifiedMode::Folders => crate::t!("Geçmiş klasörlerde ara…"),
            UnifiedMode::Commands => crate::t!("Komut ara veya yol yaz…"),
            UnifiedMode::QuickJump => crate::t!("Quick jump: open folders, bookmarks, or search drives…"),
            UnifiedMode::Tabs => crate::t!("Sekmelerde ara…"),
        }
    }

    fn pill_label(self) -> String {
        match self {
            UnifiedMode::Folders => crate::t!("Geçmiş klasörler").to_string(),
            UnifiedMode::Commands => format!("> {}", crate::t!("Komutlar")),
            UnifiedMode::QuickJump => format!("# {}", crate::t!("Hızlı atlama")),
            UnifiedMode::Tabs => format!("@ {}", crate::t!("Sekmeler")),
        }
    }

    fn palette_mode(self, with_folders: bool) -> PaletteMode {
        match self {
            UnifiedMode::Folders => PaletteMode::Folders,
            UnifiedMode::Commands => PaletteMode::Commands { with_folders },
            UnifiedMode::QuickJump => PaletteMode::Folders,
            UnifiedMode::Tabs => PaletteMode::Tabs,
        }
    }
}

/// Strip a `t:` / `T:` tabs alias prefix only when it is not a Windows drive path like `T:\work`.
fn strip_tab_alias(s: &str) -> Option<&str> {
    let rest = s.strip_prefix("t:").or_else(|| s.strip_prefix("T:"))?;
    if rest.starts_with(['\\', '/']) {
        return None;
    }
    Some(rest)
}

/// Parses a mode-switching prefix from the start of the unified palette input and returns the active mode plus the stripped query.
pub(crate) fn parse_unified_prefix(raw: &str) -> (UnifiedMode, &str) {
    let s = raw.trim_start();
    if let Some(rest) = s.strip_prefix('>') {
        (UnifiedMode::Commands, rest.trim_start())
    } else if let Some(rest) = s.strip_prefix('#').or_else(|| s.strip_prefix(':')) {
        (UnifiedMode::QuickJump, rest.trim_start())
    } else if let Some(rest) = s.strip_prefix('@') {
        (UnifiedMode::Tabs, rest.trim_start())
    } else if let Some(rest) = strip_tab_alias(s) {
        (UnifiedMode::Tabs, rest.trim_start())
    } else {
        (UnifiedMode::Folders, s)
    }
}

/// Replaces the leading mode prefix in `raw` with `target`'s prefix while keeping the query text intact.
pub(crate) fn replace_unified_prefix(raw: &str, target: UnifiedMode) -> String {
    let (_, query) = parse_unified_prefix(raw);
    format!("{}{query}", target.prefix())
}

/// Returns `(prefix_text, placeholder)` when a non-default unified mode prefix (`>`, `#`, `:`, `@`, `t:`)
/// is present with no query typed after it. Because the input value is non-empty, `InputState` hides its
/// own placeholder unless we draw it right after the prefix.
pub(crate) fn prefixed_placeholder(raw: &str) -> Option<(&str, &'static str)> {
    let (mode, query) = parse_unified_prefix(raw);
    if mode == UnifiedMode::Folders || !query.is_empty() {
        return None;
    }
    Some((raw, mode.placeholder()))
}

/// Whether the given palette state is showing commands (not past folders, Quick Jump, or tabs).
fn commands_mode_active(unified: Option<UnifiedMode>, mode: PaletteMode) -> bool {
    match unified {
        Some(active) => active == UnifiedMode::Commands,
        None => matches!(mode, PaletteMode::Commands { .. }),
    }
}

/// Local data supplied to the unified palette for Quick Jump mode (`#` / `:`).
pub(crate) struct JumpData {
    pub current_dir: Option<PathBuf>,
    pub locals: Vec<crate::quick_jump::Entry>,
    pub index_on: bool,
    pub include_hidden: bool,
}

struct UnifiedState {
    active: UnifiedMode,
    with_folders: bool,
    jump: JumpData,
    indexed: Vec<crate::quick_jump::Entry>,
    jump_rows: Vec<crate::quick_jump::Entry>,
    jump_typed_path: Option<String>,
    hint: crate::quick_jump::IndexHint,
    search_gen: u64,
    _search_task: Option<Task<()>>,
    _explorer_task: Option<Task<()>>,
}

/// One row under the typed path's row.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// An index into `cmds`.
    Cmd(usize),
    Folder(PathBuf),
    /// An index into `tabs`.
    Tab(usize),
}

/// How many rows are listed under the typed path's row. The tab search lists every tab and shows this many at a time, the rest
/// by scrolling (issue 79: "it can only display a maximum of 12 tabs ... add a scrollbar").
const VISIBLE: usize = 12;
/// A row's height and the gap between two rows.
const ROW_H: f32 = 34.;
const ROW_GAP: f32 = 2.;
/// At most this many past folders among the commands (the folder-only mode lists [`VISIBLE`]).
const FOLDERS_AMONG_COMMANDS: usize = 5;

pub struct CommandPalette {
    input: Entity<InputState>,
    mode: PaletteMode,
    unified: Option<UnifiedState>,
    cmds: Vec<Cmd>,
    folders: Vec<crate::folder_history::Visit>,
    tabs: Vec<TabEntry>,
    /// What matches the query, best first (plus an optional path row at the top).
    filtered: Vec<Row>,
    path: Option<PathBuf>,
    selected: usize,
    /// The list's scroll place (the tab search's list can be longer than what shows).
    scroll: ScrollHandle,
    _sub: Subscription,
}

/// How many of the matching rows a mode lists: every tab, [`VISIBLE`] of anything else.
fn listed(mode: PaletteMode, matching: usize) -> usize {
    if mode == PaletteMode::Tabs { matching } else { matching.min(VISIBLE) }
}

/// How well `label` matches the lowercase query `q`: a substring (earlier is better), else its letters in order (fewer gaps is
/// better); `None` when it does not match.
pub(crate) fn score(label: &str, q: &str) -> Option<i32> {
    if q.is_empty() {
        return Some(0);
    }
    let l = label.to_lowercase();
    if let Some(i) = l.find(q) {
        return Some(100 - i as i32);
    }
    // subsequence match ("ykl" → "yeni klasör")
    let mut it = l.chars();
    let mut gaps = 0;
    for qc in q.chars() {
        let mut found = false;
        for c in it.by_ref() {
            if c == qc {
                found = true;
                break;
            }
            gaps += 1;
        }
        if !found {
            return None;
        }
    }
    Some(50 - gaps)
}

fn as_path(q: &str) -> Option<PathBuf> {
    let t = q.trim().trim_matches('"');
    let looks = t.len() >= 2 && (t.as_bytes()[1] == b':' || t.starts_with("\\\\") || t.starts_with('%')) || crate::quick_jump::is_unix_path(t);
    looks.then(|| PathBuf::from(t))
}

/// The rows matching `query`, best first. Commands: every one while nothing is typed; past folders join them once something is
/// typed (at most [`FOLDERS_AMONG_COMMANDS`], a command first when both match as well). Folder mode: past folders only.
/// The tabs matching `q` (lower case), best first; every tab, open ones first, while nothing is typed.
/// How well a tab with this name and path matches the lowercase query `q`: the name counts a little more than the path. Words
/// separated by spaces each have to match the name or the path, in any order (discussion 1101: "llo rld tyf" found nothing, the
/// spaces were part of the one piece looked for).
fn tab_score(label: &str, detail: &str, q: &str) -> Option<i32> {
    let one = |w: &str| score(label, w).map(|s| s + 10).into_iter().chain(score(detail, w)).max();
    if !q.contains(char::is_whitespace) {
        return one(q);
    }
    q.split_whitespace().map(one).sum::<Option<i32>>()
}

fn filter_tabs(tabs: &[TabEntry], q: &str) -> Vec<Row> {
    let mut by: Vec<(i32, usize)> = tabs
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let s = tab_score(&t.label, &t.detail, q)?;
            Some((s - if t.closed { 1 } else { 0 }, i))
        })
        .collect();
    by.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    by.into_iter().map(|(_, i)| Row::Tab(i)).collect()
}

fn filter(mode: PaletteMode, cmds: &[Cmd], folders: &[crate::folder_history::Visit], query: &str) -> Vec<Row> {
    let q = query.trim().to_lowercase();
    let cmds = if matches!(mode, PaletteMode::Folders | PaletteMode::Tabs) { &[][..] } else { cmds };
    let mut by_cmd: Vec<(i32, usize)> = cmds.iter().enumerate().filter_map(|(i, c)| score(c.label, &q).map(|s| (s, i))).collect();
    by_cmd.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let by_folder: Vec<(i32, PathBuf)> = match mode {
        PaletteMode::Commands { with_folders: true } if !q.is_empty() => {
            crate::folder_history::rank(folders, &q).into_iter().take(FOLDERS_AMONG_COMMANDS).map(|(s, v)| (s, v.path.clone())).collect()
        }
        PaletteMode::Commands { .. } => Vec::new(),
        PaletteMode::Folders => crate::folder_history::rank(folders, &q).into_iter().map(|(s, v)| (s, v.path.clone())).collect(),
        PaletteMode::Tabs => Vec::new(),
    };
    // both lists are best first: merge them by how well they match
    let mut out = Vec::with_capacity(by_cmd.len() + by_folder.len());
    let (mut c, mut f) = (by_cmd.into_iter().peekable(), by_folder.into_iter().peekable());
    loop {
        let take_cmd = match (c.peek(), f.peek()) {
            (Some(a), Some(b)) => a.0 >= b.0,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        if take_cmd {
            out.extend(c.next().map(|(_, i)| Row::Cmd(i)));
        } else {
            out.extend(f.next().map(|(_, p)| Row::Folder(p)));
        }
    }
    out
}

impl CommandPalette {
    /// `folders`: the remembered folders, most recent first (`folder_history::snapshot`); unused when the mode lists none.
    pub fn new(mode: PaletteMode, folders: Vec<crate::folder_history::Visit>, tabs: Vec<TabEntry>, terminal: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hint = match mode {
            PaletteMode::Commands { .. } => crate::t!("Komut ara veya yol yaz…"),
            PaletteMode::Folders => crate::t!("Geçmiş klasörlerde ara…"),
            PaletteMode::Tabs => crate::t!("Sekmelerde ara…"),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => this.refilter(window, cx),
            InputEvent::PressEnter { secondary, .. } => {
                let reveal_only = *secondary && this.unified.as_ref().is_some_and(|u| u.active == UnifiedMode::QuickJump);
                this.run_selected(reveal_only, cx);
            }
            _ => {}
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        let cmds = if matches!(mode, PaletteMode::Folders | PaletteMode::Tabs) { Vec::new() } else { offered(commands(), terminal) };
        let mut this = Self { input, mode, unified: None, cmds, folders, tabs, filtered: Vec::new(), path: None, selected: 0, scroll: ScrollHandle::new(), _sub: sub };
        this.refilter(window, cx);
        this
    }

    /// Creates the unified command palette (issue 7551) with mode-switching prefixes (`>`, `#`/`:`, `@`/`t:`), Tab cycling and
    /// clickable mode pills.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_unified(
        initial: UnifiedMode,
        with_folders: bool,
        folders: Vec<crate::folder_history::Visit>,
        tabs: Vec<TabEntry>,
        jump: JumpData,
        terminal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder(initial.placeholder());
            let prefix = initial.prefix();
            if !prefix.is_empty() {
                s = s.default_value(prefix);
            }
            s
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => this.refilter(window, cx),
            InputEvent::PressEnter { secondary, .. } => {
                let reveal_only = *secondary && this.unified.as_ref().is_some_and(|u| u.active == UnifiedMode::QuickJump);
                this.run_selected(reveal_only, cx);
            }
            _ => {}
        });
        input.update(cx, |s, cx| {
            let len = s.value().len();
            s.set_selected_range(len..len, cx);
            s.focus(window, cx);
        });

        // Load open File Explorer folders off the UI thread so IShellWindows COM never blocks rendering.
        let explorer_task = cx.spawn_in(window, async move |this, cx| {
            let open = cx.background_executor().spawn(async move { rf_win::look::target::open_explorer_folders() }).await;
            if open.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                let Some(u) = this.unified.as_mut() else { return };
                let insert_at = u.jump.locals.iter().take_while(|e| e.origin == crate::quick_jump::Origin::OpenRustyFiles).count();
                let entries = open.into_iter().map(|p| crate::quick_jump::Entry::folder(p, crate::quick_jump::Origin::OpenExplorer));
                u.jump.locals.splice(insert_at..insert_at, entries);
                if u.active == UnifiedMode::QuickJump {
                    this.rebuild_unified_jump_rows(false, cx);
                }
            });
        });

        let cmds = offered(commands(), terminal);
        let unified = UnifiedState {
            active: initial,
            with_folders,
            jump,
            indexed: Vec::new(),
            jump_rows: Vec::new(),
            jump_typed_path: None,
            hint: crate::quick_jump::IndexHint::Ready,
            search_gen: 0,
            _search_task: None,
            _explorer_task: Some(explorer_task),
        };
        let mut this = Self {
            input,
            mode: initial.palette_mode(with_folders),
            unified: Some(unified),
            cmds,
            folders,
            tabs,
            filtered: Vec::new(),
            path: None,
            selected: 0,
            scroll: ScrollHandle::new(),
            _sub: sub,
        };
        this.refilter(window, cx);
        this
    }

    /// Whether the palette is running in unified prefix mode.
    pub fn is_unified(&self) -> bool {
        self.unified.is_some()
    }

    /// Whether the palette is currently showing commands (not past folders, Quick Jump, or tabs).
    pub fn is_commands_mode(&self) -> bool {
        commands_mode_active(self.unified.as_ref().map(|u| u.active), self.mode)
    }

    /// If the unified palette is open in a different mode than `target`, switches to `target` and returns `true`;
    /// otherwise returns `false` so the caller can close the palette (toggle behavior).
    pub fn switch_or_keep(&mut self, target: UnifiedMode, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(u) = self.unified.as_ref() else { return false };
        if u.active == target {
            return false;
        }
        self.switch_unified_mode(target, window, cx);
        true
    }

    /// Switches the unified palette to `target`, preserving any typed query after the prefix.
    fn switch_unified_mode(&mut self, target: UnifiedMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.unified.is_none() {
            return;
        }
        let raw = self.input.read(cx).value().to_string();
        let next_raw = replace_unified_prefix(&raw, target);
        self.input.update(cx, |s, cx| {
            s.set_placeholder(target.placeholder(), window, cx);
            s.set_value(next_raw, window, cx);
            s.focus(window, cx);
        });
        // `InputState::set_value` does not emit `InputEvent::Change`, so refilter explicitly.
        self.refilter(window, cx);
    }

    /// Whether the keyboard is in the palette's box.
    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn rebuild_unified_jump_rows(&mut self, reset_selection: bool, cx: &mut Context<Self>) {
        let raw = self.input.read(cx).value().to_string();
        let (_, query) = parse_unified_prefix(&raw);
        let Some(u) = self.unified.as_mut() else { return };
        let (typed, rows) = crate::quick_jump::merge_rows(
            crate::quick_jump::JumpMode::Workspace,
            u.jump.current_dir.as_deref(),
            query,
            &u.jump.locals,
            &u.indexed,
        );
        u.jump_typed_path = typed;
        u.jump_rows = rows;
        let total = self.rows();
        if reset_selection || total == 0 {
            self.selected = 0;
            self.scroll.set_offset(point(px(0.), px(0.)));
        } else if self.selected >= total {
            self.selected = total - 1;
        }
        cx.notify();
    }

    fn refilter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refilter_inner(Some(window), cx);
    }

    fn refilter_inner(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let raw = self.input.read(cx).value().to_string();
        if let Some(u) = self.unified.as_mut() {
            let (active, query) = parse_unified_prefix(&raw);
            let query = query.to_string();
            let changed_mode = u.active != active;
            if changed_mode {
                u.active = active;
                u._search_task = None;
                u.search_gen = u.search_gen.wrapping_add(1);
                u.indexed.clear();
                u.jump_rows.clear();
                u.jump_typed_path = None;
                u.hint = crate::quick_jump::IndexHint::Ready;
                if let Some(win) = window {
                    self.input.update(cx, |s, cx| s.set_placeholder(active.placeholder(), win, cx));
                    self.mode = active.palette_mode(u.with_folders);
                    if active == UnifiedMode::QuickJump {
                        self.start_unified_jump_search(query, win, cx);
                        return;
                    }
                    self.finish_unified_non_jump(active, &query, cx);
                    return;
                }
            }
            self.mode = active.palette_mode(u.with_folders);
            if active == UnifiedMode::QuickJump {
                if let Some(win) = window {
                    self.start_unified_jump_search(query, win, cx);
                } else {
                    self.rebuild_unified_jump_rows(false, cx);
                }
                return;
            }
            self.finish_unified_non_jump(active, &query, cx);
            return;
        }

        // (the tab search takes no typed path)
        self.path = as_path(&raw).filter(|_| self.mode != PaletteMode::Tabs).map(|_| PathBuf::from(raw.trim().trim_matches('"')));
        self.filtered = if self.mode == PaletteMode::Tabs { filter_tabs(&self.tabs, &raw.trim().to_lowercase()) } else { filter(self.mode, &self.cmds, &self.folders, &raw) };
        self.selected = 0;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn start_unified_jump_search(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(u) = self.unified.as_mut() else { return };
        self.path = None;
        self.filtered.clear();
        u.search_gen = u.search_gen.wrapping_add(1);
        let generation = u.search_gen;
        if query.trim().is_empty() {
            u._search_task = None;
            u.indexed.clear();
            u.hint = crate::quick_jump::IndexHint::Ready;
            self.rebuild_unified_jump_rows(true, cx);
            return;
        }
        u.indexed.clear();
        let (index_on, include_hidden) = (u.jump.index_on, u.jump.include_hidden);
        self.rebuild_unified_jump_rows(true, cx);
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(crate::quick_jump::SEARCH_DEBOUNCE).await;
            let (hits, hint) = cx
                .background_executor()
                .spawn(async move {
                    crate::quick_jump::search_disk(&query, crate::quick_jump::JumpMode::Workspace, index_on, include_hidden)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(u) = this.unified.as_mut() else { return };
                if u.active != UnifiedMode::QuickJump || u.search_gen != generation {
                    return;
                }
                u.indexed = hits;
                u.hint = hint;
                this.rebuild_unified_jump_rows(false, cx);
            });
        });
        if let Some(u) = self.unified.as_mut() {
            u._search_task = Some(task);
        }
    }

    fn finish_unified_non_jump(&mut self, active: UnifiedMode, query: &str, cx: &mut Context<Self>) {
        // (the tab search takes no typed path)
        self.path = as_path(query).filter(|_| active != UnifiedMode::Tabs).map(|_| PathBuf::from(query.trim().trim_matches('"')));
        self.filtered = if active == UnifiedMode::Tabs {
            filter_tabs(&self.tabs, &query.trim().to_lowercase())
        } else {
            filter(self.mode, &self.cmds, &self.folders, query)
        };
        self.selected = 0;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Leaves out past folders that turned out not to be there any more, while the list is open.
    pub fn leave_out(&mut self, gone: &[PathBuf], cx: &mut Context<Self>) {
        let before = self.folders.len();
        self.folders.retain(|v| !gone.contains(&v.path));
        if self.folders.len() != before {
            let selected = self.selected;
            self.refilter_inner(None, cx);
            self.selected = selected.min(self.rows().saturating_sub(1));
        }
    }

    /// The rows drawn (and walked by Up/Down): the path row and the listed others (`listed`).
    fn rows(&self) -> usize {
        if let Some(u) = self.unified.as_ref()
            && u.active == UnifiedMode::QuickJump
        {
            return u.jump_rows.len() + usize::from(u.jump_typed_path.is_some());
        }
        listed(self.mode, self.filtered.len()) + usize::from(self.path.is_some())
    }

    fn run_selected(&mut self, reveal_only: bool, cx: &mut Context<Self>) {
        if let Some(u) = self.unified.as_ref()
            && u.active == UnifiedMode::QuickJump
        {
            let mut ix = self.selected;
            if let Some(raw) = &u.jump_typed_path {
                if ix == 0 {
                    cx.emit(PaletteEvent::JumpTypedPath(raw.clone()));
                    return;
                }
                ix -= 1;
            }
            let Some(entry) = u.jump_rows.get(ix) else { return };
            if entry.is_dir {
                cx.emit(PaletteEvent::JumpFolder(entry.path.clone()));
            } else {
                cx.emit(PaletteEvent::JumpFile { path: entry.path.clone(), reveal_only });
            }
            return;
        }
        let mut ix = self.selected;
        if let Some(p) = &self.path {
            if ix == 0 {
                cx.emit(PaletteEvent::Navigate(p.clone()));
                return;
            }
            ix -= 1;
        }
        match self.filtered.get(ix) {
            Some(Row::Cmd(ci)) => cx.emit(PaletteEvent::Run((self.cmds[*ci].action)())),
            Some(Row::Folder(p)) => cx.emit(PaletteEvent::Navigate(p.clone())),
            Some(Row::Tab(ti)) => {
                let t = &self.tabs[*ti];
                cx.emit(PaletteEvent::Tab { closed: t.closed, id: t.id })
            }
            None => {}
        }
    }

    fn jump_row(&self, ix: usize, icon: L, label: String, tag: Option<&'static str>, detail: String, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let sel = ix == self.selected;
        rf_ui::a11y::option(h_flex().id(("pal-qj", ix)), label.clone(), sel)
            .h(px(ROW_H))
            .flex_shrink_0()
            .px_3()
            .gap_2p5()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .text_sm()
            .cursor_pointer()
            .when(sel, |d| d.bg(p.selection))
            .when(!sel, |d| d.hover(|s| s.bg(p.hover)))
            .child(Icon::new(icon).size(icon::MD).text_color(if sel { p.accent } else { p.text_secondary }))
            .child(div().flex_shrink_0().max_w(px(220.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(label))
            .when_some(tag, |d, t| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(theme::RADIUS_SM)
                        .bg(p.hover)
                        .border_1()
                        .border_color(p.border)
                        .text_xs()
                        .text_color(p.text_secondary)
                        .child(t),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_right()
                    .text_xs()
                    .text_color(p.text_tertiary)
                    .child(detail),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                this.selected = ix;
                this.run_selected(ev.modifiers().control, cx);
            }))
            .into_any_element()
    }

    fn row(&self, ix: usize, icon: L, label: String, keys: SharedString, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let sel = ix == self.selected;
        rf_ui::a11y::option(h_flex().id(("pal", ix)), label.clone(), sel)
            .h(px(ROW_H))
            .flex_shrink_0()
            .px_3()
            .gap_3()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .text_sm()
            .when(sel, |d| d.bg(p.selection))
            .when(!sel, |d| d.hover(|s| s.bg(p.hover)))
            .child(Icon::new(icon).size(icon::MD).text_color(if sel { p.accent } else { p.text_secondary }))
            .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(label))
            // (a folder's full path here can be long: it gives way first)
            .when(!keys.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(px(320.))
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(p.text_tertiary)
                        .child(keys),
                )
            })
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                this.selected = ix;
                this.run_selected(ev.modifiers().control, cx);
            }))
            .into_any_element()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        // (as high as `VISIBLE` rows at most: a longer list scrolls, and the row the keyboard is on is kept in view)
        let mut list = v_flex()
            .id("palette-list")
            .gap(px(ROW_GAP))
            .max_h(px(VISIBLE as f32 * ROW_H + (VISIBLE - 1) as f32 * ROW_GAP))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let unified_active = self.unified.as_ref().map(|u| u.active);
        let in_unified_jump = unified_active == Some(UnifiedMode::QuickJump);
        let mut ix = 0;
        let scrolls;
        if in_unified_jump {
            let (typed, rows) = self.unified.as_ref().map(|u| (u.jump_typed_path.clone(), u.jump_rows.clone())).unwrap_or_default();
            if let Some(raw) = typed {
                list = list.child(self.jump_row(ix, L::FolderOpen, format!("{} {raw}", crate::t!("Git:")), None, "Enter".into(), &p, cx));
                ix += 1;
            }
            for e in rows {
                let icon = match (e.origin, e.is_dir) {
                    (crate::quick_jump::Origin::OpenRustyFiles, _) => L::FolderOpen,
                    (crate::quick_jump::Origin::OpenExplorer, _) => L::AppWindow,
                    (crate::quick_jump::Origin::Bookmark, _) => L::Bookmark,
                    (crate::quick_jump::Origin::Recent, _) => L::Clock,
                    (crate::quick_jump::Origin::Indexed, true) => L::Folder,
                    (crate::quick_jump::Origin::Indexed, false) => L::File,
                };
                let detail = if e.is_dir {
                    e.path.to_string_lossy().into_owned()
                } else {
                    e.path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default()
                };
                list = list.child(self.jump_row(ix, icon, e.name, e.origin.tag(), detail, &p, cx));
                ix += 1;
            }
            scrolls = ix > VISIBLE;
        } else {
            if let Some(path) = self.path.clone() {
                list = list.child(self.row(ix, L::FolderOpen, format!("{} {}", crate::t!("Git:"), path.display()), "Enter".into(), &p, cx));
                ix += 1;
            }
            let visible: Vec<Row> = self.filtered.iter().take(listed(self.mode, self.filtered.len())).cloned().collect();
            scrolls = visible.len() > VISIBLE;
            for r in visible {
                let (icon, label, keys): (L, String, SharedString) = match r {
                    Row::Cmd(ci) => {
                        let c = &self.cmds[ci];
                        (c.icon, c.label.to_string(), c.shown_keys(&cx.global::<crate::settings::Settings>().keybindings))
                    }
                    Row::Folder(path) => (
                        L::Folder,
                        rf_core::history::display_name(&path),
                        path.to_string_lossy().into_owned().into(),
                    ),
                    // (a closed tab says so before its place)
                    Row::Tab(ti) => {
                        let t = &self.tabs[ti];
                        let detail = if t.closed { format!("{} · {}", crate::t!("Kapatıldı"), t.detail) } else { t.detail.clone() };
                        (if t.closed { L::RotateCcw } else { L::PanelTop }, t.label.clone(), detail.into())
                    }
                };
                list = list.child(self.row(ix, icon, label, keys, &p, cx));
                ix += 1;
            }
        }
        let max_w = if unified_active.is_some() { UNIFIED_PALETTE_MAX_W } else { PALETTE_MAX_W };
        let card_w = palette_width_capped(f32::from(window.viewport_size().width), max_w);
        let input_icon = match unified_active {
            Some(m) => m.icon(),
            None => if self.mode == PaletteMode::Folders { L::Clock } else { L::Command },
        };
        let hint_text = self.unified.as_ref().filter(|u| u.active == UnifiedMode::QuickJump).and_then(|u| match u.hint {
            crate::quick_jump::IndexHint::Building => Some(crate::t!("File index is building — showing open, bookmarked and recent folders")),
            crate::quick_jump::IndexHint::Off => Some(crate::t!("Enable the file index in Settings to search all drives")),
            crate::quick_jump::IndexHint::Ready => None,
        });
        let mode_pills = unified_active.map(|active| {
            let mut bar = h_flex().id("palette-mode-pills").px_1().gap_1p5().flex_wrap().items_center();
            for m in UnifiedMode::ALL {
                let is_active = m == active;
                let pill_id = match m {
                    UnifiedMode::Folders => "pal-pill-folders",
                    UnifiedMode::Commands => "pal-pill-commands",
                    UnifiedMode::QuickJump => "pal-pill-quickjump",
                    UnifiedMode::Tabs => "pal-pill-tabs",
                };
                bar = bar.child(
                    h_flex()
                        .id(pill_id)
                        .px_2()
                        .py_0p5()
                        .gap_1()
                        .items_center()
                        .rounded(rf_ui::tokens::radius::PILL)
                        .border_1()
                        .border_color(if is_active { p.accent } else { p.border })
                        .bg(if is_active { p.selection } else { p.hover })
                        .text_xs()
                        .text_color(if is_active { p.accent } else { p.text_secondary })
                        .cursor_pointer()
                        .hover(|s| s.bg(p.selection))
                        .child(Icon::new(m.icon()).size(icon::XS).text_color(if is_active { p.accent } else { p.text_tertiary }))
                        .child(m.pill_label())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.switch_unified_mode(m, window, cx);
                        })),
                );
            }
            bar
        });
        // scrim + card
        div()
            .id("palette-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(hsla(0., 0., 0., 0.25))
            // (the wheel over the palette is the palette's: at the end of its list it went on to the folder behind)
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Dismiss)))
            .child(
                v_flex()
                    .id("palette")
                    .absolute()
                    .top(px(72.))
                    .left(relative(0.5))
                    .ml(px(-card_w / 2.))
                    .w(px(card_w))
                    .p_2()
                    .gap_2()
                    .rounded(theme::RADIUS)
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_action(cx.listener(|this, _: &rf_ui::input::NextField, window, cx| {
                        // `rf_ui::input` binds Tab to `NextField`; handle it here so focus stays in the palette and cycles modes.
                        if let Some(u) = this.unified.as_ref() {
                            let next = u.active.next();
                            this.switch_unified_mode(next, window, cx);
                        } else {
                            cx.propagate();
                        }
                    }))
                    .on_action(cx.listener(|this, _: &rf_ui::input::PreviousField, window, cx| {
                        if let Some(u) = this.unified.as_ref() {
                            let prev = u.active.prev();
                            this.switch_unified_mode(prev, window, cx);
                        } else {
                            cx.propagate();
                        }
                    }))
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        let n = this.rows();
                        match ev.keystroke.key.as_str() {
                            "down" if n > 0 => {
                                this.selected = (this.selected + 1) % n;
                                this.scroll.scroll_to_item(this.selected);
                                cx.stop_propagation();
                                cx.notify();
                            }
                            "up" if n > 0 => {
                                this.selected = (this.selected + n - 1) % n;
                                this.scroll.scroll_to_item(this.selected);
                                cx.stop_propagation();
                                cx.notify();
                            }
                            "escape" => {
                                cx.stop_propagation();
                                cx.emit(PaletteEvent::Dismiss);
                            }
                            _ => {}
                        }
                    }))
                    .child({
                        let raw_text = self.input.read(cx).value().to_string();
                        let hint = unified_active.and_then(|_| prefixed_placeholder(&raw_text)).map(|(prefix, text)| (prefix.to_string(), text));
                        let font_family = cx.global::<rf_ui::Theme>().font_family.clone();
                        div()
                            .relative()
                            .w_full()
                            .child(crate::text_menu::palette_input(&self.input, &p, input_icon))
                            .when_some(hint, |d, (prefix, text)| {
                                // Match `Input::filled` + `frame` geometry so the hint sits directly after the prefix.
                                d.child(
                                    h_flex()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .right_0()
                                        .h(rf_ui::tokens::input::PALETTE_HEIGHT)
                                        .px(rf_ui::tokens::input::FIELD_X)
                                        .py(rf_ui::tokens::input::PAD_Y)
                                        .gap(rf_ui::tokens::space::BADGE_X)
                                        .items_center()
                                        .line_height(rf_ui::tokens::input::LINE)
                                        .text_size(rf_ui::tokens::typography::BODY.size)
                                        .font_family(font_family)
                                        .child(div().w(icon::SM).flex_shrink_0())
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .items_center()
                                                .child(div().flex_shrink_0().opacity(0.).whitespace_nowrap().child(prefix))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .pl(px(6.))
                                                        .overflow_hidden()
                                                        .text_ellipsis()
                                                        .whitespace_nowrap()
                                                        .text_color(p.text_tertiary)
                                                        .child(text),
                                                ),
                                        ),
                                )
                            })
                    })
                    .children(mode_pills)
                    .child(div().relative().child(list).when(scrolls, |d| {
                        d.child(Scrollbar::vertical("palette-scrollbar", &self.scroll, ScrollbarMode::Always))
                    }))
                    .when(self.rows() == 0, |d| {
                        let none = if in_unified_jump {
                            crate::t!("No matching folders or files")
                        } else {
                            match self.mode {
                                PaletteMode::Commands { .. } => crate::t!("Eşleşen komut yok"),
                                PaletteMode::Folders if self.folders.is_empty() => crate::t!("Henüz gezilen klasör yok"),
                                PaletteMode::Folders => crate::t!("Eşleşen klasör yok"),
                                PaletteMode::Tabs => crate::t!("Eşleşen sekme yok"),
                            }
                        };
                        d.child(div().p_3().text_sm().text_color(p.text_secondary).child(none))
                    })
                    .when(unified_active.is_some(), |d| {
                        let keycap = |label: &'static str| {
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .flex_shrink_0()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(p.border)
                                .bg(p.hover)
                                .text_size(px(10.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text_secondary)
                                .whitespace_nowrap()
                                .child(label)
                        };
                        let action_hint = |key: &'static str, label: &'static str| {
                            h_flex()
                                .gap_1()
                                .items_center()
                                .flex_shrink_0()
                                .child(keycap(key))
                                .child(div().text_size(px(11.)).text_color(p.text_tertiary).whitespace_nowrap().child(label))
                        };
                        d.child(
                            h_flex()
                                .id("palette-unified-footer")
                                .px_2()
                                .pt_1p5()
                                .pb_0p5()
                                .flex_wrap()
                                .justify_between()
                                .gap_x_3()
                                .gap_y_1()
                                .items_center()
                                .border_t_1()
                                .border_color(p.divider)
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_x_2p5()
                                        .gap_y_1()
                                        .items_center()
                                        .child(action_hint("Tab", crate::t!("Mod değiştir")))
                                        .child(action_hint("Enter", crate::t!("Aç / Çalıştır")))
                                        .when(in_unified_jump, |r| r.child(action_hint("Ctrl+Enter", crate::t!("Klasörde göster"))))
                                        .child(action_hint("Esc", crate::t!("Kapat"))),
                                )
                                .when_some(hint_text, |d, h| {
                                    d.child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_size(px(11.)).text_color(p.text_tertiary).child(h))
                                }),
                        )
                    }),
            )
    }
}

const PALETTE_MAX_W: f32 = 580.;
const UNIFIED_PALETTE_MAX_W: f32 = 640.;
const PALETTE_MIN_W: f32 = 220.;
const PALETTE_SIDE_MARGIN: f32 = 16.;

#[cfg(test)]
fn palette_width(viewport_w: f32) -> f32 {
    palette_width_capped(viewport_w, PALETTE_MAX_W)
}

fn palette_width_capped(viewport_w: f32, max_w: f32) -> f32 {
    (viewport_w - 2. * PALETTE_SIDE_MARGIN).clamp(PALETTE_MIN_W, max_w)
}

#[cfg(test)]
mod tests {
    use super::{PALETTE_MAX_W, PALETTE_MIN_W, PaletteMode, Row, as_path, commands, filter, offered, palette_width, score, tab_score};

    #[test]
    fn palette_width_fits_narrow_windows_and_caps_at_default() {
        assert_eq!(palette_width(1200.), PALETTE_MAX_W);
        assert_eq!(palette_width(400.), 368.);
        assert_eq!(palette_width(320.), 288.);
        assert_eq!(palette_width(200.), PALETTE_MIN_W);
    }

    /// The tab search lists every tab that matches; commands and folders keep to what shows at once (issue 79).
    #[test]
    fn the_tab_search_lists_every_tab() {
        use super::{VISIBLE, listed};
        assert_eq!(listed(PaletteMode::Tabs, 40), 40);
        assert_eq!(listed(PaletteMode::Tabs, 3), 3);
        assert_eq!(listed(PaletteMode::Folders, 40), VISIBLE);
        assert_eq!(listed(PaletteMode::Commands { with_folders: true }, 40), VISIBLE);
    }

    #[test]
    fn the_tab_search_finds_a_tab_by_its_name_or_place_open_ones_first() {
        use super::{TabEntry, filter_tabs};
        let t = |label: &str, detail: &str, closed: bool, id: usize| TabEntry { label: label.into(), detail: detail.into(), closed, id };
        let tabs = vec![t("Downloads", "C:/Users/u/Downloads", false, 0), t("Projects", "D:/Work/Projects", false, 1), t("Downloads", "E:/Old/Downloads", true, 0)];
        assert_eq!(filter_tabs(&tabs, ""), vec![Row::Tab(0), Row::Tab(1), Row::Tab(2)], "all, open ones first");
        assert_eq!(filter_tabs(&tabs, "down"), vec![Row::Tab(0), Row::Tab(2)], "the open one before the closed one of the same name");
        assert_eq!(filter_tabs(&tabs, "work"), vec![Row::Tab(1)], "by its place too");
        assert!(filter_tabs(&tabs, "zzz").is_empty());
    }
    use crate::folder_history::Visit;
    use std::path::PathBuf;

    fn visits() -> Vec<Visit> {
        [r"D:\Projeler\rustyfiles", r"C:\Users\me\Downloads", r"C:\Windows"]
            .iter()
            .enumerate()
            .map(|(i, p)| Visit { path: PathBuf::from(p), last_ms: 10 - i as i64, count: 1 })
            .collect()
    }

    fn folders(rows: &[Row]) -> Vec<String> {
        rows.iter().filter_map(|r| if let Row::Folder(p) = r { Some(p.to_string_lossy().into_owned()) } else { None }).collect()
    }

    #[test]
    fn the_palette_shows_changed_shortcuts_and_hides_cleared_ones() {
        let cmds = commands();
        let find = |name: &str| cmds.iter().find(|c| (c.action)().name().rsplit("::").next() == Some(name)).unwrap();
        let refresh = find("Refresh");
        let close = find("CloseDuplicateTabs");
        let mut bindings = crate::settings::keybindings::Keybindings::default();
        assert_eq!(&*refresh.shown_keys(&bindings), "F5");
        assert!(close.shown_keys(&bindings).is_empty());
        bindings.record("f8", "Refresh");
        bindings.record("alt-shift-k", "rustyfiles::CloseDuplicateTabs");
        assert_eq!(&*refresh.shown_keys(&bindings), "F8");
        assert_eq!(&*close.shown_keys(&bindings), "Alt+Shift+K");
        bindings.record(&crate::keymap_editor::cleared_key("Refresh"), "Refresh");
        assert!(refresh.shown_keys(&bindings).is_empty());
        bindings.remove("Refresh");
        assert_eq!(&*refresh.shown_keys(&bindings), "F5");
    }

    #[test]
    fn tab_menu_commands_can_be_given_shortcuts_but_start_without_keys() {
        let palette = commands();
        let shortcuts = super::shortcut_entries();
        for name in ["RenameTab", "ToggleTabPin", "MoveTabToNewWindow", "CloseDuplicateTabs"] {
            let count = palette.iter().filter(|c| (c.action)().name().rsplit("::").next() == Some(name)).count();
            assert_eq!(count, 1, "{name} in the palette");
            let keys: Vec<_> = shortcuts.iter().filter(|row| row.2 == name).map(|row| row.1).collect();
            assert_eq!(keys, [""], "{name} in Keyboard shortcuts");
            assert!(!super::english_name(name).is_empty(), "{name} has an English search term");
        }
    }

    #[test]
    fn file_extensions_and_thumbnails_can_have_shortcuts_but_start_without_keys() {
        let palette = commands();
        let shortcuts = super::shortcut_entries();
        for (name, label) in [("ToggleFileExtensions", "File extensions"), ("ToggleThumbnails", "Thumbnails")] {
            let count = palette.iter().filter(|c| (c.action)().name().rsplit("::").next() == Some(name)).count();
            assert_eq!(count, 1, "{name} in the palette");
            let keys: Vec<_> = shortcuts.iter().filter(|row| row.2 == name).map(|row| row.1).collect();
            assert_eq!(keys, [""], "{name} in Keyboard shortcuts");
            assert_eq!(super::english_name(name), label);
        }
    }

    #[test]
    fn the_terminal_commands_are_offered_only_where_a_terminal_can_start() {
        let all = commands().len();
        // (on Linux the administrator one is never offered: there is no such terminal)
        assert_eq!(offered(commands(), true).len(), all - usize::from(cfg!(target_os = "linux")));
        let without = offered(commands(), false);
        assert_eq!(without.len(), all - 2);
        for key in ["Terminalde aç", "Terminalde yönetici olarak aç"] {
            assert!(without.iter().all(|c| c.label != crate::i18n::t(key)));
        }
    }

    #[test]
    fn folders_join_the_commands_only_once_typed_and_only_when_allowed() {
        let (cmds, v) = (commands(), visits());
        let on = PaletteMode::Commands { with_folders: true };
        assert!(folders(&filter(on, &cmds, &v, "")).is_empty(), "nothing typed: the commands as before");
        assert_eq!(folders(&filter(on, &cmds, &v, "downl")), [r"C:\Users\me\Downloads"]);
        assert!(folders(&filter(PaletteMode::Commands { with_folders: false }, &cmds, &v, "downl")).is_empty());
    }

    #[test]
    fn folder_mode_lists_past_folders_only_most_recent_first() {
        let (cmds, v) = (commands(), visits());
        let all = filter(PaletteMode::Folders, &cmds, &v, "");
        assert_eq!(folders(&all), [r"D:\Projeler\rustyfiles", r"C:\Users\me\Downloads", r"C:\Windows"]);
        assert_eq!(all.len(), 3, "no commands");
        assert_eq!(folders(&filter(PaletteMode::Folders, &cmds, &v, "rusty")), [r"D:\Projeler\rustyfiles"]);
    }

    /// Discussion 1101: words separated by spaces each have to match the tab's name or its path, in any order.
    #[test]
    fn a_tab_is_found_by_several_words_in_any_order() {
        let path = r"D:\rustyfiles\Hello World";
        assert!(tab_score("Hello World", path, "llo rld tyf").is_some());
        assert!(tab_score("Hello World", path, "tyf llo").is_some(), "any order");
        assert!(tab_score("Hello World", path, "llo xyz").is_none(), "every word must match");
        assert_eq!(tab_score("Downloads", r"C:\Users\me\Downloads", "down"), Some(score("Downloads", "down").unwrap() + 10), "one word as before");
    }

    #[test]
    fn fuzzy() {
        assert!(score("Yeni klasör", "klas").unwrap() > score("Yeni klasör", "ykl").unwrap());
        assert!(score("Yeni klasör", "xyz").is_none());
        assert_eq!(as_path(r"C:\Windows"), Some(PathBuf::from(r"C:\Windows")));
        assert!(as_path("yeni").is_none());
        assert_eq!(as_path("~/Downloads").is_some(), cfg!(not(windows)));
    }

    #[test]
    fn unified_prefixes_switch_modes_and_preserve_drive_paths() {
        use super::{UnifiedMode, parse_unified_prefix, replace_unified_prefix};
        assert_eq!(parse_unified_prefix(""), (UnifiedMode::Folders, ""));
        assert_eq!(parse_unified_prefix("down"), (UnifiedMode::Folders, "down"));
        assert_eq!(parse_unified_prefix(r"C:\Windows"), (UnifiedMode::Folders, r"C:\Windows"));
        assert_eq!(parse_unified_prefix(r"T:\Projects"), (UnifiedMode::Folders, r"T:\Projects"), "drive T: is not the tabs alias");
        assert_eq!(parse_unified_prefix(r"t:/work"), (UnifiedMode::Folders, r"t:/work"));
        assert_eq!(parse_unified_prefix(">"), (UnifiedMode::Commands, ""));
        assert_eq!(parse_unified_prefix("> new folder"), (UnifiedMode::Commands, "new folder"));
        assert_eq!(parse_unified_prefix("#"), (UnifiedMode::QuickJump, ""));
        assert_eq!(parse_unified_prefix("# docs"), (UnifiedMode::QuickJump, "docs"));
        assert_eq!(parse_unified_prefix(": rust"), (UnifiedMode::QuickJump, "rust"));
        assert_eq!(parse_unified_prefix("@"), (UnifiedMode::Tabs, ""));
        assert_eq!(parse_unified_prefix("@ down"), (UnifiedMode::Tabs, "down"));
        assert_eq!(parse_unified_prefix("t: down"), (UnifiedMode::Tabs, "down"));
        assert_eq!(parse_unified_prefix("T:proj"), (UnifiedMode::Tabs, "proj"));

        // Mode cycling wraps in both directions.
        assert_eq!(UnifiedMode::Folders.next(), UnifiedMode::Commands);
        assert_eq!(UnifiedMode::Commands.next(), UnifiedMode::QuickJump);
        assert_eq!(UnifiedMode::QuickJump.next(), UnifiedMode::Tabs);
        assert_eq!(UnifiedMode::Tabs.next(), UnifiedMode::Folders);
        assert_eq!(UnifiedMode::Folders.prev(), UnifiedMode::Tabs);
        assert_eq!(UnifiedMode::Tabs.prev(), UnifiedMode::QuickJump);
        assert_eq!(UnifiedMode::QuickJump.prev(), UnifiedMode::Commands);
        assert_eq!(UnifiedMode::Commands.prev(), UnifiedMode::Folders);

        // Switching mode preserves the query text after the prefix.
        assert_eq!(replace_unified_prefix(">down", UnifiedMode::QuickJump), "#down");
        assert_eq!(replace_unified_prefix("# docs", UnifiedMode::Tabs), "@docs");
        assert_eq!(replace_unified_prefix("@down", UnifiedMode::Folders), "down");
        assert_eq!(replace_unified_prefix("t: down", UnifiedMode::Commands), ">down");
        assert_eq!(replace_unified_prefix("down", UnifiedMode::Commands), ">down");
    }

    #[test]
    fn placeholder_shows_after_empty_mode_prefixes_only() {
        use super::{UnifiedMode, prefixed_placeholder};
        assert_eq!(prefixed_placeholder(""), None);
        assert_eq!(prefixed_placeholder("down"), None);
        assert_eq!(prefixed_placeholder(">"), Some((">", UnifiedMode::Commands.placeholder())));
        assert_eq!(prefixed_placeholder("> "), Some(("> ", UnifiedMode::Commands.placeholder())));
        assert_eq!(prefixed_placeholder("#"), Some(("#", UnifiedMode::QuickJump.placeholder())));
        assert_eq!(prefixed_placeholder(":"), Some((":", UnifiedMode::QuickJump.placeholder())));
        assert_eq!(prefixed_placeholder("@"), Some(("@", UnifiedMode::Tabs.placeholder())));
        assert_eq!(prefixed_placeholder("t:"), Some(("t:", UnifiedMode::Tabs.placeholder())));
        assert_eq!(prefixed_placeholder(">new"), None);
        assert_eq!(prefixed_placeholder("#docs"), None);
        assert_eq!(prefixed_placeholder("@tab"), None);
        assert_eq!(prefixed_placeholder(r"T:\work"), None);
    }

    #[test]
    fn command_palette_button_is_active_only_in_commands_mode() {
        use super::{PaletteMode, UnifiedMode, commands_mode_active};
        assert!(commands_mode_active(None, PaletteMode::Commands { with_folders: true }));
        assert!(commands_mode_active(None, PaletteMode::Commands { with_folders: false }));
        assert!(!commands_mode_active(None, PaletteMode::Folders));
        assert!(!commands_mode_active(None, PaletteMode::Tabs));
        assert!(commands_mode_active(Some(UnifiedMode::Commands), PaletteMode::Commands { with_folders: true }));
        assert!(!commands_mode_active(Some(UnifiedMode::Folders), PaletteMode::Folders));
        assert!(!commands_mode_active(Some(UnifiedMode::QuickJump), PaletteMode::Folders));
        assert!(!commands_mode_active(Some(UnifiedMode::Tabs), PaletteMode::Tabs));
    }
}
