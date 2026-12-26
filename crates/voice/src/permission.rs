//! Mikrofon, kamera ve ekran kaydı izinleri. macOS dışında işletim sistemi sormuyor;
//! Windows gizlilik ayarı aygıt açılırken hata olarak döner.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Granted,
    Denied,
    /// Henüz sorulmadı.
    Unknown,
}

#[cfg(target_os = "macos")]
mod imp {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{
        AVAuthorizationStatus, AVCaptureDevice, AVMediaType, AVMediaTypeAudio, AVMediaTypeVideo,
    };
    use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};

    use super::Permission;

    fn status(media: Option<&AVMediaType>) -> Permission {
        let Some(media) = media else {
            return Permission::Denied;
        };
        // SAFETY: geçerli bir medya türüyle yan etkisiz sorgu.
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) } {
            AVAuthorizationStatus::Authorized => Permission::Granted,
            AVAuthorizationStatus::NotDetermined => Permission::Unknown,
            _ => Permission::Denied,
        }
    }

    fn request(media: Option<&AVMediaType>, done: impl Fn(bool) + Send + 'static) {
        let Some(media) = media else {
            return done(false);
        };
        let block = RcBlock::new(move |granted: Bool| done(granted.as_bool()));
        // SAFETY: blok kopyalanıp saklanır; yakaladıkları `Send`.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &block) };
    }

    pub fn microphone() -> Permission {
        // SAFETY: çerçeve sabiti.
        status(unsafe { AVMediaTypeAudio })
    }

    pub fn request_microphone(done: impl Fn(bool) + Send + 'static) {
        // SAFETY: çerçeve sabiti.
        request(unsafe { AVMediaTypeAudio }, done);
    }

    pub fn camera() -> Permission {
        // SAFETY: çerçeve sabiti.
        status(unsafe { AVMediaTypeVideo })
    }

    pub fn request_camera(done: impl Fn(bool) + Send + 'static) {
        // SAFETY: çerçeve sabiti.
        request(unsafe { AVMediaTypeVideo }, done);
    }

    pub fn screen() -> Permission {
        // Sistem "sorulmadı" ile "reddedildi"yi ayırmıyor.
        if CGPreflightScreenCaptureAccess() {
            Permission::Granted
        } else {
            Permission::Unknown
        }
    }

    pub fn request_screen() -> bool {
        CGRequestScreenCaptureAccess()
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::Permission;

    pub fn microphone() -> Permission {
        Permission::Granted
    }
    pub fn request_microphone(done: impl Fn(bool) + Send + 'static) {
        done(true);
    }
    pub fn camera() -> Permission {
        Permission::Granted
    }
    pub fn screen() -> Permission {
        Permission::Granted
    }
    pub fn request_screen() -> bool {
        true
    }
}

#[cfg(target_os = "macos")]
pub(crate) use imp::request_camera;
pub(crate) use imp::request_microphone;
pub use imp::{camera, microphone, request_screen, screen};
