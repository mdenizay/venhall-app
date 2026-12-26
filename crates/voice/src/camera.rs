//! Kamera listesi ve yakalama: macOS'ta AVFoundation, Windows'ta Media Foundation.

use crate::{
    capture::{Capture, Feed},
    types::VoiceError,
};

#[cfg(not(target_os = "macos"))]
#[path = "camera/windows.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "camera/macos.rs"]
mod imp;

#[cfg(not(target_os = "macos"))]
const SIZE: (u32, u32) = (1280, 720);
#[cfg(not(target_os = "macos"))]
const FPS: u32 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDevice {
    pub id: String,
    pub name: String,
}

/// Bağlı kameralar; izin gerektirmez, kamerayı açmaz.
pub async fn cameras() -> Vec<CameraDevice> {
    tokio::task::spawn_blocking(imp::list)
        .await
        .unwrap_or_default()
}

pub(crate) fn start(device: Option<&str>, feed: Feed) -> Result<Box<dyn Capture>, VoiceError> {
    imp::start(device, feed)
}
