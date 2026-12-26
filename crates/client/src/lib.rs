//! Venhall API istemcisi: REST, WebSocket, tarayıcıyla giriş, oturum saklama ve durum.

pub mod api;
pub mod auth;
pub mod content;
mod error;
pub mod session;
pub mod state;
mod token;
pub mod types;
pub mod ws;

pub use api::Api;
pub use error::{ApiError, ErrorKind};
pub use token::Token;
pub use tokio_util::sync::CancellationToken;

/// Üretim adresi.
pub const DEFAULT_BASE_URL: &str = "https://venhall.com";

pub const USER_AGENT: &str = concat!("venhall-app/", env!("CARGO_PKG_VERSION"));
