//! X11 hover pictures (#4875). Read only the task's backing pixmap, never the
//! screen under the window. Render scales it on the server before readback.

use crate::dock::{placement, preview, winops::WinRef};
use crate::thumbs::Bgra;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::{
    ErrorKind,
    composite::{ConnectionExt as _, Redirect},
    render::{ConnectionExt as _, PictOp, PictType, PictureWrapper, QueryPictFormatsReply, Transform},
    xproto::{AtomEnum, ConnectionExt as _, GetPropertyReply, ImageFormat, ImageOrder, MapState, PixmapWrapper},
};
use x11rb::rust_connection::RustConnection;

/// One connection per open preview. Closing it also releases any automatic
/// redirections we requested, even on a cancelled hover or a failed read.
pub struct Thumbnails {
    conn: RustConnection,
    formats: QueryPictFormatsReply,
    argb: u32,
    pid: u32,
}

impl Thumbnails {
    pub fn open() -> Option<Self> {
        if crate::tasklist::wayland_session() { return None; }
        let (conn, _) = x11rb::connect(None).ok()?;
        let composite = conn.composite_query_version(0, 4).ok()?.reply().ok()?;
        let render = conn.render_query_version(0, 11).ok()?.reply().ok()?;
        if (composite.major_version, composite.minor_version) < (0, 2)
            || (render.major_version, render.minor_version) < (0, 6) { return None; }
        let formats = conn.render_query_pict_formats().ok()?.reply().ok()?;
        let argb = formats.formats.iter().find(|format| {
            let d = format.direct;
            format.type_ == PictType::DIRECT && format.depth == 32
                && (d.alpha_shift, d.red_shift, d.green_shift, d.blue_shift) == (24, 16, 8, 0)
                && (d.alpha_mask, d.red_mask, d.green_mask, d.blue_mask) == (255, 255, 255, 255)
        })?.id;
        let pid = conn.intern_atom(false, b"_NET_WM_PID").ok()?.reply().ok()?.atom;
        Some(Self { conn, formats, argb, pid })
    }

    /// Premultiplied BGRA, small enough for one card. The task list can be
    /// a tick behind a close, minimize or XID reuse. Check the server too.
    pub fn frame(&self, win: WinRef, width: u16) -> Option<Bgra> {
        let id = xid(win.hwnd)?;
        let conn = &self.conn;
        if !win.is_still() || !placement::window(win.hwnd)?.visible
            || conn.setup().roots.iter().any(|screen| screen.root == id) { return None; }
        let attrs = conn.get_window_attributes(id).ok()?;
        let owner = conn.get_property(false, id, self.pid, AtomEnum::CARDINAL, 0, 1).ok()?;
        let attrs = attrs.reply().ok()?;
        let owner = owner.reply().ok()?;
        if attrs.map_state != MapState::VIEWABLE || attrs.override_redirect || !same_owner(&owner, win.pid) { return None; }
        let format = self.formats.screens.iter().flat_map(|s| &s.depths).flat_map(|d| &d.visuals)
            .find(|v| v.visual == attrs.visual)?.format;

        // A resize replaces the backing store. Name it afresh for each frame
        // and check the owner again in case the XID changed hands meanwhile.
        let source = self.pixmap(id)?;
        let owner = conn.get_property(false, id, self.pid, AtomEnum::CARDINAL, 0, 1).ok()?;
        let g = conn.get_geometry(source.pixmap()).ok()?.reply().ok()?;
        if !same_owner(&owner.reply().ok()?, win.pid) { return None; }
        let (w, h) = fit(g.width, g.height, width)?;
        let transform = Transform {
            matrix11: (i32::from(g.width) << 16) / i32::from(w),
            matrix22: (i32::from(g.height) << 16) / i32::from(h),
            matrix33: 1 << 16,
            ..Default::default()
        };
        let (out, make_out) = PixmapWrapper::create_pixmap_and_get_cookie(conn, 32, g.root, w, h).ok()?;
        let (from, make_from) = PictureWrapper::create_picture_and_get_cookie(conn, source.pixmap(), format, &Default::default()).ok()?;
        let (to, make_to) = PictureWrapper::create_picture_and_get_cookie(conn, out.pixmap(), self.argb, &Default::default()).ok()?;
        let scale = conn.render_set_picture_transform(from.picture(), transform).ok()?;
        let filter = conn.render_set_picture_filter(from.picture(), b"bilinear", &[]).ok()?;
        let paint = conn.render_composite(PictOp::SRC, from.picture(), x11rb::NONE, to.picture(), 0, 0, 0, 0, 0, 0, w, h).ok()?;
        let mut data = conn.get_image(ImageFormat::Z_PIXMAP, out.pixmap(), 0, 0, w, h, u32::MAX).ok()?.reply().ok()?.data;
        // The reply above covers all these requests in one round trip.
        for request in [make_out, make_from, make_to, scale, filter, paint] { request.check().ok()?; }
        if data.len() != usize::from(w) * usize::from(h) * 4 { return None; }
        if conn.setup().image_byte_order == ImageOrder::MSB_FIRST {
            for pixel in data.chunks_exact_mut(4) { pixel.reverse(); }
        }
        Some(Bgra { width: w.into(), height: h.into(), data })
    }

    fn pixmap(&self, id: u32) -> Option<PixmapWrapper<&RustConnection>> {
        // A compositor may already have redirected this window. On a plain
        // X server ask for automatic updates of just this client (#4875).
        let conn = &self.conn;
        let pixmap = conn.generate_id().ok()?;
        match conn.composite_name_window_pixmap(id, pixmap).ok()?.check() {
            Ok(()) => {}
            Err(ReplyError::X11Error(e)) if e.error_kind == ErrorKind::Match => {
                // Redirection allocates a full-sized backing store on the server.
                // Do not request one larger than an 8K frame for a hover picture.
                let g = conn.get_geometry(id).ok()?.reply().ok()?;
                if u32::from(g.width) * u32::from(g.height) > 8192 * 4320 { return None; }
                conn.composite_redirect_window(id, Redirect::AUTOMATIC).ok()?.check().ok()?;
                conn.composite_name_window_pixmap(id, pixmap).ok()?.check().ok()?;
            }
            Err(_) => return None,
        }
        Some(PixmapWrapper::for_pixmap(conn, pixmap))
    }
}

// Some clients never publish a PID. An absent property can match only
// another absence, and a malformed property cannot establish ownership.
fn same_owner(owner: &GetPropertyReply, pid: u32) -> bool {
    if owner.type_ == x11rb::NONE { return pid == 0; }
    owner.type_ == u32::from(AtomEnum::CARDINAL) && owner.bytes_after == 0
        && owner.value32().and_then(|mut v| v.next()) == Some(pid)
}

// Native GNOME windows have tagged handles in a mixed XWayland task list.
fn xid(hwnd: isize) -> Option<u32> {
    (1..(1 << 29)).contains(&hwnd).then_some(hwnd as u32)
}

// Render uses signed 16.16 coordinates. Cap the readback even at high DPI.
fn fit(w: u16, h: u16, width: u16) -> Option<(u16, u16)> {
    if w == 0 || h == 0 || width == 0 || w.max(h) > i16::MAX as u16 { return None; }
    let limit = f32::from(width.min(512));
    let scale = (limit / f32::from(w)).min(limit * preview::MAX_PIC_RATIO / f32::from(h)).min(1.);
    let side = |n| (f32::from(n) * scale).round().max(1.) as u16;
    Some((side(w), side(h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_x11_handles_can_name_a_window_pixmap() {
        assert_eq!(xid(0x400020), Some(0x400020));
        for id in [-1, 0, 1 << 29, (1 << 30) + 7, isize::MAX] {
            assert_eq!(xid(id), None);
        }
    }

    #[test]
    fn a_reused_xid_cannot_show_another_process_in_an_old_card() {
        let mut owner = GetPropertyReply::default();
        assert!(same_owner(&owner, 0));
        assert!(!same_owner(&owner, 17));
        owner.type_ = AtomEnum::CARDINAL.into();
        owner.format = 32;
        owner.value = 17u32.to_ne_bytes().to_vec();
        assert!(same_owner(&owner, 17));
        assert!(!same_owner(&owner, 22));
        assert!(!same_owner(&owner, 0));
        owner.format = 8;
        assert!(!same_owner(&owner, 17));
    }

    #[test]
    fn readback_preserves_shape_and_fits_a_card_even_for_large_windows() {
        assert_eq!(fit(3840, 2160, 192), Some((192, 108)));
        assert_eq!(fit(500, 1000, 200), Some((110, 220)));
        assert_eq!(fit(50, 12, 190), Some((50, 12)));
        assert_eq!(fit(8192, 4096, u16::MAX), Some((512, 256)));
        assert_eq!(fit(1, 4000, 100), Some((1, 110)));
        assert_eq!(fit(0, 400, 180), None);
        assert_eq!(fit(640, 480, 0), None);
        assert_eq!(fit(u16::MAX, 400, 180), None);
    }
}
