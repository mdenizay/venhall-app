//! Kök görünüm: oturum, veri yükleme, sunucu olayları ve ortak yardımcılar.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::oneshot;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, KeyBinding, RenderImage,
    SharedString, Subscription, Task, Window, actions, deferred, div, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use venhall_client::CancellationToken;
use venhall_client::state::{Change, State};
use venhall_client::types::{ChannelType, Me, ServerEvent};
use venhall_client::ws::WsEvent;

use crate::backend::Backend;
use crate::call::Call;
use crate::chat::Chat;
use crate::hotkeys::{self, Action, Hotkeys};
use crate::images::{Images, Lookup, decode};
use crate::overlay::Overlay;
use crate::ptt::{Ptt, RELEASE_DELAY};
use crate::settings::Settings;
use crate::settings_view::SettingsUi;
use crate::theme::*;
use crate::ui::*;
use crate::voice::Voice;
use crate::voice_rules;

actions!(venhall, [Quit, Escape, OpenSettings]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("escape", Escape, Some("Venhall")),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-,"
            } else {
                "ctrl-,"
            },
            OpenSettings,
            Some("Venhall"),
        ),
    ]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Saklı oturum yoklanıyor.
    Starting,
    Login {
        waiting: bool,
        error: Option<String>,
    },
    Main,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unread {
    pub count: u32,
    /// Etiket ve fısıltı sayısı.
    pub mentions: u32,
}

pub struct Options {
    /// `None`: ayarlar diske yazılmaz (demo, test).
    pub settings_path: Option<PathBuf>,
    /// `None`: genel kısayol kaydedilmez.
    pub hotkeys: Option<(Hotkeys, hotkeys::Events)>,
}

pub struct Shell {
    pub backend: Rc<dyn Backend>,
    pub voice: Rc<dyn Voice>,
    pub settings: Settings,
    settings_path: Option<PathBuf>,
    save_task: Option<Task<()>>,
    pub focus: FocusHandle,
    pub phase: Phase,
    login_cancel: Option<CancellationToken>,
    pub state: State,
    /// Canlı bağlantı açık mı.
    pub online: bool,
    ws_task: Option<Task<()>>,
    pub server: Option<String>,
    channel_of: HashMap<String, String>,
    /// Yükleme sırasında olay gelen sunucu `true` olur; yanıt sonrası bir kez daha çekilir.
    loading_servers: HashMap<String, bool>,
    /// (sunucu, sayaçlar), kanal kimliğine göre.
    pub unread: HashMap<String, (String, Unread)>,
    pub chat: Chat,
    pub call: Call,
    pub overlay: Option<Overlay>,
    pub settings_ui: Option<SettingsUi>,
    pub toast: Option<SharedString>,
    toast_task: Option<Task<()>>,
    images: Images,
    pub hotkeys: Option<Hotkeys>,
    pub ptt: Ptt,
    pub gif_enabled: bool,
    pub show_members: bool,
    /// Test ve ölçüm için: yükleme bitti mi.
    pub ready: bool,
    pub subscriptions: Vec<Subscription>,
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Shell {
    pub fn new(
        backend: Rc<dyn Backend>,
        settings: Settings,
        options: Options,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let voice = backend.voice();
        let chat = Chat::new(window, cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);

        let mut shell = Self {
            backend,
            voice,
            settings,
            settings_path: options.settings_path,
            save_task: None,
            focus,
            phase: Phase::Starting,
            login_cancel: None,
            state: State::new(),
            online: false,
            ws_task: None,
            server: None,
            channel_of: HashMap::new(),
            loading_servers: HashMap::new(),
            unread: HashMap::new(),
            chat,
            call: Call::default(),
            overlay: None,
            settings_ui: None,
            toast: None,
            toast_task: None,
            images: Images::default(),
            hotkeys: None,
            ptt: Ptt::default(),
            gif_enabled: false,
            show_members: true,
            ready: false,
            subscriptions: Vec::new(),
        };
        shell.watch_voice(window, cx);
        shell.apply_audio_settings();
        if let Some((hotkeys, events)) = options.hotkeys {
            shell.hotkeys = Some(hotkeys);
            shell.watch_hotkeys(events, window, cx);
        }
        // Gizli pencerede görüntü indirilmez ve çizilmez.
        shell
            .subscriptions
            .push(cx.observe_window_visibility(window, |this, _, window, cx| {
                this.call.hidden = !window.is_visible();
                this.sync_video(cx);
            }));
        shell
            .subscriptions
            .push(cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.mark_open_read();
                    cx.notify();
                }
            }));
        shell.restore(window, cx);
        shell
    }

    /// Arka plan işini bekleyip sonucu görünüme uygular.
    pub fn run<T: 'static>(
        &mut self,
        task: crate::backend::Task<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                done(this, result, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn me(&self) -> Option<&Me> {
        self.state.me()
    }

    pub fn my_id(&self) -> String {
        self.me().map(|m| m.id.clone()).unwrap_or_default()
    }

    pub fn show_toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast = Some(text.into());
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Önbellekteki görüntü; yoksa indirmeyi başlatır.
    pub fn image(&mut self, url: &str, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        match self.images.lookup(url) {
            Lookup::Ready(image) => Some(image),
            Lookup::Pending | Lookup::Failed => None,
            Lookup::Missing => {
                let task = self.backend.image(url);
                let url = url.to_owned();
                cx.spawn(async move |this, cx| {
                    let decoded = match task.await {
                        Ok(bytes) => cx.background_spawn(async move { decode(&bytes) }).await,
                        Err(_) => None,
                    };
                    let _ = this.update(cx, |this, cx| {
                        this.images.finish(&url, decoded, cx);
                        this.chat.list.remeasure();
                        cx.notify();
                    });
                })
                .detach();
                None
            }
        }
    }

    /// Ayarlar kısa bir gecikmeyle arka planda yazılır.
    pub fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        let settings = self.settings.clone();
        self.save_task = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = cx
                .background_spawn(async move { settings.save(&path) })
                .await;
        }));
    }

    pub fn flush_settings(&mut self) {
        self.save_task = None;
        if let Some(path) = &self.settings_path {
            let _ = self.settings.save(path);
        }
    }

    // --- Oturum ---

    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend.restore();
        self.run(task, window, cx, |this, result, window, cx| match result {
            Ok(Some(me)) => this.enter(me, window, cx),
            Ok(None) => this.show_login(None),
            Err(error) => this.show_login(Some(error)),
        });
    }

    fn show_login(&mut self, error: Option<String>) {
        self.phase = Phase::Login {
            waiting: false,
            error,
        };
        self.ready = true;
    }

    pub fn start_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cancel = CancellationToken::new();
        self.login_cancel = Some(cancel.clone());
        self.phase = Phase::Login {
            waiting: true,
            error: None,
        };
        let (tx, rx) = oneshot::channel();
        let task = self.backend.login(cancel.clone(), tx);
        cx.spawn(async move |_, cx| {
            if let Ok(url) = rx.await {
                cx.update(|cx| open_link(&url, cx));
            }
        })
        .detach();
        self.run(task, window, cx, move |this, result, window, cx| {
            // İptal edilen denemenin sonucu yeni denemeyi ezmesin.
            if cancel.is_cancelled() {
                return;
            }
            this.login_cancel = None;
            match result {
                Ok(me) => this.enter(me, window, cx),
                Err(error) => this.show_login(Some(error)),
            }
        });
        cx.notify();
    }

    pub fn cancel_login(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.login_cancel.take() {
            cancel.cancel();
        }
        self.show_login(None);
        cx.notify();
    }

    fn enter(&mut self, me: Me, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::new();
        self.state.set_me(me);
        self.phase = Phase::Main;
        self.watch_events(window, cx);
        self.load_servers(window, cx);
        let probe = self.backend.gifs("");
        self.run(probe, window, cx, |this, result, _, _| {
            this.gif_enabled = matches!(result, Ok(Some(_)));
        });
    }

    /// Sesten çıkar, yerel veriyi siler ve giriş ekranına döner.
    pub fn sign_out(&mut self, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase != Phase::Main {
            return;
        }
        self.leave_voice(cx);
        self.ws_task = None;
        self.online = false;
        self.server = None;
        self.channel_of.clear();
        self.loading_servers.clear();
        self.unread.clear();
        self.overlay = None;
        self.close_settings(cx);
        self.chat.reset(window, cx);
        self.images.clear(cx);
        self.state = State::new();
        self.toast = None;
        self.toast_task = None;
        self.show_login(error);
        // Sunucu isteği başarısız olsa da yerel anahtar silinir.
        let task = self.backend.logout();
        self.run(task, window, cx, |_, _, _, _| {});
        cx.notify();
    }

    // --- Sunucu olayları ---

    fn watch_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut events) = self.backend.connect() else {
            return;
        };
        self.ws_task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.on_ws(event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn on_ws(&mut self, event: WsEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            WsEvent::Connected { .. } => {
                self.online = true;
                // Kaçan olaylar için veriyi baştan çek.
                self.load_servers(window, cx);
                if let Some(server) = self.server.clone() {
                    self.load_server(&server, window, cx);
                }
                if let Some(channel) = self.open_text_channel() {
                    self.load_latest(&channel, window, cx);
                }
            }
            WsEvent::Disconnected => self.online = false,
            WsEvent::Unauthorized => {
                self.sign_out(
                    Some("Oturumunun süresi doldu. Yeniden giriş yap.".into()),
                    window,
                    cx,
                );
            }
            WsEvent::Event(event) => self.on_server_event(event, window, cx),
        }
        cx.notify();
    }

    fn on_server_event(&mut self, event: ServerEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let ServerEvent::MessageCreated { server_id, message } = &event {
            self.note_unread(server_id, message, window.is_window_active());
        }
        if let Some(id) = event_server(&event)
            && let Some(dirty) = self.loading_servers.get_mut(id)
        {
            *dirty = true;
        }
        if let ServerEvent::ChannelDeleted { id, .. } = &event {
            self.unread.remove(id);
        }
        match self.state.apply(&event) {
            Change::ServersStale => self.load_servers(window, cx),
            Change::ServerRemoved(id) => {
                self.unread.retain(|_, (server, _)| server != &id);
                if self.call.server_id() == Some(&id) {
                    self.leave_voice(cx);
                }
                if self.server.as_deref() == Some(&id) {
                    self.server = None;
                    if let Some(next) = self.state.servers().first().map(|s| s.id.clone()) {
                        self.select_server(&next, window, cx);
                    }
                }
            }
            Change::Messages(channel) => {
                if self.open_text_channel().as_deref() == Some(&channel) {
                    self.sync_rows();
                }
            }
            Change::Server(id) => {
                self.check_call_channel(&id, cx);
                if self.server.as_deref() == Some(&id) {
                    self.ensure_channel(window, cx);
                }
            }
            Change::Servers | Change::Presence | Change::None => {}
        }
    }

    fn note_unread(
        &mut self,
        server_id: &str,
        message: &venhall_client::types::Message,
        watching: bool,
    ) {
        let Some(me) = self.state.me() else { return };
        let open = self.open_text_channel();
        if message.author.id == me.id
            || (watching && open.as_deref() == Some(message.channel_id.as_str()))
        {
            return;
        }
        let mention = message.whisper_to.as_deref() == Some(me.id.as_str())
            || me
                .username
                .as_deref()
                .is_some_and(|name| crate::chat::mentions(&message.content, name));
        let entry = self
            .unread
            .entry(message.channel_id.clone())
            .or_insert_with(|| (server_id.to_owned(), Unread::default()));
        entry.1.count += 1;
        entry.1.mentions += u32::from(mention);
    }

    pub fn server_unread(&self, server_id: &str) -> Unread {
        self.unread
            .values()
            .filter(|(server, _)| server == server_id)
            .fold(Unread::default(), |sum, (_, u)| Unread {
                count: sum.count + u.count,
                mentions: sum.mentions + u.mentions,
            })
    }

    fn mark_open_read(&mut self) {
        if let Some(channel) = self.open_text_channel() {
            self.unread.remove(&channel);
        }
    }

    // --- Gezinme ---

    fn load_servers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend.servers();
        self.run(task, window, cx, |this, result, window, cx| {
            if this.phase != Phase::Main {
                return;
            }
            match result {
                Ok(servers) => {
                    this.state.set_servers(servers);
                    let known = |id: &str| this.state.servers().iter().any(|s| s.id == id);
                    let current = this.server.clone().filter(|id| known(id));
                    let next = current.clone().or_else(|| {
                        this.settings
                            .last_server
                            .clone()
                            .filter(|id| known(id))
                            .or_else(|| this.state.servers().first().map(|s| s.id.clone()))
                    });
                    match next {
                        Some(id) if current.is_none() => this.select_server(&id, window, cx),
                        Some(_) => {}
                        None => {
                            this.server = None;
                            this.ready = true;
                        }
                    }
                }
                Err(error) => {
                    this.ready = true;
                    this.show_toast(error, cx);
                }
            }
        });
    }

    pub fn load_server(&mut self, server_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.fetch_server(server_id.to_owned(), true, window, cx);
    }

    fn fetch_server(
        &mut self,
        id: String,
        retry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.loading_servers.contains_key(&id) {
            return;
        }
        self.loading_servers.insert(id.clone(), false);
        let task = self.backend.server(&id);
        self.run(task, window, cx, move |this, result, window, cx| {
            let dirty = this.loading_servers.remove(&id).unwrap_or(false);
            if this.phase != Phase::Main {
                return;
            }
            match result {
                Ok(detail) => {
                    this.state.set_server_detail(detail);
                    this.check_call_channel(&id, cx);
                    if this.server.as_deref() == Some(&id) {
                        this.ensure_channel(window, cx);
                    }
                    if dirty && retry {
                        this.fetch_server(id, false, window, cx);
                    }
                }
                Err(error) => {
                    this.ready = true;
                    this.show_toast(error, cx);
                }
            }
        });
    }

    pub fn select_server(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.stash_draft(cx);
        self.server = Some(id.to_owned());
        self.settings.last_server = Some(id.to_owned());
        self.save_settings(cx);
        if self.state.server(id).is_some() {
            self.ensure_channel(window, cx);
        } else {
            self.load_server(id, window, cx);
        }
        self.sync_video(cx);
        cx.notify();
    }

    /// Seçili kanal yoksa ya da artık görünmüyorsa ilk metin kanalını açar.
    fn ensure_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.server.clone() else {
            return;
        };
        if self.state.server(&server).is_none() {
            return;
        }
        let channels = self.state.visible_channels(&server);
        let current = self
            .channel_of
            .get(&server)
            .filter(|id| channels.iter().any(|c| &&c.id == id))
            .cloned();
        let next = current.or_else(|| {
            channels
                .iter()
                .find(|c| c.kind == ChannelType::Text)
                .or_else(|| channels.first())
                .map(|c| c.id.clone())
        });
        match next {
            Some(channel) => self.select_channel(&channel, window, cx),
            None => {
                self.channel_of.remove(&server);
                self.ready = true;
            }
        }
    }

    pub fn channel(&self) -> Option<&venhall_client::types::Channel> {
        let server = self.server.as_deref()?;
        let id = self.channel_of.get(server)?;
        self.state
            .visible_channels(server)
            .into_iter()
            .find(|c| &c.id == id)
    }

    pub fn open_text_channel(&self) -> Option<String> {
        self.channel()
            .filter(|c| c.kind == ChannelType::Text)
            .map(|c| c.id.clone())
    }

    /// Yalnızca görünümü değiştirir; ses kanalına katılmak `join_voice` ile olur.
    pub fn select_channel(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.server.clone() else {
            return;
        };
        self.stash_draft(cx);
        self.channel_of.insert(server, id.to_owned());
        self.overlay = None;
        if let Some(channel) = self.open_text_channel() {
            self.unread.remove(&channel);
            self.open_chat(&channel, window, cx);
        } else {
            self.ready = true;
        }
        self.sync_video(cx);
        cx.notify();
    }

    // --- Genel kısayollar ---

    fn watch_hotkeys(
        &mut self,
        mut events: hotkeys::Events,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.register_hotkeys(cx);
        cx.spawn_in(window, async move |this, cx| {
            while let Some((id, pressed)) = events.next().await {
                if this
                    .update_in(cx, |this, _, cx| {
                        if let Some(action) = this.hotkeys.as_ref().and_then(|h| h.action(id)) {
                            this.on_hotkey(action, pressed, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn register_hotkeys(&mut self, cx: &mut Context<Self>) {
        self.ptt.reset();
        self.apply_mic();
        let Some(hotkeys) = &mut self.hotkeys else {
            return;
        };
        let failed = hotkeys.apply(&self.settings);
        if let Some(action) = failed.first() {
            self.show_toast(
                format!(
                    "“{}” kısayolu kaydedilemedi; başka bir uygulama kullanıyor olabilir.",
                    action.label()
                ),
                cx,
            );
        }
    }

    pub fn on_hotkey(&mut self, action: Action, pressed: bool, cx: &mut Context<Self>) {
        match action {
            Action::Mute if pressed => self.toggle_mute(cx),
            Action::Deafen if pressed => self.toggle_deafen(cx),
            Action::PushToTalk if pressed => {
                if self.ptt.press() {
                    self.apply_mic();
                    cx.notify();
                }
            }
            Action::PushToTalk => {
                let generation = self.ptt.release();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(RELEASE_DELAY).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.ptt.expire(generation) {
                            this.apply_mic();
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            _ => {}
        }
    }

    // --- Girdi yardımcıları ---

    pub fn input(
        &self,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_change: impl Fn(&mut Self, &InputEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> (Entity<InputState>, Subscription) {
        let placeholder = placeholder.to_owned();
        let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe_in(&state, window, move |this, _, event, window, cx| {
            on_change(this, event, window, cx)
        });
        (state, subscription)
    }

    pub fn textarea(
        &self,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let placeholder = placeholder.to_owned();
        cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder)
                .auto_grow(1, 8)
                .submit_on_enter(true)
        })
    }

    pub fn open_menu(&mut self, overlay: Overlay, cx: &mut Context<Self>) {
        self.overlay = Some(overlay);
        cx.notify();
    }

    pub fn close_overlay(&mut self, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Screens)) {
            self.clear_thumbnails(cx);
        }
        self.overlay = None;
        cx.notify();
    }

    pub fn escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.stop_recording(cx) {
        } else if self.overlay.is_some() {
            self.close_overlay(cx);
        } else if self.settings_ui.is_some() {
            self.close_settings(cx);
        } else if self.call.fullscreen {
            self.toggle_fullscreen(window, cx);
        } else if self.chat.editing.is_some() {
            self.cancel_edit(cx);
        } else if self.chat.reply.is_some() {
            self.chat.reply = None;
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Kapanışta: odadan ayrıl, ayarları yaz, kısayolları bırak.
    pub fn shutdown(&mut self, cx: &mut Context<Self>) {
        self.leave_voice(cx);
        if let Some(hotkeys) = &mut self.hotkeys {
            hotkeys.clear();
        }
        self.flush_settings();
        // Odadan ayrılma mesajı gidene kadar kısa süre beklenir.
        self.voice.shutdown();
    }
}

fn event_server(event: &ServerEvent) -> Option<&str> {
    use ServerEvent as E;
    match event {
        E::MessageCreated { server_id, .. }
        | E::MessageUpdated { server_id, .. }
        | E::MessageDeleted { server_id, .. }
        | E::ChannelDeleted { server_id, .. }
        | E::MemberJoined { server_id, .. }
        | E::MemberUpdated { server_id, .. }
        | E::MemberLeft { server_id, .. }
        | E::VoiceState { server_id, .. } => Some(server_id),
        E::ChannelCreated { channel } | E::ChannelUpdated { channel } => Some(&channel.server_id),
        E::ServerUpdated { server } => Some(&server.id),
        _ => None,
    }
}

/// Yalnızca http ve https bağlantıları tarayıcıda açılır.
pub fn open_link(url: &str, cx: &mut App) {
    if is_web_link(url) {
        cx.open_url(url);
    }
}

pub fn is_web_link(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://"))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.phase {
            Phase::Starting => div().flex_1().into_any_element(),
            Phase::Login { .. } => self.render_login(cx).into_any_element(),
            Phase::Main => self.render_main(window, cx).into_any_element(),
        };
        let fullscreen = self.call.fullscreen;
        div()
            .key_context("Venhall")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::escape))
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)),
            )
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font_family(FONT)
            .text_size(px(14.))
            .line_height(px(21.))
            .text_color(c(FG))
            .bg(c(BG_APP))
            // macOS'ta saydam başlık çubuğunun yeri.
            .when(cfg!(target_os = "macos") && !fullscreen, |d| {
                d.child(
                    div()
                        .h(px(36.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(c(FG_3))
                        .child(self.title()),
                )
            })
            .child(body)
            .when(self.settings_ui.is_some(), |d| {
                d.child(self.render_settings(window, cx))
            })
            .when_some(self.render_overlay(window, cx), |d, overlay| {
                d.child(deferred(overlay).with_priority(1))
            })
            .when_some(self.render_fault(cx), |d, banner| {
                d.child(deferred(banner).with_priority(2))
            })
            .when_some(self.toast.clone(), |d, toast| {
                d.child(
                    deferred(
                        div()
                            .absolute()
                            .bottom(px(24.))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .max_w(px(520.))
                                    .px_4()
                                    .py_2()
                                    .rounded(R_LG)
                                    .bg(c(BG_POP))
                                    .border_1()
                                    .border_color(a(LINE_STRONG))
                                    .shadow_lg()
                                    .text_size(px(13.))
                                    .child(toast),
                            ),
                    )
                    .with_priority(2),
                )
            })
    }
}

impl Shell {
    /// Ses hatası şeridi; her görünümün üstünde durur.
    fn render_fault(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.phase != Phase::Main {
            return None;
        }
        let fault = self.call.fault.as_ref()?;
        let url = voice_rules::settings_url(fault);
        let text = voice_rules::error_text(fault);
        Some(
            div()
                .absolute()
                .top(px(44.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .occlude()
                        .max_w(px(640.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(R_LG)
                        .bg(c(BG_POP))
                        .border_1()
                        .border_color(a(LINE_STRONG))
                        .shadow_lg()
                        .text_size(px(13.))
                        .child(icon("triangle-alert", 16., c(IDLE)))
                        .child(div().flex_1().min_w_0().child(text))
                        .when_some(url, |d, url| {
                            d.child(
                                button("fault-settings", "Ayarları aç", Kind::Secondary)
                                    .flex_none()
                                    .on_click(move |_, _, cx| cx.open_url(url)),
                            )
                        })
                        .child(
                            icon_button("dismiss-fault", "x", "Kapat").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.call.fault = None;
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .into_any_element(),
        )
    }

    fn title(&self) -> SharedString {
        let server = self.server.as_deref().and_then(|id| {
            self.state
                .servers()
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
        });
        match (self.phase == Phase::Main, server) {
            (true, Some(name)) => format!("{name} · Venhall").into(),
            _ => "Venhall".into(),
        }
    }

    pub fn apply_audio_settings(&mut self) {
        let s = &self.settings;
        self.voice.set_filter(s.noise_filter, s.sensitivity);
        self.voice.set_processing(s.echo_cancellation, s.auto_gain);
        self.voice
            .set_mic_standby(s.input_mode == crate::settings::InputMode::PushToTalk);
        self.voice.set_input_device(s.input_device.as_deref());
        self.voice.set_output_device(s.output_device.as_deref());
    }
}
