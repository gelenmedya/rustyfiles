pub const ARG: &str = "--cursor-blur";
pub const MAX_COPIES: usize = 100;
pub const MAX_BOX: i32 = 1024;
pub const MAX_LENGTH: u8 = 150;
pub const MIN_LENGTH: u8 = 10;
pub const HEAD_STRENGTH: f32 = 0.95;
pub const HEAD_SPAN: f32 = 0.35;
pub const SHAKE_SCALE: f32 = 3.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    pub opacity: u8,
    pub length: u8,
    pub min_speed: u8,
    pub hide: bool,
    pub hide_speed: u8,
    pub blur: bool,
    pub shake: bool,
}

impl Default for Params {
    fn default() -> Self {
        Params { opacity: 50, length: 25, min_speed: 29, hide: true, hide_speed: 30, blur: true, shake: false }
    }
}

impl Params {
    pub fn line(&self) -> String {
        format!(
            "opacity={} length={} minspeed={} hide={} hidespeed={} blur={} shake={}",
            self.opacity,
            self.length,
            self.min_speed,
            u8::from(self.hide),
            self.hide_speed,
            u8::from(self.blur),
            u8::from(self.shake)
        )
    }

    pub fn parse(line: &str, base: Params) -> Params {
        let mut p = base;
        for word in line.split_whitespace() {
            let Some((key, value)) = word.split_once('=') else { continue };
            let Ok(n) = value.trim().parse::<u32>() else { continue };
            let n = n.min(255) as u8;
            match key {
                "opacity" => p.opacity = n.min(100),
                "length" => p.length = n.clamp(MIN_LENGTH, MAX_LENGTH),
                "minspeed" => p.min_speed = n.min(200),
                "hide" => p.hide = n != 0,
                "hidespeed" => p.hide_speed = n.clamp(10, 120),
                "blur" => p.blur = n != 0,
                "shake" => p.shake = n != 0,
                _ => {}
            }
        }
        p
    }
}

pub fn threshold_px_per_s(cm_per_s: f32, dpi: u32) -> f32 {
    cm_per_s / 2.54 * dpi.max(1) as f32
}

pub struct Trail {
    _private: (),
}

impl Default for Trail {
    fn default() -> Self {
        Trail { _private: () }
    }
}

impl Trail {
    pub fn reset(&mut self) {}
    pub fn step(&mut self, _pos: (i32, i32), _dt: f32, _threshold: f32, _length: u8) -> bool { false }
    pub fn visible(&self) -> bool { false }
    pub fn still(&self) -> bool { false }
    pub fn fade(&self) -> f32 { 0.0 }
    pub fn window_speed(&self) -> f32 { 0.0 }
    pub fn hide_wanted(&self, _hidden: bool, _threshold: f32) -> bool { false }
    pub fn arc(&self) -> f32 { 0.0 }
    pub fn copies(&self, _window: f32, _cover: f32, _peak: f32, _head: f32, _max: usize, out: &mut Vec<Ghost>) {
        out.clear();
    }
}

pub fn strength_at(age: f32) -> f32 {
    let a = age.clamp(0.0, 1.0);
    1.0 - a * a
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ghost {
    pub x: f32,
    pub y: f32,
    pub a: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub x: i32,
    pub y: i32,
    pub alpha: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoxRect {
    pub left: i32,
    pub top: i32,
    pub w: i32,
    pub h: i32,
}

pub struct Shake {
    _private: (),
}

impl Default for Shake {
    fn default() -> Self {
        Shake { _private: () }
    }
}

impl Shake {
    pub fn reset(&mut self) {}
    pub fn step(&mut self, _pos: (i32, i32), _dt: f32, _dpi: u32) -> bool { false }
}

pub struct Grow {
    _private: (),
}

impl Default for Grow {
    fn default() -> Self {
        Grow { _private: () }
    }
}

impl Grow {
    pub fn step(&mut self, _dt: f32, _shaking: bool) -> f32 { 1.0 }
    pub fn active(&self) -> bool { false }
}

pub fn resample(_src: &CursorImage, _f: f32, _out: &mut CursorImage) {}

#[derive(Clone, Debug, Default)]
pub struct CursorImage {
    pub w: usize,
    pub h: usize,
    pub hot_x: i32,
    pub hot_y: i32,
    pub px: Vec<u32>,
}

impl CursorImage {
    pub fn cropped(self) -> CursorImage {
        self
    }
}

pub fn layout(_copies: &[Ghost], _img: &CursorImage, _cap: i32, _strength: f32, out: &mut Vec<Placed>) -> Option<BoxRect> {
    out.clear();
    None
}

pub fn render(_dst: &mut [u32], _stride: usize, _w: usize, _h: usize, _img: &CursorImage, _copies: &[Placed]) {}

pub fn from_two_backgrounds(_black: &[u32], _white: &[u32], _out: &mut [u32]) {}

pub fn restore_if_hidden() {}

pub fn helper_main() -> i32 {
    0
}
