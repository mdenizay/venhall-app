//! Tipli REST çağrıları.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::header::{AUTHORIZATION, HeaderValue, RETRY_AFTER};
use reqwest::{Method, RequestBuilder, Response, StatusCode, redirect};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use url::{Host, Url};

use crate::content::{EMOJI_MAX, js_trim, utf16_len, validate_content};
use crate::error::{ApiError, ErrorKind};
use crate::token::Token;
use crate::types::{Gif, Me, Message, Server, ServerDetail, VoiceAction, VoiceToken};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Bu kadar kısa `Retry-After` GET isteğinde beklenip bir kez daha denenir.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(5);
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Yeni mesaj.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutgoingMessage {
    pub content: String,
    /// Yanıtlanan mesajın kimliği.
    pub reply_to: Option<String>,
    /// Fısıltı alıcısının kullanıcı kimliği.
    pub whisper_to: Option<String>,
}

#[derive(Clone)]
pub struct Api {
    inner: Arc<Inner>,
}

struct Inner {
    base: Url,
    token: Token,
    /// Yönlendirme izlemez; anahtar yalnızca bununla gider.
    http: reqwest::Client,
    /// Dış görseller için anahtarsız istemci.
    external: reqwest::Client,
}

impl fmt::Debug for Api {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Api")
            .field("base", &self.inner.base.as_str())
            .finish_non_exhaustive()
    }
}

/// Yalnızca kök adres kabul edilir; şifresiz `http` sadece yerel makine için.
pub(crate) fn parse_base_url(base: &str) -> Result<Url, ApiError> {
    let invalid = || ApiError::invalid("Sunucu adresi geçersiz");
    let url = Url::parse(base).map_err(|_| invalid())?;
    let secure = url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url));
    let bare = url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    if secure && bare && url.host().is_some() {
        Ok(url)
    } else {
        Err(invalid())
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        None => false,
    }
}

pub(crate) fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .use_rustls_tls()
        .user_agent(crate::USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .referer(false)
}

pub(crate) fn build(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, ApiError> {
    builder
        .build()
        .map_err(|_| ApiError::new(ErrorKind::Network, "Ağ istemcisi kurulamadı"))
}

/// Yol parçasını kodlar; `.` ve `..` adresi değiştireceği için reddedilir.
fn segment(value: &str) -> Result<String, ApiError> {
    if matches!(value, "" | "." | "..") {
        return Err(ApiError::invalid("Geçersiz istek"));
    }
    Ok(utf8_percent_encode(value, NON_ALPHANUMERIC).to_string())
}

impl Api {
    pub fn new(base_url: &str, token: Token) -> Result<Self, ApiError> {
        let base = parse_base_url(base_url)?;
        let loopback = is_loopback(&base);
        let http = build(
            client_builder()
                .timeout(REQUEST_TIMEOUT)
                .redirect(redirect::Policy::none()),
        )?;
        let external = build(client_builder().timeout(REQUEST_TIMEOUT).redirect(
            redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() < 5 && external_allowed(attempt.url(), loopback) {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }),
        ))?;
        Ok(Self {
            inner: Arc::new(Inner {
                base,
                token,
                http,
                external,
            }),
        })
    }

    /// API kökü (`https://venhall.com/`).
    pub fn base_url(&self) -> &Url {
        &self.inner.base
    }

    pub(crate) fn authorization(&self) -> HeaderValue {
        let mut value = HeaderValue::from_str(&format!("Bearer {}", self.inner.token.expose()))
            .expect("Token yalnızca görünür ASCII içerir");
        value.set_sensitive(true);
        value
    }

    fn request(&self, method: Method, path: &str) -> Result<RequestBuilder, ApiError> {
        let url = self
            .inner
            .base
            .join(&format!("/api{path}"))
            .map_err(|_| ApiError::invalid("Geçersiz istek"))?;
        Ok(self
            .inner
            .http
            .request(method, url)
            .header(AUTHORIZATION, self.authorization()))
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        let first = send(self.request(Method::GET, path)?).await;
        let response = match first {
            Err(error) if error.is_rate_limited() => match error.retry_after {
                Some(wait) if wait <= MAX_RETRY_WAIT => {
                    tokio::time::sleep(wait).await;
                    send(self.request(Method::GET, path)?).await?
                }
                _ => return Err(error),
            },
            other => other?,
        };
        decode(response).await
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T, ApiError> {
        let mut request = self.request(method, path)?;
        if let Some(body) = body {
            request = request.json(&body);
        }
        decode(send(request).await?).await
    }

    async fn empty(&self, method: Method, path: &str, body: Option<Value>) -> Result<(), ApiError> {
        let mut request = self.request(method, path)?;
        if let Some(body) = body {
            request = request.json(&body);
        }
        send(request).await?;
        Ok(())
    }

    pub async fn me(&self) -> Result<Me, ApiError> {
        self.get("/me").await
    }

    pub async fn servers(&self) -> Result<Vec<Server>, ApiError> {
        self.get("/servers").await
    }

    pub async fn server(&self, server_id: &str) -> Result<ServerDetail, ApiError> {
        self.get(&format!("/servers/{}", segment(server_id)?)).await
    }

    /// Eskiden yeniye sıralı; `limit` 1..=100.
    pub async fn messages(
        &self,
        channel_id: &str,
        before: Option<&str>,
        limit: u32,
    ) -> Result<Vec<Message>, ApiError> {
        let mut path = format!(
            "/channels/{}/messages?limit={}",
            segment(channel_id)?,
            limit.clamp(1, 100)
        );
        if let Some(before) = before {
            path.push_str("&before=");
            path.push_str(&segment(before)?);
        }
        self.get(&path).await
    }

    pub async fn send_message(
        &self,
        channel_id: &str,
        message: &OutgoingMessage,
    ) -> Result<Message, ApiError> {
        let content =
            validate_content(&message.content).map_err(|e| ApiError::invalid(e.message()))?;
        let mut body = json!({ "content": content });
        if let Some(reply_to) = &message.reply_to {
            body["replyTo"] = json!(reply_to);
        }
        if let Some(whisper_to) = &message.whisper_to {
            body["whisperTo"] = json!(whisper_to);
        }
        let path = format!("/channels/{}/messages", segment(channel_id)?);
        self.call(Method::POST, &path, Some(body)).await
    }

    pub async fn edit_message(&self, message_id: &str, content: &str) -> Result<Message, ApiError> {
        let content = validate_content(content).map_err(|e| ApiError::invalid(e.message()))?;
        let path = format!("/messages/{}", segment(message_id)?);
        self.call(Method::PATCH, &path, Some(json!({ "content": content })))
            .await
    }

    pub async fn delete_message(&self, message_id: &str) -> Result<(), ApiError> {
        let path = format!("/messages/{}", segment(message_id)?);
        self.empty(Method::DELETE, &path, None).await
    }

    pub async fn add_reaction(&self, message_id: &str, emoji: &str) -> Result<Message, ApiError> {
        self.call(Method::PUT, &reaction_path(message_id, emoji)?, None)
            .await
    }

    pub async fn remove_reaction(
        &self,
        message_id: &str,
        emoji: &str,
    ) -> Result<Message, ApiError> {
        self.call(Method::DELETE, &reaction_path(message_id, emoji)?, None)
            .await
    }

    /// Boş sorgu popülerleri getirir; 404 GIF aramasının kapalı olduğunu gösterir.
    pub async fn gifs(&self, query: &str) -> Result<Vec<Gif>, ApiError> {
        let query = utf8_percent_encode(js_trim(query), NON_ALPHANUMERIC);
        self.get(&format!("/gifs?q={query}")).await
    }

    /// Avatar ya da GIF baytları. Anahtar yalnızca API kaynağındaki adrese gönderilir.
    pub async fn image(&self, url: &str) -> Result<Vec<u8>, ApiError> {
        let invalid = || ApiError::invalid("Görsel adresi geçersiz");
        let url = self.inner.base.join(url).map_err(|_| invalid())?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid());
        }
        let request = if url.origin() == self.inner.base.origin() {
            self.inner
                .http
                .get(url)
                .header(AUTHORIZATION, self.authorization())
        } else if external_allowed(&url, is_loopback(&self.inner.base)) {
            self.inner.external.get(url)
        } else {
            return Err(invalid());
        };
        let mut response = send(request).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| ApiError::transport(&e))?
        {
            if bytes.len() + chunk.len() > MAX_IMAGE_BYTES {
                return Err(ApiError::new(ErrorKind::Decode, "Görsel çok büyük"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    pub async fn voice_token(&self, channel_id: &str) -> Result<VoiceToken, ApiError> {
        let path = format!("/channels/{}/voice/token", segment(channel_id)?);
        self.call(Method::POST, &path, None).await
    }

    pub async fn moderate_voice(
        &self,
        channel_id: &str,
        user_id: &str,
        action: VoiceAction,
    ) -> Result<(), ApiError> {
        let path = format!("/channels/{}/voice/moderate", segment(channel_id)?);
        let body = json!({ "userId": user_id, "action": action });
        self.empty(Method::POST, &path, Some(body)).await
    }

    /// Sunucudaki oturumu kapatır; saklanan anahtarı ayrıca silmek gerekir.
    pub async fn logout(&self) -> Result<(), ApiError> {
        self.empty(Method::POST, "/auth/logout", None).await
    }
}

fn reaction_path(message_id: &str, emoji: &str) -> Result<String, ApiError> {
    let emoji = js_trim(emoji);
    if utf16_len(emoji) > EMOJI_MAX {
        return Err(ApiError::invalid("Geçersiz emoji"));
    }
    Ok(format!(
        "/messages/{}/reactions/{}",
        segment(message_id)?,
        segment(emoji)?
    ))
}

fn external_allowed(url: &Url, base_is_loopback: bool) -> bool {
    url.scheme() == "https" || (base_is_loopback && url.scheme() == "http" && is_loopback(url))
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    code: String,
    message: String,
}

/// 2xx dışındaki her yanıtı (yönlendirme dahil) hataya çevirir.
pub(crate) async fn send(request: RequestBuilder) -> Result<Response, ApiError> {
    let response = request.send().await.map_err(|e| ApiError::transport(&e))?;
    if response.status().is_success() {
        return Ok(response);
    }
    Err(http_error(response).await)
}

pub(crate) async fn http_error(response: Response) -> ApiError {
    let status = response.status();
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok()?.trim().parse().ok())
        .map(Duration::from_secs);
    let body = response.json::<ErrorBody>().await.ok();
    let (code, message) = match body {
        Some(body) => (Some(body.error.code), body.error.message),
        None => (None, default_message(status).to_owned()),
    };
    ApiError {
        kind: ErrorKind::Http,
        status: Some(status.as_u16()),
        code,
        message,
        retry_after,
    }
}

fn default_message(status: StatusCode) -> &'static str {
    match status {
        StatusCode::UNAUTHORIZED => "Oturum açmanız gerekiyor",
        StatusCode::TOO_MANY_REQUESTS => "Çok fazla istek, biraz bekleyin",
        _ => "Bir şeyler ters gitti",
    }
}

pub(crate) async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ApiError> {
    let bytes = response
        .bytes()
        .await
        .map_err(|e| ApiError::transport(&e))?;
    serde_json::from_slice(&bytes).map_err(|_| ApiError::decode())
}
