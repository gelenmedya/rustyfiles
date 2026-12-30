//! One lazy X11 connection and the property/atom helpers the Linux dock modules share: island windows, the task list,
//! window operations and the window actions all talk to the same server through [`conn`].

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use anyhow::Context as _;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, EventMask};
use x11rb::rust_connection::RustConnection;

pub mod preview;

/// The shared X11 connection. A failed connect is kept: the display does not appear later in the same process.
pub fn conn() -> anyhow::Result<&'static RustConnection> {
    static CONN: OnceLock<Result<RustConnection, String>> = OnceLock::new();
    match CONN.get_or_init(|| {
        // An XWayland pointer or focus belongs to X clients, not the Wayland layer surfaces.
        if crate::tasklist::wayland_session() {
            return Err("the dock is using Wayland".into());
        }
        if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
            return Err("no X11 display (DISPLAY is empty)".into());
        }
        x11rb::connect(None).map(|(conn, _)| conn).map_err(|e| e.to_string())
    }) {
        Ok(conn) => Ok(conn),
        Err(e) => anyhow::bail!("{e}"),
    }
}

/// The root window of screen 0.
pub fn root_window() -> anyhow::Result<u32> {
    Ok(conn()?.setup().roots.first().context("X11 has no screen 0")?.root)
}

/// An interned X11 atom by name, cached for the life of the process.
pub fn atom(name: &str) -> anyhow::Result<u32> {
    static ATOMS: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    let cache = ATOMS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(id) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(name) {
        return Ok(*id);
    }
    let cookie = x11rb::protocol::xproto::intern_atom(conn()?, false, name.as_bytes()).context("X11 intern_atom request")?;
    let id = cookie.reply().context("X11 intern_atom reply")?.atom;
    cache.lock().unwrap_or_else(|p| p.into_inner()).insert(name.to_string(), id);
    Ok(id)
}

/// The raw bytes of a property, `None` when the window has no such property.
pub fn get_property_bytes(win: u32, property: u32, type_: u32) -> anyhow::Result<Option<Vec<u8>>> {
    let cookie = x11rb::protocol::xproto::get_property(conn()?, false, win, property, type_, 0, 4096)
        .with_context(|| format!("X11 get_property {property:#x} on {win:#x}"))?;
    let reply = cookie.reply().with_context(|| format!("X11 get_property reply for {win:#x}"))?;
    if reply.type_ == 0 || reply.format == 0 {
        return Ok(None);
    }
    Ok(Some(reply.value))
}

/// The property as 32-bit values (format 32), `None` when absent or not 32-bit values.
pub fn get_property_u32s(win: u32, property: u32) -> anyhow::Result<Option<Vec<u32>>> {
    let Some(bytes) = get_property_bytes(win, property, u32::from(AtomEnum::ANY))? else { return Ok(None) };
    if bytes.len() % 4 != 0 {
        return Ok(None);
    }
    Ok(Some(bytes.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c)).collect()))
}

/// A text property (UTF8_STRING or STRING) decoded as UTF-8 lossily and cut at its first NUL.
pub fn get_property_text(win: u32, property: u32) -> anyhow::Result<Option<String>> {
    Ok(get_property_bytes(win, property, u32::from(AtomEnum::ANY))?.map(|b| decode_text(&b)))
}

/// Sends an EWMH/ICCCM client message about `window` to the root window (the window manager listens there).
pub fn send_root_message(window: u32, kind: u32, data: [u32; 5]) -> anyhow::Result<()> {
    let conn = conn()?;
    let root = root_window()?;
    let event = ClientMessageEvent::new(32, window, kind, data);
    x11rb::protocol::xproto::send_event(conn, false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event)
        .context("X11 SendEvent")?;
    conn.flush().context("X11 flush")?;
    Ok(())
}

/// Decodes a NUL-terminated text property: bytes up to the first NUL, as UTF-8 (lossy for older STRING values).
pub fn decode_text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// `WM_CLASS` is two NUL-terminated strings: the instance name and the class name. A missing class stands for the instance.
pub fn parse_wm_class(bytes: &[u8]) -> (String, String) {
    let split = |b: &[u8]| -> String {
        let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let first = split(&bytes[..end]);
    let second = if end < bytes.len() { split(&bytes[end + 1..]) } else { String::new() };
    if second.is_empty() { (first.clone(), first) } else { (first, second) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_properties_stop_at_the_first_nul_and_decode_lossily() {
        assert_eq!(decode_text(b"Terminal\0"), "Terminal");
        assert_eq!(decode_text(b"a\0b\0"), "a");
        assert_eq!(decode_text(b"bad\xff"), "bad\u{fffd}");
        assert_eq!(decode_text(b""), "");
    }

    #[test]
    fn wm_class_has_an_instance_and_a_class_name() {
        assert_eq!(parse_wm_class(b"foot\0Foot\0"), ("foot".into(), "Foot".into()));
        assert_eq!(parse_wm_class(b"only\0"), ("only".into(), "only".into()));
        assert_eq!(parse_wm_class(b"a\0b\0c\0"), ("a".into(), "b".into()));
        assert_eq!(parse_wm_class(b""), (String::new(), String::new()));
    }
}
