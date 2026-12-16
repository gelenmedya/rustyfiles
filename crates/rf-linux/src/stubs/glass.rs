#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureMode {
    #[default]
    Off,
    Session,
    Affinity,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum GlassState {
    #[default]
    Off,
    Starting,
    Running,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub opacity: f32,
    pub dy: f32,
    pub blur: f32,
}

impl Shadow {
    pub const SOFT: Shadow = Shadow { opacity: 0.26, dy: 4.0, blur: 22.0 };

    pub fn sanitized(self) -> Option<Shadow> {
        let ok = self.opacity.is_finite() && self.dy.is_finite() && self.blur.is_finite();
        (ok && self.opacity > 0.0 && self.blur > 0.0).then_some(Shadow { opacity: self.opacity.min(1.0), ..self })
    }

    pub fn alpha(&self, d: f32) -> f32 {
        let t = (d / self.blur.max(0.01)).clamp(0.0, 1.0);
        self.opacity * (1.0 - t * t * (3.0 - 2.0 * t))
    }

    pub fn reach(&self) -> f32 {
        self.blur + self.dy.abs()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassOptions {
    pub dark: bool,
    pub radius_px: Option<f32>,
    pub cut_corners: bool,
    pub shape: Option<[f32; 4]>,
    pub shadow: Option<Shadow>,
}

impl GlassOptions {
    pub const fn window(dark: bool) -> GlassOptions {
        GlassOptions { dark, radius_px: None, cut_corners: false, shape: None, shadow: None }
    }

    pub fn sanitized(self) -> GlassOptions {
        let radius_px = match self.radius_px {
            Some(r) if !r.is_finite() => None,
            Some(r) => Some(r.max(0.0)),
            None => None,
        };
        let shape = self.shape.map(|s| if s.iter().all(|v| v.is_finite()) { [s[0], s[1], s[2].max(0.0), s[3].max(0.0)] } else { [0.0; 4] });
        let shadow = self.shadow.and_then(Shadow::sanitized);
        GlassOptions { radius_px, shape, shadow, ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassEffects {
    pub rim_edges: [f32; 4],
    pub clip_rect: Option<[f32; 4]>,
    pub opacity: f32,
    pub acrylic: f32,
    pub blur_under: f32,
    pub blur_under_dark: f32,
}

impl Default for GlassEffects {
    fn default() -> Self {
        Self { rim_edges: [1.0; 4], clip_rect: None, opacity: 1.0, acrylic: 0.0, blur_under: 0.0, blur_under_dark: 0.0 }
    }
}

impl GlassEffects {
    pub fn sanitized(self) -> Self {
        let rim_edges = self.rim_edges.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 });
        let clip_rect = self.clip_rect.filter(|c| c.iter().all(|v| v.is_finite())).map(|c| [c[0].max(0.0), c[1].max(0.0), c[2].max(0.0), c[3].max(0.0)]);
        let opacity = if self.opacity.is_finite() { self.opacity.clamp(0.0, 1.0) } else { 1.0 };
        let acrylic = if self.acrylic.is_finite() { self.acrylic.clamp(0.0, 1.0) } else { 0.0 };
        let blur_under = if self.blur_under.is_finite() { self.blur_under.clamp(0.0, 1.0) } else { 0.0 };
        let blur_under_dark = if blur_under > 0.0 && self.blur_under_dark.is_finite() {
            self.blur_under_dark.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self { rim_edges, clip_rect, opacity, acrylic, blur_under, blur_under_dark }
    }
}

pub const MAX_LENSES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LookParams {
    pub frost: f32,
    pub tint: f32,
    pub refraction: f32,
    pub saturation: f32,
}

impl LookParams {
    pub const DEFAULT: Self = Self { frost: 52.0, tint: 50.0, refraction: 67.0, saturation: 62.0 };

    pub fn clamped(self) -> LookParams {
        let c = |v: f32, d: f32| if v.is_nan() { d } else { v.clamp(0.0, 100.0) };
        LookParams {
            frost: c(self.frost, Self::DEFAULT.frost),
            tint: c(self.tint, Self::DEFAULT.tint),
            refraction: c(self.refraction, Self::DEFAULT.refraction),
            saturation: c(self.saturation, Self::DEFAULT.saturation),
        }
    }
}

impl Default for LookParams {
    fn default() -> LookParams {
        LookParams::DEFAULT
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LensSpec {
    pub key: u64,
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub radius: f32,
}

pub fn capture_mode() -> CaptureMode { CaptureMode::Off }
pub fn state(_hwnd: isize) -> GlassState { GlassState::Off }
pub fn attach(_hwnd: isize, _dark: bool) -> bool { false }
pub fn attach_with(_hwnd: isize, _opts: GlassOptions) -> bool { false }
pub fn detach(_hwnd: isize) {}
pub fn set_dark(_hwnd: isize, _dark: bool) {}
pub fn set_options(_hwnd: isize, _opts: GlassOptions) {}
pub fn set_effects(_hwnd: isize, _effects: GlassEffects) {}
pub fn set_lens(_hwnd: isize, _slot: u8, _lens: Option<LensSpec>, _animate: bool) {}
pub fn set_look(_look: LookParams) {}
pub fn look() -> LookParams { LookParams::DEFAULT }
pub fn shown(_hwnd: isize) {}
pub fn set_flat_maximized(_on: bool) {}
pub fn set_tint_opacity_override(_opacity: Option<f32>) {}
pub fn set_freeze_when_behind(_on: bool) {}
pub fn freeze_when_behind() -> bool { false }
pub fn pointer_over(_hwnd: isize) {}
pub fn set_freezable(_hwnd: isize, _on: bool) {}
pub fn any_active() -> bool { false }
pub fn exclude_from_capture(_hwnd: isize, _on: bool) {}
pub fn set_rim_cap(_hwnd: isize, _cap: Option<f32>) {}
pub fn present_seq(_hwnd: isize) -> u64 { 0 }
pub fn lift_leftover_exclusion(_hwnd: isize) {}
pub fn backdrop_luma(_hwnd: isize) -> Option<f32> { None }
