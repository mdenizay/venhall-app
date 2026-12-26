//! Windows: libwebrtc'nin yakalayıcısı (Windows Graphics Capture, olmazsa DXGI/GDI).

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use livekit::webrtc::{
    desktop_capturer::{
        CaptureError, CaptureSource, DesktopCaptureSourceType, DesktopCapturer,
        DesktopCapturerOptions, DesktopFrame,
    },
    native::yuv_helper::argb_to_i420,
    video_frame::{I420Buffer, VideoBuffer},
};

use super::{FPS, MAX_SIZE, ScreenSource, ScreenSourceId};
use crate::{
    capture::{Capture, Feed, fit},
    types::VoiceError,
    video::VideoImage,
};

fn capturer(kind: DesktopCaptureSourceType) -> Result<DesktopCapturer, VoiceError> {
    let mut options = DesktopCapturerOptions::new(kind);
    options.set_include_cursor(true);
    DesktopCapturer::new(options)
        .ok_or_else(|| VoiceError::ScreenFailed("no screen capturer".into()))
}

pub fn sources() -> Result<Vec<ScreenSource>, VoiceError> {
    let describe = |source: CaptureSource, id| ScreenSource {
        id,
        title: source.title(),
        app: None,
    };
    let displays = capturer(DesktopCaptureSourceType::Screen)?.get_source_list();
    let windows = capturer(DesktopCaptureSourceType::Window)?.get_source_list();
    let displays = displays.into_iter().map(|source| {
        let id = ScreenSourceId::Display(source.id());
        describe(source, id)
    });
    let windows = windows
        .into_iter()
        .filter(|source| !source.title().is_empty())
        .map(|source| {
            let id = ScreenSourceId::Window(source.id());
            describe(source, id)
        });
    Ok(displays.chain(windows).collect())
}

pub fn thumbnail(_: ScreenSourceId, _: (f64, f64)) -> Result<Option<VideoImage>, VoiceError> {
    Ok(None)
}

struct ScreenCapture {
    id: ScreenSourceId,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Capture for ScreenCapture {
    fn check(&self) -> Result<(), VoiceError> {
        match self.id {
            ScreenSourceId::Window(id) if !window_exists(id) => Err(VoiceError::ScreenSourceGone),
            _ => Ok(()),
        }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(windows)]
fn window_exists(id: u64) -> bool {
    use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::IsWindow};
    // SAFETY: geçersiz tanıtıcı da kabul edilir.
    unsafe { IsWindow(Some(HWND(id as usize as *mut _))) }.as_bool()
}

#[cfg(not(windows))]
fn window_exists(_: u64) -> bool {
    true
}

pub fn start(id: ScreenSourceId, feed: Feed) -> Result<Box<dyn Capture>, VoiceError> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready) = mpsc::channel();
    let stopped = stop.clone();
    // Yakalayıcı oluşturulduğu iş parçacığında kalmalı.
    let thread = std::thread::Builder::new()
        .name("venhall-screen".into())
        .spawn(move || {
            let mut capturer = match select(id) {
                Ok((mut capturer, source)) => {
                    let mut scaler = Scaler::default();
                    let sink = feed.clone();
                    capturer.start_capture(Some(source), move |result| match result {
                        Ok(frame) => scaler.push(&frame, &sink),
                        Err(CaptureError::Temporary) => {}
                        Err(CaptureError::Permanent) => {
                            sink.end(Some(VoiceError::ScreenSourceGone));
                        }
                    });
                    let _ = ready_tx.send(Ok(()));
                    capturer
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            let period = Duration::from_secs(1) / FPS as u32;
            let mut next = Instant::now();
            while !stopped.load(Relaxed) {
                capturer.capture_frame();
                next = (next + period).max(Instant::now());
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        })
        .map_err(|error| VoiceError::ScreenFailed(error.to_string()))?;
    ready
        .recv()
        .unwrap_or_else(|_| Err(VoiceError::ScreenFailed("capture thread failed".into())))?;
    Ok(Box::new(ScreenCapture {
        id,
        stop,
        thread: Some(thread),
    }))
}

fn select(id: ScreenSourceId) -> Result<(DesktopCapturer, CaptureSource), VoiceError> {
    let (kind, id) = match id {
        ScreenSourceId::Display(id) => (DesktopCaptureSourceType::Screen, id),
        ScreenSourceId::Window(id) => (DesktopCaptureSourceType::Window, id),
    };
    let capturer = capturer(kind)?;
    let source = capturer
        .get_source_list()
        .into_iter()
        .find(|source| source.id() == id)
        .ok_or(VoiceError::ScreenSourceGone)?;
    Ok((capturer, source))
}

/// BGRA kareyi I420'ye çevirip üst sınıra indirir.
#[derive(Default)]
struct Scaler {
    full: Option<I420Buffer>,
}

impl Scaler {
    fn push(&mut self, frame: &DesktopFrame, feed: &Feed) {
        // Simge durumuna küçültülmüş pencere boş ya da 1x1 kare verir.
        if frame.width() < 2 || frame.height() < 2 {
            return;
        }
        let (width, height) = (frame.width() as u32, frame.height() as u32);
        let same = |b: &I420Buffer| (b.width(), b.height()) == (width, height);
        let mut full = match self.full.take().filter(same) {
            Some(buffer) => buffer,
            None => I420Buffer::new(width, height),
        };
        let (sy, su, sv) = full.strides();
        let (y, u, v) = full.data_mut();
        argb_to_i420(
            frame.data(),
            frame.stride(),
            y,
            sy,
            u,
            su,
            v,
            sv,
            frame.width(),
            frame.height(),
        );
        let (w, h) = fit((f64::from(width), f64::from(height)), MAX_SIZE);
        if (w, h) == (width, height) {
            // Tampon karşıya geçiyor; sonraki kare için yenisi ayrılır.
            feed.push(Box::new(full));
        } else {
            feed.push(Box::new(full.scale(w as i32, h as i32)));
            self.full = Some(full);
        }
    }
}
