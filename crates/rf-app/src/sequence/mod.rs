//! Plays an image sequence (the numbered frames of a render) as the film it is, in DirectLook and in the preview pane.
//!
//! `rf_core::frames` says which files belong together, `timeline` lays them out with their holes, `reader` reads them ahead on
//! threads, `clock` says when the next one is due, `route` which one that is, `channel` makes one channel of a frame, `player` holds it
//! together and `bar` draws the controls.

pub mod bar;
mod channel;
mod clock;
pub mod player;
pub mod reader;
mod route;
#[cfg(test)]
mod tests;
pub mod timeline;
