use std::fmt;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Sunucu hata durumuyla yanıtladı.
    Http,
    Network,
    Timeout,
    /// Yanıt anlaşılamadı ya da beklenenden büyük.
    Decode,
    /// İstek gönderilmeden istemcide reddedildi.
    Invalid,
}

/// `message` kullanıcıya gösterilebilir (Türkçe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub kind: ErrorKind,
    /// HTTP durum kodu; yanıt hiç gelmediyse `None`.
    pub status: Option<u16>,
    /// Sunucunun hata kodu (`bad_request`, `rate_limited`...).
    pub code: Option<String>,
    pub message: String,
    pub retry_after: Option<Duration>,
}

impl ApiError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            status: None,
            code: None,
            message: message.into(),
            retry_after: None,
        }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, message)
    }

    pub(crate) fn decode() -> Self {
        Self::new(ErrorKind::Decode, "Sunucudan beklenmeyen bir yanıt geldi")
    }

    /// reqwest hatası adres içerebildiği için metni taşınmaz.
    pub(crate) fn transport(error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::new(ErrorKind::Timeout, "İstek zaman aşımına uğradı")
        } else {
            Self::new(ErrorKind::Network, "Sunucuya ulaşılamadı")
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == Some(401)
    }

    pub fn is_rate_limited(&self) -> bool {
        self.status == Some(429)
    }

    pub fn is_not_found(&self) -> bool {
        self.status == Some(404)
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}
