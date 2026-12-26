mod support;

use std::time::Duration;

use serde_json::json;
use support::{Reply, Server, channel, member, message};
use venhall_client::api::OutgoingMessage;
use venhall_client::types::{ChannelType, MessageBody, Role, Visibility, VoiceAction};
use venhall_client::{Api, ErrorKind, Token};

const SECRET: &str = "s3cret-session-token";

fn api(server: &Server) -> Api {
    Api::new(&server.url, Token::new(SECRET).unwrap()).unwrap()
}

#[tokio::test]
async fn reads_tolerate_unknown_fields_and_values() {
    let server = Server::start(|r| match r.target.as_str() {
        "/api/me" => Reply::json(
            200,
            json!({ "id": "u1", "name": "Ada", "username": "ada", "avatarUrl": "/api/avatars/u1",
                    "email": "ada@example.test", "isAdmin": false, "hasAvatar": true, "new": 1 }),
        ),
        "/api/servers" => Reply::json(
            200,
            json!([{ "id": "s1", "name": "S", "ownerId": "u1", "createdAt": "x", "icon": null }]),
        ),
        "/api/servers/s1" => {
            let mut campaign_room = channel("v2", "s1", "voice", 2);
            campaign_room["campaign"] = json!({ "id": "c", "anything": [1] });
            Reply::json(
                200,
                json!({ "id": "s1", "name": "S", "ownerId": "u1", "createdAt": "x",
                        "myRole": "superadmin",
                        "channels": [campaign_room, channel("x", "s1", "forum", 3)],
                        "members": [member("u1", "Ada", "owner", true)],
                        "voice": { "v2": [{ "userId": "u1", "serverMuted": true }] },
                        "events": [] }),
            )
        }
        _ => Reply::empty(404),
    })
    .await;
    let api = api(&server);

    assert!(api.me().await.unwrap().has_avatar);
    assert_eq!(api.servers().await.unwrap()[0].owner_id, "u1");
    let detail = api.server("s1").await.unwrap();
    assert_eq!(detail.my_role, Role::Unknown);
    assert!(detail.channels[0].has_campaign);
    assert_eq!(detail.channels[1].kind, ChannelType::Unknown);
    assert!(!detail.channels[1].has_campaign);
    assert!(detail.voice["v2"][0].server_muted);

    for request in server.requests() {
        assert_eq!(
            request.header("authorization"),
            Some(&*format!("Bearer {SECRET}"))
        );
        assert!(
            request
                .header("user-agent")
                .unwrap()
                .starts_with("venhall-app/")
        );
    }
}

#[tokio::test]
async fn message_requests_match_the_contract() {
    let server = Server::start(|r| match r.method.as_str() {
        "GET" => {
            let mut whisper = message("2", "c1", "u2", "psst");
            whisper["whisperTo"] = json!("u1");
            let mut roll = message("3", "c1", "u2", "");
            roll["secret"] = json!(true);
            roll["roll"] = json!({ "expr": "1d20", "groups": [], "modifier": 0, "total": 7,
                                   "label": null });
            let mut odd = message("4", "c1", "u2", "");
            odd["activity"] = json!({ "kind": "future" });
            let gif = message(
                "5",
                "c1",
                "u2",
                "https://media1.giphy.com/media/abc/giphy.gif",
            );
            Reply::json(
                200,
                json!([message("1", "c1", "u1", "a"), whisper, roll, odd, gif]),
            )
        }
        "DELETE" if !r.target.contains("reactions") => Reply::empty(204),
        _ if r.target.ends_with("/voice/moderate") || r.target.ends_with("/logout") => {
            Reply::empty(204)
        }
        _ if r.target.ends_with("/voice/token") => Reply::json(
            200,
            json!({ "url": "wss://lk.example.test", "token": "lk-secret" }),
        ),
        _ => Reply::json(200, message("9", "c1", "u1", "ok")),
    })
    .await;
    let api = api(&server);

    let list = api.messages("c1", Some("10"), 500).await.unwrap();
    assert_eq!(list[0].visibility(), Visibility::Public);
    assert_eq!(list[1].visibility(), Visibility::Whisper { to: "u1" });
    assert_eq!(list[2].visibility(), Visibility::Secret);
    assert!(matches!(list[2].body(), MessageBody::Roll(r) if r.total == 7));
    assert_eq!(list[3].body(), MessageBody::Unsupported);
    assert!(matches!(list[4].body(), MessageBody::Gif(_)));
    assert!(list[0].can_edit("u1") && !list[4].can_edit("u2"));

    let outgoing = OutgoingMessage {
        content: "  merhaba \n".into(),
        reply_to: Some("1".into()),
        whisper_to: None,
    };
    api.send_message("c1", &outgoing).await.unwrap();
    api.edit_message("9", "yeni").await.unwrap();
    api.delete_message("9").await.unwrap();
    api.add_reaction("9", "👍").await.unwrap();
    api.remove_reaction("9", "a/b?#").await.unwrap();
    let voice = api.voice_token("v1").await.unwrap();
    assert!(!format!("{voice:?}").contains("lk-secret"));
    api.moderate_voice("v1", "u2", VoiceAction::Disconnect)
        .await
        .unwrap();
    api.logout().await.unwrap();

    let seen = server.requests();
    let lines: Vec<String> = seen
        .iter()
        .map(|r| format!("{} {}", r.method, r.target))
        .collect();
    assert_eq!(
        lines,
        [
            "GET /api/channels/c1/messages?limit=100&before=10",
            "POST /api/channels/c1/messages",
            "PATCH /api/messages/9",
            "DELETE /api/messages/9",
            "PUT /api/messages/9/reactions/%F0%9F%91%8D",
            "DELETE /api/messages/9/reactions/a%2Fb%3F%23",
            "POST /api/channels/v1/voice/token",
            "POST /api/channels/v1/voice/moderate",
            "POST /api/auth/logout",
        ]
    );
    assert_eq!(
        seen[1].json(),
        json!({ "content": "merhaba", "replyTo": "1" })
    );
    assert_eq!(
        seen[7].json(),
        json!({ "userId": "u2", "action": "disconnect" })
    );
}

#[tokio::test]
async fn rejects_bad_input_without_a_request() {
    let server = Server::start(|_| Reply::json(200, message("1", "c", "u", "x"))).await;
    let api = api(&server);
    let send = |content: String| {
        let api = api.clone();
        async move {
            let message = OutgoingMessage {
                content,
                ..Default::default()
            };
            api.send_message("c", &message).await
        }
    };
    // Emoji JavaScript'te iki birim sayılır.
    assert_eq!(
        send("😀".repeat(1001)).await.unwrap_err().kind,
        ErrorKind::Invalid
    );
    assert_eq!(
        send(" \u{feff} ".into()).await.unwrap_err().kind,
        ErrorKind::Invalid
    );
    for id in ["", ".", ".."] {
        assert_eq!(api.server(id).await.unwrap_err().kind, ErrorKind::Invalid);
        assert_eq!(
            api.add_reaction("1", id).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
    }
    assert!(server.requests().is_empty());
    send("😀".repeat(1000)).await.unwrap();
}

#[tokio::test]
async fn errors_are_typed() {
    let server = Server::start(|r| match r.target.as_str() {
        "/api/me" => Reply::error(401, "unauthorized", "Oturum açmanız gerekiyor"),
        "/api/servers" => Reply::empty(502),
        "/api/gifs?q=kedi%20k%C3%B6pek" => Reply::error(404, "not_found", "GIF araması kapalı"),
        "/api/servers/bad" => Reply::json(200, json!({ "token": SECRET })),
        _ => Reply::error(429, "rate_limited", "Çok hızlı").header("Retry-After", "60"),
    })
    .await;
    let api = api(&server);

    let error = api.me().await.unwrap_err();
    assert!(error.is_unauthorized());
    assert_eq!(error.to_string(), "Oturum açmanız gerekiyor");
    assert_eq!(error.code.as_deref(), Some("unauthorized"));
    assert_eq!(api.servers().await.unwrap_err().status, Some(502));
    assert!(api.gifs(" kedi köpek ").await.unwrap_err().is_not_found());
    let error = api.server("bad").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Decode);
    assert!(!format!("{error:?} {api:?}").contains(SECRET));

    let error = api.server("s").await.unwrap_err();
    assert!(error.is_rate_limited());
    assert_eq!(error.retry_after, Some(Duration::from_secs(60)));
}

#[tokio::test]
async fn short_retry_after_repeats_reads_only() {
    let count = std::sync::atomic::AtomicUsize::new(0);
    let server = Server::start(move |r| {
        let first = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        if first || r.method == "POST" {
            Reply::error(429, "rate_limited", "Çok hızlı").header("Retry-After", "0")
        } else {
            Reply::json(200, json!([]))
        }
    })
    .await;
    let api = api(&server);
    assert!(api.servers().await.unwrap().is_empty());
    assert_eq!(server.requests().len(), 2);
    let outgoing = OutgoingMessage {
        content: "a".into(),
        ..Default::default()
    };
    assert!(api.send_message("c", &outgoing).await.is_err());
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn requests_time_out() {
    let server = Server::start(|_| Reply::Hang).await;
    let api = api(&server);
    let request = tokio::spawn(async move { api.me().await });
    while server.requests().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(21)).await;
    assert_eq!(request.await.unwrap().unwrap_err().kind, ErrorKind::Timeout);
}

#[tokio::test]
async fn token_never_leaves_the_api_origin() {
    // Ayrı port ayrı kaynaktır.
    let other = Server::start(|_| Reply::bytes(b"img")).await;
    let target = format!("{}/steal", other.url);
    let location = target.clone();
    let server = Server::start(move |r| match r.target.as_str() {
        "/api/avatars/u1" => Reply::bytes(b"own"),
        "/api/avatars/back" => Reply::bytes(b"x"),
        _ => Reply::redirect(&location),
    })
    .await;
    let api = api(&server);

    assert_eq!(api.image("/api/avatars/u1").await.unwrap(), b"own");
    assert_eq!(api.image(&target).await.unwrap(), b"img");
    // Protokole göreli adres de dış kaynak sayılır.
    let relative = format!("//{}/p", other.url.trim_start_matches("http://"));
    assert_eq!(api.image(&relative).await.unwrap(), b"img");
    // API yönlendirirse izlenmez.
    assert_eq!(
        api.image("/api/avatars/u2").await.unwrap_err().status,
        Some(302)
    );
    assert_eq!(api.me().await.unwrap_err().status, Some(302));
    assert_eq!(api.logout().await.unwrap_err().status, Some(302));

    let with_user = server.url.replace("://", "://user:pw@");
    for bad in [
        &*format!("{with_user}/a"),
        "file:///etc/hosts",
        "http://example.test/a.png",
    ] {
        assert_eq!(api.image(bad).await.unwrap_err().kind, ErrorKind::Invalid);
    }

    assert_eq!(other.requests().len(), 2);
    for request in other.requests() {
        assert_eq!(request.header("authorization"), None);
        assert_eq!(request.header("cookie"), None);
        assert_eq!(request.header("referer"), None);
    }
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.header("authorization").is_some())
    );
}

#[test]
fn base_url_must_be_a_secure_origin() {
    let token = || Token::new(SECRET).unwrap();
    for good in [
        "https://venhall.com",
        "http://localhost:3000",
        "http://127.0.0.1:1/",
    ] {
        assert!(Api::new(good, token()).is_ok(), "{good}");
    }
    for bad in [
        "http://venhall.com",
        "https://venhall.com/app",
        "https://a@venhall.com",
        "ftp://venhall.com",
        "venhall.com",
    ] {
        assert!(Api::new(bad, token()).is_err(), "{bad}");
    }
    assert!(Token::new("a\r\nX: y").is_none());
    assert_eq!(format!("{:?}", token()), "Token(***)");
}
