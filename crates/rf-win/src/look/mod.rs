//! Hızlı Bakış (QuickLook) için sistem geneli parçalar: tuş süzgeci, kanca, hedef pencere.

pub mod keys;
pub mod target;
pub mod guest;
pub mod hook;
pub mod win;
pub mod decode;
pub(crate) mod avif_rgb;
pub mod pdf;
// (the frames of a sequence and the layers of EXR files: rf-frames has them, for the Mac too)
pub use rf_frames::look::{exr, frame};
