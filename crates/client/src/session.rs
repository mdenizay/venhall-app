//! Oturum anahtarının işletim sistemi anahtar zincirinde saklanması.
//!
//! Çağrılar senkrondur ve işletim sistemi izin penceresi açabilir; async koddan
//! `spawn_blocking` ile çağırın. Anahtar, API kaynağı başına ayrı kayıttır.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use url::Url;

use crate::token::Token;

pub const KEYCHAIN_SERVICE: &str = "com.venhall.app";

/// Ayrıntı bilerek taşınmaz: platform hatası saklanan değeri içerebilir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionError;

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Oturum anahtar zincirine erişilemedi")
    }
}

impl std::error::Error for SessionError {}

pub trait SessionStore: Send + Sync {
    fn load(&self, base_url: &str) -> Result<Option<Token>, SessionError>;
    fn save(&self, base_url: &str, token: &Token) -> Result<(), SessionError>;
    /// Kayıt yoksa da başarılıdır.
    fn clear(&self, base_url: &str) -> Result<(), SessionError>;
}

fn account(base_url: &str) -> Result<String, SessionError> {
    let url = Url::parse(base_url).map_err(|_| SessionError)?;
    Ok(url.origin().ascii_serialization())
}

/// Testler için bellek içi depo.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, Token>>);

impl SessionStore for MemoryStore {
    fn load(&self, base_url: &str) -> Result<Option<Token>, SessionError> {
        let map = self.0.lock().map_err(|_| SessionError)?;
        Ok(map.get(&account(base_url)?).cloned())
    }

    fn save(&self, base_url: &str, token: &Token) -> Result<(), SessionError> {
        let mut map = self.0.lock().map_err(|_| SessionError)?;
        map.insert(account(base_url)?, token.clone());
        Ok(())
    }

    fn clear(&self, base_url: &str) -> Result<(), SessionError> {
        let mut map = self.0.lock().map_err(|_| SessionError)?;
        map.remove(&account(base_url)?);
        Ok(())
    }
}

/// macOS Anahtar Zinciri / Windows Kimlik Bilgisi Yöneticisi.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub struct KeychainStore {
    service: String,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Default for KeychainStore {
    fn default() -> Self {
        Self::with_service(KEYCHAIN_SERVICE)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl KeychainStore {
    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, base_url: &str) -> Result<keyring::Entry, SessionError> {
        keyring::Entry::new(&self.service, &account(base_url)?).map_err(|_| SessionError)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl SessionStore for KeychainStore {
    fn load(&self, base_url: &str) -> Result<Option<Token>, SessionError> {
        match self.entry(base_url)?.get_password() {
            Ok(value) => Ok(Token::new(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(SessionError),
        }
    }

    fn save(&self, base_url: &str, token: &Token) -> Result<(), SessionError> {
        self.entry(base_url)?
            .set_password(token.expose())
            .map_err(|_| SessionError)
    }

    fn clear(&self, base_url: &str) -> Result<(), SessionError> {
        match self.entry(base_url)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(SessionError),
        }
    }
}
