//! `/api/ws`: ping, ölü bağlantı tespiti ve artan aralıkla yeniden bağlanma.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::header::{
    AUTHORIZATION, CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION,
    UPGRADE,
};
use reqwest::{StatusCode, Upgraded, redirect};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, MissedTickBehavior, sleep, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as Frame;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::api::{Api, build, client_builder, http_error};
use crate::error::ApiError;
use crate::types::ServerEvent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsEvent {
    /// Her bağlantıda bir kez; kaçan olaylar için veriyi baştan çekin.
    Connected {
        user_id: String,
    },
    /// Bağlantı koptu; yeniden denenecek.
    Disconnected,
    /// Oturum geçersiz; yeniden denenmez ve kanal kapanır.
    Unauthorized,
    Event(ServerEvent),
}

#[derive(Debug, Clone, Copy)]
pub struct WsConfig {
    pub ping_interval: Duration,
    /// Bu süre hiçbir şey gelmezse bağlantı ölü sayılır.
    pub idle_timeout: Duration,
    /// El sıkışma ve `ready` için sınır.
    pub connect_timeout: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
}

impl Default for WsConfig {
    fn default() -> Self {
        Self {
            ping_interval: Duration::from_secs(25),
            idle_timeout: Duration::from_secs(40),
            connect_timeout: Duration::from_secs(15),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
        }
    }
}

/// Alıcı bırakılınca bağlantı kapanır.
pub fn connect(handle: &Handle, api: &Api) -> UnboundedReceiver<WsEvent> {
    connect_with(handle, api, WsConfig::default())
}

pub fn connect_with(handle: &Handle, api: &Api, config: WsConfig) -> UnboundedReceiver<WsEvent> {
    let (tx, rx) = unbounded_channel();
    let api = api.clone();
    handle.spawn(async move {
        tokio::select! {
            () = tx.closed() => {}
            () = run(&api, config, &tx) => {}
        }
    });
    rx
}

enum End {
    Unauthorized,
    /// `ready` alındıysa `true`.
    Lost {
        ready: bool,
        retry_after: Option<Duration>,
    },
}

async fn run(api: &Api, config: WsConfig, tx: &UnboundedSender<WsEvent>) {
    let mut attempt = 0u32;
    loop {
        match session(api, config, tx).await {
            End::Unauthorized => {
                let _ = tx.send(WsEvent::Unauthorized);
                return;
            }
            End::Lost { ready, retry_after } => {
                if ready {
                    attempt = 0;
                    let _ = tx.send(WsEvent::Disconnected);
                }
                let wait = backoff(config, attempt).max(retry_after.unwrap_or_default());
                attempt = attempt.saturating_add(1);
                sleep(wait).await;
            }
        }
    }
}

/// Üstel artış; yarısı rastgele, böylece istemciler aynı anda yüklenmez.
fn backoff(config: WsConfig, attempt: u32) -> Duration {
    let full = config
        .backoff_min
        .saturating_mul(2u32.saturating_pow(attempt.min(16)))
        .min(config.backoff_max);
    let random = f64::from(getrandom::u32().unwrap_or(0)) / f64::from(u32::MAX);
    full / 2 + (full / 2).mul_f64(random)
}

async fn open(api: &Api) -> Result<WebSocketStream<Upgraded>, ApiError> {
    let http = build(
        client_builder()
            .redirect(redirect::Policy::none())
            .http1_only(),
    )?;
    let url = api
        .base_url()
        .join("/api/ws")
        .map_err(|_| ApiError::decode())?;
    let key = generate_key();
    let request = http
        .get(url)
        .header(AUTHORIZATION, api.authorization())
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header(SEC_WEBSOCKET_VERSION, "13")
        .header(SEC_WEBSOCKET_KEY, &key);
    let response = request.send().await.map_err(|e| ApiError::transport(&e))?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(http_error(response).await);
    }
    let accept = response.headers().get(SEC_WEBSOCKET_ACCEPT);
    if accept.map(|v| v.as_bytes()) != Some(derive_accept_key(key.as_bytes()).as_bytes()) {
        return Err(ApiError::decode());
    }
    let upgraded = response
        .upgrade()
        .await
        .map_err(|e| ApiError::transport(&e))?;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(4 << 20))
        .max_frame_size(Some(4 << 20));
    Ok(WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(limits)).await)
}

async fn session(api: &Api, config: WsConfig, tx: &UnboundedSender<WsEvent>) -> End {
    let lost = |ready, retry_after| End::Lost { ready, retry_after };
    let socket = match timeout(config.connect_timeout, open(api)).await {
        Ok(Ok(socket)) => socket,
        Ok(Err(error)) if error.is_unauthorized() => return End::Unauthorized,
        Ok(Err(error)) => return lost(false, error.retry_after),
        Err(_) => return lost(false, None),
    };
    let (mut sink, mut stream) = socket.split();
    let mut ping =
        tokio::time::interval_at(Instant::now() + config.ping_interval, config.ping_interval);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut ready = false;
    let mut deadline = Instant::now() + config.connect_timeout;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => return lost(ready, None),
            _ = ping.tick() => {
                let send = sink.send(Frame::text(r#"{"t":"ping"}"#));
                if !matches!(timeout(config.idle_timeout, send).await, Ok(Ok(()))) {
                    return lost(ready, None);
                }
            }
            frame = stream.next() => {
                let text = match frame {
                    Some(Ok(Frame::Text(text))) => text,
                    Some(Ok(Frame::Close(_))) | Some(Err(_)) | None => return lost(ready, None),
                    Some(Ok(_)) => {
                        if ready {
                            deadline = Instant::now() + config.idle_timeout;
                        }
                        continue;
                    }
                };
                // Tanınmayan ya da bozuk olay bağlantıyı düşürmez.
                let event = serde_json::from_str::<ServerEvent>(&text).ok();
                if ready || matches!(event, Some(ServerEvent::Ready { .. })) {
                    deadline = Instant::now() + config.idle_timeout;
                }
                match event {
                    Some(ServerEvent::Ready { user_id }) => {
                        ready = true;
                        let _ = tx.send(WsEvent::Connected { user_id });
                    }
                    Some(ServerEvent::Pong | ServerEvent::Unknown) | None => {}
                    Some(event) => {
                        let _ = tx.send(WsEvent::Event(event));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_with_jitter_and_is_capped() {
        let config = WsConfig::default();
        for (attempt, full) in [(0, 1), (1, 2), (3, 8), (10, 30), (u32::MAX, 30)] {
            let wait = backoff(config, attempt);
            let full = Duration::from_secs(full);
            assert!(wait >= full / 2 && wait <= full, "{attempt}: {wait:?}");
        }
    }
}
