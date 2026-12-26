mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use support::{Reply, Server, Socket};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message as Frame;
use venhall_client::types::ServerEvent;
use venhall_client::ws::{WsConfig, WsEvent, connect_with};
use venhall_client::{Api, Token};

const SECRET: &str = "ws-token";

fn config() -> WsConfig {
    WsConfig {
        ping_interval: Duration::from_millis(30),
        idle_timeout: Duration::from_millis(150),
        connect_timeout: Duration::from_secs(2),
        backoff_min: Duration::from_millis(10),
        backoff_max: Duration::from_millis(40),
    }
}

fn start(server: &Server) -> UnboundedReceiver<WsEvent> {
    let api = Api::new(&server.url, Token::new(SECRET).unwrap()).unwrap();
    connect_with(&Handle::current(), &api, config())
}

async fn next(events: &mut UnboundedReceiver<WsEvent>) -> Option<WsEvent> {
    timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("olay gelmedi")
}

async fn push(socket: &mut Socket, value: Value) {
    socket.send(Frame::text(value.to_string())).await.unwrap();
}

async fn ready(socket: &mut Socket) {
    push(socket, json!({ "t": "ready", "userId": "u1" })).await;
}

/// İstemci kapatana kadar pinglere yanıt verir.
async fn answer_pings(mut socket: Socket) {
    while let Some(Ok(Frame::Text(text))) = socket.next().await {
        assert_eq!(text.as_str(), r#"{"t":"ping"}"#);
        push(&mut socket, json!({ "t": "pong" })).await;
    }
}

fn connected() -> WsEvent {
    WsEvent::Connected {
        user_id: "u1".into(),
    }
}

#[tokio::test]
async fn delivers_events_reconnects_and_stops_on_401() {
    let count = Arc::new(AtomicUsize::new(0));
    let server = Server::start(move |r| {
        assert_eq!(r.target, "/api/ws");
        match count.fetch_add(1, Ordering::SeqCst) {
            0 => Reply::empty(503),
            1 => Reply::upgrade(async |mut socket| {
                ready(&mut socket).await;
                push(&mut socket, json!({ "t": "music.state", "x": 1 })).await;
                socket.send(Frame::text("bozuk")).await.unwrap();
                push(
                    &mut socket,
                    json!({ "t": "presence", "userId": "u2", "online": true }),
                )
                .await;
                socket.close(None).await.unwrap();
            }),
            2 => Reply::upgrade(async |mut socket| {
                ready(&mut socket).await;
                socket.close(None).await.unwrap();
            }),
            _ => Reply::error(401, "unauthorized", "Oturum açmanız gerekiyor"),
        }
    })
    .await;
    let mut events = start(&server);

    assert_eq!(next(&mut events).await, Some(connected()));
    let presence = ServerEvent::Presence {
        user_id: "u2".into(),
        online: true,
    };
    assert_eq!(next(&mut events).await, Some(WsEvent::Event(presence)));
    assert_eq!(next(&mut events).await, Some(WsEvent::Disconnected));
    assert_eq!(next(&mut events).await, Some(connected()));
    assert_eq!(next(&mut events).await, Some(WsEvent::Disconnected));
    assert_eq!(next(&mut events).await, Some(WsEvent::Unauthorized));
    assert_eq!(next(&mut events).await, None);

    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    for request in requests {
        assert_eq!(request.header("authorization"), Some("Bearer ws-token"));
        assert!(!request.target.contains(SECRET));
    }
}

#[tokio::test]
async fn pings_keep_a_quiet_connection_alive() {
    let server = Server::start(|_| {
        Reply::upgrade(async |mut socket| {
            ready(&mut socket).await;
            answer_pings(socket).await;
        })
    })
    .await;
    let mut events = start(&server);
    assert_eq!(next(&mut events).await, Some(connected()));
    // Boşta kalma süresinin birkaç katı boyunca kopmamalı.
    assert!(
        timeout(Duration::from_millis(600), events.recv())
            .await
            .is_err()
    );
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn silent_connection_is_dropped_and_reopened() {
    let server = Server::start(|_| {
        Reply::upgrade(async |mut socket| {
            ready(&mut socket).await;
            std::future::pending::<()>().await;
        })
    })
    .await;
    let mut events = start(&server);
    assert_eq!(next(&mut events).await, Some(connected()));
    assert_eq!(next(&mut events).await, Some(WsEvent::Disconnected));
    assert_eq!(next(&mut events).await, Some(connected()));
}

#[tokio::test]
async fn dropping_the_receiver_closes_the_socket() {
    let (closed, mut on_close) = unbounded_channel();
    let server = Server::start(move |_| {
        let closed = closed.clone();
        Reply::upgrade(async move |mut socket| {
            ready(&mut socket).await;
            while let Some(Ok(_)) = socket.next().await {}
            let _ = closed.send(());
        })
    })
    .await;
    let mut events = start(&server);
    assert_eq!(next(&mut events).await, Some(connected()));
    drop(events);
    timeout(Duration::from_secs(3), on_close.recv())
        .await
        .expect("bağlantı kapanmadı");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.requests().len(), 1);
}
