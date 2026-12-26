//! ScreenCaptureKit. libwebrtc'nin yakalayıcısı macOS'ta ekranları listelemiyor, uygulama adı
//! vermiyor ve BGRA kopyalıyor; burada kareler NV12 olarak kopyasız geçer.

use std::{ptr::NonNull, sync::mpsc, time::Duration};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    AnyThread, DefinedClass, available, define_class, msg_send, rc::Retained,
    runtime::ProtocolObject,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, kCVImageBufferYCbCrMatrix_ITU_R_601_4,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamErrorCode, SCStreamOutput, SCStreamOutputType,
};

use super::{FPS, MAX_SIZE, ScreenSource, ScreenSourceId};
use crate::{
    capture::{Capture, Feed, fit},
    permission::{self, Permission},
    types::VoiceError,
    video::{VideoImage, pixels},
};

const TIMEOUT: Duration = Duration::from_secs(10);

fn failed(text: &str) -> VoiceError {
    VoiceError::ScreenFailed(text.to_owned())
}

fn map_error(error: &NSError) -> VoiceError {
    match SCStreamErrorCode(error.code()) {
        SCStreamErrorCode::UserDeclined => VoiceError::ScreenPermissionDenied,
        SCStreamErrorCode::NoCaptureSource => VoiceError::ScreenSourceGone,
        _ => VoiceError::ScreenFailed(format!(
            "{} ({})",
            error.localizedDescription(),
            error.code()
        )),
    }
}

/// `*mut NSError` taşıyan tamamlanma bloğunu bekler.
fn wait_for(call: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>)) -> Result<(), VoiceError> {
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: çerçeve ya boş ya da geçerli bir hata verir.
        let result = unsafe { error.as_ref() }.map_or(Ok(()), |error| Err(map_error(error)));
        let _ = tx.send(result);
    });
    call(&block);
    rx.recv_timeout(TIMEOUT)
        .unwrap_or_else(|_| Err(failed("screen capture did not respond")))
}

fn content() -> Result<Retained<SCShareableContent>, VoiceError> {
    if permission::screen() != Permission::Granted {
        return Err(VoiceError::ScreenPermissionDenied);
    }
    struct Shared(Result<Retained<SCShareableContent>, VoiceError>);
    // SAFETY: SCShareableContent değişmez bir anlık görüntüdür.
    unsafe impl Send for Shared {}

    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: işaretçiler boş ya da çağrı boyunca geçerli.
            let result = unsafe {
                Retained::retain(content).ok_or_else(|| {
                    error
                        .as_ref()
                        .map_or_else(|| failed("no shareable content"), map_error)
                })
            };
            let _ = tx.send(Shared(result));
        },
    );
    // SAFETY: blok kopyalanır; imza belgelenenle aynı.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, true, &block,
        );
    }
    rx.recv_timeout(TIMEOUT)
        .map_err(|_| failed("screen list did not arrive"))?
        .0
}

pub fn sources() -> Result<Vec<ScreenSource>, VoiceError> {
    let content = content()?;
    let own = std::process::id() as i32;
    // SAFETY: salt okunur özellikler.
    unsafe {
        let displays = content.displays().into_iter().map(|display| ScreenSource {
            id: ScreenSourceId::Display(u64::from(display.displayID())),
            title: String::new(),
            app: None,
        });
        let windows = content.windows().into_iter().filter_map(|window| {
            let app = window.owningApplication()?;
            let title = window.title()?.to_string();
            let size = window.frame().size;
            let real = window.windowLayer() == 0 && size.width >= 64.0 && size.height >= 64.0;
            (real && !title.is_empty() && app.processID() != own).then(|| ScreenSource {
                id: ScreenSourceId::Window(u64::from(window.windowID())),
                title,
                app: Some(app.applicationName().to_string()),
            })
        });
        Ok(displays.chain(windows).collect())
    }
}

/// Süzgeç ve kaynağın piksel boyutu.
fn filter(id: ScreenSourceId) -> Result<(Retained<SCContentFilter>, (f64, f64)), VoiceError> {
    let content = content()?;
    let alloc = SCContentFilter::alloc();
    // SAFETY: nesneler aynı anlık görüntüden.
    let (filter, size) = unsafe {
        match id {
            ScreenSourceId::Display(id) => {
                let display = content
                    .displays()
                    .into_iter()
                    .find(|d| u64::from(d.displayID()) == id)
                    .ok_or(VoiceError::ScreenSourceGone)?;
                let filter = SCContentFilter::initWithDisplay_excludingWindows(
                    alloc,
                    &display,
                    &NSArray::new(),
                );
                (filter, display.frame().size)
            }
            ScreenSourceId::Window(id) => {
                let window = content
                    .windows()
                    .into_iter()
                    .find(|w| u64::from(w.windowID()) == id)
                    .ok_or(VoiceError::ScreenSourceGone)?;
                let filter = SCContentFilter::initWithDesktopIndependentWindow(alloc, &window);
                (filter, window.frame().size)
            }
        }
    };
    let scale = if available!(macos = 14.0) {
        // SAFETY: bu özellik macOS 14 ile geldi, yukarıda denetlendi.
        f64::from(unsafe { filter.pointPixelScale() })
    } else {
        2.0
    };
    if size.width < 1.0 || size.height < 1.0 {
        return Err(VoiceError::ScreenSourceGone);
    }
    Ok((filter, (size.width * scale, size.height * scale)))
}

fn configuration((width, height): (u32, u32), format: u32) -> Retained<SCStreamConfiguration> {
    // SAFETY: düz değer atamaları.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth(width as usize);
        config.setHeight(height as usize);
        config.setPixelFormat(format);
        config.setColorMatrix(kCVImageBufferYCbCrMatrix_ITU_R_601_4);
        config.setScalesToFit(true);
        config.setShowsCursor(true);
        config.setMinimumFrameInterval(CMTime::new(1, FPS));
        // Son kare elimizde kalıyor, kodlayıcı da birkaçını tutuyor.
        config.setQueueDepth(6);
        config
    }
}

struct Ivars {
    feed: Feed,
}

define_class!(
    // SAFETY: NSObject'in alt sınıf koşulu yok; `Drop` uygulanmıyor.
    #[unsafe(super(NSObject))]
    #[ivars = Ivars]
    struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}

    unsafe impl SCStreamOutput for Receiver {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind == SCStreamOutputType::Screen
                && let Some(buffer) = pixel_buffer(sample)
            {
                self.ivars().feed.push(Box::new(pixels::native(buffer)));
            }
        }
    }

    unsafe impl SCStreamDelegate for Receiver {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _: &SCStream, error: &NSError) {
            // Menü çubuğundan durdurmak hata değil.
            let user = SCStreamErrorCode(error.code()) == SCStreamErrorCode::UserStopped;
            self.ivars().feed.end((!user).then(|| map_error(error)));
        }
    }
);

/// Değişmeyen ekran karelerinde görüntü yok.
fn pixel_buffer(sample: &CMSampleBuffer) -> Option<CFRetained<CVPixelBuffer>> {
    // SAFETY: geçerli örnek; dönen nesne kendi sayacımızla.
    unsafe { sample.image_buffer() }
}

struct ScreenCapture {
    id: ScreenSourceId,
    stream: Retained<SCStream>,
    _receiver: Retained<Receiver>,
}

// SAFETY: SCStream iş parçacığı güvenlidir; `Receiver` yalnızca `Feed` tutar.
unsafe impl Send for ScreenCapture {}
unsafe impl Sync for ScreenCapture {}

impl Capture for ScreenCapture {
    fn check(&self) -> Result<(), VoiceError> {
        match self.id {
            ScreenSourceId::Window(id) if !window_exists(id as u32) => {
                Err(VoiceError::ScreenSourceGone)
            }
            _ => Ok(()),
        }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        // SAFETY: zaten durmuşsa hata döner, yok sayılır.
        let _ = wait_for(|done| unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(done));
        });
    }
}

fn window_exists(id: u32) -> bool {
    CGWindowListCopyWindowInfo(CGWindowListOption::OptionIncludingWindow, id)
        .is_some_and(|list| list.count() > 0)
}

pub fn start(id: ScreenSourceId, feed: Feed) -> Result<Box<dyn Capture>, VoiceError> {
    let (filter, size) = filter(id)?;
    let config = configuration(
        fit(size, MAX_SIZE),
        kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    );
    let receiver = Receiver::alloc().set_ivars(Ivars { feed });
    // SAFETY: NSObject'in `init`i.
    let receiver: Retained<Receiver> = unsafe { msg_send![super(receiver), init] };
    let queue = DispatchQueue::new("venhall.screen", None);
    // SAFETY: temsilci ve çıkış `ScreenCapture` boyunca yaşıyor.
    let stream = unsafe {
        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &config,
            Some(ProtocolObject::from_ref(&*receiver)),
        );
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*receiver),
                SCStreamOutputType::Screen,
                Some(&queue),
            )
            .map_err(|error| map_error(&error))?;
        stream
    };
    let capture = ScreenCapture {
        id,
        stream,
        _receiver: receiver,
    };
    // SAFETY: blok kopyalanır.
    wait_for(|done| unsafe {
        capture.stream.startCaptureWithCompletionHandler(Some(done));
    })?;
    Ok(Box::new(capture))
}

pub fn thumbnail(id: ScreenSourceId, max: (f64, f64)) -> Result<Option<VideoImage>, VoiceError> {
    if !available!(macos = 14.0) {
        return Ok(None);
    }
    let (filter, size) = filter(id)?;
    let config = configuration(
        fit(size, max),
        kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    );
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |sample: *mut CMSampleBuffer, _: *mut NSError| {
        // SAFETY: boş ya da çağrı boyunca geçerli.
        let sample = NonNull::new(sample).map(|sample| unsafe { sample.as_ref() });
        let image = sample
            .and_then(pixel_buffer)
            .map(VideoImage::from_pixel_buffer);
        let _ = tx.send(image);
    });
    // SAFETY: sürüm yukarıda denetlendi; blok kopyalanır.
    unsafe {
        SCScreenshotManager::captureSampleBufferWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&block),
        );
    }
    rx.recv_timeout(TIMEOUT)
        .map_err(|_| failed("thumbnail did not arrive"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_window_does_not_exist() {
        assert!(!super::window_exists(u32::MAX - 7));
    }
}
