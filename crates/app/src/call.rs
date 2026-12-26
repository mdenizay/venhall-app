//! Sesli oda durumu: katılma, ayrılma, sustur/sağırlaştır ve görünür görüntü abonelikleri.
//! Ekranda gösterilen mikrofon ve sağırlık durumu motorun bildirdiğidir.

use std::collections::{HashMap, HashSet};

use gpui::{AppContext, Context, Entity, Task, Window};
use venhall_client::types::{ChannelType, VoiceAction};

use crate::app::Shell;
use crate::overlay::Overlay;
use crate::settings::{InputMode, UserAudio};
use crate::video_view::VideoView;
use crate::voice::{
    AudioDevices, CameraDevice, Event, LocalState, Participant, Picture, ScreenSource,
    ScreenSourceId, Status, VideoKind, VoiceError,
};
use crate::voice_rules::{Intent, JoinStep};

pub type Key = (String, VideoKind);

/// Ekran seçici için kaynak listesi.
#[derive(Default)]
pub enum Sources {
    #[default]
    Loading,
    Ready(Vec<ScreenSource>),
    Failed(VoiceError),
}

#[derive(Default)]
pub struct Call {
    /// (sunucu, kanal)
    pub channel: Option<(String, String)>,
    pub status: Status,
    /// Motorun bildirdiği yerel durum.
    pub local_state: LocalState,
    pub intent: Intent,
    pub participants: Vec<Participant>,
    pub speaking: HashSet<String>,
    pub mic_level: f32,
    pub devices: AudioDevices,
    pub cameras: Vec<CameraDevice>,
    pub sources: Sources,
    pub thumbnails: HashMap<ScreenSourceId, Picture>,
    pub picker_task: Option<Task<()>>,
    /// Elimizde yuvası olan görüntüler.
    pub videos: HashMap<Key, Entity<VideoView>>,
    pub subscribed: HashSet<Key>,
    /// Sabitlenen görüntü.
    pub focus: Option<Key>,
    pub fullscreen: bool,
    /// Tam ekrana biz geçtik; çıkarken pencere de eski haline döner.
    pub window_fullscreened: bool,
    /// Pencere gizli ya da simge durumunda.
    pub hidden: bool,
    pub fault: Option<VoiceError>,
    /// Katılma istendi, motor henüz yeni odaya geçmedi.
    pub pending: bool,
    join: u64,
    task: Option<Task<()>>,
}

impl Call {
    pub fn server_id(&self) -> Option<&String> {
        self.channel.as_ref().map(|(server, _)| server)
    }

    pub fn channel_id(&self) -> Option<&str> {
        self.channel.as_ref().map(|(_, channel)| channel.as_str())
    }

    pub fn active(&self) -> bool {
        self.channel.is_some()
    }

    /// Motorun yerel durumu bu odaya mı ait?
    fn live(&self) -> bool {
        self.active() && !self.pending
    }

    pub fn local(&self) -> Option<&Participant> {
        self.participants.iter().find(|p| p.is_local)
    }

    /// Odada şu an yayınlanan görüntüler (abone olunmamışlar dahil).
    pub fn published(&self) -> impl Iterator<Item = Key> {
        self.participants.iter().flat_map(|p| {
            [
                p.screen.then(|| (p.identity.clone(), VideoKind::Screen)),
                p.camera.then(|| (p.identity.clone(), VideoKind::Camera)),
            ]
            .into_iter()
            .flatten()
        })
    }

    pub fn publishes(&self, key: &Key) -> bool {
        self.published().any(|k| &k == key)
    }

    /// Ekranda gösterilecek mikrofon durumu.
    pub fn mic_on(&self) -> bool {
        if self.live() {
            self.local_state.mic_on
        } else {
            !self.intent.muted
        }
    }

    pub fn deafened(&self) -> bool {
        if self.live() {
            self.local_state.deafened
        } else {
            self.intent.deafened
        }
    }

    pub fn server_muted(&self) -> bool {
        self.local().is_some_and(|p| p.server_muted)
            || (self.live() && self.status == Status::Connected && !self.local_state.can_speak)
    }
}

impl Shell {
    pub fn watch_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut events) = self.voice.events() else {
            return;
        };
        self.call.task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(first) = events.recv().await {
                let mut batch = vec![first];
                while let Ok(event) = events.try_recv() {
                    batch.push(event);
                }
                let applied = this.update(cx, |this, cx| {
                    for event in batch {
                        this.on_voice(event, cx);
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        }));
    }

    pub fn on_voice(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Status(status) => {
                if !self.call.active() {
                    return;
                }
                if self.call.pending {
                    // Önceki odadan kalan durumlar yok sayılır.
                    if status != Status::Connecting {
                        return;
                    }
                    self.call.pending = false;
                }
                // Neden `Error` olayıyla gelir; yeniden katılma kullanıcıya bırakılır.
                if matches!(status, Status::Failed | Status::Idle) {
                    self.leave_voice(cx);
                    return;
                }
                self.call.status = status;
            }
            Event::Local(local) => self.call.local_state = local,
            Event::Participants(list) => {
                if !self.call.active() || self.call.pending {
                    return;
                }
                self.call.participants = list;
                self.sync_video(cx);
            }
            Event::Speaking(ids) => {
                let ids: HashSet<String> = ids.into_iter().collect();
                if ids == self.call.speaking || self.call.pending {
                    return;
                }
                self.call.speaking = ids;
            }
            Event::MicLevel(level) => {
                self.call.mic_level = level;
                // Yalnızca ayarlardaki ölçer için yeniden çiz.
                if self.settings_ui.is_none() {
                    return;
                }
            }
            Event::VideoAdded(identity, kind, feed) => {
                if !self.call.active() {
                    return;
                }
                let voice = self.voice.clone();
                let view = cx.new(|cx| VideoView::new(identity.clone(), kind, voice, feed, cx));
                self.call.videos.insert((identity, kind), view);
                self.sync_video(cx);
            }
            Event::VideoRemoved(identity, kind) => {
                self.call.videos.remove(&(identity, kind));
            }
            Event::Devices(devices) => self.call.devices = devices,
            Event::Error(error) => self.call.fault = Some(error),
        }
        cx.notify();
    }

    /// Ses görünümü ekranda mı?
    pub fn viewing_call(&self) -> bool {
        !self.call.hidden
            && self.settings_ui.is_none()
            && self.server.as_ref() == self.call.server_id()
            && self.call.active()
            && self.channel().map(|c| c.id.as_str()) == self.call.channel_id()
    }

    /// Yalnızca ekranda görünen görüntülere abone kalınır ve kare alınır.
    pub fn sync_video(&mut self, cx: &mut Context<Self>) {
        if self
            .call
            .focus
            .as_ref()
            .is_some_and(|k| !self.call.publishes(k))
        {
            self.call.focus = None;
            // Pencere `render_main` içinde eski haline döner.
            self.call.fullscreen = false;
        }
        let visible: HashSet<Key> = if !self.viewing_call() {
            HashSet::new()
        } else if self.call.fullscreen {
            self.call.focus.iter().cloned().collect()
        } else {
            self.call.published().collect()
        };
        for (key, view) in &self.call.videos {
            let active = visible.contains(key);
            view.update(cx, |view, cx| view.set_active(active, cx));
        }
        let me = self.call.local().map(|p| p.identity.clone());
        let wanted: HashSet<Key> = visible
            .into_iter()
            .filter(|(identity, _)| Some(identity) != me.as_ref())
            .collect();
        for key in self.call.subscribed.difference(&wanted) {
            self.voice.subscribe_video(&key.0, key.1, false);
        }
        for key in wanted.difference(&self.call.subscribed) {
            self.voice.subscribe_video(&key.0, key.1, true);
        }
        self.call.subscribed = wanted;
        cx.notify();
    }

    pub fn join_voice(&mut self, channel_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.server.clone() else {
            return;
        };
        let is_voice = self
            .state
            .visible_channels(&server)
            .iter()
            .any(|c| c.id == channel_id && c.kind == ChannelType::Voice);
        if !is_voice {
            return;
        }
        self.select_channel(channel_id, window, cx);
        // Motor her katılışta yeniden bağlanır; aynı kanaldaysak dokunma.
        if self.call.channel_id() == Some(channel_id) {
            return;
        }
        if self.call.active() {
            self.leave_voice(cx);
        }
        self.call.join += 1;
        let generation = self.call.join;
        self.call.channel = Some((server, channel_id.to_owned()));
        self.call.status = Status::Connecting;
        self.call.pending = true;
        self.call.fault = None;
        let task = self.backend.voice_token(channel_id);
        self.run(task, window, cx, move |this, result, _, cx| {
            // Bu arada ayrılındı ya da başka kanala geçildi.
            if this.call.join != generation {
                return;
            }
            match result {
                Ok(token) => {
                    let mode = this.settings.input_mode;
                    this.voice.set_mic_standby(mode == InputMode::PushToTalk);
                    this.voice.join(&token.url, &token.token);
                    for (user, audio) in &this.settings.users {
                        this.voice.set_volume(user, audio.volume);
                        this.voice.set_local_mute(user, audio.muted);
                    }
                    for step in this.call.intent.join_steps(mode, this.ptt.open()) {
                        match step {
                            JoinStep::Mic(on) => this.voice.set_mic(on),
                            JoinStep::Deafen => this.voice.set_deafened(true),
                        }
                    }
                    this.sync_video(cx);
                }
                Err(error) => {
                    this.leave_voice(cx);
                    this.show_toast(error, cx);
                }
            }
        });
        cx.notify();
    }

    pub fn leave_voice(&mut self, cx: &mut Context<Self>) {
        if !self.call.active() {
            return;
        }
        self.voice.leave();
        self.call.join += 1;
        self.call.channel = None;
        self.call.status = Status::Idle;
        self.call.pending = false;
        self.call.local_state = LocalState::default();
        self.call.participants.clear();
        self.call.speaking.clear();
        self.call.videos.clear();
        self.call.subscribed.clear();
        self.call.focus = None;
        self.call.fullscreen = false;
        self.ptt.reset();
        cx.notify();
    }

    /// Kanal silindiyse ya da artık görünmüyorsa odadan çıkılır.
    pub fn check_call_channel(&mut self, server_id: &str, cx: &mut Context<Self>) {
        if self.call.server_id().map(String::as_str) != Some(server_id)
            || self.state.server(server_id).is_none()
        {
            return;
        }
        let gone = !self
            .state
            .visible_channels(server_id)
            .iter()
            .any(|c| Some(c.id.as_str()) == self.call.channel_id());
        if gone {
            self.leave_voice(cx);
            self.show_toast("Ses kanalı artık kullanılamıyor.", cx);
        }
    }

    /// Mikrofonun şu an açık olması isteniyor mu?
    pub fn want_mic(&self) -> bool {
        self.call
            .intent
            .wants_mic(self.settings.input_mode, self.ptt.open())
    }

    pub fn apply_mic(&mut self) {
        self.voice.set_mic(self.want_mic());
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let (sending, deaf) = (self.call.mic_on(), self.call.deafened());
        self.call
            .intent
            .toggle_mute(self.settings.input_mode, sending, deaf);
        if deaf {
            self.voice.set_deafened(false);
        }
        self.apply_mic();
        if !self.call.intent.muted && self.call.server_muted() {
            self.show_toast("Moderatör mikrofonunu kapattı.", cx);
        }
        cx.notify();
    }

    pub fn toggle_deafen(&mut self, cx: &mut Context<Self>) {
        let (sending, deaf) = (self.call.mic_on(), self.call.deafened());
        self.call
            .intent
            .toggle_deafen(self.settings.input_mode, sending, deaf);
        self.voice.set_deafened(self.call.intent.deafened);
        self.apply_mic();
        cx.notify();
    }

    /// Kip değişirken mikrofon önce kapatılır.
    pub fn set_input_mode(&mut self, mode: InputMode, cx: &mut Context<Self>) {
        if self.settings.input_mode == mode {
            return;
        }
        self.voice.set_mic(false);
        self.call.intent.change_mode(mode, self.call.active());
        self.settings.input_mode = mode;
        self.voice.set_mic_standby(mode == InputMode::PushToTalk);
        self.register_hotkeys(cx);
        self.save_settings(cx);
        cx.notify();
    }

    pub fn toggle_camera(&mut self, cx: &mut Context<Self>) {
        if self.call.local().is_some_and(|p| p.camera) {
            self.voice.stop_camera();
        } else {
            self.call.fault = None;
            self.voice
                .start_camera(self.settings.camera_device.as_deref());
        }
        cx.notify();
    }

    pub fn toggle_screen(&mut self, cx: &mut Context<Self>) {
        if self.call.local().is_some_and(|p| p.screen) {
            self.voice.stop_screen();
            cx.notify();
            return;
        }
        self.call.fault = None;
        self.call.sources = Sources::Loading;
        self.clear_thumbnails(cx);
        self.overlay = Some(Overlay::Screens);
        let sources = self.voice.screens();
        self.call.picker_task = Some(cx.spawn(async move |this, cx| {
            let result = sources.await;
            let ids = this.update(cx, |this, cx| {
                cx.notify();
                match result {
                    Ok(list) => {
                        let ids: Vec<ScreenSourceId> = list.iter().map(|s| s.id).collect();
                        this.call.sources = Sources::Ready(list);
                        ids
                    }
                    Err(error) => {
                        if error == VoiceError::ScreenPermissionDenied {
                            this.voice.request_screen();
                        }
                        this.call.sources = Sources::Failed(error);
                        Vec::new()
                    }
                }
            });
            // Küçük resimler tek tek gelir; seçici onları beklemez.
            for id in ids.unwrap_or_default() {
                let Ok(next) = this.update(cx, |this, _| this.voice.thumbnail(id)) else {
                    return;
                };
                if let Some(picture) = next.await {
                    let _ = this.update(cx, |this, cx| {
                        this.call.thumbnails.insert(id, picture);
                        cx.notify();
                    });
                }
            }
        }));
        cx.notify();
    }

    pub fn clear_thumbnails(&mut self, cx: &mut Context<Self>) {
        self.call.picker_task = None;
        for (_, picture) in self.call.thumbnails.drain() {
            match picture {
                Picture::Image(image) => cx.drop_image(image, None),
                #[cfg(target_os = "macos")]
                Picture::Surface(_) => {}
            }
        }
    }

    pub fn load_cameras(&mut self, cx: &mut Context<Self>) {
        let cameras = self.voice.cameras();
        cx.spawn(async move |this, cx| {
            let cameras = cameras.await;
            let _ = this.update(cx, |this, cx| {
                this.call.cameras = cameras;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn focus_video(&mut self, key: Option<Key>, window: &mut Window, cx: &mut Context<Self>) {
        self.call.focus = key;
        if self.call.focus.is_none() && self.call.fullscreen {
            self.toggle_fullscreen(window, cx);
        }
        self.sync_video(cx);
    }

    pub fn toggle_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.call.fullscreen = !self.call.fullscreen && self.call.focus.is_some();
        let wanted = self.call.fullscreen;
        if wanted && !window.is_fullscreen() {
            window.toggle_fullscreen();
            self.call.window_fullscreened = true;
        } else if !wanted && self.call.window_fullscreened {
            window.toggle_fullscreen();
            self.call.window_fullscreened = false;
        }
        self.sync_video(cx);
    }

    pub fn set_user_audio(&mut self, user: &str, audio: UserAudio, cx: &mut Context<Self>) {
        self.voice.set_volume(user, audio.volume);
        self.voice.set_local_mute(user, audio.muted);
        if audio == UserAudio::default() {
            self.settings.users.remove(user);
        } else {
            self.settings.users.insert(user.to_owned(), audio);
        }
        self.save_settings(cx);
        cx.notify();
    }

    pub fn moderate(
        &mut self,
        channel: &str,
        user: &str,
        action: VoiceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = self.backend.moderate(channel, user, action);
        self.run(task, window, cx, |this, result, _, cx| {
            if let Err(error) = result {
                this.show_toast(error, cx);
            }
        });
    }
}
