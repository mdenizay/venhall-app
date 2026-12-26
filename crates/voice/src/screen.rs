//! Ekran ve pencere listesi ile yakalama. Sistem sesi paylaşılmaz (şimdilik kapsam dışı).

use std::{fmt, str::FromStr};

use crate::{
    capture::{Capture, Feed},
    types::VoiceError,
    video::VideoImage,
};

#[cfg(not(target_os = "macos"))]
#[path = "screen/desktop.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "screen/macos.rs"]
mod imp;

/// Paylaşılan görüntünün üst sınırı.
const MAX_SIZE: (f64, f64) = (1920.0, 1080.0);
const FPS: i32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenSourceId {
    Display(u64),
    Window(u64),
}

/// `display:1`, `window:42`; arayüz kimliği metin olarak taşıyabilsin.
impl fmt::Display for ScreenSourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Display(id) => write!(f, "display:{id}"),
            Self::Window(id) => write!(f, "window:{id}"),
        }
    }
}

impl FromStr for ScreenSourceId {
    type Err = VoiceError;

    fn from_str(text: &str) -> Result<Self, VoiceError> {
        text.split_once(':')
            .and_then(|(kind, id)| {
                let id = id.parse().ok()?;
                match kind {
                    "display" => Some(Self::Display(id)),
                    "window" => Some(Self::Window(id)),
                    _ => None,
                }
            })
            .ok_or(VoiceError::ScreenSourceGone)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSource {
    pub id: ScreenSourceId,
    /// Pencere başlığı; ekranlarda boş olabilir, arayüz sıra numarasıyla adlandırır.
    pub title: String,
    /// Pencerenin uygulaması; Windows'ta bilinmiyor.
    pub app: Option<String>,
}

/// Paylaşılabilecek ekranlar ve pencereler (tokio içinde çağrılmalı). İzin yoksa pencere açmadan
/// [`VoiceError::ScreenPermissionDenied`] döner; sormak için [`crate::permission::request_screen`].
pub async fn screen_sources() -> Result<Vec<ScreenSource>, VoiceError> {
    blocking(imp::sources).await
}

/// Kaynağın küçük resmi; macOS 14 ve sonrası, diğerlerinde `None`.
pub async fn screen_thumbnail(id: ScreenSourceId, max: (u32, u32)) -> Option<VideoImage> {
    let max = (f64::from(max.0), f64::from(max.1));
    blocking(move || imp::thumbnail(id, max)).await.ok()?
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> Result<T, VoiceError> + Send + 'static,
) -> Result<T, VoiceError> {
    tokio::task::spawn_blocking(run)
        .await
        .unwrap_or_else(|_| Err(VoiceError::ScreenFailed("capture thread failed".into())))
}

pub(crate) fn start(id: ScreenSourceId, feed: Feed) -> Result<Box<dyn Capture>, VoiceError> {
    imp::start(id, feed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_survive_text() {
        for id in [ScreenSourceId::Display(1), ScreenSourceId::Window(u64::MAX)] {
            assert_eq!(id.to_string().parse(), Ok(id));
        }
        assert!("window:x".parse::<ScreenSourceId>().is_err());
    }
}
