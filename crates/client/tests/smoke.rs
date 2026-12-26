//! Yerel API'ye karşı uçtan uca deneme. API `DEV_LOGIN=1` ile çalışmalı ve
//! `APP_ORIGIN`, `VENHALL_SMOKE_URL` ile aynı olmalı.

use std::time::Duration;

use reqwest::header::{COOKIE, LOCATION, ORIGIN, SET_COOKIE};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::time::timeout;
use url::Url;
use venhall_client::api::OutgoingMessage;
use venhall_client::state::State;
use venhall_client::types::{ChannelType, ServerEvent};
use venhall_client::ws::{self, WsEvent};
use venhall_client::{Api, CancellationToken, Token, auth};

async fn api_token(base: &str) -> Token {
    let origin = base.to_owned();
    auth::login(
        base,
        move |url| {
            tokio::spawn(approve(origin, url.to_owned()));
            Ok(())
        },
        CancellationToken::new(),
    )
    .await
    .unwrap()
}

/// Web'deki `/app-login` sayfasının yaptığını yapar.
async fn approve(base: String, login_url: String) {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let query: std::collections::HashMap<String, String> = Url::parse(&login_url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    let dev = http
        .get(format!(
            "{base}/api/auth/dev?email=smoke@example.test&name=Smoke"
        ))
        .send()
        .await
        .unwrap();
    assert!(dev.headers().contains_key(LOCATION), "DEV_LOGIN kapalı");
    let cookie = dev.headers()[SET_COOKIE].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let authorized: Value = http
        .post(format!("{base}/api/auth/app/authorize"))
        .header(COOKIE, cookie)
        .header(ORIGIN, &base)
        .json(&json!({ "challenge": query["challenge"] }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let callback = format!(
        "http://127.0.0.1:{}/callback?code={}&state={}",
        query["port"],
        authorized["code"].as_str().unwrap(),
        query["state"]
    );
    http.get(callback).send().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "çalışan bir yerel API ister (VENHALL_SMOKE_URL)"]
async fn real_api() {
    let base = std::env::var("VENHALL_SMOKE_URL").expect("VENHALL_SMOKE_URL");
    let token = api_token(&base).await;
    let session = token.clone();
    let api = Api::new(&base, token).unwrap();
    let mut state = State::new();
    let me = api.me().await.unwrap();
    state.set_me(me.clone());

    let mut events = ws::connect(&Handle::current(), &api);
    let mut next = async || {
        timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("olay gelmedi")
            .expect("kanal kapandı")
    };
    assert_eq!(
        next().await,
        WsEvent::Connected {
            user_id: me.id.clone()
        }
    );

    // Sunucu oluşturmak istemcinin işi değil; deneme verisi için doğrudan istek.
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/servers"))
        .bearer_auth(session.expose())
        .header(ORIGIN, &base)
        .json(&json!({ "name": "Smoke" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let server_id = created["id"].as_str().unwrap();

    state.set_servers(api.servers().await.unwrap());
    state.set_server_detail(api.server(server_id).await.unwrap());
    let channels = state.visible_channels(server_id);
    let text = channels
        .iter()
        .find(|c| c.kind == ChannelType::Text)
        .unwrap()
        .id
        .clone();
    let voice = channels
        .iter()
        .find(|c| c.kind == ChannelType::Voice)
        .unwrap()
        .id
        .clone();

    let outgoing = OutgoingMessage {
        content: "  merhaba 👋  ".into(),
        ..Default::default()
    };
    let sent = api.send_message(&text, &outgoing).await.unwrap();
    assert_eq!(sent.content, "merhaba 👋");
    loop {
        if let WsEvent::Event(event @ ServerEvent::MessageCreated { .. }) = next().await {
            state.apply(&event);
            break;
        }
    }
    let reply = OutgoingMessage {
        content: "yanıt".into(),
        reply_to: Some(sent.id.clone()),
        whisper_to: None,
    };
    let reply = api.send_message(&text, &reply).await.unwrap();
    assert_eq!(reply.reply_to.as_ref().unwrap().id, sent.id);
    api.edit_message(&reply.id, "düzenlendi").await.unwrap();
    let reacted = api.add_reaction(&sent.id, "👍").await.unwrap();
    assert_eq!(reacted.reactions[0].emoji, "👍");
    let reacted = api.remove_reaction(&sent.id, "👍").await.unwrap();
    assert!(reacted.reactions.is_empty());

    state.set_latest(&text, api.messages(&text, None, 50).await.unwrap(), 50);
    assert_eq!(state.feed(&text).unwrap().messages.len(), 2);
    assert!(
        api.messages(&text, Some(&sent.id), 50)
            .await
            .unwrap()
            .is_empty()
    );
    api.delete_message(&reply.id).await.unwrap();

    let voice_token = api.voice_token(&voice).await.unwrap();
    assert!(voice_token.url.starts_with("ws"));
    match api.gifs("").await {
        Ok(_) => {}
        Err(error) => assert!(
            error.is_not_found() || error.status == Some(502),
            "{error:?}"
        ),
    }

    api.logout().await.unwrap();
    assert!(api.me().await.unwrap_err().is_unauthorized());
    let mut fresh = ws::connect(&Handle::current(), &api);
    assert_eq!(
        timeout(Duration::from_secs(10), fresh.recv())
            .await
            .unwrap(),
        Some(WsEvent::Unauthorized)
    );
}
