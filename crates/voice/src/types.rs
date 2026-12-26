//! Arayüzle paylaşılan türler.

use std::{collections::HashMap, fmt};

use livekit::track::TrackSource as LkSource;
use venhall_dsp::{DEFAULT_SENSITIVITY, Mode};

use crate::video::VideoSlot;

/// Başlangıç ayarları; hepsi sonradan komutla değişebilir.
#[derive(Debug, Clone)]
pub struct VoiceConfig {
    pub filter: Mode,
    /// 0..=1; yüksek değer kısık konuşmayı daha kolay geçirir.
    pub sensitivity: f32,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    /// Boşsa sistem varsayılanı izlenir.
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Kullanıcı kimliği → 0..=2.
    pub volumes: HashMap<String, f32>,
    /// Bas-konuş: susturulmuşken mikrofon aygıtı açık kalır.
    pub mic_standby: bool,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            filter: Mode::Strong,
            sensitivity: DEFAULT_SENSITIVITY,
            echo_cancellation: true,
            auto_gain: true,
            input_device: None,
            output_device: None,
            volumes: HashMap::new(),
            mic_standby: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Idle,
    Connecting,
    Connected,
    Reconnecting,
    /// Bağlanılamadı; nedeni önceki `Error` olayında.
    Failed,
}

/// Yerel kullanıcının o anki durumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalState {
    /// Mikrofon karşıya ses gönderiyor.
    pub mic_on: bool,
    pub deafened: bool,
    /// Yayın izni var; `false` ise sunucuda susturulmuş.
    pub can_speak: bool,
    /// Mikrofon aygıtı açık (işletim sistemi göstergesi yanıyor).
    pub mic_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Participant {
    pub identity: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub is_local: bool,
    /// Mikrofonu kapalı ya da hiç yayınlamıyor.
    pub muted: bool,
    /// Mikrofon yayın izni kaldırılmış.
    pub server_muted: bool,
    pub deafened: bool,
    pub camera: bool,
    pub screen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VideoKind {
    Camera,
    Screen,
}

impl VideoKind {
    pub(crate) fn from_source(source: LkSource) -> Option<Self> {
        match source {
            LkSource::Camera => Some(Self::Camera),
            LkSource::Screenshare => Some(Self::Screen),
            _ => None,
        }
    }
}

/// `is_default`: işletim sisteminin şu anki varsayılanı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioDevices {
    pub inputs: Vec<AudioDevice>,
    pub outputs: Vec<AudioDevice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    /// Aynı hesap başka yerden katıldı.
    DuplicateIdentity,
    /// Yetkili odadan çıkardı.
    Removed,
    /// Kanal silindi ya da kapandı.
    RoomClosed,
    ServerShutdown,
    ConnectionLost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceError {
    /// Jeton geçersiz ya da süresi dolmuş; yenisi alınmalı.
    TokenRejected,
    ConnectFailed(String),
    Disconnected(DisconnectReason),
    /// Odada değilken istenen paylaşım.
    NotInRoom,
    /// Yayın izni yok.
    NotPermitted,
    PublishFailed(String),
    MicPermissionDenied,
    MicMissing,
    MicFailed(String),
    OutputMissing,
    OutputFailed(String),
    ScreenPermissionDenied,
    /// Paylaşılan pencere ya da ekran artık yok.
    ScreenSourceGone,
    ScreenFailed(String),
    CameraPermissionDenied,
    CameraMissing,
    CameraFailed(String),
}

impl fmt::Display for VoiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TokenRejected => f.write_str("token rejected"),
            Self::ConnectFailed(e) => write!(f, "connection failed: {e}"),
            Self::Disconnected(reason) => write!(f, "disconnected: {reason:?}"),
            Self::NotInRoom => f.write_str("not in a room"),
            Self::NotPermitted => f.write_str("publishing not permitted"),
            Self::PublishFailed(e) => write!(f, "publishing failed: {e}"),
            Self::MicPermissionDenied => f.write_str("microphone permission denied"),
            Self::MicMissing => f.write_str("no microphone"),
            Self::MicFailed(e) => write!(f, "microphone failed: {e}"),
            Self::OutputMissing => f.write_str("no audio output"),
            Self::OutputFailed(e) => write!(f, "audio output failed: {e}"),
            Self::ScreenPermissionDenied => f.write_str("screen recording permission denied"),
            Self::ScreenSourceGone => f.write_str("shared screen or window is gone"),
            Self::ScreenFailed(e) => write!(f, "screen capture failed: {e}"),
            Self::CameraPermissionDenied => f.write_str("camera permission denied"),
            Self::CameraMissing => f.write_str("no camera"),
            Self::CameraFailed(e) => write!(f, "camera failed: {e}"),
        }
    }
}

impl std::error::Error for VoiceError {}

#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Status(Status),
    Local(LocalState),
    /// Tam liste; ilk sırada yerel kullanıcı, sonra katılma sırası.
    Participants(Vec<Participant>),
    /// Konuşanların tam listesi.
    Speaking(Vec<String>),
    /// Süzgeç sonrası düzey (RMS 0..1), en çok saniyede 20.
    MicLevel {
        level: f32,
        speaking: bool,
    },
    /// Aynı `(identity, kind)` için yeniden gelirse öncekinin yerini alır.
    VideoAdded {
        identity: String,
        kind: VideoKind,
        slot: VideoSlot,
        is_local: bool,
    },
    VideoRemoved {
        identity: String,
        kind: VideoKind,
    },
    DevicesChanged(AudioDevices),
    /// Kullanılan aygıtın kimliği; seçili aygıt yoksa `fallback`.
    InputOpened {
        device: String,
        fallback: bool,
    },
    OutputOpened {
        device: String,
        fallback: bool,
    },
    /// Aygıtın açılmasından ilk işlenmiş ses karesine kadar geçen süre.
    MicStarted {
        delay_ms: u32,
    },
    Error(VoiceError),
}
