//! Genel kısayollar: uygulama odakta değilken de çalışır. Ana iş parçacığında kurulur.

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::settings::{InputMode, Settings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Mute,
    Deafen,
    PushToTalk,
}

impl Action {
    pub const ALL: [Self; 3] = [Self::Mute, Self::Deafen, Self::PushToTalk];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mute => "Mikrofonu aç/kapat",
            Self::Deafen => "Sağırlaştır",
            Self::PushToTalk => "Bas-konuş",
        }
    }

    pub fn binding(self, settings: &Settings) -> Option<&String> {
        let s = &settings.shortcuts;
        match self {
            Self::Mute => s.mute.as_ref(),
            Self::Deafen => s.deafen.as_ref(),
            Self::PushToTalk => s.push_to_talk.as_ref(),
        }
    }
}

/// `Drop`, kayıtlı kısayolları sisteme geri verir.
pub struct Hotkeys {
    manager: GlobalHotKeyManager,
    registered: Vec<(Action, HotKey)>,
}

pub type Events = UnboundedReceiver<(u32, bool)>;

impl Hotkeys {
    /// Süreçte bir kez çağrılır. İkinci değer: (kimlik, basıldı mı) akışı.
    pub fn new() -> Option<(Self, Events)> {
        let manager = GlobalHotKeyManager::new().ok()?;
        let (tx, rx) = unbounded();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            let _ = tx.unbounded_send((event.id, event.state == HotKeyState::Pressed));
        }));
        Some((
            Self {
                manager,
                registered: Vec::new(),
            },
            rx,
        ))
    }

    pub fn action(&self, id: u32) -> Option<Action> {
        self.registered
            .iter()
            .find(|(_, key)| key.id() == id)
            .map(|(action, _)| *action)
    }

    pub fn clear(&mut self) {
        for (_, key) in self.registered.drain(..) {
            let _ = self.manager.unregister(key);
        }
    }

    /// Kaydedilemeyen eylemleri döndürür. Bas-konuş yalnızca o kipte kaydedilir.
    pub fn apply(&mut self, settings: &Settings) -> Vec<Action> {
        self.clear();
        let mut failed = Vec::new();
        for action in Action::ALL {
            if action == Action::PushToTalk && settings.input_mode != InputMode::PushToTalk {
                continue;
            }
            let Some(binding) = action.binding(settings) else {
                continue;
            };
            match binding.parse::<HotKey>() {
                Ok(key) if self.manager.register(key).is_ok() => {
                    self.registered.push((action, key))
                }
                _ => failed.push(action),
            }
        }
        failed
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        self.clear();
    }
}

/// GPUI tuş vuruşunu kısayol metnine çevirir. Harf ve sayılar değiştirici ister.
pub fn binding_from(
    key: &str,
    control: bool,
    alt: bool,
    shift: bool,
    platform: bool,
) -> Option<String> {
    let code = match key {
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic() => {
            format!("Key{}", k.to_ascii_uppercase())
        }
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() => format!("Digit{k}"),
        "space" => "Space".into(),
        "up" => "ArrowUp".into(),
        "down" => "ArrowDown".into(),
        "left" => "ArrowLeft".into(),
        "right" => "ArrowRight".into(),
        "`" => "Backquote".into(),
        "-" => "Minus".into(),
        "=" => "Equal".into(),
        "," => "Comma".into(),
        "." => "Period".into(),
        "/" => "Slash".into(),
        ";" => "Semicolon".into(),
        "insert" => "Insert".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        k if k.starts_with('f') && k[1..].parse::<u8>().is_ok_and(|n| (1..=20).contains(&n)) => {
            k.to_ascii_uppercase()
        }
        _ => return None,
    };
    let function_key = code.starts_with('F') && code.len() > 1;
    if !(control || alt || platform || function_key) {
        return None;
    }
    let mut parts = Vec::new();
    for (on, name) in [
        (control, "control"),
        (alt, "alt"),
        (shift, "shift"),
        (platform, "super"),
    ] {
        if on {
            parts.push(name);
        }
    }
    parts.push(&code);
    Some(parts.join("+"))
}

/// Ekranda gösterilen biçim.
pub fn display(binding: &str) -> Vec<String> {
    let mac = cfg!(target_os = "macos");
    binding
        .split('+')
        .map(|part| match part {
            "control" => if mac { "⌃" } else { "Ctrl" }.into(),
            "alt" => if mac { "⌥" } else { "Alt" }.into(),
            "shift" => if mac { "⇧" } else { "Shift" }.into(),
            "super" => if mac { "⌘" } else { "Win" }.into(),
            "Space" => "Boşluk".into(),
            k => k
                .trim_start_matches("Key")
                .trim_start_matches("Digit")
                .into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_bindings_parse_back() {
        let b = binding_from("m", false, false, true, true).unwrap();
        assert_eq!(b, "shift+super+KeyM");
        assert!(b.parse::<HotKey>().is_ok());
        for key in ["space", "5", "up", "`", "f9", "pageup"] {
            let b = binding_from(key, true, false, false, false).unwrap();
            assert!(b.parse::<HotKey>().is_ok(), "{b}");
        }
        assert!(binding_from("m", false, false, true, false).is_none());
        assert!(binding_from("f9", false, false, false, false).is_some());
        assert!(binding_from("shift", true, false, false, false).is_none());
    }

    #[test]
    fn default_bindings_parse() {
        let s = Settings::default();
        for action in Action::ALL {
            assert!(action.binding(&s).unwrap().parse::<HotKey>().is_ok());
        }
    }
}
