//! Ses motoru: LiveKit odası, mikrofon hattı, ekran ve kamera.
//!
//! Tek giriş noktası [`VoiceEngine`]; metotları beklemez, sonuçlar [`VoiceEvent`] olarak gelir.

mod audio;
mod camera;
mod capture;
mod engine;
pub mod permission;
mod screen;
mod session;
#[cfg(test)]
mod tests;
mod types;
mod video;

pub use camera::{CameraDevice, cameras};
pub use engine::VoiceEngine;
pub use screen::{ScreenSource, ScreenSourceId, screen_sources, screen_thumbnail};
pub use types::*;
pub use venhall_dsp::{DEFAULT_SENSITIVITY, Mode};
pub use video::{VideoImage, VideoSlot};
