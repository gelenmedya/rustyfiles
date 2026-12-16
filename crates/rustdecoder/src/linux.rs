//! Linux stand-ins for the GPU video engine (D3D11 video decode and its window).
//!
//! The container and bitstream parsers compile everywhere; the decoder, window and converter
//! only exist on Windows today. These types keep the shared code (DirectLook's rustdecoder
//! route, the thumbnail helper) compiling on Linux; opening a video fails cleanly and the
//! callers fall back to the routes that work there.
#![cfg(target_os = "linux")]

use crate::{Error, Result};

pub mod decoder {
    use super::*;

    #[derive(Debug, Clone)]
    pub struct Frame {
        pub index: u32,
        pub poc: i32,
        pub pts: i64,
        pub width: u32,
        pub height: u32,
        pub bit_depth: u8,
    }

    #[derive(Debug, Clone, Default)]
    pub struct StreamInfo {
        pub width: u32,
        pub height: u32,
        pub bit_depth: u8,
        pub frame_count: usize,
        pub frame_rate: f64,
        pub timescale: u32,
        pub rotation: u16,
        pub vui: crate::hevc::Vui,
        pub display: (u32, u32),
    }

    #[derive(Debug, Clone, Copy, Default)]
    pub struct Gpu {
        pub device: super::present::ID3D11Device,
        pub context: super::present::ID3D11DeviceContext,
    }

    #[derive(Debug, Clone, Default)]
    pub struct HevcDecoder {
        info: StreamInfo,
        gpu: Gpu,
    }
    impl HevcDecoder {
        pub fn open(_path: &std::path::Path) -> Result<Self> {
            Err(Error::Unsupported("video decoding is not available on Linux yet"))
        }
        pub fn info(&self) -> &StreamInfo {
            &self.info
        }
        pub fn gpu(&self) -> &Gpu {
            &self.gpu
        }
        pub fn next_frame(&mut self) -> Result<Option<Frame>> {
            Ok(None)
        }
    }
}

pub mod video {
    use super::*;

    pub struct VideoDecoder {
        info: decoder::StreamInfo,
        gpu: decoder::Gpu,
    }
    impl VideoDecoder {
        pub fn open(_path: &std::path::Path) -> Result<Self> {
            Err(Error::Unsupported("video decoding is not available on Linux yet"))
        }
        pub fn codec_name(&self) -> &'static str {
            "none"
        }
        pub fn info(&self) -> &decoder::StreamInfo {
            &self.info
        }
        pub fn gpu(&self) -> &decoder::Gpu {
            &self.gpu
        }
        pub fn adapter(&self) -> &str {
            "none"
        }
        pub fn wait_idle(&mut self) -> Result<()> {
            Ok(())
        }
        pub fn next_frame(&mut self) -> Result<Option<decoder::Frame>> {
            Ok(None)
        }
    }
}

pub mod present {
    pub use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D};
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum Matrix {
        #[default]
        Bt709,
        Bt601,
        Bt2020,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum Transfer {
        #[default]
        Sdr,
        Pq,
        Hlg,
    }

    #[derive(Debug, Clone, Default)]
    pub struct Colorimetry {
        pub matrix: Matrix,
        pub full_range: bool,
        pub transfer: Transfer,
        pub bt2020_primaries: bool,
    }
    impl Colorimetry {
        pub fn from_vui(_vui: &crate::hevc::Vui, _width: u32, _height: u32) -> Self {
            Colorimetry::default()
        }
        pub fn bt709() -> Self {
            Colorimetry::default()
        }
    }

    #[derive(Debug, Clone, Default)]
    pub struct Source {
        pub texture: ID3D11Texture2D,
        pub slice: u32,
        pub left: u32,
        pub top: u32,
        pub width: u32,
        pub height: u32,
        pub bit_depth: u8,
    }
    impl Source {
        pub fn from_frame(f: &super::decoder::Frame) -> Self {
            Source { width: f.width, height: f.height, bit_depth: f.bit_depth, ..Default::default() }
        }
    }

    #[derive(Debug, Clone, Default)]
    pub struct Params {
        pub colour: Colorimetry,
        pub rotation: u16,
        pub flip: bool,
    }

    pub fn rotated_size(w: u32, h: u32, rotation: u16) -> (u32, u32) {
        if rotation == 90 || rotation == 270 { (h, w) } else { (w, h) }
    }

    pub fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
        let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64).min(1.0);
        (((w as f64 * scale).round() as u32).max(1), ((h as f64 * scale).round() as u32).max(1))
    }

    pub struct Converter;
    impl Converter {
        pub fn new(_device: &ID3D11Device, _context: &ID3D11DeviceContext) -> Result<Self> {
            Err(Error::Unsupported("GPU conversion is not available on Linux yet"))
        }
        pub fn thumbnail(&mut self, _src: &Source, _params: &Params, _max_side: u32) -> Result<(u32, u32, Vec<u8>)> {
            Err(Error::Unsupported("GPU conversion is not available on Linux yet"))
        }
    }
}

pub mod window {
    use super::*;

    #[derive(Debug, Clone)]
    pub enum Placement {
        TopLevel { title: String, width: u32, height: u32 },
        Popup { owner: isize, x: i32, y: i32, width: u32, height: u32 },
        Child { parent: isize, x: i32, y: i32, width: u32, height: u32 },
        Existing(isize),
    }

    #[derive(Debug, Clone)]
    pub struct WindowOptions {
        pub background: [f32; 4],
        pub audio: bool,
        pub muted: bool,
        pub volume: f32,
        pub looping: bool,
        pub autoplay: bool,
        pub visible: bool,
        pub ring: usize,
    }
    impl Default for WindowOptions {
        fn default() -> Self {
            WindowOptions { background: [0.0, 0.0, 0.0, 1.0], audio: true, muted: false, volume: 1.0, looping: false, autoplay: true, visible: true, ring: 6 }
        }
    }

    #[derive(Debug, Clone, Default)]
    pub struct WindowState {
        pub playing: bool,
        pub ended: bool,
        pub position: f64,
        pub duration: f64,
        pub picture: Option<f64>,
        pub audio_position: Option<f64>,
        pub has_audio: bool,
        pub audio_note: String,
        pub presented: u64,
        pub shown: u64,
        pub dropped: u64,
        pub late: u64,
        pub size: (u32, u32),
        pub video_size: (u32, u32),
        pub codec: &'static str,
        pub volume: f32,
        pub muted: bool,
        pub error: Option<String>,
        pub closed: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WindowEvent {
        Click,
        DoubleClick,
        Wheel(i32),
        MouseMove,
        Leave,
        Closed,
    }

    pub struct VideoWindow {
        state: WindowState,
    }
    impl VideoWindow {
        pub fn open(_path: &std::path::Path, _place: Placement, _opts: WindowOptions) -> Result<VideoWindow> {
            Err(Error::Unsupported("video playback is not available on Linux yet"))
        }
        pub fn hwnd(&self) -> isize {
            0
        }
        pub fn play(&self) {}
        pub fn pause(&self) {}
        pub fn toggle(&self) {}
        pub fn seek(&self, _t: f64) {}
        pub fn seek_fraction(&self, _f: f64) {}
        pub fn set_volume(&self, _v: f32) {}
        pub fn set_muted(&self, _m: bool) {}
        pub fn set_looping(&self, _l: bool) {}
        pub fn set_background(&self, _rgba: [f32; 4]) {}
        pub fn redraw(&self) {}
        pub fn state(&self) -> WindowState {
            self.state.clone()
        }
        pub fn take_events(&self) -> Vec<WindowEvent> {
            Vec::new()
        }
        pub fn set_rect(&self, _x: i32, _y: i32, _width: u32, _height: u32) {}
        pub fn set_visible(&self, _visible: bool) {}
    }
}

pub use decoder::StreamInfo;
pub use video::VideoDecoder;
