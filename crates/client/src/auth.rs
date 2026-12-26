//! Tarayıcıyla giriş: PKCE ve `127.0.0.1` geri dönüşü (`app-login.ts`).

use std::fmt;
use std::io;
use std::net::Ipv4Addr;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::redirect;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::api::{build, client_builder, decode, parse_base_url, send};
use crate::error::ApiError;
use crate::token::Token;

pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(180);
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HEAD: usize = 8 * 1024;
const MAX_CONNECTIONS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginError {
    /// Kullanıcı tarayıcıda "Vazgeç" dedi.
    Denied,
    TimedOut,
    Cancelled,
    Browser,
    /// Yerel dinleyici açılamadı.
    Listener,
    Api(ApiError),
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Denied => "Giriş reddedildi",
            Self::TimedOut => "Giriş süresi doldu, yeniden deneyin",
            Self::Cancelled => "Giriş iptal edildi",
            Self::Browser => "Tarayıcı açılamadı",
            Self::Listener => "Giriş için yerel bağlantı açılamadı",
            Self::Api(error) => &error.message,
        })
    }
}

impl std::error::Error for LoginError {}

impl From<ApiError> for LoginError {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

/// En çok 3 dakika bekler. Gelecek bırakılır ya da `cancel` tetiklenirse port kapanır.
pub async fn login(
    base_url: &str,
    open_browser: impl FnOnce(&str) -> io::Result<()>,
    cancel: CancellationToken,
) -> Result<Token, LoginError> {
    login_with_timeout(base_url, open_browser, cancel, LOGIN_TIMEOUT).await
}

/// `login`, süre sınırı verilerek.
pub async fn login_with_timeout(
    base_url: &str,
    open_browser: impl FnOnce(&str) -> io::Result<()>,
    cancel: CancellationToken,
    timeout: Duration,
) -> Result<Token, LoginError> {
    let base = parse_base_url(base_url)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| LoginError::Listener)?;
    let port = listener
        .local_addr()
        .map_err(|_| LoginError::Listener)?
        .port();
    let verifier = random_secret()?;
    let state = random_secret()?;
    let url = authorize_url(&base, port, &challenge_of(&verifier), &state);

    if cancel.is_cancelled() {
        return Err(LoginError::Cancelled);
    }
    open_browser(url.as_str()).map_err(|_| LoginError::Browser)?;

    let code = tokio::select! {
        () = cancel.cancelled() => return Err(LoginError::Cancelled),
        () = tokio::time::sleep(timeout) => return Err(LoginError::TimedOut),
        code = wait_for_callback(listener, &state) => code?,
    };

    tokio::select! {
        () = cancel.cancelled() => Err(LoginError::Cancelled),
        token = exchange(&base, &code, &verifier) => Ok(token?),
    }
}

fn authorize_url(base: &Url, port: u16, challenge: &str, state: &str) -> Url {
    let mut url = base.clone();
    url.set_path("/app-login");
    url.query_pairs_mut()
        .append_pair("port", &port.to_string())
        .append_pair("challenge", challenge)
        .append_pair("state", state);
    url
}

fn random_secret() -> Result<String, LoginError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| LoginError::Listener)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

async fn exchange(base: &Url, code: &str, verifier: &str) -> Result<Token, ApiError> {
    #[derive(Deserialize)]
    struct Body {
        token: String,
    }
    let http = build(
        client_builder()
            .timeout(Duration::from_secs(20))
            .redirect(redirect::Policy::none()),
    )?;
    let url = base
        .join("/api/auth/app/token")
        .map_err(|_| ApiError::decode())?;
    let request = http
        .post(url)
        .json(&json!({ "code": code, "verifier": verifier }));
    let body: Body = decode(send(request).await?).await?;
    Token::new(body.token).ok_or_else(ApiError::decode)
}

#[derive(Debug, PartialEq)]
enum Callback {
    Code(String),
    Denied,
}

/// Geçerli geri dönüş gelene kadar dinler; diğer istekler (favicon, yanlış `state`) yok sayılır.
async fn wait_for_callback(listener: TcpListener, state: &str) -> Result<String, LoginError> {
    // Tarayıcının boş açtığı bağlantı asıl isteği bekletmesin diye eşzamanlı işlenir.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                match accepted {
                    Ok((stream, _)) => {
                        connections.spawn(handle(stream, state.to_owned()));
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
            Some(done) = connections.join_next() => {
                match done {
                    Ok(Some(Callback::Code(code))) => return Ok(code),
                    Ok(Some(Callback::Denied)) => return Err(LoginError::Denied),
                    _ => {}
                }
            }
        }
    }
}

async fn handle(mut stream: TcpStream, state: String) -> Option<Callback> {
    let target = tokio::time::timeout(READ_TIMEOUT, read_target(&mut stream))
        .await
        .ok()??;
    let url = Url::parse("http://127.0.0.1").ok()?.join(&target).ok()?;
    let (status, text, result) = if url.path() != "/callback" {
        ("404 Not Found", "Sayfa bulunamadı.", None)
    } else {
        match parse_callback(&url, &state) {
            Some(Callback::Code(code)) => (
                "200 OK",
                "Uygulamaya dönebilirsin.",
                Some(Callback::Code(code)),
            ),
            Some(Callback::Denied) => (
                "200 OK",
                "Giriş iptal edildi. Uygulamaya dönebilirsin.",
                Some(Callback::Denied),
            ),
            None => ("400 Bad Request", "Geçersiz giriş isteği.", None),
        }
    };
    // Yanıt yazılamasa da alınan kod geçerlidir.
    let _ = respond(&mut stream, status, text).await;
    result
}

fn parse_callback(url: &Url, expected_state: &str) -> Option<Callback> {
    let param = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if param("state")? != expected_state {
        return None;
    }
    match param("error") {
        Some(error) => (error == "denied").then_some(Callback::Denied),
        None => param("code")
            .filter(|c| !c.is_empty() && c.len() <= 256)
            .map(Callback::Code),
    }
}

/// `GET` isteğinin hedefini döndürür.
async fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 || head.len() + read > MAX_HEAD {
            return None;
        }
        head.extend_from_slice(&chunk[..read]);
    }
    let line = head.split(|&b| b == b'\r').next()?;
    let mut parts = std::str::from_utf8(line).ok()?.split(' ');
    let (method, target) = (parts.next()?, parts.next()?);
    (method == "GET" && target.starts_with('/') && !target.starts_with("//"))
        .then(|| target.to_owned())
}

async fn respond(stream: &mut TcpStream, status: &str, text: &str) -> io::Result<()> {
    let page = format!(
        "<!doctype html><html lang=\"tr\"><meta charset=\"utf-8\"><title>Venhall</title>\
         <body style=\"font-family:system-ui,sans-serif;text-align:center;margin-top:20vh\">\
         <h1>Venhall</h1><p>{text}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc_7636_example() {
        assert_eq!(
            challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn secrets_are_fresh_and_within_contract() {
        let (a, b) = (random_secret().unwrap(), random_secret().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.len(), 43);
        assert_eq!(challenge_of(&a).len(), 43);
    }

    #[test]
    fn callback_requires_matching_state() {
        let parse = |q: &str| {
            let url = Url::parse(&format!("http://127.0.0.1/callback?{q}")).unwrap();
            parse_callback(&url, "s1")
        };
        assert_eq!(
            parse("code=abc&state=s1"),
            Some(Callback::Code("abc".into()))
        );
        assert_eq!(parse("error=denied&state=s1"), Some(Callback::Denied));
        assert_eq!(parse("code=abc&state=s2"), None);
        assert_eq!(parse("code=abc"), None);
        assert_eq!(parse("error=denied&state=s2"), None);
        assert_eq!(parse("state=s1"), None);
    }
}
