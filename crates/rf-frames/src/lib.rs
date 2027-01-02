//! The frames of an image sequence, and the readers of OpenEXR files behind them: shared by the Windows app (rf-win shows all of it under
//! its own names) and the macOS app. The Linux app takes `look/frame.rs` alone, with a decoder of its own.
//!
//! The modules keep the paths they have in rf-win (`crate::look::…`, `crate::thumbs::Bgra`), because `look/frame.rs` is compiled in both.

pub mod look;
pub mod thumbs {
    /// Straight-alpha BGRA, top-down rows.
    #[derive(Clone)]
    pub struct Bgra {
        pub width: u32,
        pub height: u32,
        pub data: Vec<u8>,
    }
}
#[cfg(windows)]
pub mod profile;
