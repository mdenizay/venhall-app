//! Motorun kolu ve bütün durumu tutan aktör. Olay yayan tek yer aktördür; eski oturumlardan
//! geç gelen sonuçlar kuşak numarasıyla elenir.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, mpsc::Sender},
    thread,
    time::Duration,
};

use livekit::{
    DisconnectReason as LkReason, Room, RoomEvent,
    participant::RemoteParticipant,
    publication::{LocalTrackPublication, RemoteTrackPublication, TrackPublication},
    track::{LocalAudioTrack, RemoteTrack, TrackDimension, TrackKind, TrackSource as LkSource},
    webrtc::audio_source::{AudioSourceOptions, RtcAudioSource, native::NativeAudioSource},
};
use livekit_protocol::{ParticipantPermission, TrackSource as ProtoSource};
use tokio::{
    runtime::Handle,
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot, watch,
    },
    task::JoinHandle,
    time::Instant,
};

use crate::{
    audio::{
        self, AudioCmd, AudioNote, AudioSender, RoomSink, TrackSource,
        devices::{self, CpalBackend, DeviceCmd, DeviceNote, MakeBackend, Side},
    },
    capture::{Captures, Request, SystemCaptures},
    screen::ScreenSourceId,
    session::{self, AbortOnDrop, SessionMsg, Share, ShareMsg, Stop},
    types::{
        DisconnectReason, LocalState, Participant, Status, VideoKind, VoiceConfig, VoiceError,
        VoiceEvent,
    },
    video::VideoSlot,
};
use venhall_dsp::Mode;

/// Susturduktan sonra aygıt bu kadar açık kalır; art arda bas-konuşta ilk hece kesilmez.
const MIC_GRACE: Duration = Duration::from_secs(3);
/// Süzgeçte ve kapıda kalan ses çıksın, sonra parça susturulmuş görünsün.
const MUTE_DELAY: Duration = Duration::from_millis(60);
/// Bu kadar sürede dönen, bağlantısı kopmuş sayılır.
const REJOIN: Duration = Duration::from_secs(15);

enum Command {
    Join {
        url: String,
        token: String,
    },
    Leave,
    SetMic(bool),
    SetMicStandby(bool),
    SetDeafened(bool),
    SetFilter(Mode, f32),
    SetProcessing {
        echo: bool,
        agc: bool,
    },
    SetDevice(Side, Option<String>),
    SetVolume(String, f32),
    SetLocalMute(String, bool),
    MicTest(Option<bool>),
    Share(VideoKind, Request),
    StopShare(VideoKind),
    SubscribeVideo(String, VideoKind, bool),
    VideoSize(String, VideoKind, u32, u32),
    Shutdown(Option<oneshot::Sender<()>>),
    /// Yeniden bağlanma denemeleri için.
    #[cfg(test)]
    Room(oneshot::Sender<Option<Arc<Room>>>),
}

enum Msg {
    Command(Command),
    Audio(AudioNote),
    Device(DeviceNote),
    Session(u64, Box<SessionMsg>),
    Share(VideoKind, u64, ShareMsg),
}

/// Ses motoru. Metotlar beklemez ve her iş parçacığından çağrılabilir; sonuçlar [`VoiceEvent`]
/// olarak gelir. Düşürülünce odadan çıkar ve aygıtları kapatır.
pub struct VoiceEngine {
    tx: UnboundedSender<Msg>,
}

impl VoiceEngine {
    pub fn new(runtime: Handle, config: VoiceConfig) -> (Self, UnboundedReceiver<VoiceEvent>) {
        Self::with_hardware(
            runtime,
            config,
            CpalBackend::make(),
            Arc::new(SystemCaptures),
        )
    }

    pub(crate) fn with_hardware(
        runtime: Handle,
        config: VoiceConfig,
        backend: MakeBackend,
        captures: Arc<dyn Captures>,
    ) -> (Self, UnboundedReceiver<VoiceEvent>) {
        let (tx, rx) = unbounded_channel();
        let (events, receiver) = unbounded_channel();
        let actor = Actor::new(tx.clone(), events, config, backend, captures);
        runtime.spawn(actor.run(rx));
        (Self { tx }, receiver)
    }

    fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Command(command));
    }

    /// Varsa önceki odadan çıkıp bağlanır. Mikrofon açık başlar; kapalı katılmak için hemen
    /// ardından `set_mic(false)` çağır. Aynı odaya tekrar çağrılırsa da yeniden bağlanır.
    pub fn join(&self, url: impl Into<String>, token: impl Into<String>) {
        self.send(Command::Join {
            url: url.into(),
            token: token.into(),
        });
    }

    pub fn leave(&self) {
        self.send(Command::Leave);
    }

    /// Bas-konuş da bunu kullanır. Sağırken açmak sağırlığı da kaldırır; yayın izni yoksa etkisiz.
    pub fn set_mic(&self, on: bool) {
        self.send(Command::SetMic(on));
    }

    /// Bas-konuş kipi: susturulmuşken de aygıt açık kalır ki ilk hece kesilmesin.
    pub fn set_mic_standby(&self, on: bool) {
        self.send(Command::SetMicStandby(on));
    }

    pub fn set_deafened(&self, on: bool) {
        self.send(Command::SetDeafened(on));
    }

    pub fn set_filter(&self, mode: Mode, sensitivity: f32) {
        self.send(Command::SetFilter(mode, sensitivity));
    }

    pub fn set_processing(&self, echo_cancellation: bool, auto_gain: bool) {
        self.send(Command::SetProcessing {
            echo: echo_cancellation,
            agc: auto_gain,
        });
    }

    /// `None`: sistem varsayılanını izle.
    pub fn set_input_device(&self, id: Option<String>) {
        self.send(Command::SetDevice(Side::Input, id));
    }

    pub fn set_output_device(&self, id: Option<String>) {
        self.send(Command::SetDevice(Side::Output, id));
    }

    /// 0..=2; odalar arasında kalıcıdır.
    pub fn set_volume(&self, identity: impl Into<String>, volume: f32) {
        self.send(Command::SetVolume(identity.into(), volume));
    }

    pub fn set_local_mute(&self, identity: impl Into<String>, muted: bool) {
        self.send(Command::SetLocalMute(identity.into(), muted));
    }

    /// Oda dışında da çalışır; düzey [`VoiceEvent::MicLevel`] ile gelir. `monitor` süzülmüş sesi
    /// hoparlöre verir.
    pub fn start_mic_test(&self, monitor: bool) {
        self.send(Command::MicTest(Some(monitor)));
    }

    pub fn stop_mic_test(&self) {
        self.send(Command::MicTest(None));
    }

    pub fn start_screen(&self, source: ScreenSourceId) {
        self.send(Command::Share(VideoKind::Screen, Request::Screen(source)));
    }

    pub fn stop_screen(&self) {
        self.send(Command::StopShare(VideoKind::Screen));
    }

    /// `None`: varsayılan kamera.
    pub fn start_camera(&self, device: Option<String>) {
        self.send(Command::Share(VideoKind::Camera, Request::Camera(device)));
    }

    pub fn stop_camera(&self) {
        self.send(Command::StopShare(VideoKind::Camera));
    }

    /// Görüntü yalnızca istenince indirilir. İstek biz odadan çıkana ya da
    /// kullanıcı 15 saniyeden uzun ayrılana kadar geçerli.
    pub fn subscribe_video(&self, identity: impl Into<String>, kind: VideoKind, on: bool) {
        self.send(Command::SubscribeVideo(identity.into(), kind, on));
    }

    /// Çizildiği piksel boyutu; sunucu uygun katmanı yollar.
    pub fn set_video_size(
        &self,
        identity: impl Into<String>,
        kind: VideoKind,
        width: u32,
        height: u32,
    ) {
        self.send(Command::VideoSize(identity.into(), kind, width, height));
    }

    #[cfg(test)]
    pub(crate) async fn room(&self) -> Arc<Room> {
        let (reply, room) = oneshot::channel();
        self.send(Command::Room(reply));
        room.await.ok().flatten().expect("not in a room")
    }

    /// Odadan çıkıp aygıtlar kapanana kadar bekler; uygulama kapanırken.
    pub async fn shutdown(self) {
        let (done, wait) = oneshot::channel();
        self.send(Command::Shutdown(Some(done)));
        let _ = wait.await;
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        self.send(Command::Shutdown(None));
    }
}

/// Ses ve aygıt iş parçacıkları.
struct Threads {
    audio: AudioSender,
    devices: Sender<DeviceCmd>,
    joins: Option<(thread::JoinHandle<()>, thread::JoinHandle<()>)>,
}

impl Threads {
    fn start(tx: &UnboundedSender<Msg>, backend: MakeBackend) -> Self {
        let notes = tx.clone();
        let (audio, audio_thread) = audio::spawn(Box::new(move |note| {
            let _ = notes.send(Msg::Audio(note));
        }))
        .expect("audio thread");
        let notes = tx.clone();
        let (devices, device_thread) = devices::spawn(
            backend,
            audio.clone(),
            Box::new(move |note| {
                let _ = notes.send(Msg::Device(note));
            }),
        )
        .expect("device thread");
        Self {
            audio,
            devices,
            joins: Some((device_thread, audio_thread)),
        }
    }

    fn device(&self, command: DeviceCmd) {
        let _ = self.devices.send(command);
    }

    async fn stop(mut self) {
        let joins = self.joins.take();
        drop(self);
        let _ = tokio::task::spawn_blocking(move || {
            if let Some((devices, audio)) = joins {
                let _ = devices.join();
                let _ = audio.join();
            }
        })
        .await;
    }
}

impl Drop for Threads {
    fn drop(&mut self) {
        self.device(DeviceCmd::Quit);
        self.audio.send(AudioCmd::Quit);
    }
}

enum Mic {
    None,
    Publishing,
    Published(LocalTrackPublication),
    /// Yayın olmadı ya da sunucu geri çekti; yeni bir neden gelene kadar deneme.
    Blocked,
}

struct RemoteVideo {
    sid: String,
    _task: AbortOnDrop,
}

struct LocalShare {
    id: u64,
    stop: watch::Sender<Stop>,
    task: JoinHandle<()>,
    started: bool,
}

type VideoKey = (String, VideoKind);

struct Session {
    cancel: watch::Sender<bool>,
    task: JoinHandle<()>,
    room: Option<Arc<Room>>,
    mic: Mic,
    /// Mikrofon yayın izni; bağlanana kadar var sayılır.
    can_speak: bool,
    source: NativeAudioSource,
    /// Çalınan uzak ses parçaları (sid).
    audio: HashSet<String>,
    videos: HashMap<VideoKey, RemoteVideo>,
    wanted: HashMap<VideoKey, Option<(u32, u32)>>,
    /// Çıkanlar ve zamanı; istekleri kısa süre saklanır.
    left: HashMap<String, Instant>,
    shares: HashMap<VideoKind, LocalShare>,
    attributes: Option<(watch::Sender<bool>, AbortOnDrop)>,
    publishing: Option<AbortOnDrop>,
}

struct Actor {
    tx: UnboundedSender<Msg>,
    events: UnboundedSender<VoiceEvent>,
    threads: Threads,
    captures: Arc<dyn Captures>,

    volumes: HashMap<String, f32>,
    local_mutes: HashSet<String>,
    choices: [Option<String>; 2],
    standby: bool,
    test: Option<bool>,

    generation: u64,
    next_share: u64,
    session: Option<Session>,
    closing: Option<JoinHandle<()>>,

    status: Status,
    mic_wanted: bool,
    mic_before_deafen: bool,
    deafened: bool,
    /// Kapıya son söylenen.
    talking: bool,
    mute_at: Option<Instant>,
    grace_until: Option<Instant>,
    wants: (bool, bool),
    input_open: bool,
    local_speaking: bool,
    remote_speaking: Vec<String>,

    sent_status: Status,
    sent_local: LocalState,
    sent_participants: Vec<Participant>,
    sent_speaking: Vec<String>,
}

impl Actor {
    fn new(
        tx: UnboundedSender<Msg>,
        events: UnboundedSender<VoiceEvent>,
        config: VoiceConfig,
        backend: MakeBackend,
        captures: Arc<dyn Captures>,
    ) -> Self {
        let threads = Threads::start(&tx, backend);
        threads
            .audio
            .send(AudioCmd::Filter(config.filter, config.sensitivity));
        threads.audio.send(AudioCmd::Processing {
            echo: config.echo_cancellation,
            agc: config.auto_gain,
        });
        let choices = [config.input_device, config.output_device];
        for (side, choice) in [Side::Input, Side::Output].into_iter().zip(&choices) {
            if choice.is_some() {
                threads.device(DeviceCmd::Choose(side, choice.clone()));
            }
        }
        let volumes = config.volumes.into_iter();
        Self {
            tx,
            events,
            threads,
            captures,
            volumes: volumes.map(|(id, v)| (id, clamp_volume(v))).collect(),
            local_mutes: HashSet::new(),
            choices,
            standby: config.mic_standby,
            test: None,
            generation: 0,
            next_share: 0,
            session: None,
            closing: None,
            status: Status::Idle,
            mic_wanted: false,
            mic_before_deafen: false,
            deafened: false,
            talking: false,
            mute_at: None,
            grace_until: None,
            wants: (false, false),
            input_open: false,
            local_speaking: false,
            remote_speaking: Vec::new(),
            sent_status: Status::Idle,
            sent_local: LocalState::default(),
            sent_participants: Vec::new(),
            sent_speaking: Vec::new(),
        }
    }

    async fn run(mut self, mut rx: UnboundedReceiver<Msg>) {
        let done = loop {
            let deadline = [self.mute_at, self.grace_until].into_iter().flatten().min();
            let msg = tokio::select! {
                msg = rx.recv() => msg,
                () = sleep_until(deadline) => {
                    self.on_deadline();
                    self.flush();
                    continue;
                }
            };
            match msg {
                Some(Msg::Command(Command::Shutdown(done))) => break done,
                Some(msg) => self.handle(msg),
                None => break None,
            }
            self.flush();
        };
        self.end_session();
        if let Some(closing) = self.closing.take() {
            let _ = closing.await;
        }
        self.threads.stop().await;
        if let Some(done) = done {
            let _ = done.send(());
        }
    }

    fn emit(&self, event: VoiceEvent) {
        let _ = self.events.send(event);
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Command(command) => self.on_command(command),
            Msg::Audio(note) => self.on_audio(note),
            Msg::Device(note) => self.on_device(note),
            Msg::Session(generation, msg) => {
                if generation == self.generation && self.session.is_some() {
                    self.on_session(*msg);
                }
            }
            Msg::Share(kind, id, msg) => self.on_share(kind, id, msg),
        }
    }

    // ---- komutlar ----

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Join { url, token } => self.join(url, token),
            Command::Leave => {
                self.end_session();
                self.status = Status::Idle;
            }
            Command::SetMic(on) => self.set_mic(on),
            Command::SetMicStandby(on) => {
                self.standby = on;
                self.sync_devices();
            }
            Command::SetDeafened(on) => self.set_deafened(on),
            Command::SetFilter(mode, sensitivity) => {
                self.threads.audio.send(AudioCmd::Filter(mode, sensitivity));
            }
            Command::SetProcessing { echo, agc } => {
                self.threads.audio.send(AudioCmd::Processing { echo, agc });
            }
            Command::SetDevice(side, id) => {
                self.choices[side as usize].clone_from(&id);
                self.threads.device(DeviceCmd::Choose(side, id));
            }
            Command::SetVolume(identity, volume) => {
                self.volumes.insert(identity.clone(), clamp_volume(volume));
                self.send_gain(identity);
            }
            Command::SetLocalMute(identity, muted) => {
                if muted {
                    self.local_mutes.insert(identity.clone());
                } else {
                    self.local_mutes.remove(&identity);
                }
                self.send_gain(identity);
            }
            Command::MicTest(test) => {
                self.test = test;
                self.threads.audio.send(AudioCmd::Test(test));
                if test.is_some() {
                    self.threads.device(DeviceCmd::Retry);
                }
                self.sync_devices();
            }
            Command::Share(kind, request) => self.start_share(kind, request),
            Command::StopShare(kind) => {
                if let Some(share) = self.session.as_ref().and_then(|s| s.shares.get(&kind)) {
                    share.stop.send_replace(Stop::Unpublish);
                }
            }
            Command::SubscribeVideo(identity, kind, on) => {
                let Some(session) = &mut self.session else {
                    return;
                };
                let key = (identity, kind);
                if on {
                    session.wanted.entry(key).or_default();
                } else {
                    session.wanted.remove(&key);
                }
                self.sync_room();
            }
            Command::VideoSize(identity, kind, width, height) => {
                self.set_video_size(&(identity, kind), (width, height));
            }
            Command::Shutdown(_) => {}
            #[cfg(test)]
            Command::Room(reply) => {
                let _ = reply.send(self.room().cloned());
            }
        }
    }

    fn join(&mut self, url: String, token: String) {
        self.end_session();
        let generation = self.generation;
        let (cancel, cancelled) = watch::channel(false);
        let tx = self.tx.clone();
        let task = tokio::spawn(session::run(
            self.closing.take(),
            url,
            token,
            cancelled,
            move |msg| {
                let _ = tx.send(Msg::Session(generation, Box::new(msg)));
            },
        ));
        let options = AudioSourceOptions {
            echo_cancellation: false,
            noise_suppression: false,
            auto_gain_control: false,
        };
        self.session = Some(Session {
            cancel,
            task,
            room: None,
            mic: Mic::None,
            can_speak: true,
            source: NativeAudioSource::new(options, venhall_dsp::SAMPLE_RATE, 1, 0),
            audio: HashSet::new(),
            videos: HashMap::new(),
            wanted: HashMap::new(),
            left: HashMap::new(),
            shares: HashMap::new(),
            attributes: None,
            publishing: None,
        });
        self.mic_wanted = true;
        self.status = Status::Connecting;
    }

    /// Oturumu bırakır; odanın kapanması arka planda sürer ve sonraki katılma onu bekler.
    fn end_session(&mut self) {
        // Bundan sonra eski oturumdan gelen hiçbir ileti işlenmez.
        self.generation += 1;
        self.mic_wanted = false;
        self.mic_before_deafen = false;
        self.deafened = false;
        self.mute_at = None;
        self.grace_until = None;
        self.set_talking(false);
        let Some(session) = self.session.take() else {
            return;
        };
        self.threads.audio.send(AudioCmd::Sink(None));
        self.threads.audio.send(AudioCmd::ClearSources);
        for (identity, kind) in session.videos.into_keys() {
            self.emit(VoiceEvent::VideoRemoved { identity, kind });
        }
        let mut tasks = Vec::new();
        for (kind, share) in session.shares {
            share.stop.send_replace(Stop::Leave);
            if share.started {
                self.emit(VoiceEvent::VideoRemoved {
                    identity: identity_of(session.room.as_ref()),
                    kind,
                });
            }
            tasks.push(share.task);
        }
        session.cancel.send_replace(true);
        tasks.push(session.task);
        self.closing = Some(tokio::spawn(async move {
            for task in tasks {
                let _ = task.await;
            }
        }));
        self.local_speaking = false;
        self.remote_speaking.clear();
        self.sync_devices();
    }

    fn set_mic(&mut self, on: bool) {
        let Some(session) = &mut self.session else {
            return;
        };
        if on && !session.can_speak {
            return;
        }
        if on {
            if self.deafened {
                self.mic_before_deafen = false;
                self.apply_deafened(false);
            }
            if let Some(session) = &mut self.session
                && matches!(session.mic, Mic::Blocked)
            {
                session.mic = Mic::None;
            }
            self.threads.device(DeviceCmd::Retry);
        }
        self.want_mic(on);
    }

    fn want_mic(&mut self, on: bool) {
        // Bağlanmadan kapatıldıysa aygıt hiç açılmasın.
        if self.mic_wanted && !on && self.room().is_some() {
            self.grace_until = Some(Instant::now() + MIC_GRACE);
        }
        self.mic_wanted = on;
        self.sync_mic();
    }

    fn set_deafened(&mut self, on: bool) {
        if self.session.is_none() || self.deafened == on {
            return;
        }
        self.apply_deafened(on);
        if on {
            self.mic_before_deafen = self.mic_wanted;
            self.want_mic(false);
        } else if std::mem::take(&mut self.mic_before_deafen) {
            self.want_mic(self.can_speak());
        } else {
            self.sync_mic();
        }
    }

    fn apply_deafened(&mut self, on: bool) {
        self.deafened = on;
        let identities: HashSet<_> = self
            .remote_participants()
            .iter()
            .map(|p| p.identity().to_string())
            .collect();
        for identity in identities {
            self.send_gain(identity);
        }
        if let Some((attributes, _)) = self.session.as_ref().and_then(|s| s.attributes.as_ref()) {
            attributes.send_replace(on);
        }
    }

    fn gain(&self, identity: &str) -> f32 {
        if self.deafened || self.local_mutes.contains(identity) {
            return 0.0;
        }
        self.volumes.get(identity).copied().unwrap_or(1.0)
    }

    fn send_gain(&self, identity: String) {
        let gain = self.gain(&identity);
        self.threads.audio.send(AudioCmd::Gain(identity, gain));
    }

    fn set_video_size(&mut self, key: &VideoKey, size: (u32, u32)) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some(wanted) = session.wanted.get_mut(key) else {
            return;
        };
        if *wanted == Some(size) || size.0 == 0 || size.1 == 0 {
            return;
        }
        *wanted = Some(size);
        for publication in self.publications_of(key) {
            publication.update_video_dimensions(TrackDimension(size.0, size.1));
        }
    }

    // ---- iş parçacıklarından gelenler ----

    fn on_audio(&mut self, note: AudioNote) {
        match note {
            AudioNote::MicLevel { level, speaking } => {
                self.emit(VoiceEvent::MicLevel { level, speaking });
            }
            AudioNote::LocalSpeaking(on) => self.local_speaking = on && self.session.is_some(),
            AudioNote::RemoteSpeaking(list) => {
                self.remote_speaking = list;
            }
            AudioNote::InputStarted(delay) => self.emit(VoiceEvent::MicStarted {
                delay_ms: delay.as_millis() as u32,
            }),
        }
    }

    fn on_device(&mut self, note: DeviceNote) {
        match note {
            DeviceNote::Devices(devices) => self.emit(VoiceEvent::DevicesChanged(devices)),
            DeviceNote::Opened { side, device } => {
                let choice = &self.choices[side as usize];
                let fallback = choice.as_ref().is_some_and(|choice| *choice != device);
                match side {
                    Side::Input => {
                        self.input_open = true;
                        self.emit(VoiceEvent::InputOpened { device, fallback });
                    }
                    Side::Output => self.emit(VoiceEvent::OutputOpened { device, fallback }),
                }
            }
            DeviceNote::Failed(side, error) => {
                self.emit(VoiceEvent::Error(error));
                if side == Side::Input {
                    self.input_open = false;
                    // Dinleyici olarak devam; kullanıcı yeniden açınca denenir.
                    self.want_mic(false);
                    self.grace_until = None;
                    self.sync_devices();
                }
            }
        }
    }

    fn on_deadline(&mut self) {
        let now = Instant::now();
        if self.mute_at.is_some_and(|at| at <= now) {
            self.mute_at = None;
            if !self.mic_on()
                && let Some(Mic::Published(publication)) = self.session.as_ref().map(|s| &s.mic)
                && !publication.is_muted()
            {
                publication.mute();
            }
        }
        if self.grace_until.is_some_and(|at| at <= now) {
            self.grace_until = None;
            self.sync_devices();
        }
    }

    // ---- oda ----

    fn on_session(&mut self, msg: SessionMsg) {
        match msg {
            SessionMsg::Connected(room) => self.on_connected(room),
            SessionMsg::Failed(error) => {
                self.end_session();
                self.emit(VoiceEvent::Error(error));
                self.status = Status::Failed;
            }
            SessionMsg::Room(event) => self.on_room(event),
            SessionMsg::MicPublished(result) => self.on_mic_published(result),
        }
    }

    fn on_connected(&mut self, room: Arc<Room>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let (attributes, changes) = watch::channel(false);
        let task = tokio::spawn(announce(room.clone(), changes));
        if self.deafened {
            attributes.send_replace(true);
        }
        session.attributes = Some((attributes, AbortOnDrop(task)));
        session.room = Some(room);
        self.status = Status::Connected;
        self.sync_permission();
        self.sync_mic();
        self.sync_room();
    }

    fn on_room(&mut self, event: RoomEvent) {
        match event {
            RoomEvent::Reconnecting => self.status = Status::Reconnecting,
            RoomEvent::Reconnected => {
                self.status = Status::Connected;
                if let Some(session) = &mut self.session {
                    if matches!(session.mic, Mic::Blocked) {
                        session.mic = Mic::None;
                    }
                    // Tam yeniden bağlanma nitelikleri sıfırlar.
                    if self.deafened
                        && let Some((attributes, _)) = &session.attributes
                    {
                        attributes.send_replace(true);
                    }
                }
                self.sync_permission();
                self.sync_mic();
                self.sync_room();
            }
            RoomEvent::Disconnected { reason } => {
                self.end_session();
                self.status = Status::Idle;
                if let Some(reason) = map_reason(reason) {
                    self.emit(VoiceEvent::Error(VoiceError::Disconnected(reason)));
                }
            }
            RoomEvent::TrackSubscribed {
                track, publication, ..
            } => {
                // Aynı sid yeni bir parçayla gelmiş olabilir; eskisinin yerini alsın.
                self.forget_track(&track, &publication);
                self.sync_room();
            }
            RoomEvent::ParticipantDisconnected(participant) => {
                if let Some(session) = &mut self.session {
                    let identity = participant.identity().to_string();
                    session.left.insert(identity, Instant::now());
                }
                self.sync_room();
            }
            RoomEvent::ParticipantConnected(participant) => {
                if let Some(session) = &mut self.session {
                    let identity = participant.identity().to_string();
                    // Kısa kopmada izlemeye devam; sonradan dönen için yeniden istenmeli.
                    let left = session.left.remove(&identity);
                    if left.is_some_and(|at| at.elapsed() > REJOIN) {
                        session.wanted.retain(|(id, _), _| *id != identity);
                    }
                }
                self.sync_room();
            }
            RoomEvent::ParticipantPermissionChanged { .. } => {
                self.sync_permission();
                self.sync_mic();
                self.sync_room();
            }
            RoomEvent::LocalTrackRepublished { publication, .. } => {
                if publication.source() == LkSource::Microphone
                    && let Some(session) = &mut self.session
                {
                    session.mic = Mic::Published(publication);
                    self.sync_mic();
                }
            }
            RoomEvent::LocalTrackUnpublished { publication, .. } => {
                if publication.source() == LkSource::Microphone
                    && !publication.was_unpublished_for_republish()
                    && let Some(session) = &mut self.session
                    && matches!(&session.mic, Mic::Published(p) if p.sid() == publication.sid())
                {
                    session.mic = Mic::Blocked;
                    self.want_mic(false);
                }
            }
            RoomEvent::TrackMuted {
                participant,
                publication: TrackPublication::Local(publication),
            } if publication.source() == LkSource::Microphone
                && participant.identity().as_str() == self.identity() =>
            {
                // Bizim gecikmeli susturmamız değilse sunucu susturmuştur.
                if self.mic_on() && publication.is_muted() {
                    self.want_mic(false);
                }
            }
            RoomEvent::Connected { .. }
            | RoomEvent::ParticipantActive(_)
            | RoomEvent::TrackPublished { .. }
            | RoomEvent::TrackUnpublished { .. }
            | RoomEvent::TrackUnsubscribed { .. }
            | RoomEvent::TrackMuted { .. }
            | RoomEvent::TrackUnmuted { .. }
            | RoomEvent::ParticipantMetadataChanged { .. }
            | RoomEvent::ParticipantNameChanged { .. }
            | RoomEvent::ParticipantAttributesChanged { .. } => self.sync_room(),
            RoomEvent::TrackSubscriptionFailed { error, .. } => {
                log::warn!("parçaya abone olunamadı: {error}");
            }
            _ => {}
        }
    }

    fn room(&self) -> Option<&Arc<Room>> {
        self.session.as_ref()?.room.as_ref()
    }

    fn identity(&self) -> String {
        identity_of(self.room())
    }

    fn can_speak(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.can_speak)
    }

    fn mic_on(&self) -> bool {
        self.mic_wanted && self.room().is_some() && self.can_speak()
    }

    fn remote_participants(&self) -> Vec<RemoteParticipant> {
        let mut list: Vec<_> = self
            .room()
            .map(|room| room.remote_participants().into_values().collect())
            .unwrap_or_default();
        list.sort_by_cached_key(|p: &RemoteParticipant| (p.joined_at(), p.identity().to_string()));
        list
    }

    fn publications_of(&self, (identity, kind): &VideoKey) -> Vec<RemoteTrackPublication> {
        self.remote_participants()
            .iter()
            .filter(|p| p.identity().as_str() == identity)
            .flat_map(|p| p.track_publications().into_values())
            .filter(|p| VideoKind::from_source(p.source()) == Some(*kind))
            .collect()
    }

    fn sync_permission(&mut self) {
        let Some(room) = self.room() else {
            return;
        };
        let permission = room.local_participant().permission();
        let can_speak = may_publish(permission.as_ref(), LkSource::Microphone);
        let Some(session) = &mut self.session else {
            return;
        };
        if session.can_speak != can_speak && matches!(session.mic, Mic::Blocked) {
            session.mic = Mic::None;
        }
        session.can_speak = can_speak;
        if !can_speak {
            self.mic_wanted = false;
            self.mic_before_deafen = false;
            self.grace_until = None;
        }
        let revoked: Vec<_> = session
            .shares
            .iter()
            .filter(|(_, share)| *share.stop.borrow() == Stop::No)
            .filter(|(kind, _)| !may_publish(permission.as_ref(), source_of(**kind)))
            .map(|(_, share)| share.stop.clone())
            .collect();
        for stop in &revoked {
            stop.send_replace(Stop::Unpublish);
        }
        if !revoked.is_empty() {
            self.emit(VoiceEvent::Error(VoiceError::NotPermitted));
        }
    }

    // ---- mikrofon ----

    fn set_talking(&mut self, on: bool) {
        if self.talking != on {
            self.talking = on;
            self.threads.audio.send(AudioCmd::Talk(on));
        }
    }

    fn sync_mic(&mut self) {
        let on = self.mic_on();
        self.set_talking(on);
        self.sync_devices();
        let generation = self.generation;
        let Some(session) = &mut self.session else {
            return;
        };
        let Some(room) = session.room.clone() else {
            return;
        };
        match &session.mic {
            Mic::Published(publication) if !session.can_speak => {
                self.threads.audio.send(AudioCmd::Sink(None));
                let sid = publication.sid();
                session.mic = Mic::None;
                session.publishing = Some(AbortOnDrop(tokio::spawn(async move {
                    // Sunucu çoktan kaldırmış olabilir.
                    let _ = room.local_participant().unpublish_track(&sid).await;
                })));
            }
            Mic::Published(publication) if on => {
                self.mute_at = None;
                if publication.is_muted() {
                    publication.unmute();
                }
            }
            Mic::Published(publication) => {
                if !publication.is_muted() && self.mute_at.is_none() {
                    self.mute_at = Some(Instant::now() + MUTE_DELAY);
                }
            }
            Mic::None if session.can_speak => {
                session.mic = Mic::Publishing;
                let track = LocalAudioTrack::create_audio_track(
                    "microphone",
                    RtcAudioSource::Native(session.source.clone()),
                );
                if !on {
                    track.mute();
                }
                let tx = self.tx.clone();
                let previous = session.publishing.take();
                session.publishing = Some(AbortOnDrop(tokio::spawn(async move {
                    // Süren geri çekme varsa önce bitsin.
                    if let Some(mut previous) = previous {
                        let _ = (&mut previous.0).await;
                    }
                    let result = session::publish_mic(room, track).await;
                    let _ = tx.send(Msg::Session(
                        generation,
                        Box::new(SessionMsg::MicPublished(result)),
                    ));
                })));
            }
            Mic::None | Mic::Publishing | Mic::Blocked => {}
        }
    }

    fn on_mic_published(&mut self, result: Result<LocalTrackPublication, String>) {
        let Some(session) = &mut self.session else {
            return;
        };
        match result {
            Ok(publication) => {
                session.mic = Mic::Published(publication);
                self.threads
                    .audio
                    .send(AudioCmd::Sink(Some(Box::new(RoomSink(
                        session.source.clone(),
                    )))));
            }
            Err(error) => {
                session.mic = Mic::Blocked;
                // Bağlantı koptuysa dönünce yeniden yayınlanır.
                if session.can_speak && self.status != Status::Reconnecting {
                    self.want_mic(false);
                    self.emit(VoiceEvent::Error(VoiceError::PublishFailed(error)));
                }
            }
        }
        self.sync_mic();
    }

    /// Aygıtları yalnızca gerektiği sürece açık tutar.
    fn sync_devices(&mut self) {
        let connected = self.room().is_some();
        let speak = connected
            && self.can_speak()
            && (self.mic_wanted || self.grace_until.is_some() || (self.standby && !self.deafened));
        let wants = (
            speak || self.test.is_some(),
            connected || self.test == Some(true),
        );
        if wants == self.wants {
            return;
        }
        if wants.0 != self.wants.0 {
            self.input_open = false;
        }
        self.wants = wants;
        self.threads.device(DeviceCmd::Want {
            input: wants.0,
            output: wants.1,
        });
    }

    // ---- uzak parçalar ----

    fn forget_track(&mut self, track: &RemoteTrack, publication: &RemoteTrackPublication) {
        let sid = publication.sid().to_string();
        let Some(session) = &mut self.session else {
            return;
        };
        match track {
            RemoteTrack::Audio(_) => {
                if session.audio.remove(&sid) {
                    self.threads.audio.send(AudioCmd::RemoveSource(sid));
                }
            }
            RemoteTrack::Video(_) => {
                // Eşitleme yenisini koyar ya da kaldırıldığını bildirir.
                for video in session.videos.values_mut().filter(|v| v.sid == sid) {
                    video.sid.clear();
                }
            }
        }
    }

    /// Abonelikleri, çalınan sesleri ve görüntüleri odanın şu anki haliyle eşitler.
    fn sync_room(&mut self) {
        // Yeniden bağlanırken SDK herkesi çıkarıp geri ekliyor; bitince eşitlenir.
        if self.status == Status::Reconnecting {
            return;
        }
        let participants = self.remote_participants();
        self.flush();
        let Some(session) = &mut self.session else {
            return;
        };
        let mut audio = HashSet::new();
        let mut added_audio = Vec::new();
        let mut videos: HashMap<VideoKey, (String, VideoSlot, AbortOnDrop)> = HashMap::new();
        let mut kept = HashSet::new();
        for participant in &participants {
            let identity = participant.identity().to_string();
            for (sid, publication) in participant.track_publications() {
                let sid = sid.to_string();
                let key = VideoKind::from_source(publication.source())
                    .map(|kind| (identity.clone(), kind));
                let is_audio = publication.kind() == TrackKind::Audio;
                let wanted = match &key {
                    Some(key) => session.wanted.get(key),
                    None => None,
                };
                let subscribe = is_audio || wanted.is_some();
                if publication.is_desired() != subscribe {
                    publication.set_subscribed(subscribe);
                }
                match (publication.track(), key) {
                    (Some(RemoteTrack::Audio(track)), _) if subscribe => {
                        if !session.audio.contains(&sid) {
                            added_audio.push((sid.clone(), identity.clone(), track));
                        }
                        audio.insert(sid);
                    }
                    (Some(RemoteTrack::Video(track)), Some(key))
                        if subscribe && !publication.is_muted() =>
                    {
                        if session.videos.get(&key).is_some_and(|v| v.sid == sid) {
                            kept.insert(key);
                            continue;
                        }
                        if let Some(Some((width, height))) = wanted {
                            publication.update_video_dimensions(TrackDimension(*width, *height));
                        }
                        let (writer, slot) = VideoSlot::new();
                        let task = session::watch_video(track.rtc_track(), writer);
                        videos.insert(key, (sid, slot, task));
                    }
                    _ => {}
                }
            }
        }
        for sid in session.audio.difference(&audio) {
            self.threads.audio.send(AudioCmd::RemoveSource(sid.clone()));
        }
        session.audio = audio;
        let gone: Vec<_> = session
            .videos
            .keys()
            .filter(|key| !kept.contains(*key))
            .cloned()
            .collect();
        for key in gone {
            session.videos.remove(&key);
            if !videos.contains_key(&key) {
                let (identity, kind) = key;
                let _ = self
                    .events
                    .send(VoiceEvent::VideoRemoved { identity, kind });
            }
        }
        for ((identity, kind), (sid, slot, task)) in videos {
            let video = RemoteVideo { sid, _task: task };
            session.videos.insert((identity.clone(), kind), video);
            let _ = self.events.send(VoiceEvent::VideoAdded {
                identity,
                kind,
                slot,
                is_local: false,
            });
        }
        for (id, identity, track) in added_audio {
            self.threads.audio.send(AudioCmd::AddSource {
                gain: self.gain(&identity),
                input: Box::new(TrackSource::new(track.rtc_track())),
                id,
                identity,
            });
        }
    }

    // ---- paylaşım ----

    fn start_share(&mut self, kind: VideoKind, request: Request) {
        let Some(room) = self.room().cloned() else {
            return self.emit(VoiceEvent::Error(VoiceError::NotInRoom));
        };
        let permission = room.local_participant().permission();
        if !may_publish(permission.as_ref(), source_of(kind)) {
            return self.emit(VoiceEvent::Error(VoiceError::NotPermitted));
        }
        let previous = self.session.as_mut().and_then(|s| s.shares.remove(&kind));
        let previous = previous.map(|share| {
            share.stop.send_replace(Stop::Unpublish);
            self.share_removed(kind, share.started);
            share.task
        });
        self.next_share += 1;
        let id = self.next_share;
        let (stop, stopped) = watch::channel(Stop::No);
        let share = Share {
            previous,
            kind,
            request,
            room,
            captures: self.captures.clone(),
            stop: stopped,
        };
        let tx = self.tx.clone();
        let task = tokio::spawn(share.run(move |msg| {
            let _ = tx.send(Msg::Share(kind, id, msg));
        }));
        if let Some(session) = &mut self.session {
            let share = LocalShare {
                id,
                stop,
                task,
                started: false,
            };
            session.shares.insert(kind, share);
        }
    }

    fn share_removed(&self, kind: VideoKind, started: bool) {
        if started {
            self.emit(VoiceEvent::VideoRemoved {
                identity: self.identity(),
                kind,
            });
        }
    }

    fn on_share(&mut self, kind: VideoKind, id: u64, msg: ShareMsg) {
        let identity = self.identity();
        let Some(session) = &mut self.session else {
            return;
        };
        // Yerine yenisi başlamış ya da oturum değişmişse kimlik tutmaz.
        let Some(share) = session.shares.get_mut(&kind).filter(|s| s.id == id) else {
            return;
        };
        match msg {
            ShareMsg::Started(slot) => {
                share.started = true;
                self.emit(VoiceEvent::VideoAdded {
                    identity,
                    kind,
                    slot,
                    is_local: true,
                });
            }
            ShareMsg::Ended(error) => {
                let started = share.started;
                session.shares.remove(&kind);
                self.share_removed(kind, started);
                if let Some(error) = error {
                    self.emit(VoiceEvent::Error(error));
                }
            }
        }
    }

    // ---- olaylar ----

    /// Son bildirilenden farklı olanları yayar.
    fn flush(&mut self) {
        // Yeniden bağlanırken liste bir an boşalıyor; eskisi kalsın.
        if self.status != Status::Reconnecting {
            let participants = self.participants();
            if participants != self.sent_participants {
                self.sent_participants.clone_from(&participants);
                self.emit(VoiceEvent::Participants(participants));
            }
        }
        let mut speaking = Vec::new();
        if self.local_speaking {
            speaking.push(self.identity());
        }
        // Az önce çıkmış birinin geç kalan bildirimi listeye girmesin.
        let present = |id: &&String| self.sent_participants.iter().any(|p| p.identity == **id);
        speaking.extend(self.remote_speaking.iter().filter(present).cloned());
        if speaking != self.sent_speaking {
            self.sent_speaking.clone_from(&speaking);
            self.emit(VoiceEvent::Speaking(speaking));
        }
        let local = LocalState {
            mic_on: self.session.is_some() && self.mic_wanted && self.can_speak(),
            deafened: self.deafened,
            can_speak: self.can_speak(),
            mic_open: self.input_open && self.wants.0,
        };
        if local != self.sent_local {
            self.sent_local = local;
            self.emit(VoiceEvent::Local(local));
        }
        if self.status != self.sent_status {
            self.sent_status = self.status;
            self.emit(VoiceEvent::Status(self.status));
        }
    }

    fn participants(&self) -> Vec<Participant> {
        let Some(room) = self.room() else {
            return Vec::new();
        };
        let started = |kind| {
            self.session
                .as_ref()
                .and_then(|s| s.shares.get(&kind))
                .is_some_and(|share| share.started)
        };
        let local = room.local_participant();
        let mut list = vec![Participant {
            identity: local.identity().to_string(),
            name: local.name(),
            avatar_url: avatar(&local.metadata()),
            is_local: true,
            muted: !self.mic_on(),
            server_muted: !self.can_speak(),
            deafened: self.deafened,
            camera: started(VideoKind::Camera),
            screen: started(VideoKind::Screen),
        }];
        list.extend(self.remote_participants().iter().map(|participant| {
            let publications = participant.track_publications();
            let live = |source| {
                publications
                    .values()
                    .any(|p| p.source() == source && !p.is_muted())
            };
            Participant {
                identity: participant.identity().to_string(),
                name: participant.name(),
                avatar_url: avatar(&participant.metadata()),
                is_local: false,
                muted: !live(LkSource::Microphone),
                server_muted: !may_publish(participant.permission().as_ref(), LkSource::Microphone),
                deafened: participant
                    .attributes()
                    .get("deafened")
                    .is_some_and(|v| v == "1"),
                camera: live(LkSource::Camera),
                screen: live(LkSource::Screenshare),
            }
        }));
        list
    }
}

/// `deafened` niteliğini sırayla yazar; aradaki hızlı değişiklikler birleşir.
async fn announce(room: Arc<Room>, mut changes: watch::Receiver<bool>) {
    while changes.changed().await.is_ok() {
        let value = if *changes.borrow_and_update() {
            "1"
        } else {
            "0"
        };
        let attributes = HashMap::from([("deafened".to_owned(), value.to_owned())]);
        if let Err(error) = room.local_participant().set_attributes(attributes).await {
            log::warn!("sağırlık bildirilemedi: {error}");
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn identity_of(room: Option<&Arc<Room>>) -> String {
    room.map(|room| room.local_participant().identity().to_string())
        .unwrap_or_default()
}

fn clamp_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 2.0)
    } else {
        1.0
    }
}

fn avatar(metadata: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(metadata).ok()?;
    value["avatarUrl"].as_str().map(str::to_owned)
}

fn source_of(kind: VideoKind) -> LkSource {
    match kind {
        VideoKind::Camera => LkSource::Camera,
        VideoKind::Screen => LkSource::Screenshare,
    }
}

fn may_publish(permission: Option<&ParticipantPermission>, source: LkSource) -> bool {
    let Some(permission) = permission else {
        return true;
    };
    let source = match source {
        LkSource::Camera => ProtoSource::Camera,
        LkSource::Microphone => ProtoSource::Microphone,
        _ => ProtoSource::ScreenShare,
    };
    let sources = &permission.can_publish_sources;
    permission.can_publish && (sources.is_empty() || sources.contains(&(source as i32)))
}

fn map_reason(reason: LkReason) -> Option<DisconnectReason> {
    Some(match reason {
        LkReason::ClientInitiated => return None,
        LkReason::DuplicateIdentity => DisconnectReason::DuplicateIdentity,
        LkReason::ParticipantRemoved => DisconnectReason::Removed,
        LkReason::RoomDeleted | LkReason::RoomClosed => DisconnectReason::RoomClosed,
        LkReason::ServerShutdown => DisconnectReason::ServerShutdown,
        _ => DisconnectReason::ConnectionLost,
    })
}
