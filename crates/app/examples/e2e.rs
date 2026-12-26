//! Yerel API'ye karşı uçtan uca deneme (gerçek arka uç, ekran dışı pencere):
//! `VENHALL_E2E_URL=http://localhost:PORT cargo run -p venhall --example e2e -- <klasör>`
//! API `DEV_LOGIN=1` ile, `APP_ORIGIN` bu adres olacak şekilde çalışmalı.
//! Anahtar zinciri, tarayıcı ve donanım kullanılmaz.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui::{AnyWindowHandle, Context, Entity, HeadlessAppContext, Window, px, size};
use reqwest::header::{COOKIE, ORIGIN, SET_COOKIE};
use serde_json::{Value, json};
use venhall::app::{Options, Phase, Shell};
use venhall::assets::Assets;
use venhall::backend::demo::Demo;
use venhall::backend::{Backend, live::Live};
use venhall::settings::Settings;
use venhall::voice::Status;
use venhall::window;
use venhall_client::CancellationToken;
use venhall_client::session::{MemoryStore, SessionStore};
use venhall_client::types::ChannelType;

/// Web'deki `/app-login` sayfasının yaptığını yapar.
async fn approve(base: String, login_url: String) -> anyhow::Result<()> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let query: HashMap<String, String> = reqwest::Url::parse(&login_url)?
        .query_pairs()
        .into_owned()
        .collect();
    let dev = http
        .get(format!(
            "{base}/api/auth/dev?email=e2e@example.test&name=Deneme"
        ))
        .send()
        .await?;
    let cookie = dev
        .headers()
        .get(SET_COOKIE)
        .ok_or_else(|| anyhow::anyhow!("DEV_LOGIN kapalı"))?
        .to_str()?;
    let cookie = cookie.split(';').next().unwrap_or_default().to_owned();
    let authorized: Value = http
        .post(format!("{base}/api/auth/app/authorize"))
        .header(COOKIE, cookie)
        .header(ORIGIN, &base)
        .json(&json!({ "challenge": query["challenge"] }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let code = authorized["code"].as_str().unwrap_or_default();
    http.get(format!(
        "http://127.0.0.1:{}/callback?code={code}&state={}",
        query["port"], query["state"]
    ))
    .send()
    .await?;
    Ok(())
}

async fn post(base: &str, token: &str, path: &str, body: Value) -> anyhow::Result<()> {
    reqwest::Client::new()
        .post(format!("{base}{path}"))
        .bearer_auth(token)
        .header(ORIGIN, base)
        .json(&body)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

struct Stage {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    out: PathBuf,
    start: Instant,
}

impl Stage {
    fn act(
        &mut self,
        f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>),
    ) -> anyhow::Result<()> {
        let shell = self.shell.clone();
        self.cx.update_window(self.window, |_, window, cx| {
            shell.update(cx, |shell, cx| {
                f(shell, window, cx);
                cx.notify();
            })
        })?;
        self.cx.run_until_parked();
        Ok(())
    }

    /// Koşul sağlanana kadar (en çok 10 sn) olayları işler.
    fn wait(&mut self, what: &str, done: impl Fn(&Shell) -> bool) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.cx.run_until_parked();
            let shell = self.shell.clone();
            if self
                .cx
                .update_window(self.window, |_, _, cx| done(shell.read(cx)))?
            {
                println!("✓ {what} ({} ms)", self.start.elapsed().as_millis());
                return Ok(());
            }
            anyhow::ensure!(Instant::now() < deadline, "zaman aşımı: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn send(&mut self, text: &str) -> anyhow::Result<()> {
        let text = text.to_owned();
        self.act(|s, window, cx| {
            s.chat
                .composer
                .update(cx, |c, cx| c.set_value(text, window, cx));
            s.send_message(window, cx);
        })
    }

    fn shot(&mut self, name: &str) -> anyhow::Result<()> {
        for _ in 0..3 {
            self.cx
                .update_window(self.window, |_, window, _| window.refresh())?;
            self.cx.run_until_parked();
            self.cx.capture_screenshot(self.window)?;
        }
        let image = self.cx.capture_screenshot(self.window)?;
        image.save(self.out.join(format!("{name}.png")))?;
        Ok(())
    }
}

fn has(shell: &Shell, channel: &str, text: &str) -> bool {
    shell
        .state
        .feed(channel)
        .is_some_and(|f| f.messages.iter().any(|m| m.content == text))
}

fn main() -> anyhow::Result<()> {
    let base = std::env::var("VENHALL_E2E_URL")?;
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    let runtime = tokio::runtime::Runtime::new()?;
    let store = Arc::new(MemoryStore::default());
    let live = Rc::new(Live::new(
        runtime.handle().clone(),
        base.clone(),
        store.clone(),
        Demo::new(true).demo_voice(),
    ));

    // Tarayıcı yerine adresi burada onaylarız.
    let (url_tx, url_rx) = oneshot::channel();
    let login = live.login(CancellationToken::new(), url_tx);
    let me = runtime.block_on(async {
        let approve_base = base.clone();
        tokio::spawn(async move {
            if let Ok(url) = url_rx.await
                && let Err(error) = approve(approve_base, url).await
            {
                eprintln!("onay: {error}");
            }
        });
        login.await.map_err(anyhow::Error::msg)
    })?;
    println!("✓ PKCE girişi: {}", me.name);
    let token = store
        .load(&base)?
        .ok_or_else(|| anyhow::anyhow!("oturum saklanmadı"))?
        .expose()
        .to_owned();
    runtime.block_on(post(
        &base,
        &token,
        "/api/servers",
        json!({ "name": "Uçtan Uca" }),
    ))?;

    let mut cx = HeadlessAppContext::with_platform(
        gpui_platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx.update(window::init);
    let slot: Rc<RefCell<Option<Entity<Shell>>>> = Rc::default();
    let keep = slot.clone();
    let backend: Rc<dyn Backend> = live.clone();
    let start = Instant::now();
    let handle = cx.open_window(size(px(1280.), px(800.)), move |window, cx| {
        let options = Options {
            settings_path: None,
            hotkeys: None,
        };
        let (shell, root) = window::build_root(backend, Settings::default(), options, window, cx);
        *keep.borrow_mut() = Some(shell);
        root
    })?;
    cx.run_until_parked();
    let shell = slot
        .borrow_mut()
        .take()
        .ok_or_else(|| anyhow::anyhow!("görünüm yok"))?;
    let mut t = Stage {
        cx,
        window: handle.into(),
        shell,
        out,
        start,
    };

    t.wait("saklı oturumla açılış", |s| {
        matches!(s.phase, Phase::Main) && s.server.is_some()
    })?;
    t.wait("WebSocket bağlantısı", |s| s.online)?;
    t.wait("kanallar", |s| s.channel().is_some())?;

    let server =
        t.cx.update_window(t.window, |_, _, cx| t.shell.read(cx).server.clone())?
            .ok_or_else(|| anyhow::anyhow!("sunucu yok"))?;
    let (mut text, mut voice) = (String::new(), String::new());
    t.act(|s, _, _| {
        for c in s.state.visible_channels(&server) {
            match c.kind {
                ChannelType::Text if text.is_empty() => text = c.id.clone(),
                ChannelType::Voice if voice.is_empty() => voice = c.id.clone(),
                _ => {}
            }
        }
    })?;
    t.act(|s, window, cx| s.select_channel(&text, window, cx))?;
    t.wait("boş geçmiş", |s| !s.chat.loading)?;

    t.send("merhaba 👋")?;
    t.wait("mesaj gönderildi", |s| has(s, &text, "merhaba 👋"))?;
    // Başka bir istemciden gelen mesaj yalnızca WebSocket ile görünebilir.
    runtime.block_on(post(
        &base,
        &token,
        &format!("/api/channels/{text}/messages"),
        json!({ "content": "dışarıdan https://example.com" }),
    ))?;
    t.wait("canlı mesaj", |s| {
        has(s, &text, "dışarıdan https://example.com")
    })?;

    let first =
        t.cx.update_window(t.window, |_, _, cx| {
            t.shell
                .read(cx)
                .state
                .feed(&text)
                .and_then(|f| f.messages.first().map(|m| m.id.clone()))
        })?
        .ok_or_else(|| anyhow::anyhow!("mesaj yok"))?;
    t.act(|s, window, cx| s.start_reply(&first, window, cx))?;
    t.send("yanıt")?;
    t.wait("yanıt", |s| has(s, &text, "yanıt"))?;
    t.act(|s, window, cx| {
        s.start_edit(&first, window, cx);
        if let Some(editing) = &s.chat.editing {
            let input = editing.input.clone();
            input.update(cx, |i, cx| i.set_value("düzenlendi", window, cx));
        }
        s.save_edit(window, cx);
    })?;
    t.wait("düzenleme", |s| has(s, &text, "düzenlendi"))?;
    t.act(|s, window, cx| s.toggle_reaction(&first, "👍", window, cx))?;
    t.wait("tepki", |s| {
        s.state.feed(&text).is_some_and(|f| {
            f.messages
                .iter()
                .any(|m| m.id == first && !m.reactions.is_empty())
        })
    })?;
    t.shot("20-gercek-api-kanal")?;
    t.act(|s, window, cx| s.delete_message(&first, window, cx))?;
    t.wait("silme", |s| !has(s, &text, "düzenlendi"))?;

    t.act(|s, window, cx| s.join_voice(&voice, window, cx))?;
    // Ses motoru yerine demo motoru: mikrofon açılmaz, anahtar gerçek API'den gelir.
    t.wait("ses anahtarı alındı ve katılındı", |s| {
        s.call.active() && s.call.status == Status::Connected
    })?;

    // Oturum sunucuda iptal edilince arayüz girişe döner.
    runtime.block_on(post(&base, &token, "/api/auth/logout", json!({})))?;
    t.act(|s, window, cx| s.select_channel(&text, window, cx))?;
    t.send("artık gitmez")?;
    t.wait("iptal edilen oturum girişe döndü", |s| {
        matches!(s.phase, Phase::Login { .. })
    })?;
    std::thread::sleep(Duration::from_millis(300));
    anyhow::ensure!(store.load(&base)?.is_none(), "oturum silinmedi");
    println!("✓ saklı oturum silindi");
    t.shot("21-oturum-doldu")?;
    Ok(())
}
