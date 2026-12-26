//! Arayüzün ses motorundan beklediği yüzey. Gerçek motor `voice_engine`, demo `backend::demo`.

use std::sync::Arc;

use futures::future::BoxFuture;
use gpui::RenderImage;
use tokio::sync::mpsc::UnboundedReceiver;
pub use venhall_voice::{
    AudioDevice, AudioDevices, CameraDevice, DisconnectReason, LocalState, Participant,
    ScreenSource, ScreenSourceId, Status, VideoImage, VideoKind, VideoSlot, VoiceError,
};

use crate::settings::NoiseFilter;

/// Çizime hazır tek kare.
#[derive(Clone)]
pub enum Picture {
    /// BGRA: görüntü atlasına yüklenir, iş bitince `drop_image` ister.
    Image(Arc<RenderImage>),
    /// Atlas'a girmeden Metal yüzeyi olarak çizilir.
    #[cfg(target_os = "macos")]
    Surface(VideoImage),
}

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        match self {
            Self::Image(image) => {
                let size = image.size(0);
                (i32::from(size.width) as u32, i32::from(size.height) as u32)
            }
            #[cfg(target_os = "macos")]
            Self::Surface(frame) => (frame.width, frame.height),
        }
    }

    /// Motor karesinden; çağrı arka planda yapılmalı.
    pub fn from_frame(frame: VideoImage) -> Option<Self> {
        #[cfg(target_os = "macos")]
        {
            Some(Self::Surface(frame))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::from_bgra(frame.width, frame.height, frame.bgra)
        }
    }

    pub fn from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> Option<Self> {
        let buffer = image::RgbaImage::from_raw(width, height, bgra)?;
        let image = RenderImage::new(smallvec::smallvec![image::Frame::new(buffer)]);
        Some(Self::Image(Arc::new(image)))
    }
}

/// Bir görüntünün kaynağı: canlı yuva ya da sabit resim (demo, test).
#[derive(Clone)]
pub enum Feed {
    Live(VideoSlot),
    Still(Picture),
}

pub enum Event {
    Status(Status),
    Local(LocalState),
    /// İlk sırada yerel kullanıcı.
    Participants(Vec<Participant>),
    Speaking(Vec<String>),
    MicLevel(f32),
    VideoAdded(String, VideoKind, Feed),
    VideoRemoved(String, VideoKind),
    Devices(AudioDevices),
    Error(VoiceError),
}

/// Hiçbir çağrı arayüz iş parçacığını bekletmez (`shutdown` dışında).
pub trait Voice {
    /// Olay akışı; yalnızca bir kez alınır.
    fn events(&self) -> Option<UnboundedReceiver<Event>>;
    /// Varsa önceki odadan çıkar; mikrofon açık başlar.
    fn join(&self, url: &str, token: &str);
    fn leave(&self);
    fn set_mic(&self, on: bool);
    /// Bas-konuş: susturulmuşken aygıt açık kalır.
    fn set_mic_standby(&self, on: bool);
    fn set_deafened(&self, on: bool);
    fn set_filter(&self, filter: NoiseFilter, sensitivity: f32);
    fn set_processing(&self, echo_cancellation: bool, auto_gain: bool);
    fn set_input_device(&self, id: Option<&str>);
    fn set_output_device(&self, id: Option<&str>);
    fn set_volume(&self, identity: &str, volume: f32);
    fn set_local_mute(&self, identity: &str, muted: bool);
    /// Ayarlar açıkken mikrofon düzeyi yayınlanır.
    fn set_mic_test(&self, on: bool);
    fn cameras(&self) -> BoxFuture<'static, Vec<CameraDevice>>;
    fn screens(&self) -> BoxFuture<'static, Result<Vec<ScreenSource>, VoiceError>>;
    /// Küçük resim her sistemde yoktur.
    fn thumbnail(&self, id: ScreenSourceId) -> BoxFuture<'static, Option<Picture>>;
    /// İşletim sisteminin ekran kaydı iznini sorar.
    fn request_screen(&self);
    fn start_screen(&self, source: ScreenSourceId);
    fn stop_screen(&self);
    fn start_camera(&self, device: Option<&str>);
    fn stop_camera(&self);
    fn subscribe_video(&self, identity: &str, kind: VideoKind, on: bool);
    /// Kutucuğun fiziksel piksel boyutu.
    fn set_video_size(&self, identity: &str, kind: VideoKind, width: u32, height: u32);
    /// Uygulama kapanırken odadan düzgün çıkar; kısa süre bekleyebilir.
    fn shutdown(&self) {}
}
