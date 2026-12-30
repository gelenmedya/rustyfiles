//! AppIndicators export a D-Bus menu rather than drawing their own popup.
//! Read one level on demand. Never execute a command or open a path from a menu.
use super::{ClickKind, Item, Picture, Reader, SessionBus, Writer, action, named};
use std::sync::Arc;
use std::time::Duration;

pub(super) const MENU: &str = "com.canonical.dbusmenu";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: i32,
    pub label: String,
    pub mnemonic: Option<char>,
    pub shortcut: String,
    pub picture: Option<Arc<Picture>>,
    pub enabled: bool,
    pub checked: bool,
    pub radio: bool,
    pub submenu: bool,
    pub separator: bool,
}

fn caption(text: &str) -> (String, Option<char>) {
    // GTK underscores introduce mnemonics. A doubled underscore is literal.
    let mut chars = text.chars().take(320).peekable();
    let mut out = String::new();
    let mut mnemonic = None;
    while let Some(ch) = chars.next() {
        if ch == '_' {
            if chars.peek() != Some(&'_') {
                if mnemonic.is_none() { mnemonic = chars.peek().copied().filter(|c| c.is_alphanumeric()); }
                continue;
            }
            chars.next();
        }
        if !ch.is_control() { out.push(ch); }
    }
    (out, mnemonic)
}

// A shortcut describes the application's keys. Only display it; never
// register a global hotkey or send keystrokes on the application's behalf.
fn shortcut(r: &mut Reader<'_>) -> Option<String> {
    let mut out = String::new();
    r.array(4, |r| {
        if !out.is_empty() && out.len() < 32 { out.push_str(", "); }
        let mut first = true;
        r.array(4, |r| {
            let key = r.string()?;
            let key = if key == "Control" { "Ctrl" } else { key };
            if !key.is_empty() && out.len() + key.len() < 32 && !key.chars().any(char::is_control) {
                if !first { out.push('+'); }
                out.push_str(key);
                first = false;
            }
            Some(())
        })
    })?;
    Some(out)
}

fn icon_data(bytes: &[u8]) -> Option<Picture> {
    if bytes.is_empty() || bytes.len() > 256 * 1024 { return None; }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(256);
    limits.max_image_height = Some(256);
    limits.max_alloc = Some(2 * 1024 * 1024);
    reader.limits(limits);
    let icon = reader.decode().ok()?.thumbnail(32, 32).into_rgba8();
    if !icon.pixels().any(|p| p[3] != 0) { return None; }
    Some(Picture { width: icon.width(), height: icon.height(), rgba: icon.into_raw() })
}

fn layout(body: &[u8], le: bool, parent: i32) -> Option<Vec<Entry>> {
    let mut r = Reader::new(body, le);
    r.u32()?; // revision
    r.pad(8)?;
    if r.u32()? as i32 != parent { return None; }
    r.skip_property("a{sv}")?;
    let mut rows = Vec::new();
    let mut left = 512usize;
    let mut pictures = 32usize;
    r.array(1, |r| {
        left = left.checked_sub(1)?;
        if r.signature()? != "(ia{sv}av)" { return None; }
        r.pad(8)?;
        let mut row = Entry { id: r.u32()? as i32, enabled: true, ..Default::default() };
        let (mut icon, mut data) = ("", &[][..]);
        let mut visible = true;
        r.properties(|key, ty, r| {
            match (key, ty) {
                ("label", "s") => (row.label, row.mnemonic) = caption(r.string()?),
                ("shortcut", "aas") => row.shortcut = shortcut(r)?,
                ("icon-name", "s") => icon = r.string()?,
                ("icon-data", "ay") => data = r.bytes()?,
                ("type", "s") => row.separator = r.string()? == "separator",
                ("visible", "b") => visible = r.u32()? != 0,
                ("enabled", "b") => row.enabled = r.u32()? != 0,
                ("toggle-state", "i") => row.checked = r.u32()? == 1,
                ("toggle-type", "s") => row.radio = r.string()? == "radio",
                ("children-display", "s") => row.submenu = r.string()? == "submenu",
                _ => r.skip_property(ty)?,
            }
            Some(())
        })?;
        r.skip_property("av")?;
        // An indicator can supply a picture as the entire command. Limit
        // the work of decoding pictures and looking up theme names (#4875).
        if !visible || rows.iter().any(|r: &Entry| r.id == row.id) { return Some(()); }
        if !row.separator && pictures > 0 && (!icon.is_empty() || !data.is_empty()) {
            pictures -= 1;
            row.picture = icon_data(data).or_else(|| named(icon, "")).map(Arc::new);
        }
        if row.separator || !row.label.is_empty() || row.picture.is_some() { rows.push(row); }
        Some(())
    })?;
    Some(rows)
}

fn connection() -> Option<SessionBus> {
    let bus = SessionBus::connect().ok()?;
    bus.stream.set_read_timeout(Some(Duration::from_millis(750))).ok()?;
    Some(bus)
}

impl Item {
    pub fn same_menu(&self, other: &Self) -> bool {
        self.same_registration(other) && self.menu.is_some() && self.menu == other.menu
    }

    pub fn opens_menu(&self, kind: ClickKind) -> bool {
        self.menu.is_some() && action(kind, self.menu_only || self.menu.as_deref() == Some("/MenuBar")) == Some("ContextMenu")
    }

    /// Run on a background executor. Dynamic submenus may change at AboutToShow.
    pub fn menu_rows(&self, parent: i32, opening: bool) -> Option<Vec<Entry>> {
        let path = self.menu.as_deref()?;
        let mut bus = connection()?;
        // Some clients emit LayoutUpdated from AboutToShow. Calling it
        // again on each refresh would loop for as long as the menu is up.
        if opening {
            let mut w = Writer::new();
            w.u32(parent as u32);
            let serial = bus.send_call(&self.address.owner, path, MENU, "AboutToShow", Some("i"), &w.into_bytes()).ok()?;
            let _ = bus.wait_reply(serial);
        }
        let mut w = Writer::new();
        w.u32(parent as u32);
        w.u32(1);
        w.array(4, |w| for property in ["label", "type", "enabled", "visible", "toggle-state", "toggle-type", "children-display", "icon-name", "icon-data", "shortcut"] {
            w.string(property);
        });
        let serial = bus.send_call(&self.address.owner, path, MENU, "GetLayout", Some("iias"), &w.into_bytes()).ok()?;
        let reply = bus.wait_reply(serial).ok()?;
        if reply.signature.as_deref() != Some("u(ia{sv}av)") || reply.sender.as_ref() != Some(&self.address.owner) {
            return None;
        }
        layout(&reply.body, reply.le, parent).filter(|rows| rows.iter().any(|r| !r.separator))
    }

    pub fn select(&self, id: i32) {
        let (Some(path), Some(mut bus)) = (self.menu.as_deref(), connection()) else { return };
        let mut w = Writer::new();
        w.u32(id as u32);
        w.string("clicked");
        w.signature("i");
        w.u32(0);
        w.u32(0);
        if let Ok(serial) = bus.send_call(&self.address.owner, path, MENU, "Event", Some("isvu"), &w.into_bytes()) {
            let _ = bus.wait_reply(serial);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_keeps_disabled_items_but_not_hidden_ones_or_mnemonics() {
        let mut w = Writer::new();
        w.u32(123);
        w.pad(8);
        w.u32(0);
        w.array(8, |_| {});
        w.array(1, |w| {
            for i in 1..=3 {
                w.signature("(ia{sv}av)");
                w.pad(8);
                w.u32(i);
                w.array(8, |w| {
                    w.string("label");
                    w.signature("s");
                    w.string("_Open __demo");
                    w.pad(8);
                    w.string(if i == 2 { "visible" } else { "enabled" });
                    w.signature("b");
                    w.u32(u32::from(i == 1));
                });
                w.array(1, |_| {});
            }
        });
        let data = w.into_bytes();
        let rows = layout(&data, true, 0).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "Open _demo");
        assert_eq!(rows[0].mnemonic, Some('O'));
        assert_eq!(caption("Rock__roll"), ("Rock_roll".into(), None));
        assert!(rows[0].enabled);
        assert_eq!(rows[1].id, 3);
        assert!(!rows[1].enabled);
        assert!(layout(&data, true, 1).is_none());
        assert!(layout(&data[..data.len() - 1], true, 0).is_none());
    }

    #[test]
    fn a_picture_can_be_the_whole_command_and_its_shortcut_is_only_text() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([2, 3, 4, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut w = Writer::new();
        w.u32(1);
        w.pad(8);
        w.u32(0);
        w.array(8, |_| {});
        w.array(1, |w| {
            w.signature("(ia{sv}av)");
            w.pad(8);
            w.u32(6);
            w.array(8, |w| {
                w.string("icon-data");
                w.signature("ay");
                w.array(1, |w| for &byte in png.get_ref() { w.u8(byte); });
                w.pad(8);
                w.string("shortcut");
                w.signature("aas");
                w.array(4, |w| w.array(4, |w| { w.string("Control"); w.string("Shift"); w.string("Q"); }));
            });
            w.array(1, |_| {});
        });
        let rows = layout(&w.into_bytes(), true, 0).unwrap();
        assert_eq!(rows[0].id, 6);
        assert_eq!(rows[0].shortcut, "Ctrl+Shift+Q");
        assert!(rows[0].picture.is_some());
        assert!(icon_data(b"not an image").is_none());
    }
}
