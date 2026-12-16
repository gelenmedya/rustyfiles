//! Linux stubs for the Windows screen-snip helpers.

pub mod capture {
    use std::time::Duration;

    use rf_core::desktop::geom::Rect;

    use super::frame::Shot;
    use super::geom::{Monitor, Win};

    pub struct Captured {
        pub shot: Shot,
        pub monitors: Vec<Monitor>,
        pub windows: Vec<Win>,
        pub took: Duration,
    }

    pub fn monitors() -> Vec<Monitor> {
        Vec::new()
    }

    pub fn capture_screen() -> Result<(Shot, Vec<Monitor>, Duration), String> {
        Err("screen capture is not available on Linux".to_string())
    }

    pub fn capture_all() -> Result<Captured, String> {
        let (shot, monitors, took) = capture_screen()?;
        Ok(Captured { shot, monitors, windows: Vec::new(), took })
    }

    #[derive(Clone, Debug)]
    pub struct Probe<'a> {
        pub visible: bool,
        pub minimized: bool,
        pub cloaked: bool,
        pub tool_window: bool,
        pub no_activate: bool,
        pub has_title: bool,
        pub class: &'a str,
        pub rect: Rect,
        pub is_cover: bool,
    }

    pub fn accept(p: &Probe) -> bool {
        if !p.visible || p.minimized || p.cloaked || p.is_cover {
            return false;
        }
        if matches!(p.class, "Progman" | "WorkerW") {
            return false;
        }
        if (p.tool_window || p.no_activate) && !p.has_title {
            return false;
        }
        p.rect.width() >= 8 && p.rect.height() >= 8
    }

    pub fn list_windows() -> Vec<Win> {
        Vec::new()
    }
}

pub mod clip {
    use super::encode::Formats;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Format {
        Png,
        DibV5,
        Dib,
    }

    pub trait ClipApi {
        fn open(&mut self) -> Result<(), String>;
        fn empty(&mut self) -> Result<(), String>;
        fn set(&mut self, format: Format, bytes: &[u8]) -> Result<(), String>;
        fn close(&mut self);
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Written {
        All,
        Partly(Vec<Format>),
    }

    pub fn write(api: &mut dyn ClipApi, f: &Formats) -> Result<Written, String> {
        if !f.is_complete() {
            return Err("the picture could not be encoded".to_string());
        }
        api.open()?;
        let result = (|| {
            api.empty()?;
            let mut failed = Vec::new();
            for (format, bytes) in [(Format::Png, &f.png), (Format::DibV5, &f.dibv5), (Format::Dib, &f.dib)] {
                if api.set(format, bytes).is_err() {
                    failed.push(format);
                }
            }
            match failed.len() {
                0 => Ok(Written::All),
                3 => Err("no format could be put on the clipboard".to_string()),
                _ => Ok(Written::Partly(failed)),
            }
        })();
        api.close();
        result
    }

    pub struct SystemClipboard;

    impl SystemClipboard {
        pub fn new() -> Result<SystemClipboard, String> {
            Ok(SystemClipboard)
        }
    }

    impl ClipApi for SystemClipboard {
        fn open(&mut self) -> Result<(), String> {
            Ok(())
        }

        fn empty(&mut self) -> Result<(), String> {
            Ok(())
        }

        fn set(&mut self, _format: Format, _bytes: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn close(&mut self) {}
    }
}

pub mod encode {
    use std::io::Cursor;

    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::{ExtendedColorType, ImageEncoder};

    use super::frame::Frame;

    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;
    const LCS_SRGB: u32 = 0x7352_4742;
    const LCS_GM_IMAGES: u32 = 4;
    const PELS_PER_METRE: i32 = 3780;

    fn put_u16(v: &mut Vec<u8>, x: u16) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    fn put_u32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    fn put_i32(v: &mut Vec<u8>, x: i32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    fn info_header(v: &mut Vec<u8>, size: u32, f: &Frame, bits: u16, compression: u32, image_bytes: u32) {
        put_u32(v, size);
        put_i32(v, f.width as i32);
        put_i32(v, f.height as i32);
        put_u16(v, 1);
        put_u16(v, bits);
        put_u32(v, compression);
        put_u32(v, image_bytes);
        put_i32(v, PELS_PER_METRE);
        put_i32(v, PELS_PER_METRE);
        put_u32(v, 0);
        put_u32(v, 0);
    }

    pub fn dib(f: &Frame) -> Vec<u8> {
        if !f.is_consistent() {
            return Vec::new();
        }
        let (w, h) = (f.width as usize, f.height as usize);
        let stride = (w * 3).div_ceil(4) * 4;
        let mut v = Vec::with_capacity(40 + stride * h);
        info_header(&mut v, 40, f, 24, BI_RGB, (stride * h) as u32);
        for y in (0..h).rev() {
            let row = &f.bgra[y * w * 4..(y + 1) * w * 4];
            for px in row.as_chunks::<4>().0 {
                v.extend_from_slice(&px[..3]);
            }
            v.resize(v.len() + (stride - w * 3), 0);
        }
        v
    }

    pub fn dibv5(f: &Frame) -> Vec<u8> {
        if !f.is_consistent() {
            return Vec::new();
        }
        let (w, h) = (f.width as usize, f.height as usize);
        let mut v = Vec::with_capacity(124 + w * h * 4);
        info_header(&mut v, 124, f, 32, BI_BITFIELDS, (w * h * 4) as u32);
        put_u32(&mut v, 0x00FF_0000);
        put_u32(&mut v, 0x0000_FF00);
        put_u32(&mut v, 0x0000_00FF);
        put_u32(&mut v, 0xFF00_0000);
        put_u32(&mut v, LCS_SRGB);
        v.extend_from_slice(&[0u8; 36]);
        put_u32(&mut v, 0);
        put_u32(&mut v, 0);
        put_u32(&mut v, 0);
        put_u32(&mut v, LCS_GM_IMAGES);
        put_u32(&mut v, 0);
        put_u32(&mut v, 0);
        put_u32(&mut v, 0);
        for y in (0..h).rev() {
            v.extend_from_slice(&f.bgra[y * w * 4..(y + 1) * w * 4]);
        }
        v
    }

    pub fn png(f: &Frame) -> Vec<u8> {
        if !f.is_consistent() {
            return Vec::new();
        }
        let mut rgb = Vec::with_capacity(f.bgra.len() / 4 * 3);
        for px in f.bgra.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        let mut out = Cursor::new(Vec::with_capacity(rgb.len() / 3));
        let enc = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
        if enc.write_image(&rgb, f.width, f.height, ExtendedColorType::Rgb8).is_err() {
            return Vec::new();
        }
        out.into_inner()
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Formats {
        pub dib: Vec<u8>,
        pub dibv5: Vec<u8>,
        pub png: Vec<u8>,
    }

    impl Formats {
        pub fn of(f: &Frame) -> Formats {
            Formats { dib: dib(f), dibv5: dibv5(f), png: png(f) }
        }

        pub fn is_complete(&self) -> bool {
            !self.dib.is_empty() && !self.dibv5.is_empty() && !self.png.is_empty()
        }
    }
}

pub mod escape {
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Verdict {
        pub swallow: bool,
        pub press: bool,
    }

    const PASS: Verdict = Verdict { swallow: false, press: false };

    #[derive(Clone, Copy, Debug)]
    pub struct EscState {
        seen_up: bool,
        down_taken: bool,
    }

    impl EscState {
        pub fn new(down_now: bool) -> EscState {
            EscState { seen_up: !down_now, down_taken: false }
        }

        pub fn on_key(&mut self, down: bool, plain: bool) -> Verdict {
            if !plain {
                return PASS;
            }
            if down {
                if !self.seen_up {
                    return PASS;
                }
                let first = !self.down_taken;
                self.down_taken = true;
                Verdict { swallow: true, press: first }
            } else {
                self.seen_up = true;
                let ours = std::mem::take(&mut self.down_taken);
                Verdict { swallow: ours, press: false }
            }
        }
    }

    static PRESSED: AtomicBool = AtomicBool::new(false);

    pub fn active() -> bool {
        false
    }

    pub fn take_pressed() -> bool {
        PRESSED.swap(false, Ordering::AcqRel)
    }

    pub struct EscapeGrab;

    impl EscapeGrab {
        pub fn start() -> Option<EscapeGrab> {
            None
        }
    }
}

pub mod frame {
    use rf_core::desktop::geom::Rect;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Frame {
        pub width: u32,
        pub height: u32,
        pub bgra: Vec<u8>,
    }

    impl Frame {
        pub fn filled(width: u32, height: u32, bgra: [u8; 4]) -> Frame {
            let mut v = Vec::with_capacity(width as usize * height as usize * 4);
            for _ in 0..width as usize * height as usize {
                v.extend_from_slice(&bgra);
            }
            Frame { width, height, bgra: v }
        }

        pub fn is_consistent(&self) -> bool {
            self.bgra.len() == self.width as usize * self.height as usize * 4 && self.width > 0 && self.height > 0
        }

        pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
            let i = (y as usize * self.width as usize + x as usize) * 4;
            [self.bgra[i], self.bgra[i + 1], self.bgra[i + 2], self.bgra[i + 3]]
        }
    }

    #[derive(Clone, Debug, Default)]
    pub struct Shot {
        pub parts: Vec<(Rect, Frame)>,
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Part<'a> {
        pub rect: Rect,
        pub width: u32,
        pub height: u32,
        pub bgra: &'a [u8],
    }

    impl Part<'_> {
        fn is_consistent(&self) -> bool {
            self.width > 0
                && self.height > 0
                && self.bgra.len() == self.width as usize * self.height as usize * 4
                && self.width as i32 == self.rect.width()
                && self.height as i32 == self.rect.height()
        }
    }

    pub fn crop_parts(parts: &[Part<'_>], region: Rect) -> Option<Frame> {
        if region.is_empty() || parts.iter().any(|p| !p.is_consistent()) {
            return None;
        }
        let w = region.width() as usize;
        let mut out = Frame::filled(region.width() as u32, region.height() as u32, [0, 0, 0, 255]);
        for p in parts {
            let cut = p.rect.intersect(&region);
            if cut.is_empty() {
                continue;
            }
            let run = cut.width() as usize * 4;
            for y in cut.top..cut.bottom {
                let src = ((y - p.rect.top) as usize * p.width as usize + (cut.left - p.rect.left) as usize) * 4;
                let dst = ((y - region.top) as usize * w + (cut.left - region.left) as usize) * 4;
                out.bgra[dst..dst + run].copy_from_slice(&p.bgra[src..src + run]);
            }
        }
        Some(out)
    }

    impl Shot {
        pub fn crop(&self, region: Rect) -> Option<Frame> {
            let parts: Vec<Part<'_>> = self.parts.iter().map(|(rect, f)| Part { rect: *rect, width: f.width, height: f.height, bgra: &f.bgra }).collect();
            crop_parts(&parts, region)
        }
    }
}

pub mod geom {
    use rf_core::desktop::geom::Rect;

    pub const DRAG_MIN_PX: i32 = 4;

    pub type Pt = (i32, i32);

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Monitor {
        pub rect: Rect,
        pub scale: f32,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Win {
        pub hwnd: isize,
        pub rect: Rect,
    }

    pub fn to_screen(m: &Monitor, local: (f32, f32)) -> Pt {
        let s = if m.scale.is_finite() && m.scale > 0.0 { m.scale } else { 1.0 };
        (m.rect.left + (local.0 * s).round() as i32, m.rect.top + (local.1 * s).round() as i32)
    }

    pub fn to_local(m: &Monitor, r: Rect) -> (f32, f32, f32, f32) {
        let s = if m.scale.is_finite() && m.scale > 0.0 { m.scale } else { 1.0 };
        ((r.left - m.rect.left) as f32 / s, (r.top - m.rect.top) as f32 / s, r.width() as f32 / s, r.height() as f32 / s)
    }

    pub fn is_drag(a: Pt, b: Pt) -> bool {
        (b.0 - a.0).abs() >= DRAG_MIN_PX || (b.1 - a.1).abs() >= DRAG_MIN_PX
    }

    pub fn region(a: Pt, b: Pt, limit: &Rect) -> Option<Rect> {
        let r = Rect::new(a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)).intersect(limit);
        (!r.is_empty()).then_some(r)
    }

    pub fn region_of_drag(a: Pt, b: Pt, limit: &Rect) -> Option<Rect> {
        if !is_drag(a, b) {
            return None;
        }
        region(a, b, limit)
    }

    pub fn monitor_at(p: Pt, monitors: &[Monitor]) -> Option<usize> {
        monitors.iter().position(|m| m.rect.contains(p.0, p.1))
    }

    pub fn nearest_monitor(p: Pt, monitors: &[Monitor]) -> Option<usize> {
        if let Some(i) = monitor_at(p, monitors) {
            return Some(i);
        }
        let dist = |r: &Rect| {
            let dx = (r.left - p.0).max(0).max(p.0 - (r.right - 1)) as i64;
            let dy = (r.top - p.1).max(0).max(p.1 - (r.bottom - 1)) as i64;
            dx * dx + dy * dy
        };
        monitors.iter().enumerate().min_by_key(|(_, m)| dist(&m.rect)).map(|(i, _)| i)
    }

    pub fn virtual_screen(monitors: &[Monitor]) -> Rect {
        monitors.iter().fold(Rect::default(), |acc, m| acc.union(&m.rect))
    }

    pub fn window_at(p: Pt, windows: &[Win], limit: &Rect) -> Option<usize> {
        windows.iter().position(|w| w.rect.intersect(limit).contains(p.0, p.1))
    }

    pub fn window_region(w: &Win, limit: &Rect) -> Option<Rect> {
        let r = w.rect.intersect(limit);
        (!r.is_empty()).then_some(r)
    }
}

pub mod model {
    use rf_core::desktop::geom::Rect;

    use super::geom::{self, Monitor, Pt, Win};

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum Mode {
        #[default]
        Region,
        Window,
        Screen,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Outcome {
        Pending,
        Cancel,
        Take(Rect),
    }

    #[derive(Clone, Debug)]
    pub struct Model {
        mode: Mode,
        monitors: Vec<Monitor>,
        windows: Vec<Win>,
        limit: Rect,
        pointer: Option<Pt>,
        drag_from: Option<Pt>,
    }

    impl Model {
        pub fn new(monitors: Vec<Monitor>, windows: Vec<Win>) -> Model {
            let limit = geom::virtual_screen(&monitors);
            Model { mode: Mode::Region, monitors, windows, limit, pointer: None, drag_from: None }
        }

        pub fn mode(&self) -> Mode {
            self.mode
        }

        pub fn monitors(&self) -> &[Monitor] {
            &self.monitors
        }

        pub fn limit(&self) -> Rect {
            self.limit
        }

        pub fn pointer(&self) -> Option<Pt> {
            self.pointer
        }

        pub fn set_mode(&mut self, mode: Mode) {
            self.mode = mode;
            self.drag_from = None;
        }

        pub fn pointer_moved(&mut self, p: Pt) {
            self.pointer = Some(p);
        }

        pub fn press(&mut self, p: Pt) {
            self.pointer = Some(p);
            if self.mode == Mode::Region {
                self.drag_from = Some(p);
            }
        }

        pub fn release(&mut self, p: Pt) -> Outcome {
            self.pointer = Some(p);
            match self.mode {
                Mode::Region => match self.drag_from.take() {
                    Some(from) => geom::region_of_drag(from, p, &self.limit).map_or(Outcome::Pending, Outcome::Take),
                    None => Outcome::Pending,
                },
                Mode::Window => self.window_under(p).map_or(Outcome::Pending, Outcome::Take),
                Mode::Screen => self.screen_under(p).map_or(Outcome::Pending, Outcome::Take),
            }
        }

        pub fn cancel(&mut self) -> Outcome {
            self.drag_from = None;
            Outcome::Cancel
        }

        pub fn dragging(&self) -> bool {
            self.drag_from.is_some()
        }

        fn window_under(&self, p: Pt) -> Option<Rect> {
            let i = geom::window_at(p, &self.windows, &self.limit)?;
            geom::window_region(&self.windows[i], &self.limit)
        }

        fn screen_under(&self, p: Pt) -> Option<Rect> {
            geom::nearest_monitor(p, &self.monitors).map(|i| self.monitors[i].rect)
        }

        pub fn highlight(&self) -> Option<Rect> {
            let p = self.pointer?;
            match self.mode {
                Mode::Region => {
                    let from = self.drag_from?;
                    geom::region_of_drag(from, p, &self.limit)
                }
                Mode::Window => self.window_under(p),
                Mode::Screen => self.screen_under(p),
            }
        }

        pub fn size_label(&self) -> Option<(i32, i32)> {
            self.highlight().map(|r| (r.width(), r.height()))
        }
    }

    pub fn label_place(target: Rect, label: (i32, i32), limit: &Rect) -> Pt {
        const GAP: i32 = 8;
        let (w, h) = label;
        let x = target.left.min(limit.right - w).max(limit.left);
        let below = target.bottom + GAP;
        let above = target.top - GAP - h;
        let y = if below + h <= limit.bottom {
            below
        } else if above >= limit.top {
            above
        } else {
            (target.bottom - GAP - h).max(limit.top)
        };
        (x, y)
    }
}

pub mod place {
    use rf_core::desktop::geom::Rect;

    const MA_NOACTIVATE: isize = 3;
    const WM_MOUSEACTIVATE: u32 = 0x0021;

    pub fn is_ours(_hwnd: isize) -> bool {
        false
    }

    pub fn guarded_rect(want: Option<Rect>, moves: bool, sizes: bool, asked: Rect) -> Option<Rect> {
        let want = want?;
        ((moves || sizes) && asked != want).then_some(want)
    }

    pub fn no_activate_reply(msg: u32) -> Option<isize> {
        (msg == WM_MOUSEACTIVATE).then_some(MA_NOACTIVATE)
    }

    pub const OVERLAY_STYLE: u32 = 0x8000_0000 | 0x0400_0000 | 0x0200_0000;

    pub fn overlay_ex_style(ex: u32) -> u32 {
        (ex | 0x0000_0080 | 0x0800_0000) & !0x0004_0000
    }

    pub fn prepare(_hwnd: isize) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn place(_hwnd: isize, _monitor: Rect) -> bool {
        false
    }

    pub fn prepare_small(_hwnd: isize) -> bool {
        false
    }

    pub fn foreground() -> isize {
        0
    }

    pub fn screen_signature() -> [i32; 5] {
        [0, 0, 0, 0, 0]
    }

    pub fn cursor() -> Option<(i32, i32)> {
        None
    }

    pub fn escape_down() -> bool {
        false
    }

    pub fn rect_of(_hwnd: isize) -> Option<Rect> {
        None
    }

    pub fn place_small(_hwnd: isize, _r: Rect) -> bool {
        false
    }
}

pub mod save {
    use std::io::Write as _;
    use std::path::{Path, PathBuf};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct LocalTime {
        pub year: u16,
        pub month: u16,
        pub day: u16,
        pub hour: u16,
        pub minute: u16,
        pub second: u16,
    }

    pub fn file_name(stem: &str, t: &LocalTime) -> String {
        format!("{stem} {:04}-{:02}-{:02} {:02}{:02}{:02}.png", t.year, t.month, t.day, t.hour, t.minute, t.second)
    }

    pub fn numbered(name: &str, n: u32) -> String {
        if n <= 1 {
            return name.to_string();
        }
        match name.rsplit_once('.') {
            Some((stem, ext)) => format!("{stem} ({n}).{ext}"),
            None => format!("{name} ({n})"),
        }
    }

    const TRIES: u32 = 200;

    pub fn save_png(dir: &Path, png: &[u8], stem: &str, t: &LocalTime) -> std::io::Result<PathBuf> {
        if png.is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "no picture"));
        }
        std::fs::create_dir_all(dir)?;
        let base = file_name(stem, t);
        for n in 1..=TRIES {
            let path = dir.join(numbered(&base, n));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    if let Err(e) = f.write_all(png).and_then(|()| f.flush()) {
                        drop(f);
                        let _ = std::fs::remove_file(&path);
                        return Err(e);
                    }
                    return Ok(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free name"))
    }

    pub fn screenshots_dir() -> Option<PathBuf> {
        None
    }

    pub fn local_time() -> LocalTime {
        LocalTime { year: 2026, month: 1, day: 1, hour: 0, minute: 0, second: 0 }
    }
}
