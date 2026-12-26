//! AVFoundation: 720p NV12 kareler kopyasız WebRTC'ye gider.

use std::{sync::mpsc, time::Duration};

use dispatch2::DispatchQueue;
use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
};
use objc2_av_foundation::{
    AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession,
    AVCaptureSessionPreset1280x720, AVCaptureSessionPresetHigh, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_foundation::{NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString};

use super::CameraDevice;
use crate::{
    capture::{Capture, Feed},
    permission::{self, Permission},
    types::VoiceError,
    video::pixels,
};

/// Kullanıcının izin penceresini yanıtlaması için.
const ANSWER: Duration = Duration::from_secs(120);

fn failed(text: &str) -> VoiceError {
    VoiceError::CameraFailed(text.to_owned())
}

pub fn list() -> Vec<CameraDevice> {
    // SAFETY: çerçeve sabiti ve salt okunur özellikler. Yeni API aygıt türlerini tek tek saymayı
    // istiyor ve türler macOS 14'te değişti; bu çağrı hepsini her sürümde verir.
    #[allow(deprecated)]
    unsafe {
        let Some(video) = AVMediaTypeVideo else {
            return Vec::new();
        };
        AVCaptureDevice::devicesWithMediaType(video)
            .into_iter()
            .map(|device| CameraDevice {
                id: device.uniqueID().to_string(),
                name: device.localizedName().to_string(),
            })
            .collect()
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

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Receiver {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn output(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            // SAFETY: geçerli örnek.
            if let Some(buffer) = unsafe { sample.image_buffer() } {
                self.ivars().feed.push(Box::new(pixels::native(buffer)));
            }
        }
    }
);

struct Camera {
    device: Retained<AVCaptureDevice>,
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    _receiver: Retained<Receiver>,
}

// SAFETY: AVCaptureSession ana iş parçacığı dışında kullanılabilir; erişim tek elden.
unsafe impl Send for Camera {}
unsafe impl Sync for Camera {}

impl Capture for Camera {
    fn check(&self) -> Result<(), VoiceError> {
        // SAFETY: salt okunur özellik.
        match unsafe { self.device.isConnected() } {
            true => Ok(()),
            false => Err(VoiceError::CameraMissing),
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: `stopRunning` çalışmıyorken de zararsız.
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None, None);
        }
    }
}

fn allowed() -> bool {
    match permission::camera() {
        Permission::Granted => true,
        Permission::Denied => false,
        Permission::Unknown => {
            let (tx, rx) = mpsc::channel();
            permission::request_camera(move |granted| {
                let _ = tx.send(granted);
            });
            rx.recv_timeout(ANSWER).unwrap_or(false)
        }
    }
}

pub fn start(device: Option<&str>, feed: Feed) -> Result<Box<dyn Capture>, VoiceError> {
    if !allowed() {
        return Err(VoiceError::CameraPermissionDenied);
    }
    // SAFETY: oturum kurulumu belgelenen sırayla, tek iş parçacığında.
    unsafe {
        let video = AVMediaTypeVideo.ok_or(VoiceError::CameraMissing)?;
        // Seçili kamera çıkarılmışsa varsayılana düş.
        let device = device
            .and_then(|id| AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(id)))
            .or_else(|| AVCaptureDevice::defaultDeviceWithMediaType(video))
            .ok_or(VoiceError::CameraMissing)?;
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device)
            .map_err(|error| failed(&error.localizedDescription().to_string()))?;

        let receiver = Receiver::alloc().set_ivars(Ivars { feed });
        let receiver: Retained<Receiver> = msg_send![super(receiver), init];
        let output = AVCaptureVideoDataOutput::new();
        output.setAlwaysDiscardsLateVideoFrames(true);
        let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        // CFString ile NSString köprülü türlerdir.
        let key: &NSString = &*(&raw const *kCVPixelBufferPixelFormatTypeKey).cast();
        let settings: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_slices(&[key], &[format.as_ref()]);
        output.setVideoSettings(Some(&settings));
        let queue = DispatchQueue::new("venhall.camera", None);
        output.setSampleBufferDelegate_queue(
            Some(ProtocolObject::from_ref(&*receiver)),
            Some(&queue),
        );

        let session = AVCaptureSession::new();
        let camera = Camera {
            device,
            session,
            output,
            _receiver: receiver,
        };
        let session = &camera.session;
        session.beginConfiguration();
        let fits = session.canAddInput(&input) && session.canAddOutput(&camera.output);
        if fits {
            session.addInput(&input);
            session.addOutput(&camera.output);
            let preset = AVCaptureSessionPreset1280x720;
            session.setSessionPreset(match session.canSetSessionPreset(preset) {
                true => preset,
                false => AVCaptureSessionPresetHigh,
            });
        }
        session.commitConfiguration();
        if !fits {
            return Err(failed("camera cannot be added to the session"));
        }
        session.startRunning();
        if !session.isRunning() {
            return Err(failed("camera did not start"));
        }
        Ok(Box::new(camera))
    }
}
