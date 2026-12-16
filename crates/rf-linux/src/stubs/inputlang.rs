//! Linux stub for the input language (keyboard layout / IME) module.

use std::path::PathBuf;

/// `WM_IME_CONTROL` conversion-mode bits (imm.h).
const IME_CMODE_NATIVE: u32 = 0x0001;
const IME_CMODE_KATAKANA: u32 = 0x0002;
const IME_CMODE_FULLSHAPE: u32 = 0x0008;

fn ime_family(lang: u16) -> Option<u16> {
    let primary = lang & 0x03FF;
    matches!(primary, 0x04 | 0x11 | 0x12).then_some(primary)
}

/// Whether a layout's language types through an IME (Japanese, Chinese, Korean).
pub fn is_ime_language(layout: isize) -> bool {
    ime_family(lang_id(layout)).is_some()
}

/// The symbol Windows' taskbar shows for an IME (pure).
pub fn ime_symbol(lang: u16, open: bool, conv: u32) -> &'static str {
    let native = open && conv & IME_CMODE_NATIVE != 0;
    let full = conv & IME_CMODE_FULLSHAPE != 0;
    match ime_family(lang) {
        Some(0x11) => match (open, native, conv & IME_CMODE_KATAKANA != 0, full) {
            (false, ..) => "A",
            (true, true, true, true) => "カ",
            (true, true, true, false) => "ｶ",
            (true, true, false, _) => "あ",
            (true, false, _, true) => "Ａ",
            (true, false, _, false) => "A",
        },
        Some(0x12) => if native { "가" } else { "A" },
        Some(_) => if native { "中" } else { "英" },
        None => "",
    }
}

/// The input modes of a Japanese IME, as its own menu and Windows' list them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImeMode {
    Hiragana,
    FullKatakana,
    FullAlpha,
    HalfKatakana,
    HalfAlpha,
    /// The IME is off: keys type as the layout has them.
    Direct,
}

impl ImeMode {
    pub const ALL: [ImeMode; 6] = [
        ImeMode::Hiragana,
        ImeMode::FullKatakana,
        ImeMode::FullAlpha,
        ImeMode::HalfKatakana,
        ImeMode::HalfAlpha,
        ImeMode::Direct,
    ];

    fn bits(self) -> Option<u32> {
        match self {
            ImeMode::Hiragana => Some(IME_CMODE_NATIVE | IME_CMODE_FULLSHAPE),
            ImeMode::FullKatakana => Some(IME_CMODE_NATIVE | IME_CMODE_KATAKANA | IME_CMODE_FULLSHAPE),
            ImeMode::FullAlpha => Some(IME_CMODE_FULLSHAPE),
            ImeMode::HalfKatakana => Some(IME_CMODE_NATIVE | IME_CMODE_KATAKANA),
            ImeMode::HalfAlpha => Some(0),
            ImeMode::Direct => None,
        }
    }
}

/// The mode of a Japanese IME from its open status and conversion mode (pure).
pub fn ime_mode(open: bool, conv: u32) -> ImeMode {
    if !open {
        return ImeMode::Direct;
    }
    let bits = conv & (IME_CMODE_NATIVE | IME_CMODE_KATAKANA | IME_CMODE_FULLSHAPE);
    ImeMode::ALL
        .into_iter()
        .find(|m| m.bits() == Some(bits))
        .unwrap_or(if conv & IME_CMODE_NATIVE != 0 { ImeMode::Hiragana } else { ImeMode::HalfAlpha })
}

/// The conversion mode that puts an IME in `mode` from `conv`, keeping its other bits (pure).
pub fn with_mode(conv: u32, mode: ImeMode) -> Option<u32> {
    mode.bits()
        .map(|b| (conv & !(IME_CMODE_NATIVE | IME_CMODE_KATAKANA | IME_CMODE_FULLSHAPE)) | b)
}

/// The window with the keyboard in the window in front, when it types through a Japanese IME.
pub fn japanese_ime_of_foreground() -> Option<(isize, ImeMode)> {
    None
}

/// Puts the IME of the window `focus` in `mode`.
pub fn set_ime_mode(_focus: isize, _mode: ImeMode) -> bool {
    false
}

/// One of the user's IMEs (a text service and its profile for a language).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImeTool {
    /// The name Windows' Settings shows.
    pub name: String,
    /// The text service and its profile, and the language.
    pub clsid: String,
    pub profile: String,
    pub lang: u16,
    /// Its icon: the file and the index.
    pub icon: Option<(PathBuf, i32)>,
    /// In the list of input methods, a keyboard layout without an IME: its handle; 0 for an IME.
    pub layout: isize,
}

/// The user's input methods as Windows 11's taskbar lists them.
pub fn methods_of(layouts: &[isize], tools: &[ImeTool], name_of: impl Fn(isize) -> String) -> Vec<ImeTool> {
    let mut out: Vec<ImeTool> = Vec::new();
    for &layout in layouts {
        let lang = lang_id(layout);
        let its: Vec<&ImeTool> = if is_ime_language(layout) { tools.iter().filter(|t| t.lang == lang).collect() } else { Vec::new() };
        if its.is_empty() {
            out.push(ImeTool { name: name_of(layout), clsid: String::new(), profile: String::new(), lang, icon: None, layout });
        } else if !out.iter().any(|m| m.layout == 0 && m.lang == lang) {
            out.extend(its.into_iter().cloned());
        }
    }
    out
}

/// Which of the input methods the window in front types with.
pub fn active_method(methods: &[ImeTool], layout: isize) -> Option<usize> {
    if is_ime_language(layout) { active_tool(methods) } else { methods.iter().position(|m| m.layout == layout) }
}

/// A language by the name Windows' own list of input methods gives it.
pub fn language_name(_lang: u16) -> String {
    String::new()
}

/// A keyboard layout by the name Windows' own list of input methods writes under its language.
pub fn layout_name(_layout: isize) -> String {
    String::new()
}

/// The IMEs the user has turned on.
pub fn ime_tools() -> Vec<ImeTool> {
    Vec::new()
}

/// "0411:{text service}{profile}" → the language and the two ids; `None` for anything else.
pub fn parse_profile_entry(entry: &str) -> Option<(u16, String, String)> {
    let (lang, ids) = entry.split_once(':')?;
    let lang = u16::from_str_radix(lang, 16).ok()?;
    let (clsid, profile) = (ids.get(0..38)?, ids.get(38..)?);
    let is_id = |s: &str| s.len() == 38 && s.starts_with('{') && s.ends_with('}');
    (is_id(clsid) && is_id(profile)).then(|| (lang, clsid.to_string(), profile.to_string()))
}

/// Which of the user's IMEs is in use now.
pub fn active_tool(_tools: &[ImeTool]) -> Option<usize> {
    None
}

/// The IME of `tools` with this text service and profile.
pub fn tool_of_profile(tools: &[ImeTool], clsid: &str, profile: &str) -> Option<usize> {
    let bare = |s: &str| s.trim_start_matches('{').trim_end_matches('}').to_ascii_uppercase();
    tools.iter().position(|t| bare(&t.clsid) == bare(clsid) && bare(&t.profile) == bare(profile))
}

/// The session's keyboard input as the dock's own text services thread was last told it.
pub fn session_profile() -> Option<Option<(String, String)>> {
    None
}

/// The user's IMEs, read again at most every few seconds.
pub fn ime_tools_cached() -> Vec<ImeTool> {
    Vec::new()
}

/// The helper process's argument.
pub const SETTINGS_ARG: &str = "--ime-settings";

/// The arguments that open an IME's settings in the helper process.
pub fn settings_args(tool: &ImeTool) -> Vec<String> {
    vec![SETTINGS_ARG.to_string(), tool.clsid.clone(), format!("{:04x}", tool.lang), tool.profile.clone()]
}

/// The helper process.
pub fn settings_helper_main(_args: &[String]) -> i32 {
    0
}

/// Makes `tool` the IME the user types with (or the keyboard layout).
pub fn activate_tool(_tool: &ImeTool) -> bool {
    false
}

/// What a click on the IME's symbol changes (pure).
pub fn toggled(lang: u16, open: bool, conv: u32) -> (bool, u32) {
    match ime_family(lang) {
        Some(0x11) | None => (!open, conv),
        Some(_) if !open => (true, conv | IME_CMODE_NATIVE),
        Some(_) => (true, conv ^ IME_CMODE_NATIVE),
    }
}

/// The click on the IME's symbol for the window with the keyboard in the window in front.
pub fn toggle_foreground_ime() -> bool {
    false
}

/// The language part of a layout handle (its low word).
pub fn lang_id(layout: isize) -> u16 {
    (layout as usize & 0xFFFF) as u16
}

/// The layouts the user has installed, in the system's order.
pub fn layouts() -> Vec<isize> {
    Vec::new()
}

/// The window that has the keyboard in the window in front, and the layout its thread types in.
pub fn of_foreground() -> Option<(isize, isize)> {
    None
}

/// The short name Windows' own indicator writes for a layout's language.
pub fn code(_layout: isize) -> String {
    String::new()
}

/// [`code`] from what Windows said (pure).
pub fn short_code(iso3: &str, locale_name: &str) -> String {
    let iso = iso3.trim();
    let text = if iso.is_empty() { locale_name.split(['-', '_']).next().unwrap_or("").trim() } else { iso };
    text.chars().take(3).collect::<String>().to_uppercase()
}

/// What the indicator shows now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Current {
    /// How many layouts the user has.
    pub layouts: usize,
    /// How many input methods the user has.
    pub methods: usize,
    /// The window in front types in a layout whose language types through an IME.
    pub ime_layout: bool,
    /// No window has the keyboard in front.
    pub no_window: bool,
    /// The short name of the layout the window in front types in.
    pub code: String,
    /// One of the user's layouts types through an IME.
    pub has_ime: bool,
    /// The IME's symbol for the window in front.
    pub ime: String,
    /// A Japanese IME's mode for the window in front.
    pub mode: Option<ImeMode>,
    /// The IME the window in front types with, when it can be told.
    pub tool: Option<ImeTool>,
}

impl Current {
    /// Whether there is something to show.
    pub fn shown(&self) -> bool {
        self.languages() || self.has_ime
    }

    /// Whether the input methods' button (the input language's) is shown.
    pub fn languages(&self) -> bool {
        self.methods >= 2
    }
}

/// Reads [`Current`].
pub fn current() -> Current {
    Current::default()
}
