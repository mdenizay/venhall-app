mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::json;
use sha2::{Digest, Sha256};
use support::{Reply, Server};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use url::Url;
use venhall_client::CancellationToken;
use venhall_client::auth::{LoginError, login, login_with_timeout};

/// Port, challenge ve tarayıcıyı taklit eden görev.
type Opened = (u16, String, JoinHandle<()>);

struct Browser {
    port: u16,
    challenge: String,
    state: String,
}

fn parse(url: &str) -> Browser {
    let url = Url::parse(url).unwrap();
    assert_eq!(url.path(), "/app-login");
    let get = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .unwrap()
            .1
            .into_owned()
    };
    Browser {
        port: get("port").parse().unwrap(),
        challenge: get("challenge"),
        state: get("state"),
    }
}

async fn visit(port: u16, path: &str) -> (u16, String) {
    let response = reqwest::get(format!("http://127.0.0.1:{port}{path}"))
        .await
        .unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

/// Dinleyicinin kapandığını portu yeniden bağlayarak doğrular.
async fn assert_released(port: u16) {
    for _ in 0..50 {
        if TcpListener::bind(("127.0.0.1", port)).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("port hâlâ açık");
}

async fn token_server() -> Server {
    Server::start(|_| Reply::json(200, json!({ "token": "app-token" }))).await
}

#[tokio::test]
async fn completes_pkce_and_ignores_unrelated_requests() {
    let server = token_server().await;
    let seen: Arc<Mutex<Option<Opened>>> = Arc::default();
    let slot = seen.clone();
    let token = login(
        &server.url,
        move |url| {
            let browser = parse(url);
            assert_eq!(browser.challenge.len(), 43);
            assert!(browser.state.len() >= 16 && browser.port >= 1024);
            let (port, state) = (browser.port, browser.state);
            let pages = tokio::spawn(async move {
                // Tarayıcının boş açtığı bağlantı akışı tıkamamalı.
                let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                assert_eq!(visit(port, "/favicon.ico").await.0, 404);
                assert_eq!(visit(port, "/callback?code=evil&state=nope").await.0, 400);
                assert_eq!(
                    visit(port, "/callback?error=denied&state=nope").await.0,
                    400
                );
                assert_eq!(visit(port, "/callback?code=evil").await.0, 400);
                let (status, page) =
                    visit(port, &format!("/callback?code=the-code&state={state}")).await;
                assert_eq!(status, 200);
                assert!(page.contains("Uygulamaya dönebilirsin"));
            });
            *slot.lock().unwrap() = Some((port, browser.challenge, pages));
            Ok(())
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(token.expose(), "app-token");
    let (port, challenge, pages) = seen.lock().unwrap().take().unwrap();
    pages.await.unwrap();
    assert_released(port).await;

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target, "/api/auth/app/token");
    assert_eq!(requests[0].header("authorization"), None);
    let body = requests[0].json();
    assert_eq!(body["code"], "the-code");
    let verifier = body["verifier"].as_str().unwrap();
    assert_eq!(URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)), challenge);
}

/// Arayüz `login`'i tokio'ya `spawn` edebilmeli.
#[test]
fn login_future_is_send() {
    fn send<T: Send>(_: T) {}
    send(login("", |_| Ok(()), CancellationToken::new()));
}

#[tokio::test]
async fn reports_denial_timeout_cancel_and_browser_failure() {
    let server = token_server().await;
    let port = Arc::new(Mutex::new(0));

    let slot = port.clone();
    let denied = login(
        &server.url,
        move |url| {
            let browser = parse(url);
            *slot.lock().unwrap() = browser.port;
            tokio::spawn(async move {
                let path = format!("/callback?error=denied&state={}", browser.state);
                visit(browser.port, &path).await;
            });
            Ok(())
        },
        CancellationToken::new(),
    )
    .await;
    assert_eq!(denied.unwrap_err(), LoginError::Denied);
    let used = *port.lock().unwrap();
    assert_released(used).await;

    let slot = port.clone();
    let timed_out = login_with_timeout(
        &server.url,
        move |url| {
            *slot.lock().unwrap() = parse(url).port;
            Ok(())
        },
        CancellationToken::new(),
        Duration::from_millis(100),
    )
    .await;
    assert_eq!(timed_out.unwrap_err(), LoginError::TimedOut);
    let used = *port.lock().unwrap();
    assert_released(used).await;

    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let slot = port.clone();
    let cancelled = login(
        &server.url,
        move |url| {
            *slot.lock().unwrap() = parse(url).port;
            tokio::spawn(async move { trigger.cancel() });
            Ok(())
        },
        cancel,
    )
    .await;
    assert_eq!(cancelled.unwrap_err(), LoginError::Cancelled);
    let used = *port.lock().unwrap();
    assert_released(used).await;

    let failed = login(
        &server.url,
        |_| Err(std::io::Error::other("yok")),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(failed.unwrap_err(), LoginError::Browser);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn exchange_errors_carry_the_server_message_and_are_not_redirected() {
    let other = token_server().await;
    let location = format!("{}/api/auth/app/token", other.url);
    let redirecting = Server::start(move |_| {
        let mut reply = Reply::redirect(&location);
        if let Reply::Http { status, .. } = &mut reply {
            *status = 307;
        }
        reply
    })
    .await;
    let rejecting =
        Server::start(|_| Reply::error(400, "bad_request", "Kod geçersiz ya da süresi dolmuş"))
            .await;

    for (server, status) in [(&rejecting, 400), (&redirecting, 307)] {
        let result = login(
            &server.url,
            |url| {
                let browser = parse(url);
                tokio::spawn(async move {
                    let path = format!("/callback?code=c&state={}", browser.state);
                    visit(browser.port, &path).await;
                });
                Ok(())
            },
            CancellationToken::new(),
        )
        .await;
        let Err(LoginError::Api(error)) = result else {
            panic!("API hatası beklenirdi");
        };
        assert_eq!(error.status, Some(status));
    }
    assert!(other.requests().is_empty());
}
