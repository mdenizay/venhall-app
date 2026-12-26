//! Cihaz ayarları: işletim sisteminin yapılandırma klasöründe JSON. Oturum anahtarı burada durmaz.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoiseFilter {
    Off,
    Standard,
    #[default]
    Strong,
}

impl NoiseFilter {
    pub const ALL: [Self; 3] = [Self::Off, Self::Standard, Self::Strong];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Kapalı",
            Self::Standard => "Standart",
            Self::Strong => "Güçlü",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputMode {
    #[default]
    Activity,
    PushToTalk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shortcuts {
    pub mute: Option<String>,
    pub deafen: Option<String>,
    pub push_to_talk: Option<String>,
}

impl Default for Shortcuts {
    fn default() -> Self {
        #[cfg(target_os = "macos")]
        let base = "super+shift";
        #[cfg(not(target_os = "macos"))]
        let base = "control+shift";
        Self {
            mute: Some(format!("{base}+KeyM")),
            deafen: Some(format!("{base}+KeyD")),
            push_to_talk: Some("control+shift+Space".into()),
        }
    }
}

/// Kişi başı ses tercihi (bu cihazda).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserAudio {
    pub volume: f32,
    pub muted: bool,
}

impl Default for UserAudio {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub camera_device: Option<String>,
    pub noise_filter: NoiseFilter,
    /// Güçlü filtrenin hassasiyeti, 0..=1.
    pub sensitivity: f32,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    pub input_mode: InputMode,
    pub shortcuts: Shortcuts,
    pub users: BTreeMap<String, UserAudio>,
    pub last_server: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            camera_device: None,
            noise_filter: NoiseFilter::Strong,
            sensitivity: 0.5,
            echo_cancellation: true,
            auto_gain: true,
            input_mode: InputMode::Activity,
            shortcuts: Shortcuts::default(),
            users: BTreeMap::new(),
            last_server: None,
        }
    }
}

impl Settings {
    /// Sınır dışı değerleri güvenli aralığa çeker.
    fn sanitize(mut self) -> Self {
        let unit = |v: f32, max: f32, or: f32| if v.is_finite() { v.clamp(0.0, max) } else { or };
        self.sensitivity = unit(self.sensitivity, 1.0, 0.5);
        for user in self.users.values_mut() {
            user.volume = unit(user.volume, 2.0, 1.0);
        }
        self
    }

    pub fn default_path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("Venhall").join("settings.json"))
    }

    /// Dosya yoksa ya da bozuksa varsayılanlar; bozuk dosya `.bak` olarak saklanır.
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(settings) => settings.sanitize(),
            Err(_) => {
                let _ = fs::rename(path, path.with_extension("json.bak"));
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("venhall-settings-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    #[test]
    fn missing_file_gives_safe_defaults() {
        let s = Settings::load(&scratch("missing"));
        assert_eq!(s.noise_filter, NoiseFilter::Strong);
        assert!(s.echo_cancellation && s.auto_gain);
    }

    #[test]
    fn corrupt_file_is_kept_aside() {
        let path = scratch("corrupt");
        fs::write(&path, b"{not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert!(path.with_extension("json.bak").exists());
    }

    #[test]
    fn round_trip_and_partial_files() {
        let path = scratch("round");
        let mut s = Settings {
            noise_filter: NoiseFilter::Standard,
            ..Default::default()
        };
        s.users.insert(
            "u1".into(),
            UserAudio {
                volume: 1.5,
                muted: true,
            },
        );
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);

        fs::write(&path, br#"{"sensitivity": 7.0, "unknown": 1}"#).unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.sensitivity, 1.0);
        assert_eq!(s.noise_filter, NoiseFilter::Strong);
    }
}
