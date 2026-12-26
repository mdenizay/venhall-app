//! `voice::Voice`'un gerçek motor (`venhall_voice::VoiceEngine`) üzerindeki karşılığı.

use std::cell::RefCell;
use std::time::Duration;

use futures::FutureExt;
use futures::future::BoxFuture;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use venhall_voice::{Mode, VoiceConfig, VoiceEngine, VoiceEvent};

use crate::settings::{InputMode, NoiseFilter, Settings};
use crate::voice::{
    CameraDevice, Event, Feed, Picture, ScreenSource, ScreenSourceId, VideoKind, Voice, VoiceError,
};

/// Kapanışta odadan çıkış için tanınan süre.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(2);
/// Seçim penceresindeki küçük resmin üst sınırı.
const THUMBNAIL: (u32, u32) = (192, 120);

fn mode(filter: NoiseFilter) -> Mode {
    match filter {
        NoiseFilter::Off => Mode::Off,
        NoiseFilter::Standard => Mode::Standard,
        NoiseFilter::Strong => Mode::Strong,
    }
}

/// Kayıtlı ayarlardan motorun başlangıç ayarı.
pub fn config(settings: &Settings) -> VoiceConfig {
    VoiceConfig {
        filter: mode(settings.noise_filter),
        sensitivity: settings.sensitivity,
        echo_cancellation: settings.echo_cancellation,
        auto_gain: settings.auto_gain,
        input_device: settings.input_device.clone(),
        output_device: settings.output_device.clone(),
        volumes: settings
            .users
            .iter()
            .map(|(id, user)| (id.clone(), user.volume))
            .collect(),
        mic_standby: settings.input_mode == InputMode::PushToTalk,
    }
}

fn map(event: VoiceEvent) -> Option<Event> {
    Some(match event {
        VoiceEvent::Status(status) => Event::Status(status),
        VoiceEvent::Local(local) => Event::Local(local),
        VoiceEvent::Participants(list) => Event::Participants(list),
        VoiceEvent::Speaking(ids) => Event::Speaking(ids),
        VoiceEvent::MicLevel { level, .. } => Event::MicLevel(level),
        VoiceEvent::VideoAdded {
            identity,
            kind,
            slot,
            ..
        } => Event::VideoAdded(identity, kind, Feed::Live(slot)),
        VoiceEvent::VideoRemoved { identity, kind } => Event::VideoRemoved(identity, kind),
        VoiceEvent::DevicesChanged(devices) => Event::Devices(devices),
        VoiceEvent::Error(error) => Event::Error(error),
        VoiceEvent::InputOpened { .. }
        | VoiceEvent::OutputOpened { .. }
        | VoiceEvent::MicStarted { .. } => return None,
    })
}

pub struct EngineVoice {
    /// Kapanışta alınır.
    engine: RefCell<Option<VoiceEngine>>,
    runtime: Handle,
    events: RefCell<Option<UnboundedReceiver<Event>>>,
}

impl EngineVoice {
    pub fn new(runtime: Handle, config: VoiceConfig) -> Self {
        let (engine, mut source) = VoiceEngine::new(runtime.clone(), config);
        let (tx, events) = unbounded_channel();
        runtime.spawn(async move {
            while let Some(event) = source.recv().await {
                if let Some(event) = map(event)
                    && tx.send(event).is_err()
                {
                    break;
                }
            }
        });
        Self {
            engine: RefCell::new(Some(engine)),
            runtime,
            events: RefCell::new(Some(events)),
        }
    }

    fn with(&self, f: impl FnOnce(&VoiceEngine)) {
        if let Some(engine) = self.engine.borrow().as_ref() {
            f(engine);
        }
    }

    /// Motorun liste işlevleri tokio içinde çalışır.
    fn spawn<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
        lost: impl FnOnce() -> T + Send + 'static,
    ) -> BoxFuture<'static, T> {
        let task = self.runtime.spawn(future);
        async move { task.await.unwrap_or_else(|_| lost()) }.boxed()
    }
}

impl Voice for EngineVoice {
    fn events(&self) -> Option<UnboundedReceiver<Event>> {
        self.events.borrow_mut().take()
    }

    fn join(&self, url: &str, token: &str) {
        self.with(|e| {
            // Önce ayrılmak, yeni bir "bağlanıyor" durumu gelmesini garanti eder.
            e.leave();
            e.join(url, token);
        });
    }

    fn leave(&self) {
        self.with(VoiceEngine::leave);
    }

    fn set_mic(&self, on: bool) {
        self.with(|e| e.set_mic(on));
    }

    fn set_mic_standby(&self, on: bool) {
        self.with(|e| e.set_mic_standby(on));
    }

    fn set_deafened(&self, on: bool) {
        self.with(|e| e.set_deafened(on));
    }

    fn set_filter(&self, filter: NoiseFilter, sensitivity: f32) {
        self.with(|e| e.set_filter(mode(filter), sensitivity));
    }

    fn set_processing(&self, echo_cancellation: bool, auto_gain: bool) {
        self.with(|e| e.set_processing(echo_cancellation, auto_gain));
    }

    fn set_input_device(&self, id: Option<&str>) {
        self.with(|e| e.set_input_device(id.map(str::to_owned)));
    }

    fn set_output_device(&self, id: Option<&str>) {
        self.with(|e| e.set_output_device(id.map(str::to_owned)));
    }

    fn set_volume(&self, identity: &str, volume: f32) {
        self.with(|e| e.set_volume(identity, volume));
    }

    fn set_local_mute(&self, identity: &str, muted: bool) {
        self.with(|e| e.set_local_mute(identity, muted));
    }

    fn set_mic_test(&self, on: bool) {
        self.with(|e| {
            if on {
                // Kendi sesini dinletme yok; yalnızca düzey ölçülür.
                e.start_mic_test(false);
            } else {
                e.stop_mic_test();
            }
        });
    }

    fn cameras(&self) -> BoxFuture<'static, Vec<CameraDevice>> {
        self.spawn(venhall_voice::cameras(), Vec::new)
    }

    fn screens(&self) -> BoxFuture<'static, Result<Vec<ScreenSource>, VoiceError>> {
        self.spawn(venhall_voice::screen_sources(), || {
            Err(VoiceError::ScreenSourceGone)
        })
    }

    fn thumbnail(&self, id: ScreenSourceId) -> BoxFuture<'static, Option<Picture>> {
        self.spawn(
            async move {
                venhall_voice::screen_thumbnail(id, THUMBNAIL)
                    .await
                    .and_then(Picture::from_frame)
            },
            || None,
        )
    }

    fn request_screen(&self) {
        venhall_voice::permission::request_screen();
    }

    fn start_screen(&self, source: ScreenSourceId) {
        self.with(|e| e.start_screen(source));
    }

    fn stop_screen(&self) {
        self.with(VoiceEngine::stop_screen);
    }

    fn start_camera(&self, device: Option<&str>) {
        self.with(|e| e.start_camera(device.map(str::to_owned)));
    }

    fn stop_camera(&self) {
        self.with(VoiceEngine::stop_camera);
    }

    fn subscribe_video(&self, identity: &str, kind: VideoKind, on: bool) {
        self.with(|e| e.subscribe_video(identity, kind, on));
    }

    fn set_video_size(&self, identity: &str, kind: VideoKind, width: u32, height: u32) {
        self.with(|e| e.set_video_size(identity, kind, width, height));
    }

    fn shutdown(&self) {
        let Some(engine) = self.engine.borrow_mut().take() else {
            return;
        };
        let _ = self
            .runtime
            .block_on(async move { tokio::time::timeout(SHUTDOWN_LIMIT, engine.shutdown()).await });
    }
}
