//! Native Linux `xdg-desktop-portal` FileChooser backend (`org.freedesktop.impl.portal.FileChooser`, issue 4566).
//!
//! Runs as `rustyfiles --portal` on the D-Bus session bus (zero extra dependencies, built on
//! `crate::dbus`), stays lightweight with no GPU/window overhead while idle, and hands each
//! `OpenFile`, `SaveFile`, and `SaveFiles` request to RustyFiles' picker window over a private
//! owner-only Unix domain socket (`rustyfiles --pick <socket>`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustyfiles_dialog::proto::{
    Choice as DialogChoice, Filter as DialogFilter, Mode, Request as DialogRequest,
    Response as DialogResponse, nearest_existing_folder, read_msg, write_msg,
};

use crate::dbus::{
    FLAG_NO_REPLY_EXPECTED, MSG_METHOD_CALL, MSG_SIGNAL, Message, Reader, SessionBus, Writer,
    read_message,
};

pub const ARG: &str = "--portal";
pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.rustyfiles";
pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
pub const INTERFACE: &str = "org.freedesktop.impl.portal.FileChooser";
pub const REQUEST_INTERFACE: &str = "org.freedesktop.impl.portal.Request";
pub const PORTAL_FILE: &str = "rustyfiles.portal";
pub const SERVICE_FILE: &str = "org.freedesktop.impl.portal.desktop.rustyfiles.service";

pub const PICK_SOCKET_PREFIX: &str = "rustyfiles-pick-";
pub const PICK_SOCKET_SUFFIX: &str = ".sock";

const NAME_FLAG_ALLOW_REPLACEMENT: u32 = 0x1;
const NAME_FLAG_REPLACE_EXISTING: u32 = 0x2;
const NAME_FLAG_DO_NOT_QUEUE: u32 = 0x4;

/// How long the portal waits for the spawned picker process to connect to its Unix socket.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

const INTROSPECT_DESKTOP_XML: &str = concat!(
    "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\"\n",
    " \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n",
    "<node name=\"/org/freedesktop/portal/desktop\">\n",
    "  <interface name=\"org.freedesktop.impl.portal.FileChooser\">\n",
    "    <method name=\"OpenFile\">\n",
    "      <arg type=\"o\" name=\"handle\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"app_id\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"parent_window\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"title\" direction=\"in\"/>\n",
    "      <arg type=\"a{sv}\" name=\"options\" direction=\"in\"/>\n",
    "      <arg type=\"u\" name=\"response\" direction=\"out\"/>\n",
    "      <arg type=\"a{sv}\" name=\"results\" direction=\"out\"/>\n",
    "    </method>\n",
    "    <method name=\"SaveFile\">\n",
    "      <arg type=\"o\" name=\"handle\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"app_id\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"parent_window\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"title\" direction=\"in\"/>\n",
    "      <arg type=\"a{sv}\" name=\"options\" direction=\"in\"/>\n",
    "      <arg type=\"u\" name=\"response\" direction=\"out\"/>\n",
    "      <arg type=\"a{sv}\" name=\"results\" direction=\"out\"/>\n",
    "    </method>\n",
    "    <method name=\"SaveFiles\">\n",
    "      <arg type=\"o\" name=\"handle\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"app_id\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"parent_window\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"title\" direction=\"in\"/>\n",
    "      <arg type=\"a{sv}\" name=\"options\" direction=\"in\"/>\n",
    "      <arg type=\"u\" name=\"response\" direction=\"out\"/>\n",
    "      <arg type=\"a{sv}\" name=\"results\" direction=\"out\"/>\n",
    "    </method>\n",
    "  </interface>\n",
    "  <interface name=\"org.freedesktop.DBus.Properties\">\n",
    "    <method name=\"Get\">\n",
    "      <arg type=\"s\" name=\"interface_name\" direction=\"in\"/>\n",
    "      <arg type=\"s\" name=\"property_name\" direction=\"in\"/>\n",
    "      <arg type=\"v\" name=\"value\" direction=\"out\"/>\n",
    "    </method>\n",
    "    <method name=\"GetAll\">\n",
    "      <arg type=\"s\" name=\"interface_name\" direction=\"in\"/>\n",
    "      <arg type=\"a{sv}\" name=\"properties\" direction=\"out\"/>\n",
    "    </method>\n",
    "  </interface>\n",
    "  <interface name=\"org.freedesktop.DBus.Peer\">\n",
    "    <method name=\"Ping\"/>\n",
    "    <method name=\"GetMachineId\">\n",
    "      <arg type=\"s\" name=\"machine_uuid\" direction=\"out\"/>\n",
    "    </method>\n",
    "  </interface>\n",
    "  <interface name=\"org.freedesktop.DBus.Introspectable\">\n",
    "    <method name=\"Introspect\">\n",
    "      <arg type=\"s\" name=\"xml_data\" direction=\"out\"/>\n",
    "    </method>\n",
    "  </interface>\n",
    "</node>\n",
);

const INTROSPECT_REQUEST_XML: &str = concat!(
    "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\"\n",
    " \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n",
    "<node>\n",
    "  <interface name=\"org.freedesktop.impl.portal.Request\">\n",
    "    <method name=\"Close\"/>\n",
    "  </interface>\n",
    "  <interface name=\"org.freedesktop.DBus.Peer\">\n",
    "    <method name=\"Ping\"/>\n",
    "  </interface>\n",
    "  <interface name=\"org.freedesktop.DBus.Introspectable\">\n",
    "    <method name=\"Introspect\">\n",
    "      <arg type=\"s\" name=\"xml_data\" direction=\"out\"/>\n",
    "    </method>\n",
    "  </interface>\n",
    "</node>\n",
);

// ---------------------------------------------------------------------------------------------------------------------
// Portal request / response types & D-Bus body decoding / encoding
// ---------------------------------------------------------------------------------------------------------------------

/// Portal filter `(name, [(kind, pattern), ...])` where `kind == 0` is a glob and `kind == 1` is a MIME type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalFilter {
    pub name: String,
    pub rules: Vec<(u32, String)>,
}

/// Portal choice `(id, label, [(choice_id, choice_label), ...], initial)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalChoice {
    pub id: String,
    pub label: String,
    pub options: Vec<(String, String)>,
    pub initial: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalCallKind {
    OpenFile,
    SaveFile,
    SaveFiles,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortalOptions {
    pub accept_label: Option<String>,
    pub modal: Option<bool>,
    pub multiple: bool,
    pub directory: bool,
    pub filters: Vec<PortalFilter>,
    pub current_filter: Option<PortalFilter>,
    pub choices: Vec<PortalChoice>,
    pub current_folder: Option<PathBuf>,
    pub current_name: Option<String>,
    pub current_file: Option<PathBuf>,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalCall {
    pub handle: String,
    pub app_id: String,
    pub parent_window: String,
    pub title: String,
    pub kind: PortalCallKind,
    pub options: PortalOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalResult {
    /// `0` = success, `1` = user cancelled, `2` = ended (closed by Request.Close or failure).
    pub response: u32,
    pub uris: Vec<String>,
    pub current_filter: Option<PortalFilter>,
    pub choices: Vec<(String, String)>,
    /// Included on `OpenFile` success so xdg-desktop-portal grants writable access only when paths are writable.
    pub writable: Option<bool>,
}

impl PortalResult {
    pub fn cancelled() -> Self {
        Self { response: 1, uris: Vec::new(), current_filter: None, choices: Vec::new(), writable: None }
    }

    pub fn ended() -> Self {
        Self { response: 2, uris: Vec::new(), current_filter: None, choices: Vec::new(), writable: None }
    }
}

fn read_filter(r: &mut Reader<'_>) -> Option<PortalFilter> {
    r.pad(8)?;
    let name = r.string()?.to_string();
    let rules_len = r.u32()? as usize;
    r.pad(8)?;
    let rules_end = r.pos().checked_add(rules_len)?;
    if rules_end > r.len() {
        return None;
    }
    let mut rules = Vec::new();
    while r.pos() < rules_end {
        r.pad(8)?;
        let kind = r.u32()?;
        let pat = r.string()?.to_string();
        rules.push((kind, pat));
    }
    if r.pos() != rules_end {
        return None;
    }
    Some(PortalFilter { name, rules })
}

fn read_filter_array(r: &mut Reader<'_>) -> Option<Vec<PortalFilter>> {
    let byte_len = r.u32()? as usize;
    r.pad(8)?;
    let end = r.pos().checked_add(byte_len)?;
    if end > r.len() {
        return None;
    }
    let mut out = Vec::new();
    while r.pos() < end {
        out.push(read_filter(r)?);
    }
    (r.pos() == end).then_some(out)
}

fn read_choices_array(r: &mut Reader<'_>) -> Option<Vec<PortalChoice>> {
    let byte_len = r.u32()? as usize;
    r.pad(8)?;
    let end = r.pos().checked_add(byte_len)?;
    if end > r.len() {
        return None;
    }
    let mut out = Vec::new();
    while r.pos() < end {
        r.pad(8)?;
        let id = r.string()?.to_string();
        let label = r.string()?.to_string();
        let opts_len = r.u32()? as usize;
        r.pad(8)?;
        let opts_end = r.pos().checked_add(opts_len)?;
        if opts_end > r.len() {
            return None;
        }
        let mut options = Vec::new();
        while r.pos() < opts_end {
            r.pad(8)?;
            let oid = r.string()?.to_string();
            let olabel = r.string()?.to_string();
            options.push((oid, olabel));
        }
        if r.pos() != opts_end {
            return None;
        }
        let initial = r.string()?.to_string();
        out.push(PortalChoice { id, label, options, initial });
    }
    (r.pos() == end).then_some(out)
}

fn c_bytes_to_path(raw: &[u8]) -> Option<PathBuf> {
    let trimmed = match raw.iter().position(|&b| b == 0) {
        Some(nul) => &raw[..nul],
        None => raw,
    };
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(trimmed.to_vec())))
}

fn sanitize_save_file_name(raw: &[u8]) -> Option<String> {
    let trimmed = match raw.iter().position(|&b| b == 0) {
        Some(nul) => &raw[..nul],
        None => raw,
    };
    let s = std::str::from_utf8(trimmed).ok()?.trim();
    if s.is_empty() {
        return None;
    }
    let name = Path::new(s).file_name()?.to_str()?;
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_string())
}

fn read_byte_array_list(r: &mut Reader<'_>) -> Option<Vec<Vec<u8>>> {
    let byte_len = r.u32()? as usize;
    r.pad(4)?;
    let end = r.pos().checked_add(byte_len)?;
    if end > r.len() {
        return None;
    }
    let mut out = Vec::new();
    while r.pos() < end {
        out.push(r.bytes()?.to_vec());
    }
    (r.pos() == end).then_some(out)
}

pub fn decode_portal_call(kind: PortalCallKind, body: &[u8], le: bool) -> Option<PortalCall> {
    let mut r = Reader::new(body, le);
    let handle = r.string()?.to_string();
    let app_id = r.string()?.to_string();
    let parent_window = r.string()?.to_string();
    let title = r.string()?.to_string();

    let dict_len = r.u32()? as usize;
    r.pad(8)?;
    let dict_end = r.pos().checked_add(dict_len)?;
    if dict_end > r.len() {
        return None;
    }

    let mut options = PortalOptions::default();
    while r.pos() < dict_end {
        r.pad(8)?;
        let key = r.string()?;
        let sig = r.signature()?;
        match (key, sig) {
            ("accept_label", "s") => options.accept_label = Some(r.string()?.to_string()),
            ("modal", "b") => options.modal = Some(r.bool()?),
            ("multiple", "b") => options.multiple = r.bool()?,
            ("directory", "b") => options.directory = r.bool()?,
            ("filters", "a(sa(us))") => options.filters = read_filter_array(&mut r)?,
            ("current_filter", "(sa(us))") => options.current_filter = Some(read_filter(&mut r)?),
            ("choices", "a(ssa(ss)s)") => options.choices = read_choices_array(&mut r)?,
            ("current_folder", "ay") => options.current_folder = c_bytes_to_path(r.bytes()?),
            ("current_name", "s") => options.current_name = Some(r.string()?.to_string()),
            ("current_file", "ay") => options.current_file = c_bytes_to_path(r.bytes()?),
            ("files", "aay") => {
                let raw_list = read_byte_array_list(&mut r)?;
                options.files = raw_list.iter().filter_map(|b| sanitize_save_file_name(b)).collect();
            }
            _ => r.skip_value(sig)?,
        }
    }
    if r.pos() != dict_end {
        return None;
    }

    Some(PortalCall { handle, app_id, parent_window, title, kind, options })
}

pub fn encode_portal_result(res: &PortalResult) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(res.response);
    w.array(8, |w| {
        if res.response != 0 {
            return;
        }
        // "uris" -> as
        w.pad(8);
        w.string("uris");
        w.signature("as");
        w.array(4, |w| {
            for uri in &res.uris {
                w.string(uri);
            }
        });
        // "current_filter" -> (sa(us))
        if let Some(f) = &res.current_filter {
            w.pad(8);
            w.string("current_filter");
            w.signature("(sa(us))");
            w.pad(8);
            w.string(&f.name);
            w.array(8, |w| {
                for (kind, pat) in &f.rules {
                    w.pad(8);
                    w.u32(*kind);
                    w.string(pat);
                }
            });
        }
        // "choices" -> a(ss)
        if !res.choices.is_empty() {
            w.pad(8);
            w.string("choices");
            w.signature("a(ss)");
            w.array(8, |w| {
                for (id, val) in &res.choices {
                    w.pad(8);
                    w.string(id);
                    w.string(val);
                }
            });
        }
        // "writable" -> b
        if let Some(writable) = res.writable {
            w.pad(8);
            w.string("writable");
            w.signature("b");
            w.bool(writable);
        }
    });
    w.into_bytes()
}

// ---------------------------------------------------------------------------------------------------------------------
// Filter normalization & freedesktop MIME glob expansion
// ---------------------------------------------------------------------------------------------------------------------

/// Simplifies case-insensitive single-character bracket pairs such as `*.[zZ][iI][pP]` (sent by
/// Chromium over xdg-desktop-portal, issue 4566) to `*.zip` so extension helpers (`first_ext`,
/// `renamed_for_type`) recognize the extension while keeping general classes like `[0-9]` intact.
pub fn simplify_bracket_glob(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '['
            && i + 3 < chars.len()
            && chars[i + 3] == ']'
            && chars[i + 1].is_ascii_alphabetic()
            && chars[i + 2].is_ascii_alphabetic()
            && chars[i + 1].eq_ignore_ascii_case(&chars[i + 2])
            && chars[i + 1] != chars[i + 2]
        {
            out.push(chars[i + 1].to_ascii_lowercase());
            i += 4;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Freedesktop shared-mime-info glob and subclass lookup for portal MIME-type filters (`kind == 1`).
#[derive(Debug, Default)]
pub struct MimeGlobs {
    /// Canonical MIME type (lowercase) -> glob patterns (e.g. `"image/png"` -> `["*.png"]`).
    by_mime: HashMap<String, Vec<String>>,
    /// MIME alias -> canonical MIME type.
    aliases: HashMap<String, String>,
    /// Parent MIME type -> direct child MIME types (from `subclasses`).
    children: HashMap<String, Vec<String>>,
    /// Lowercased concrete extensions known to the desktop MIME database (for `shell::is_known_ext`).
    known_exts: HashSet<String>,
}

impl MimeGlobs {
    pub fn system() -> &'static Self {
        static CACHE: OnceLock<MimeGlobs> = OnceLock::new();
        CACHE.get_or_init(Self::load_system)
    }

    fn load_system() -> Self {
        let mut dirs = Vec::new();
        if let Some(d) = dirs::data_dir() {
            dirs.push(d.join("mime"));
        }
        let sys = crate::openwith::xdg_list("XDG_DATA_DIRS", "/usr/local/share:/usr/share");
        for dir in sys.split(':').filter(|s| !s.is_empty()) {
            dirs.push(PathBuf::from(dir).join("mime"));
        }
        let mut db = Self::default();
        for dir in dirs {
            if let Ok(text) = std::fs::read_to_string(dir.join("globs2")) {
                db.parse_globs2(&text);
            } else if let Ok(text) = std::fs::read_to_string(dir.join("globs")) {
                db.parse_globs(&text);
            }
            if let Ok(text) = std::fs::read_to_string(dir.join("aliases")) {
                db.parse_aliases(&text);
            }
            if let Ok(text) = std::fs::read_to_string(dir.join("subclasses")) {
                db.parse_subclasses(&text);
            }
        }
        db
    }

    pub fn parse_globs2(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split(':');
            let Some(_weight) = parts.next() else { continue };
            let Some(mime) = parts.next() else { continue };
            let Some(pattern) = parts.next() else { continue };
            self.add_glob(mime, pattern);
        }
    }

    pub fn parse_globs(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((mime, pattern)) = line.split_once(':') {
                self.add_glob(mime, pattern);
            }
        }
    }

    fn add_glob(&mut self, mime: &str, pattern: &str) {
        let mime = mime.trim().to_ascii_lowercase();
        let pat = pattern.trim();
        if mime.is_empty() || pat.is_empty() {
            return;
        }
        let entry = self.by_mime.entry(mime).or_default();
        if !entry.iter().any(|p| p == pat) {
            entry.push(pat.to_string());
        }
        if let Some(ext) = pat.strip_prefix("*.").filter(|e| !e.is_empty() && !e.contains(['*', '?', '[', '.'])) {
            self.known_exts.insert(ext.to_ascii_lowercase());
        }
    }

    pub fn parse_aliases(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            if let (Some(alias), Some(canon)) = (parts.next(), parts.next()) {
                self.aliases.insert(alias.to_ascii_lowercase(), canon.to_ascii_lowercase());
            }
        }
    }

    pub fn parse_subclasses(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            if let (Some(child), Some(parent)) = (parts.next(), parts.next()) {
                self.children
                    .entry(parent.to_ascii_lowercase())
                    .or_default()
                    .push(child.to_ascii_lowercase());
            }
        }
    }

    pub fn is_known_ext(&self, ext: &str) -> bool {
        let ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        !ext.is_empty() && self.known_exts.contains(&ext)
    }

    pub fn globs_for_mime(&self, mime: &str) -> Vec<String> {
        let mime = mime.trim().to_ascii_lowercase();
        if mime == "*/*" || mime == "*" {
            return vec!["*".to_string()];
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |p: &str| {
            if seen.insert(p.to_string()) {
                out.push(p.to_string());
            }
        };
        if let Some(prefix) = mime.strip_suffix("/*") {
            let wanted = format!("{prefix}/");
            let mut mimes: Vec<&String> = self.by_mime.keys().filter(|k| k.starts_with(&wanted)).collect();
            mimes.sort();
            for m in mimes {
                if let Some(pats) = self.by_mime.get(m) {
                    for p in pats {
                        push(p);
                    }
                }
            }
            return out;
        }

        let canonical = self.aliases.get(&mime).cloned().unwrap_or(mime);
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        visited.insert(canonical.clone());
        queue.push_back(canonical);
        while let Some(cur) = queue.pop_front() {
            if let Some(pats) = self.by_mime.get(&cur) {
                for p in pats {
                    push(p);
                }
            }
            if let Some(kids) = self.children.get(&cur) {
                for k in kids {
                    let k_canon = self.aliases.get(k).cloned().unwrap_or_else(|| k.clone());
                    if visited.insert(k_canon.clone()) && visited.len() <= 512 {
                        queue.push_back(k_canon);
                    }
                }
            }
        }
        out
    }
}

/// Whether `ext` is a known file extension in the desktop's shared-mime-info database.
pub fn is_known_ext(ext: &str) -> bool {
    MimeGlobs::system().is_known_ext(ext)
}

/// Converts portal filters and `current_filter` into RustyFiles picker filters, keeping the
/// effective portal filter list so the chosen `current_filter` can be echoed back faithfully.
pub fn build_filters(
    filters: &[PortalFilter],
    current_filter: Option<&PortalFilter>,
    globs: &MimeGlobs,
) -> (Vec<PortalFilter>, Vec<DialogFilter>, u32) {
    let effective: Vec<PortalFilter> = if filters.is_empty() {
        current_filter.cloned().into_iter().collect()
    } else {
        filters.to_vec()
    };
    let filter_index = current_filter
        .and_then(|cf| effective.iter().position(|f| f == cf))
        .map_or(1, |i| (i + 1) as u32);
    let dialog_filters = effective
        .iter()
        .map(|f| {
            let mut pats = Vec::new();
            let mut seen = HashSet::new();
            let mut push = |p: String| {
                if !p.is_empty() && seen.insert(p.clone()) {
                    pats.push(p);
                }
            };
            for (kind, pat) in &f.rules {
                match *kind {
                    0 => push(simplify_bracket_glob(pat.trim())),
                    1 => {
                        for g in globs.globs_for_mime(pat) {
                            push(g);
                        }
                    }
                    _ => {}
                }
            }
            // If every rule was an unmapped MIME type (such as application/octet-stream), match all files
            // rather than hiding the whole directory.
            let spec = if pats.is_empty() {
                "*".to_string()
            } else {
                pats.join(";")
            };
            DialogFilter { name: f.name.clone(), spec }
        })
        .collect();
    (effective, dialog_filters, filter_index)
}

/// Converts a decoded `PortalCall` into a `DialogRequest` for RustyFiles' picker window, returning
/// both the request and the effective portal filters used for echoing `current_filter` back.
pub fn to_dialog_request(call: &PortalCall, globs: &MimeGlobs) -> (DialogRequest, Vec<PortalFilter>) {
    let (effective_filters, filters, filter_index) =
        build_filters(&call.options.filters, call.options.current_filter.as_ref(), globs);

    let (mode, multi, overwrite_prompt, raw_folder, file_name, save_files) = match call.kind {
        PortalCallKind::OpenFile => {
            let mode = if call.options.directory { Mode::Folder } else { Mode::Open };
            (mode, call.options.multiple, false, call.options.current_folder.clone(), String::new(), Vec::new())
        }
        PortalCallKind::SaveFile => {
            let folder = call.options.current_folder.clone().or_else(|| {
                call.options.current_file.as_deref().and_then(Path::parent).map(Path::to_path_buf)
            });
            let name = call
                .options
                .current_name
                .clone()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    call.options
                        .current_file
                        .as_deref()
                        .and_then(Path::file_name)
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_default();
            (Mode::Save, false, true, folder, name, Vec::new())
        }
        PortalCallKind::SaveFiles => (
            Mode::Folder,
            false,
            true,
            call.options.current_folder.clone(),
            String::new(),
            call.options.files.clone(),
        ),
    };

    let folder_from_app = raw_folder.is_some();
    let folder = raw_folder
        .and_then(|f| nearest_existing_folder(&f, &|p| p.is_dir()))
        .map(|p| p.to_string_lossy().into_owned());

    let choices = call
        .options
        .choices
        .iter()
        .map(|c| DialogChoice {
            id: c.id.clone(),
            label: c.label.clone(),
            options: c.options.clone(),
            initial: c.initial.clone(),
        })
        .collect();

    let req = DialogRequest {
        mode,
        multi,
        title: call.title.clone(),
        ok_label: call.options.accept_label.clone().unwrap_or_default(),
        folder,
        file_name,
        filters,
        filter_index,
        default_ext: String::new(),
        overwrite_prompt,
        owner: 0,
        app: call.app_id.clone(),
        folder_label: String::new(),
        folder_from_app: Some(folder_from_app),
        not_recent: false,
        choices,
        save_files,
        parent_window: call.parent_window.clone(),
    };
    (req, effective_filters)
}

/// Encodes a local path as an RFC 8089 `file://` URI, percent-encoding arbitrary Unix path bytes.
pub fn file_uri_from_path(path: &Path) -> String {
    let bytes = path.as_os_str().as_bytes();
    let mut out = String::with_capacity(7 + bytes.len() + 16);
    out.push_str("file://");
    for &b in bytes {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn path_is_writable(path: &Path) -> bool {
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is NUL-terminated.
    unsafe { libc::access(c_path.as_ptr(), libc::W_OK) == 0 }
}

/// Converts the picker's JSON `DialogResponse` into the portal reply `(response, results)`.
pub fn from_dialog_response(
    kind: PortalCallKind,
    effective_filters: &[PortalFilter],
    requested_choices: &[PortalChoice],
    resp: Option<DialogResponse>,
) -> PortalResult {
    let Some(resp) = resp else {
        return PortalResult::ended();
    };
    if !resp.ok {
        return PortalResult::cancelled();
    }
    if resp.paths.is_empty() {
        return PortalResult::ended();
    }
    let paths: Vec<PathBuf> = resp.paths.into_iter().map(PathBuf::from).collect();
    let uris = paths.iter().map(|p| file_uri_from_path(p)).collect();
    let current_filter = resp
        .filter_index
        .checked_sub(1)
        .and_then(|i| effective_filters.get(i as usize))
        .cloned();
    let choices = if requested_choices.is_empty() {
        Vec::new()
    } else if !resp.choices.is_empty() {
        resp.choices
    } else {
        requested_choices
            .iter()
            .map(|c| {
                let val = if !c.initial.is_empty() {
                    c.initial.clone()
                } else if let Some((first_id, _)) = c.options.first() {
                    first_id.clone()
                } else {
                    "false".to_string()
                };
                (c.id.clone(), val)
            })
            .collect()
    };
    let writable = if kind == PortalCallKind::OpenFile {
        Some(paths.iter().all(|p| path_is_writable(p)))
    } else {
        None
    };
    PortalResult { response: 0, uris, current_filter, choices, writable }
}

// ---------------------------------------------------------------------------------------------------------------------
// Private Unix domain socket IPC between `--portal` and `rustyfiles --pick <socket>`
// ---------------------------------------------------------------------------------------------------------------------

/// Directory holding private picker Unix sockets (`$XDG_RUNTIME_DIR`, else `/tmp/rustyfiles-<uid>`).
pub fn pick_socket_dir() -> PathBuf {
    let uid = unsafe { libc::geteuid() };
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(dir);
        if p.is_absolute() && owned_dir(&p, uid) {
            return p;
        }
    }
    let fallback = PathBuf::from(format!("/tmp/rustyfiles-{uid}"));
    let _ = std::fs::create_dir_all(&fallback);
    if let Ok(c) = CString::new(fallback.as_os_str().as_bytes()) {
        unsafe {
            libc::chmod(c.as_ptr(), 0o700);
        }
    }
    fallback
}

fn owned_dir(path: &Path, uid: libc::uid_t) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == uid)
}

/// Validates that `socket` passed to `rustyfiles --pick <socket>` is one of our private picker
/// Unix sockets in `pick_socket_dir()`, rejecting arbitrary paths or traversal (mirrors `is_pick_pipe`
/// on Windows, issue 4566).
pub fn is_pick_socket(socket: &str) -> bool {
    if socket.is_empty() || socket.len() >= 256 || socket.contains('\0') {
        return false;
    }
    let path = Path::new(socket);
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    let Some(rest) = name.strip_prefix(PICK_SOCKET_PREFIX).and_then(|s| s.strip_suffix(PICK_SOCKET_SUFFIX)) else {
        return false;
    };
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return false;
    }
    let expected_dir = pick_socket_dir();
    path.parent() == Some(expected_dir.as_path())
}

fn unguessable_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let half = |salt: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(salt);
        h.write_u32(std::process::id());
        h.write_u128(Instant::now().elapsed().as_nanos());
        h.finish()
    };
    format!("{:016x}{:016x}", half(1), half(2))
}

fn peer_uid(stream: &UnixStream) -> Option<libc::uid_t> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (rc == 0 && len as usize == std::mem::size_of::<libc::ucred>()).then_some(cred.uid)
}

struct SocketCleanup(PathBuf);
impl Drop for SocketCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn picker_executable() -> io::Result<PathBuf> {
    if let Some(over) = std::env::var_os("RUSTYFILES_PORTAL_PICKER_BIN").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(over));
    }
    if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(appimage);
        if p.exists() {
            return Ok(p);
        }
    }
    std::env::current_exe()
}

/// Runs one picker request over a private Unix socket, cancelling promptly if `cancel_rd` becomes readable.
fn run_picker_session(req: &DialogRequest, cancel_rd: RawFd) -> Option<DialogResponse> {
    static NEXT_ID: AtomicU32 = AtomicU32::new(0);
    let dir = pick_socket_dir();
    let sock_path = dir.join(format!(
        "{PICK_SOCKET_PREFIX}{}-{}-{}{PICK_SOCKET_SUFFIX}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed),
        unguessable_token()
    ));
    let listener = UnixListener::bind(&sock_path).ok()?;
    let _cleanup = SocketCleanup(sock_path.clone());
    if let Ok(c_path) = CString::new(sock_path.as_os_str().as_bytes()) {
        unsafe {
            libc::chmod(c_path.as_ptr(), 0o600);
        }
    }
    listener.set_nonblocking(true).ok()?;

    let exe = picker_executable().ok()?;
    let mut child = std::process::Command::new(&exe)
        .args(["--pick", &sock_path.to_string_lossy()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
        .ok()?;
    // Reap the launcher process off-thread so forwarded single-instance exits never leave zombies.
    std::thread::spawn(move || {
        let _ = child.wait();
    });

    let my_uid = unsafe { libc::geteuid() };
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let mut stream = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            log::warn!("portal: picker did not connect in time");
            return None;
        }
        let mut pfds = [
            libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: cancel_rd, events: libc::POLLIN, revents: 0 },
        ];
        let timeout_ms = left.as_millis().min(i32::MAX as u128) as libc::c_int;
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, timeout_ms) };
        if rc < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return None;
        }
        if rc == 0 || pfds[1].revents != 0 {
            return None;
        }
        if pfds[0].revents != 0 {
            match listener.accept() {
                Ok((s, _)) => {
                    if peer_uid(&s) == Some(my_uid) {
                        break s;
                    }
                    log::warn!("portal: rejected picker connection from unexpected uid");
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(_) => return None,
            }
        }
    };

    stream.set_nonblocking(false).ok()?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    if let Err(e) = write_msg(&mut stream, req) {
        log::warn!("portal: failed to send picker request: {e}");
        return None;
    }

    // Wait for either the picker's response or Request.Close on `cancel_rd`.
    loop {
        let mut pfds = [
            libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: cancel_rd, events: libc::POLLIN, revents: 0 },
        ];
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
        if rc < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return None;
        }
        if pfds[1].revents != 0 {
            // Closing `stream` sends EOF to the picker window, which closes it cleanly.
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return None;
        }
        if pfds[0].revents != 0 {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            return match read_msg::<DialogResponse>(&mut stream) {
                Ok(resp) => Some(resp),
                Err(e) => {
                    log::debug!("portal: picker closed without response: {e}");
                    None
                }
            };
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// D-Bus service loop (`rustyfiles --portal`)
// ---------------------------------------------------------------------------------------------------------------------

struct ActiveRequest {
    reply_serial: u32,
    dest: Option<String>,
    needs_reply: bool,
    cancel_wr: RawFd,
}

impl ActiveRequest {
    fn signal_cancel(&self) {
        let b = [1u8];
        unsafe {
            let _ = libc::write(self.cancel_wr, b.as_ptr().cast(), 1);
        }
    }
}

struct CompletedRequest {
    handle: String,
    result: PortalResult,
}

struct ServiceState {
    active: HashMap<String, ActiveRequest>,
    completed: Arc<Mutex<VecDeque<CompletedRequest>>>,
    wake_wr: RawFd,
    dispatch: Arc<dyn Fn(PortalCall, RawFd, Arc<dyn Fn(PortalResult) + Send + Sync>) + Send + Sync>,
}

impl ServiceState {
    fn new(
        wake_wr: RawFd,
        dispatch: Arc<dyn Fn(PortalCall, RawFd, Arc<dyn Fn(PortalResult) + Send + Sync>) + Send + Sync>,
    ) -> Self {
        Self { active: HashMap::new(), completed: Arc::new(Mutex::new(VecDeque::new())), wake_wr, dispatch }
    }

    fn flush_completed(&mut self, bus: &mut SessionBus) {
        let items: Vec<CompletedRequest> = {
            let mut q = self.completed.lock().unwrap_or_else(|e| e.into_inner());
            q.drain(..).collect()
        };
        for done in items {
            if let Some(req) = self.active.remove(&done.handle) {
                unsafe {
                    libc::close(req.cancel_wr);
                }
                if req.needs_reply {
                    let body = encode_portal_result(&done.result);
                    let _ = bus.send_reply(req.reply_serial, req.dest.as_deref(), Some("ua{sv}"), &body);
                }
            }
        }
    }

    fn cancel_all(&mut self) {
        for (_, req) in self.active.drain() {
            req.signal_cancel();
            unsafe {
                libc::close(req.cancel_wr);
            }
        }
    }
}

/// Processes one incoming D-Bus message for the FileChooser portal service.
/// Returns `false` if we lost ownership of the bus name and should exit.
fn handle_portal_message(bus: &mut SessionBus, msg: &Message, state: &mut ServiceState) -> bool {
    if msg.msg_type == MSG_SIGNAL
        && msg.interface.as_deref() == Some("org.freedesktop.DBus")
        && msg.member.as_deref() == Some("NameLost")
    {
        let mut r = Reader::new(&msg.body, msg.le);
        if r.string() == Some(BUS_NAME) {
            log::info!("portal: lost {BUS_NAME}");
            return false;
        }
        return true;
    }
    if msg.msg_type != MSG_METHOD_CALL {
        return true;
    }

    let needs_reply = msg.flags & FLAG_NO_REPLY_EXPECTED == 0;
    let dest = msg.sender.as_deref();
    let path = msg.path.as_deref().unwrap_or("");
    let iface = msg.interface.as_deref();
    let member = msg.member.as_deref().unwrap_or("");

    match (iface, member) {
        (Some(INTERFACE) | None, "OpenFile" | "SaveFile" | "SaveFiles") if path == OBJECT_PATH => {
            let kind = match member {
                "OpenFile" => PortalCallKind::OpenFile,
                "SaveFile" => PortalCallKind::SaveFile,
                _ => PortalCallKind::SaveFiles,
            };
            let Some(call) = decode_portal_call(kind, &msg.body, msg.le) else {
                if needs_reply {
                    let _ = bus.send_error(
                        msg.serial,
                        dest,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "invalid FileChooser arguments",
                    );
                }
                return true;
            };
            // Reject duplicate active handles cleanly.
            if state.active.contains_key(&call.handle) {
                if needs_reply {
                    let _ = bus.send_error(
                        msg.serial,
                        dest,
                        "org.freedesktop.DBus.Error.Failed",
                        "request handle already active",
                    );
                }
                return true;
            }
            let mut fds = [-1 as libc::c_int; 2];
            if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
                if needs_reply {
                    let body = encode_portal_result(&PortalResult::ended());
                    let _ = bus.send_reply(msg.serial, dest, Some("ua{sv}"), &body);
                }
                return true;
            }
            let (cancel_rd, cancel_wr) = (fds[0], fds[1]);
            let handle = call.handle.clone();
            state.active.insert(
                handle.clone(),
                ActiveRequest {
                    reply_serial: msg.serial,
                    dest: msg.sender.clone(),
                    needs_reply,
                    cancel_wr,
                },
            );
            let completed = state.completed.clone();
            let wake_wr = state.wake_wr;
            let finish = Arc::new(move |result: PortalResult| {
                {
                    let mut q = completed.lock().unwrap_or_else(|e| e.into_inner());
                    q.push_back(CompletedRequest { handle: handle.clone(), result });
                }
                let b = [1u8];
                unsafe {
                    let _ = libc::write(wake_wr, b.as_ptr().cast(), 1);
                }
            });
            (state.dispatch)(call, cancel_rd, finish);
        }
        (Some(REQUEST_INTERFACE) | None, "Close") => {
            if let Some(req) = state.active.remove(path) {
                req.signal_cancel();
                unsafe {
                    libc::close(req.cancel_wr);
                }
                if needs_reply {
                    let _ = bus.send_reply(msg.serial, dest, None, &[]);
                }
                if req.needs_reply {
                    let body = encode_portal_result(&PortalResult::ended());
                    let _ = bus.send_reply(req.reply_serial, req.dest.as_deref(), Some("ua{sv}"), &body);
                }
            } else if needs_reply {
                let _ = bus.send_error(
                    msg.serial,
                    dest,
                    "org.freedesktop.DBus.Error.UnknownObject",
                    "no active request at handle",
                );
            }
        }
        (Some("org.freedesktop.DBus.Properties") | None, "GetAll") if path == OBJECT_PATH => {
            if needs_reply {
                let mut bw = Writer::new();
                bw.array(8, |_| {});
                let _ = bus.send_reply(msg.serial, dest, Some("a{sv}"), &bw.into_bytes());
            }
        }
        (Some("org.freedesktop.DBus.Properties") | None, "Get") if path == OBJECT_PATH => {
            if needs_reply {
                let _ = bus.send_error(
                    msg.serial,
                    dest,
                    "org.freedesktop.DBus.Error.UnknownProperty",
                    "no properties on org.freedesktop.impl.portal.FileChooser",
                );
            }
        }
        (Some("org.freedesktop.DBus.Peer") | None, "Ping") => {
            if needs_reply {
                let _ = bus.send_reply(msg.serial, dest, None, &[]);
            }
        }
        (Some("org.freedesktop.DBus.Peer") | None, "GetMachineId") => {
            if needs_reply {
                let id = std::fs::read_to_string("/etc/machine-id")
                    .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let mut bw = Writer::new();
                bw.string(&id);
                let _ = bus.send_reply(msg.serial, dest, Some("s"), &bw.into_bytes());
            }
        }
        (Some("org.freedesktop.DBus.Introspectable") | None, "Introspect") => {
            if needs_reply {
                let xml = match path {
                    "/" => "<node><node name=\"org\"/></node>",
                    "/org" => "<node><node name=\"freedesktop\"/></node>",
                    "/org/freedesktop" => "<node><node name=\"portal\"/></node>",
                    "/org/freedesktop/portal" => "<node><node name=\"desktop\"/></node>",
                    OBJECT_PATH => INTROSPECT_DESKTOP_XML,
                    p if state.active.contains_key(p) => INTROSPECT_REQUEST_XML,
                    _ => "<node/>",
                };
                let mut bw = Writer::new();
                bw.string(xml);
                let _ = bus.send_reply(msg.serial, dest, Some("s"), &bw.into_bytes());
            }
        }
        _ => {
            if needs_reply {
                let _ = bus.send_error(
                    msg.serial,
                    dest,
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    &format!("unknown method {member}"),
                );
            }
        }
    }
    true
}

fn default_dispatch(call: PortalCall, cancel_rd: RawFd, finish: Arc<dyn Fn(PortalResult) + Send + Sync>) {
    let _ = std::thread::Builder::new().name("rf-portal-pick".into()).spawn(move || {
        let globs = MimeGlobs::system();
        let (req, effective_filters) = to_dialog_request(&call, globs);
        let resp = run_picker_session(&req, cancel_rd);
        unsafe {
            libc::close(cancel_rd);
        }
        let result = from_dialog_response(call.kind, &effective_filters, &call.options.choices, resp);
        finish(result);
    });
}

fn serve_bus(
    mut bus: SessionBus,
    dispatch: Arc<dyn Fn(PortalCall, RawFd, Arc<dyn Fn(PortalResult) + Send + Sync>) + Send + Sync>,
) -> io::Result<()> {
    let mut wake_fds = [-1 as libc::c_int; 2];
    if unsafe { libc::pipe2(wake_fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let (wake_rd, wake_wr) = (wake_fds[0], wake_fds[1]);
    let mut state = ServiceState::new(wake_wr, dispatch);

    while let Some(msg) = bus.pending.pop_front() {
        if !handle_portal_message(&mut bus, &msg, &mut state) {
            state.cancel_all();
            unsafe {
                libc::close(wake_rd);
                libc::close(wake_wr);
            }
            return Ok(());
        }
    }

    let bus_fd = bus.stream.as_raw_fd();
    loop {
        let mut pfds = [
            libc::pollfd { fd: bus_fd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: wake_rd, events: libc::POLLIN, revents: 0 },
        ];
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
        if rc < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
        if pfds[1].revents != 0 {
            let mut drain = [0u8; 64];
            unsafe {
                while libc::read(wake_rd, drain.as_mut_ptr().cast(), drain.len()) > 0 {}
            }
            state.flush_completed(&mut bus);
        }
        if pfds[0].revents != 0 {
            let msg = match read_message(&mut bus.stream) {
                Ok(m) => m,
                Err(_) => break,
            };
            if !handle_portal_message(&mut bus, &msg, &mut state) {
                break;
            }
        }
    }

    state.cancel_all();
    unsafe {
        libc::close(wake_rd);
        libc::close(wake_wr);
    }
    Ok(())
}

/// Entry point for `rustyfiles --portal`: owns `org.freedesktop.impl.portal.desktop.rustyfiles` on
/// the session bus and answers `OpenFile`, `SaveFile`, and `SaveFiles` calls until disconnected or
/// replaced. Returns process exit code.
pub fn run() -> i32 {
    let mut bus = match SessionBus::connect() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("rustyfiles --portal: session bus unavailable: {e}");
            return 1;
        }
    };
    let flags = NAME_FLAG_ALLOW_REPLACEMENT | NAME_FLAG_REPLACE_EXISTING | NAME_FLAG_DO_NOT_QUEUE;
    match bus.request_name(BUS_NAME, flags) {
        Ok(1 | 4) => {}
        Ok(code) => {
            eprintln!("rustyfiles --portal: could not claim {BUS_NAME} (reply={code})");
            return 1;
        }
        Err(e) => {
            eprintln!("rustyfiles --portal: RequestName failed: {e}");
            return 1;
        }
    }
    if let Err(e) = serve_bus(bus, Arc::new(default_dispatch)) {
        eprintln!("rustyfiles --portal: {e}");
        return 1;
    }
    0
}

// ---------------------------------------------------------------------------------------------------------------------
// Portal & D-Bus activation file registration (`rf_linux::dialog_reg`)
// ---------------------------------------------------------------------------------------------------------------------

pub mod reg {
    use super::*;

    const KEY: &str = "org.freedesktop.impl.portal.FileChooser";
    const BACKEND: &str = "rustyfiles";

    /// Contents of `rustyfiles.portal`. No `UseIn=` key: strictly opt-in via `portals.conf` (issue 4566).
    pub fn portal_file_text() -> &'static str {
        "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.rustyfiles\nInterfaces=org.freedesktop.impl.portal.FileChooser;\n"
    }

    /// Contents of `org.freedesktop.impl.portal.desktop.rustyfiles.service`.
    pub fn service_file_text(exe: &str) -> String {
        let cmd = if exe.bytes().any(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'\\')) {
            let escaped = exe.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{escaped}\" {ARG}")
        } else {
            format!("{exe} {ARG}")
        };
        format!("[D-BUS Service]\nName={BUS_NAME}\nExec={cmd}\n")
    }

    fn portal_dirs() -> Vec<PathBuf> {
        if let Some(dir) = std::env::var_os("XDG_DESKTOP_PORTAL_DIR").filter(|v| !v.is_empty()) {
            return vec![PathBuf::from(dir)];
        }
        vec![
            PathBuf::from("/usr/share/xdg-desktop-portal/portals"),
            PathBuf::from("/usr/local/share/xdg-desktop-portal/portals"),
        ]
    }

    /// Whether `rustyfiles.portal` is installed where `xdg-desktop-portal` discovers portal backends.
    pub fn is_portal_installed() -> bool {
        portal_dirs().into_iter().any(|d| d.join(PORTAL_FILE).is_file())
    }

    fn user_portal_conf_dir() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("xdg-desktop-portal"))
    }

    fn user_service_path() -> Option<PathBuf> {
        dirs::data_dir().map(|d| d.join("dbus-1").join("services").join(SERVICE_FILE))
    }

    /// Candidate `portals.conf` files in the user's config directory, in `xdg-desktop-portal` lookup order.
    fn user_portal_conf_candidates(cfg_dir: &Path, desktops_env: &str) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for d in desktops_env.split(':').filter(|s| !s.is_empty()) {
            out.push(cfg_dir.join(format!("{}-portals.conf", d.to_ascii_lowercase())));
        }
        out.push(cfg_dir.join("portals.conf"));
        out
    }

    /// Parses the first backend configured for `org.freedesktop.impl.portal.FileChooser` under `[preferred]`.
    pub fn parse_preferred_filechooser(text: &str) -> Option<String> {
        let mut in_preferred = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_preferred = trimmed == "[preferred]";
                continue;
            }
            if in_preferred
                && let Some(val) = trimmed.strip_prefix(&format!("{KEY}="))
                && let Some(first) = val.split(';').map(str::trim).find(|s| !s.is_empty())
            {
                return Some(first.to_string());
            }
        }
        None
    }

    /// Updates `portals.conf` text to set `org.freedesktop.impl.portal.FileChooser=rustyfiles` under
    /// `[preferred]`, preserving all other sections, comments, and keys.
    pub fn with_rustyfiles_filechooser(text: &str) -> String {
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        let mut preferred_start: Option<usize> = None;
        let mut preferred_end: usize = lines.len();
        let mut existing_line: Option<usize> = None;
        let mut in_preferred = false;

        for (i, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                if in_preferred {
                    preferred_end = i;
                    in_preferred = false;
                }
                if trimmed == "[preferred]" {
                    in_preferred = true;
                    preferred_start = Some(i);
                }
                continue;
            }
            if in_preferred && trimmed.starts_with(&format!("{KEY}=")) {
                existing_line = Some(i);
            }
        }

        let target_line = format!("{KEY}={BACKEND}");
        if let Some(idx) = existing_line {
            lines[idx] = target_line;
        } else if preferred_start.is_some() {
            lines.insert(preferred_end, target_line);
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.is_empty()) {
                lines.push(String::new());
            }
            lines.push("[preferred]".to_string());
            lines.push(target_line);
        }

        let mut out = lines.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        out
    }

    /// Removes `rustyfiles` from `org.freedesktop.impl.portal.FileChooser=...` under `[preferred]`,
    /// preserving any fallback backends and all other lines.
    pub fn without_rustyfiles_filechooser(text: &str) -> String {
        let mut out = Vec::new();
        let mut in_preferred = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_preferred = trimmed == "[preferred]";
                out.push(line.to_string());
                continue;
            }
            if in_preferred
                && let Some(val) = trimmed.strip_prefix(&format!("{KEY}="))
                && val.split(';').map(str::trim).any(|b| b == BACKEND)
            {
                let rest: Vec<&str> = val.split(';').map(str::trim).filter(|b| !b.is_empty() && *b != BACKEND).collect();
                if !rest.is_empty() {
                    out.push(format!("{KEY}={}", rest.join(";")));
                }
                continue;
            }
            out.push(line.to_string());
        }
        let mut joined = out.join("\n");
        if !joined.is_empty() {
            joined.push('\n');
        }
        joined
    }

    pub fn is_enabled_in(cfg_dir: &Path, desktops_env: &str) -> bool {
        for path in user_portal_conf_candidates(cfg_dir, desktops_env) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Some(first) = parse_preferred_filechooser(&text) {
                    return first == BACKEND;
                }
            }
        }
        false
    }

    pub fn is_enabled() -> bool {
        let Some(cfg_dir) = user_portal_conf_dir() else { return false };
        let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        is_enabled_in(&cfg_dir, &desktops)
    }

    pub fn enable(exe: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            is_portal_installed(),
            "rustyfiles.portal is not installed in /usr/share/xdg-desktop-portal/portals"
        );
        let cfg_dir = user_portal_conf_dir().ok_or_else(|| anyhow::anyhow!("no config folder"))?;
        std::fs::create_dir_all(&cfg_dir)?;
        let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        // If a desktop-specific conf already exists in ~/.config/xdg-desktop-portal/, update it so
        // it does not shadow portals.conf; otherwise write portals.conf.
        let candidates = user_portal_conf_candidates(&cfg_dir, &desktops);
        let target = candidates.iter().find(|p| p.is_file()).cloned().unwrap_or_else(|| cfg_dir.join("portals.conf"));
        let prev = std::fs::read_to_string(&target).unwrap_or_default();
        let next = with_rustyfiles_filechooser(&prev);
        std::fs::write(&target, next)?;

        // Write a user-level D-Bus activation file when running from an AppImage or non-standard path.
        let appimage = std::env::var("APPIMAGE").ok().filter(|v| !v.is_empty());
        let launch = appimage.as_deref().unwrap_or(exe);
        if launch != "/usr/bin/rustyfiles"
            && let Some(svc) = user_service_path()
        {
            if let Some(parent) = svc.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(svc, service_file_text(launch))?;
        }
        Ok(())
    }

    pub fn disable() -> anyhow::Result<()> {
        if let Some(cfg_dir) = user_portal_conf_dir() {
            let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
            for path in user_portal_conf_candidates(&cfg_dir, &desktops) {
                let Ok(prev) = std::fs::read_to_string(&path) else { continue };
                let next = without_rustyfiles_filechooser(&prev);
                if next != prev {
                    std::fs::write(&path, next)?;
                }
            }
        }
        if let Some(svc) = user_service_path() {
            let _ = std::fs::remove_file(svc);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::{HeaderField, MSG_METHOD_RETURN, encode_message};
    use std::io::{Read, Write};

    fn write_filter(w: &mut Writer, f: &PortalFilter) {
        w.pad(8);
        w.string(&f.name);
        w.array(8, |w| {
            for (kind, pat) in &f.rules {
                w.pad(8);
                w.u32(*kind);
                w.string(pat);
            }
        });
    }

    fn encode_filechooser_call(
        handle: &str,
        app_id: &str,
        parent: &str,
        title: &str,
        write_opts: impl FnOnce(&mut Writer),
    ) -> Vec<u8> {
        let mut w = Writer::new();
        w.string(handle);
        w.string(app_id);
        w.string(parent);
        w.string(title);
        w.array(8, write_opts);
        w.into_bytes()
    }

    #[test]
    fn bracket_globs_from_browsers_simplify_to_extensions_while_keeping_ranges() {
        assert_eq!(simplify_bracket_glob("*.[zZ][iI][pP]"), "*.zip");
        assert_eq!(simplify_bracket_glob("*.[pP][nN][gG]"), "*.png");
        assert_eq!(simplify_bracket_glob("*.[J j]pg"), "*.[J j]pg");
        assert_eq!(simplify_bracket_glob("file_[0-9].txt"), "file_[0-9].txt");
        assert_eq!(simplify_bracket_glob("*.[a-z]"), "*.[a-z]");
        assert_eq!(rustyfiles_dialog::proto::first_ext(&simplify_bracket_glob("*.[zZ][iI][pP]")).as_deref(), Some("zip"));
    }

    #[test]
    fn mime_globs_resolve_exact_wildcard_alias_and_subclass_types() {
        let mut db = MimeGlobs::default();
        db.parse_globs2("# comment\n50:image/png:*.png\n50:image/jpeg:*.jpg\n50:image/jpeg:*.jpeg\n50:text/plain:*.txt\n50:text/markdown:*.md\n");
        db.parse_aliases("image/x-png image/png\n");
        db.parse_subclasses("text/markdown text/plain\n");

        assert_eq!(db.globs_for_mime("*/*"), vec!["*"]);
        assert_eq!(db.globs_for_mime("image/x-png"), vec!["*.png"]);
        assert_eq!(db.globs_for_mime("image/*"), vec!["*.jpg", "*.jpeg", "*.png"]);
        assert_eq!(db.globs_for_mime("text/plain"), vec!["*.txt", "*.md"]);
        assert!(db.is_known_ext("png"));
        assert!(db.is_known_ext(".MD"));
        assert!(!db.is_known_ext("0"));
    }

    #[test]
    fn decodes_open_save_and_save_files_calls_with_unknown_options_skipped() {
        let zip_filter = PortalFilter { name: "ZIP".into(), rules: vec![(0, "*.[zZ][iI][pP]".into())] };
        let img_filter = PortalFilter { name: "Images".into(), rules: vec![(1, "image/png".into())] };
        let body = encode_filechooser_call(
            "/org/freedesktop/portal/desktop/request/1_2/t1",
            "org.mozilla.firefox",
            "x11:0x200002",
            "Save As",
            |w| {
                // Unknown option with nested struct/array to verify recursive skipping.
                w.pad(8);
                w.string("future_option");
                w.signature("(ua{sv})");
                w.pad(8);
                w.u32(42);
                w.array(8, |w| {
                    w.pad(8);
                    w.string("k");
                    w.signature("t");
                    w.pad(8);
                    w.u32(1);
                    w.u32(0);
                });

                w.pad(8);
                w.string("accept_label");
                w.signature("s");
                w.string("_Save");

                w.pad(8);
                w.string("multiple");
                w.signature("b");
                w.bool(true);

                w.pad(8);
                w.string("current_folder");
                w.signature("ay");
                w.bytes(b"/tmp\0");

                w.pad(8);
                w.string("current_name");
                w.signature("s");
                w.string("report.zip");

                w.pad(8);
                w.string("filters");
                w.signature("a(sa(us))");
                w.array(8, |w| {
                    write_filter(w, &zip_filter);
                    write_filter(w, &img_filter);
                });

                w.pad(8);
                w.string("current_filter");
                w.signature("(sa(us))");
                write_filter(w, &img_filter);

                w.pad(8);
                w.string("choices");
                w.signature("a(ssa(ss)s)");
                w.array(8, |w| {
                    w.pad(8);
                    w.string("enc");
                    w.string("Encoding");
                    w.array(8, |w| {
                        w.pad(8);
                        w.string("utf8");
                        w.string("UTF-8");
                    });
                    w.string("utf8");
                });
            },
        );

        let call = decode_portal_call(PortalCallKind::SaveFile, &body, true).expect("valid SaveFile body");
        assert_eq!(call.handle, "/org/freedesktop/portal/desktop/request/1_2/t1");
        assert_eq!(call.app_id, "org.mozilla.firefox");
        assert_eq!(call.parent_window, "x11:0x200002");
        assert_eq!(call.title, "Save As");
        assert_eq!(call.options.accept_label.as_deref(), Some("_Save"));
        assert!(call.options.multiple);
        assert_eq!(call.options.current_folder, Some(PathBuf::from("/tmp")));
        assert_eq!(call.options.current_name.as_deref(), Some("report.zip"));
        assert_eq!(call.options.filters, vec![zip_filter.clone(), img_filter.clone()]);
        assert_eq!(call.options.current_filter, Some(img_filter));
        assert_eq!(call.options.choices.len(), 1);
        assert_eq!(call.options.choices[0].id, "enc");

        let mut db = MimeGlobs::default();
        db.parse_globs2("50:image/png:*.png\n");
        let (req, eff) = to_dialog_request(&call, &db);
        assert_eq!(req.mode, Mode::Save);
        assert_eq!(req.filter_index, 2);
        assert_eq!(req.filters[0].spec, "*.zip");
        assert_eq!(req.filters[1].spec, "*.png");
        assert_eq!(eff.len(), 2);
        assert_eq!(req.file_name, "report.zip");
        assert_eq!(req.folder.as_deref(), Some("/tmp"));
    }

    #[test]
    fn save_files_sanitizes_names_and_maps_to_folder_mode() {
        let body = encode_filechooser_call("/req/1", "app", "", "Save Files", |w| {
            w.pad(8);
            w.string("files");
            w.signature("aay");
            w.array(4, |w| {
                w.bytes(b"a.png\0");
                w.bytes(b"../escape/b.png\0");
                w.bytes(b"..\0");
            });
            w.pad(8);
            w.string("current_folder");
            w.signature("ay");
            w.bytes(b"/tmp\0");
        });
        let call = decode_portal_call(PortalCallKind::SaveFiles, &body, true).unwrap();
        assert_eq!(call.options.files, vec!["a.png", "b.png"]);
        let (req, _) = to_dialog_request(&call, &MimeGlobs::default());
        assert_eq!(req.mode, Mode::Folder);
        assert!(req.overwrite_prompt);
        assert_eq!(req.save_files, vec!["a.png", "b.png"]);
    }

    #[test]
    fn file_uris_percent_encode_spaces_and_unicode() {
        assert_eq!(file_uri_from_path(Path::new("/tmp/a b.txt")), "file:///tmp/a%20b.txt");
        assert_eq!(file_uri_from_path(Path::new("/tmp/göl#1.pdf")), "file:///tmp/g%C3%B6l%231.pdf");
    }

    #[test]
    fn portals_conf_helpers_update_and_remove_only_our_entry() {
        let existing = "[preferred]\ndefault=gnome;gtk\norg.freedesktop.impl.portal.Secret=gnome-keyring\n";
        let added = reg::with_rustyfiles_filechooser(existing);
        assert_eq!(reg::parse_preferred_filechooser(&added).as_deref(), Some("rustyfiles"));
        assert!(added.contains("default=gnome;gtk\n"));
        assert!(added.contains("org.freedesktop.impl.portal.Secret=gnome-keyring\n"));

        let removed = reg::without_rustyfiles_filechooser(&added);
        assert_eq!(reg::parse_preferred_filechooser(&removed), None);
        assert!(removed.contains("default=gnome;gtk\n"));

        let shared = "[preferred]\norg.freedesktop.impl.portal.FileChooser=rustyfiles;gtk\n";
        assert_eq!(reg::without_rustyfiles_filechooser(shared), "[preferred]\norg.freedesktop.impl.portal.FileChooser=gtk\n");
    }

    #[test]
    fn only_our_private_socket_path_is_accepted() {
        let dir = pick_socket_dir();
        let good = dir.join(format!("{PICK_SOCKET_PREFIX}1234-0-abcdef{PICK_SOCKET_SUFFIX}"));
        assert!(is_pick_socket(good.to_str().unwrap()));
        assert!(!is_pick_socket("/etc/passwd"));
        assert!(!is_pick_socket(&format!("{}/../{PICK_SOCKET_PREFIX}1{PICK_SOCKET_SUFFIX}", dir.display())));
        assert!(!is_pick_socket(&format!("{}/other.sock", dir.display())));
        assert!(!is_pick_socket(&format!("{}/{PICK_SOCKET_PREFIX}{PICK_SOCKET_SUFFIX}", dir.display())));
    }

    #[test]
    fn open_file_and_request_close_round_trip_over_dbus_socket() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let handle = "/org/freedesktop/portal/desktop/request/1_5/req1";
        let handle_close = "/org/freedesktop/portal/desktop/request/1_5/req2";

        let server_thread = std::thread::spawn(move || {
            let mut nul = [0u8; 1];
            server.read_exact(&mut nul).unwrap();
            let mut buf = Vec::new();
            let read_line = |s: &mut UnixStream, buf: &mut Vec<u8>| {
                buf.clear();
                let mut b = [0u8; 1];
                while !buf.ends_with(b"\r\n") {
                    s.read_exact(&mut b).unwrap();
                    buf.push(b[0]);
                }
            };
            read_line(&mut server, &mut buf); // AUTH EXTERNAL
            server.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n").unwrap();
            read_line(&mut server, &mut buf); // BEGIN
            let hello = read_message(&mut server).unwrap();
            let mut bw = Writer::new();
            bw.string(":1.77");
            server
                .write_all(&encode_message(
                    MSG_METHOD_RETURN,
                    0,
                    1,
                    &[HeaderField::ReplySerial(hello.serial), HeaderField::Signature("s")],
                    &bw.into_bytes(),
                ))
                .unwrap();

            // 1) OpenFile that succeeds with one file.
            let body1 = encode_filechooser_call(handle, "org.test.App", "", "Open", |_| {});
            server
                .write_all(&encode_message(
                    MSG_METHOD_CALL,
                    0,
                    10,
                    &[
                        HeaderField::Path(OBJECT_PATH),
                        HeaderField::Interface(INTERFACE),
                        HeaderField::Member("OpenFile"),
                        HeaderField::Signature("osssa{sv}"),
                    ],
                    &body1,
                ))
                .unwrap();
            let r1 = read_message(&mut server).unwrap();
            assert_eq!(r1.msg_type, MSG_METHOD_RETURN);
            assert_eq!(r1.reply_serial, Some(10));
            let mut rr = Reader::new(&r1.body, r1.le);
            assert_eq!(rr.u32(), Some(0));

            // 2) OpenFile followed by Request.Close on its handle.
            let body2 = encode_filechooser_call(handle_close, "org.test.App", "", "Open", |_| {});
            server
                .write_all(&encode_message(
                    MSG_METHOD_CALL,
                    0,
                    11,
                    &[
                        HeaderField::Path(OBJECT_PATH),
                        HeaderField::Interface(INTERFACE),
                        HeaderField::Member("OpenFile"),
                        HeaderField::Signature("osssa{sv}"),
                    ],
                    &body2,
                ))
                .unwrap();
            server
                .write_all(&encode_message(
                    MSG_METHOD_CALL,
                    0,
                    12,
                    &[
                        HeaderField::Path(handle_close),
                        HeaderField::Interface(REQUEST_INTERFACE),
                        HeaderField::Member("Close"),
                    ],
                    &[],
                ))
                .unwrap();
            // Both Close (serial 12) and OpenFile (serial 11 with response=2) must receive replies.
            let m_a = read_message(&mut server).unwrap();
            let m_b = read_message(&mut server).unwrap();
            let replies = [m_a, m_b];
            let close_reply = replies.iter().find(|m| m.reply_serial == Some(12)).expect("Close reply");
            assert_eq!(close_reply.msg_type, MSG_METHOD_RETURN);
            let open_reply = replies.iter().find(|m| m.reply_serial == Some(11)).expect("ended OpenFile reply");
            assert_eq!(open_reply.msg_type, MSG_METHOD_RETURN);
            let mut rr2 = Reader::new(&open_reply.body, open_reply.le);
            assert_eq!(rr2.u32(), Some(2), "closed request returns response 2");
        });

        let bus = SessionBus::handshake(client).unwrap();
        let dispatch = Arc::new(|call: PortalCall, cancel_rd: RawFd, finish: Arc<dyn Fn(PortalResult) + Send + Sync>| {
            std::thread::spawn(move || {
                if call.handle.ends_with("req1") {
                    unsafe { libc::close(cancel_rd); }
                    finish(PortalResult {
                        response: 0,
                        uris: vec!["file:///tmp/demo.txt".into()],
                        current_filter: None,
                        choices: Vec::new(),
                        writable: Some(true),
                    });
                } else {
                    // Block until Request.Close signals `cancel_rd`.
                    let mut pfd = libc::pollfd { fd: cancel_rd, events: libc::POLLIN, revents: 0 };
                    unsafe {
                        let _ = libc::poll(&mut pfd, 1, 2000);
                        libc::close(cancel_rd);
                    }
                    finish(PortalResult::ended());
                }
            });
        });
        serve_bus(bus, dispatch).unwrap();
        server_thread.join().unwrap();
    }
}
