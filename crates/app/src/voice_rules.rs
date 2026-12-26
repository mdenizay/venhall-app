//! Mikrofon ve sağırlaştırma kararları ile ses hatalarının Türkçe karşılıkları (saf işlevler).

use crate::settings::InputMode;
use crate::voice::{DisconnectReason, VoiceError};

/// Kullanıcının istediği durum; ekranda gösterilen durum motordan gelir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Intent {
    pub muted: bool,
    pub deafened: bool,
    muted_before_deafen: bool,
}

/// Katılır katılmaz motora gönderilecekler (motor mikrofonu açık başlatır).
#[derive(Debug, PartialEq, Eq)]
pub enum JoinStep {
    Mic(bool),
    Deafen,
}

impl Intent {
    /// Mikrofon şu an açık olmalı mı?
    pub fn wants_mic(&self, mode: InputMode, key_held: bool) -> bool {
        !self.muted && !self.deafened && (mode == InputMode::Activity || key_held)
    }

    /// `sending`: mikrofon şu an gönderiyor; `deaf`: ekranda sağır görünüyor.
    pub fn toggle_mute(&mut self, mode: InputMode, sending: bool, deaf: bool) {
        // Sağırken mikrofonu açmak sağırlığı da kaldırır.
        if deaf {
            self.deafened = false;
            self.muted = false;
        } else if mode == InputMode::PushToTalk {
            self.muted = !self.muted;
        } else {
            self.muted = sending;
        }
    }

    pub fn toggle_deafen(&mut self, mode: InputMode, sending: bool, deaf: bool) {
        self.deafened = !deaf;
        if self.deafened {
            self.muted_before_deafen = match mode {
                InputMode::Activity => !sending,
                InputMode::PushToTalk => self.muted,
            };
            self.muted = true;
        } else {
            self.muted = self.muted_before_deafen;
        }
    }

    /// Kip değişince: ses etkinliğine dönüşte mikrofon kendiliğinden açılmaz.
    pub fn change_mode(&mut self, mode: InputMode, in_call: bool) {
        if in_call {
            self.muted = mode == InputMode::Activity;
            self.muted_before_deafen = self.muted;
        }
    }

    pub fn join_steps(&self, mode: InputMode, key_held: bool) -> Vec<JoinStep> {
        if !self.deafened {
            return vec![JoinStep::Mic(self.wants_mic(mode, key_held))];
        }
        let mut steps = Vec::new();
        // Sağırlık kalkınca motor önceki mikrofon durumuna döner.
        if mode == InputMode::PushToTalk || self.muted_before_deafen {
            steps.push(JoinStep::Mic(false));
        }
        steps.push(JoinStep::Deafen);
        steps
    }
}

const SYSTEM_SETTINGS: &str = if cfg!(target_os = "macos") {
    "Sistem Ayarları → Gizlilik ve Güvenlik"
} else {
    "Windows Ayarları → Gizlilik ve güvenlik"
};

/// Kullanıcıya gösterilen metin; kütüphanelerin İngilizce ayrıntısı gösterilmez.
pub fn error_text(error: &VoiceError) -> String {
    use DisconnectReason as D;
    use VoiceError as E;
    let text = match error {
        E::TokenRejected => "Ses odasına giriş reddedildi. Yeniden dene.",
        E::ConnectFailed(_) => "Ses sunucusuna bağlanılamadı. İnternet bağlantını kontrol et.",
        E::Disconnected(D::DuplicateIdentity) => {
            "Başka bir cihazdan bu odaya katıldın; buradaki bağlantı kapatıldı."
        }
        E::Disconnected(D::Removed) => "Moderatör seni ses kanalından çıkardı.",
        E::Disconnected(D::RoomClosed) => "Ses odası kapatıldı.",
        E::Disconnected(D::ServerShutdown) => {
            "Ses sunucusu yeniden başlatılıyor. Birazdan tekrar katıl."
        }
        E::Disconnected(D::ConnectionLost) => "Ses bağlantısı koptu. Tekrar katılabilirsin.",
        E::NotInRoom => "Bunun için önce bir ses kanalına katıl.",
        E::NotPermitted => "Bu odada bunu yapma iznin yok.",
        E::PublishFailed(_) => "Yayın başlatılamadı. Yeniden dene.",
        E::MicPermissionDenied => {
            return format!(
                "Mikrofon izni verilmedi. {SYSTEM_SETTINGS} → Mikrofon bölümünden Venhall'a izin ver, sonra kanala yeniden katıl."
            );
        }
        E::MicMissing => "Mikrofon bulunamadı. Bir mikrofon bağla.",
        E::MicFailed(_) => "Mikrofon açılamadı. Başka bir uygulama kullanıyor olabilir.",
        E::OutputMissing => "Hoparlör bulunamadı.",
        E::OutputFailed(_) => "Hoparlör açılamadı. Ayarlardan başka bir çıkış seç.",
        E::ScreenPermissionDenied => {
            return format!(
                "Ekran kaydı izni verilmedi. {SYSTEM_SETTINGS} bölümünde ekran kaydı için Venhall'a izin ver, sonra uygulamayı yeniden aç."
            );
        }
        E::ScreenSourceGone => "Paylaşılan pencere ya da ekran kapandı.",
        E::ScreenFailed(_) => "Ekran paylaşımı başlatılamadı.",
        E::CameraPermissionDenied => {
            return format!(
                "Kamera izni verilmedi. {SYSTEM_SETTINGS} → Kamera bölümünden Venhall'a izin ver ve yeniden dene."
            );
        }
        E::CameraMissing => "Kamera bulunamadı.",
        E::CameraFailed(_) => "Kamera açılamadı. Başka bir uygulama kullanıyor olabilir.",
    };
    text.to_owned()
}

/// İzin hatalarında açılacak sistem ayarları sayfası.
pub fn settings_url(error: &VoiceError) -> Option<&'static str> {
    let (mac, windows) = match error {
        VoiceError::MicPermissionDenied => (
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
            "ms-settings:privacy-microphone",
        ),
        VoiceError::CameraPermissionDenied => (
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera",
            "ms-settings:privacy-webcam",
        ),
        // Windows'ta ekran paylaşımı izne bağlı değil.
        VoiceError::ScreenPermissionDenied => (
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
            "",
        ),
        _ => return None,
    };
    let url = if cfg!(target_os = "macos") {
        mac
    } else {
        windows
    };
    (!url.is_empty()).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::InputMode::{Activity, PushToTalk};
    use super::*;

    #[test]
    fn push_to_talk_needs_the_key_and_respects_mute() {
        let mut intent = Intent::default();
        assert!(!intent.wants_mic(PushToTalk, false));
        assert!(intent.wants_mic(PushToTalk, true));
        intent.toggle_mute(PushToTalk, false, false);
        assert!(!intent.wants_mic(PushToTalk, true));
    }

    #[test]
    fn mute_follows_what_is_really_sent() {
        let mut intent = Intent::default();
        // Motor mikrofonu kendisi kapattıysa düğme açar, "daha da kapatmaz".
        intent.toggle_mute(Activity, false, false);
        assert!(!intent.muted);
        intent.toggle_mute(Activity, true, false);
        assert!(intent.muted);
    }

    #[test]
    fn deafen_restores_the_previous_mic_state() {
        for muted in [false, true] {
            let mut intent = Intent {
                muted,
                ..Intent::default()
            };
            intent.toggle_deafen(Activity, !muted, false);
            assert!(intent.deafened && !intent.wants_mic(Activity, false));
            intent.toggle_deafen(Activity, false, true);
            assert_eq!((intent.deafened, intent.muted), (false, muted));
        }
    }

    #[test]
    fn joining_never_leaves_the_mic_open_by_mistake() {
        let mut intent = Intent::default();
        assert_eq!(intent.join_steps(Activity, false), [JoinStep::Mic(true)]);
        assert_eq!(intent.join_steps(PushToTalk, false), [JoinStep::Mic(false)]);
        intent.muted = true;
        assert_eq!(intent.join_steps(Activity, false), [JoinStep::Mic(false)]);
        // Sağırken hiçbir adım mikrofonu açmaz.
        for mode in [Activity, PushToTalk] {
            for muted in [false, true] {
                let mut intent = Intent {
                    muted,
                    ..Intent::default()
                };
                intent.toggle_deafen(mode, !muted, false);
                let steps = intent.join_steps(mode, true);
                assert!(!steps.contains(&JoinStep::Mic(true)), "{steps:?}");
                assert_eq!(steps.last(), Some(&JoinStep::Deafen));
                assert_eq!(
                    steps.contains(&JoinStep::Mic(false)),
                    muted || mode == PushToTalk
                );
            }
        }
    }

    #[test]
    fn switching_to_voice_activity_does_not_open_the_mic() {
        let mut intent = Intent::default();
        intent.change_mode(Activity, true);
        assert!(!intent.wants_mic(Activity, false));
        intent.change_mode(PushToTalk, true);
        assert!(!intent.muted && !intent.wants_mic(PushToTalk, false));
    }

    #[test]
    fn errors_are_turkish_and_hide_library_details() {
        let secret = "server said: token eyJ...";
        for error in [
            VoiceError::ConnectFailed(secret.into()),
            VoiceError::MicFailed(secret.into()),
            VoiceError::OutputFailed(secret.into()),
            VoiceError::PublishFailed(secret.into()),
            VoiceError::ScreenFailed(secret.into()),
            VoiceError::CameraFailed(secret.into()),
        ] {
            assert!(!error_text(&error).contains("eyJ"));
        }
        let duplicate = VoiceError::Disconnected(DisconnectReason::DuplicateIdentity);
        assert!(error_text(&duplicate).contains("Başka bir cihazdan"));
    }

    #[test]
    fn only_permission_errors_link_to_system_settings() {
        assert!(settings_url(&VoiceError::MicPermissionDenied).is_some());
        assert!(settings_url(&VoiceError::CameraPermissionDenied).is_some());
        assert_eq!(
            settings_url(&VoiceError::ScreenPermissionDenied).is_some(),
            cfg!(target_os = "macos")
        );
        assert!(settings_url(&VoiceError::MicMissing).is_none());
    }
}
