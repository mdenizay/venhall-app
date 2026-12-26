//! Ekran ve kamera yakalamanın ortak yüzü: kaynak kareleri [`Feed`]e verir.

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use livekit::webrtc::{
    video_frame::{BoxVideoBuffer, VideoFrame, VideoRotation},
    video_source::native::NativeVideoSource,
};
use tokio::sync::watch;

use crate::{
    camera,
    screen::{self, ScreenSourceId},
    types::VoiceError,
    video::{SlotWriter, VideoSlot},
};

#[derive(Debug, Clone)]
pub enum Request {
    Screen(ScreenSourceId),
    /// Boşsa varsayılan kamera.
    Camera(Option<String>),
}

/// Süren yakalama; düşünce durur (kısa süre bekletebilir).
pub trait Capture: Send + Sync {
    /// Saniyede bir çağrılır: kaynak hâlâ duruyor mu? Kapanan pencere her zaman olay üretmiyor.
    fn check(&self) -> Result<(), VoiceError>;
}

pub type Started = Pin<Box<dyn Future<Output = Result<Box<dyn Capture>, VoiceError>> + Send>>;

/// Donanıma erişim; testler sentetik kare üretir.
pub trait Captures: Send + Sync {
    fn start(&self, request: Request, feed: Feed) -> Started;
}

pub struct SystemCaptures;

impl Captures for SystemCaptures {
    fn start(&self, request: Request, feed: Feed) -> Started {
        Box::pin(async move {
            // İşletim sistemi çağrıları bekletir.
            let failed = matches!(request, Request::Screen(_));
            tokio::task::spawn_blocking(move || match request {
                Request::Screen(id) => screen::start(id, feed),
                Request::Camera(device) => camera::start(device.as_deref(), feed),
            })
            .await
            .unwrap_or_else(|_| {
                let text = "capture thread failed".to_owned();
                Err(match failed {
                    true => VoiceError::ScreenFailed(text),
                    false => VoiceError::CameraFailed(text),
                })
            })
        })
    }
}

struct Inner {
    writer: SlotWriter,
    slot: VideoSlot,
    target: Mutex<Option<NativeVideoSource>>,
    pushed: Mutex<Instant>,
    /// `Some(None)`: kullanıcı işletim sisteminden durdurdu.
    ended: watch::Sender<Option<Option<VoiceError>>>,
}

/// Yakalayanın kare verdiği uç: önizleme yuvasına ve (yayın açılınca) WebRTC'ye.
#[derive(Clone)]
pub struct Feed(Arc<Inner>);

impl Feed {
    pub fn new() -> (Self, VideoSlot) {
        let (writer, slot) = VideoSlot::new();
        let inner = Inner {
            writer,
            slot: slot.clone(),
            target: Mutex::new(None),
            pushed: Mutex::new(Instant::now()),
            ended: watch::channel(None).0,
        };
        (Self(Arc::new(inner)), slot)
    }

    pub fn push(&self, buffer: BoxVideoBuffer) {
        let frame = Arc::new(VideoFrame::new(VideoRotation::VideoRotation0, buffer));
        self.0.writer.put(frame.clone());
        self.send(&frame);
    }

    /// Yakalama kendiliğinden bitti.
    pub fn end(&self, error: Option<VoiceError>) {
        self.0.ended.send_if_modified(|ended| {
            let first = ended.is_none();
            if first {
                *ended = Some(error);
            }
            first
        });
    }

    pub async fn ended(&self) -> Option<VoiceError> {
        let mut ended = self.0.ended.subscribe();
        let result = ended.wait_for(Option::is_some).await;
        result.ok().and_then(|ended| ended.clone().flatten())
    }

    /// Bundan sonraki kareler (ve elde varsa sonuncusu) `source`a da gider.
    pub fn attach(&self, source: NativeVideoSource) {
        *lock(&self.0.target) = Some(source);
        self.repeat(Duration::ZERO);
    }

    /// `quiet` süredir kare gelmediyse sonuncuyu yineler: durağan ekranda yeni katılan da görsün.
    pub fn repeat(&self, quiet: Duration) {
        if lock(&self.0.pushed).elapsed() >= quiet
            && let Some(frame) = self.0.slot.latest()
        {
            self.send(&frame);
        }
    }

    fn send(&self, frame: &VideoFrame<BoxVideoBuffer>) {
        *lock(&self.0.pushed) = Instant::now();
        if let Some(target) = &*lock(&self.0.target) {
            target.capture_frame(frame);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `max` kutusuna sığan, büyütülmeyen, çift sayılı boyut.
pub fn fit((w, h): (f64, f64), (max_w, max_h): (f64, f64)) -> (u32, u32) {
    let scale = (max_w / w).min(max_h / h).min(1.0);
    let even = |x: f64| (((x * scale).round() as u32) & !1).max(2);
    (even(w), even(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_without_enlarging() {
        let hd = (1920.0, 1080.0);
        assert_eq!(fit((3840.0, 2160.0), hd), (1920, 1080));
        assert_eq!(fit((3024.0, 1964.0), hd), (1662, 1080));
        assert_eq!(fit((801.0, 601.0), hd), (800, 600));
        assert_eq!(fit((1080.0, 2400.0), hd), (486, 1080));
    }

    #[tokio::test]
    async fn only_the_first_end_counts() {
        let (feed, _slot) = Feed::new();
        feed.end(Some(VoiceError::ScreenSourceGone));
        feed.end(None);
        assert_eq!(feed.ended().await, Some(VoiceError::ScreenSourceGone));
    }
}
