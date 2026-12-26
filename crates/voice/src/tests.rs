//! Gerçek bir livekit-server ile uçtan uca denemeler. Ses ve görüntü sentetiktir; donanım açılmaz.
//! Sunucu kurulu değilse denemeler atlanır.

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::SeqCst},
    },
    thread::Thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD as B64};
use hmac::{Hmac, KeyInit, Mac};
use livekit::{
    SimulateScenario,
    webrtc::video_frame::{BoxVideoBuffer, I420Buffer},
};
use serde_json::{Value, json};
use tokio::{runtime::Handle, sync::mpsc::UnboundedReceiver, time::timeout};

use crate::{
    audio::{
        devices::{Backend, OnBroken, OpenError, OpenStream},
        lines::{InputLine, OutputLine, input_line, output_line},
    },
    capture::{Capture, Captures, Feed, Request, Started},
    *,
};

#[path = "../../dsp/tests/support/mod.rs"]
pub mod signals;

const WAIT: Duration = Duration::from_secs(20);

// ---- sunucu ----

struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn start() -> Option<Self> {
        static NEXT: AtomicU16 = AtomicU16::new(17_880);
        let port = NEXT.fetch_add(10, SeqCst);
        Self::start_on(port)
    }

    fn start_on(port: u16) -> Option<Self> {
        let config = format!(
            "port: {port}\nrtc:\n  tcp_port: {}\n  udp_port: {}\n  node_ip: 127.0.0.1\n",
            port + 1,
            port + 2
        );
        let child = ["livekit-server", "/opt/homebrew/bin/livekit-server"]
            .iter()
            .find_map(|binary| {
                Command::new(binary)
                    .args(["--dev", "--bind", "127.0.0.1", "--config-body", &config])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()
            });
        let Some(child) = child else {
            eprintln!("livekit-server yok, deneme atlandı");
            return None;
        };
        let server = Self { child, port };
        let start = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(start.elapsed() < WAIT, "livekit-server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(server)
    }

    fn url(&self) -> String {
        format!("ws://127.0.0.1:{}", self.port)
    }

    fn api(&self, method: &str, body: &Value) -> Value {
        let room = body["room"].as_str().unwrap();
        let token = sign(
            &json!({"room": room, "roomAdmin": true, "roomList": true}),
            "admin",
        );
        let body = body.to_string();
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(
            stream,
            "POST /twirp/livekit.RoomService/{method} HTTP/1.1\r\nHost: localhost\r\n\
             Authorization: Bearer {token}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{method}: {reply}");
        let json = reply.split_once("\r\n\r\n").unwrap().1;
        let json = &json[json.find('{').unwrap()..=json.rfind('}').unwrap()];
        serde_json::from_str(json).unwrap()
    }

    fn people(&self, room: &str) -> usize {
        let reply = self.api("ListParticipants", &json!({ "room": room }));
        reply["participants"].as_array().map_or(0, Vec::len)
    }

    fn set_can_speak(&self, room: &str, identity: &str, on: bool) {
        let mut sources = vec!["CAMERA", "SCREEN_SHARE", "SCREEN_SHARE_AUDIO"];
        if on {
            sources.push("MICROPHONE");
        }
        let permission = json!({
            "canSubscribe": true, "canPublish": true, "canPublishData": true,
            "canUpdateMetadata": true, "canPublishSources": sources,
        });
        let body = json!({"room": room, "identity": identity, "permission": permission});
        self.api("UpdateParticipant", &body);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `--dev` kipinin herkesçe bilinen anahtarıyla jeton.
fn sign(grant: &Value, identity: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let claims = json!({
        "iss": "devkey", "sub": identity, "name": identity.to_uppercase(),
        "nbf": now - 10, "exp": now + 600, "video": grant,
        "metadata": json!({"avatarUrl": format!("/avatars/{identity}")}).to_string(),
    });
    let head = B64.encode(json!({"alg": "HS256", "typ": "JWT"}).to_string());
    let text = format!("{head}.{}", B64.encode(claims.to_string()));
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(b"secret").unwrap();
    mac.update(text.as_bytes());
    format!("{text}.{}", B64.encode(mac.finalize().into_bytes()))
}

fn token(room: &str, identity: &str) -> String {
    let grant = json!({
        "room": room, "roomJoin": true, "canPublish": true, "canSubscribe": true,
        "canUpdateOwnMetadata": true,
    });
    sign(&grant, identity)
}

// ---- sahte donanım ----

/// Sahte mikrofonun söylediği ve sahte hoparlörün duyduğu.
#[derive(Clone, Default)]
struct Sound {
    /// Döngüde çalınır; boşsa sessizlik.
    says: Arc<Mutex<(Vec<f32>, usize)>>,
    hears: Arc<Mutex<Vec<f32>>>,
    inputs: Arc<AtomicUsize>,
    outputs: Arc<AtomicUsize>,
    no_input: Arc<AtomicBool>,
}

impl Sound {
    fn say(&self, samples: Vec<f32>) -> Instant {
        *self.says.lock().unwrap() = (samples, 0);
        Instant::now()
    }

    /// `length` boyunca duyulan.
    async fn listen(&self, length: Duration) -> Vec<f32> {
        self.hears.lock().unwrap().clear();
        tokio::time::sleep(length).await;
        std::mem::take(&mut *self.hears.lock().unwrap())
    }

    fn open(&self) -> (usize, usize) {
        (self.inputs.load(SeqCst), self.outputs.load(SeqCst))
    }
}

/// 10 ms'lik geri çağrılar; düşünce iş parçacığı biter.
struct Pump(
    Arc<AtomicBool>,
    Option<std::thread::JoinHandle<()>>,
    Arc<AtomicUsize>,
);

impl Pump {
    fn start(open: Arc<AtomicUsize>, mut callback: impl FnMut() + Send + 'static) -> Self {
        open.fetch_add(1, SeqCst);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut next = Instant::now();
            while !stopped.load(SeqCst) {
                callback();
                next += Duration::from_millis(10);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Self(stop, Some(thread), open)
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
        let _ = self.1.take().unwrap().join();
        self.2.fetch_sub(1, SeqCst);
    }
}

impl Backend for Sound {
    fn devices(&mut self) -> AudioDevices {
        let device = |id: &str| AudioDevice {
            id: id.to_owned(),
            name: id.to_owned(),
            is_default: true,
        };
        let inputs = match self.no_input.load(SeqCst) {
            true => vec![],
            false => vec![device("mic")],
        };
        AudioDevices {
            inputs,
            outputs: vec![device("speaker")],
        }
    }

    fn open_input(
        &mut self,
        _: Option<&str>,
        wake: Thread,
        _: OnBroken,
    ) -> Result<(InputLine, OpenStream), OpenError> {
        if self.no_input.load(SeqCst) {
            return Err(OpenError::Failed(VoiceError::MicMissing));
        }
        let (mut sink, line) = input_line(48_000, wake);
        let says = self.says.clone();
        let pump = Pump::start(self.inputs.clone(), move || {
            let mut says = says.lock().unwrap();
            let (samples, at) = &mut *says;
            let frame: [f32; 480] = std::array::from_fn(|i| {
                let len = samples.len().max(1);
                samples.get((*at + i) % len).copied().unwrap_or(0.0)
            });
            *at += 480;
            sink.push(frame.into_iter(), 0);
        });
        let stream = OpenStream {
            device: "mic".into(),
            _guard: Box::new(pump),
        };
        Ok((line, stream))
    }

    fn open_output(
        &mut self,
        _: Option<&str>,
        _: OnBroken,
    ) -> Result<(OutputLine, OpenStream), OpenError> {
        let (line, mut tap) = output_line(48_000);
        let hears = self.hears.clone();
        let pump = Pump::start(self.outputs.clone(), move || {
            tap.begin(480, 0);
            let mut hears = hears.lock().unwrap();
            hears.extend((0..480).map(|_| tap.next_sample()));
        });
        let stream = OpenStream {
            device: "speaker".into(),
            _guard: Box::new(pump),
        };
        Ok((line, stream))
    }
}

/// Sentetik ekran ve kamera.
#[derive(Clone, Default)]
struct Pictures {
    running: Arc<AtomicUsize>,
    denied: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
}

struct Picture(#[allow(dead_code)] Pump, Arc<AtomicBool>);

impl Capture for Picture {
    fn check(&self) -> Result<(), VoiceError> {
        match self.1.load(SeqCst) {
            true => Err(VoiceError::ScreenSourceGone),
            false => Ok(()),
        }
    }
}

impl Captures for Pictures {
    fn start(&self, request: Request, feed: Feed) -> Started {
        let this = self.clone();
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if this.denied.load(SeqCst) {
                return Err(VoiceError::ScreenPermissionDenied);
            }
            let (width, height, still) = match request {
                Request::Screen(_) => (1920, 1080, true),
                Request::Camera(_) => (1280, 720, false),
            };
            let mut count = 0u32;
            let pump = Pump::start(this.running.clone(), move || {
                count += 1;
                // Durağan ekran tek kare üretir.
                if count == 1 || (!still && count.is_multiple_of(3)) {
                    feed.push(picture(width, height, count));
                }
            });
            Ok(Box::new(Picture(pump, this.closed)) as Box<dyn Capture>)
        })
    }
}

/// Sol yarısı karanlık, sağ yarısı aydınlık.
fn picture(width: u32, height: u32, count: u32) -> BoxVideoBuffer {
    let mut buffer = I420Buffer::new(width, height);
    let stride = buffer.strides().0 as usize;
    let (y, u, v) = buffer.data_mut();
    for (row, line) in y.chunks_mut(stride).enumerate() {
        let (dark, light) = line.split_at_mut(width as usize / 2);
        dark.fill(40 + ((row as u32 + count) % 8) as u8);
        light.fill(200);
    }
    u.fill(128);
    v.fill(128);
    Box::new(buffer)
}

// ---- istemci ----

struct Client {
    engine: VoiceEngine,
    events: UnboundedReceiver<VoiceEvent>,
    sound: Sound,
    pictures: Pictures,
    status: Status,
    statuses: Vec<Status>,
    local: LocalState,
    people: Vec<Participant>,
    speaking: Vec<String>,
    videos: HashMap<(String, VideoKind), VideoSlot>,
    errors: Vec<VoiceError>,
    level: f32,
}

impl Client {
    fn new(config: VoiceConfig) -> Self {
        let (sound, pictures) = (Sound::default(), Pictures::default());
        let backend = sound.clone();
        let (engine, events) = VoiceEngine::with_hardware(
            Handle::current(),
            config,
            Box::new(move |_| Box::new(backend)),
            Arc::new(pictures.clone()),
        );
        Self {
            engine,
            events,
            sound,
            pictures,
            status: Status::Idle,
            statuses: Vec::new(),
            local: LocalState::default(),
            people: Vec::new(),
            speaking: Vec::new(),
            videos: HashMap::new(),
            errors: Vec::new(),
            level: 0.0,
        }
    }

    async fn joined(server: &Server, room: &str, name: &str, config: VoiceConfig) -> Self {
        let mut client = Self::new(config);
        client.engine.join(server.url(), token(room, name));
        client
            .until("connected", |c| {
                c.status == Status::Connected && c.local.mic_on
            })
            .await;
        client
    }

    fn apply(&mut self, event: VoiceEvent) {
        match event {
            VoiceEvent::Status(status) => {
                self.status = status;
                self.statuses.push(status);
            }
            VoiceEvent::Local(local) => self.local = local,
            VoiceEvent::Participants(people) => self.people = people,
            VoiceEvent::Speaking(list) => self.speaking = list,
            VoiceEvent::MicLevel { level, .. } => self.level = level,
            VoiceEvent::VideoAdded {
                identity,
                kind,
                slot,
                ..
            } => {
                self.videos.insert((identity, kind), slot);
            }
            VoiceEvent::VideoRemoved { identity, kind } => {
                assert!(
                    self.videos.remove(&(identity, kind)).is_some(),
                    "unknown video"
                );
            }
            VoiceEvent::Error(error) => self.errors.push(error),
            _ => {}
        }
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = tokio::time::Instant::now() + WAIT;
        while !done(self) {
            match tokio::time::timeout_at(end, self.events.recv()).await {
                Ok(Some(event)) => self.apply(event),
                Ok(None) => panic!("engine ended while waiting for: {what}"),
                Err(_) => panic!(
                    "timed out: {what}; {:?} {:?} {:?} {:?}",
                    self.status, self.local, self.people, self.errors
                ),
            }
        }
    }

    async fn settle(&mut self, time: Duration) {
        let end = tokio::time::Instant::now() + time;
        while let Ok(Some(event)) = tokio::time::timeout_at(end, self.events.recv()).await {
            self.apply(event);
        }
    }

    fn person(&self, identity: &str) -> Option<&Participant> {
        self.people.iter().find(|p| p.identity == identity)
    }
}

fn raw() -> VoiceConfig {
    VoiceConfig {
        filter: Mode::Off,
        echo_cancellation: false,
        auto_gain: false,
        ..VoiceConfig::default()
    }
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn db(a: f32, b: f32) -> f32 {
    20.0 * (a.max(1e-6) / b.max(1e-6)).log10()
}

fn secs(s: f32) -> Duration {
    Duration::from_secs_f32(s)
}

fn log() {
    let _ = env_logger::builder()
        .is_test(true)
        .filter_module("libwebrtc", log::LevelFilter::Off)
        .try_init();
}

// ---- denemeler ----

#[tokio::test(flavor = "multi_thread")]
async fn speech_arrives_and_clicks_do_not() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::joined(&server, "r", "a", VoiceConfig::default()).await;
    let mut b = Client::joined(&server, "r", "b", raw()).await;
    b.until("a visible", |c| c.person("a").is_some_and(|p| !p.muted))
        .await;
    let person = b.person("a").unwrap();
    assert_eq!((person.name.as_str(), person.is_local), ("A", false));
    assert_eq!(person.avatar_url.as_deref(), Some("/avatars/a"));

    let voice = signals::vowels(48_000 * 4, 0.3);
    let (keys, _) = signals::keystrokes(48_000 * 4, 0.3, 3);
    a.sound.say(voice);
    b.until("a speaks", |c| c.speaking == ["a"]).await;
    a.until("a hears itself speak", |c| c.speaking == ["a"])
        .await;
    let speech = rms(&b.sound.listen(secs(4.0)).await);

    a.sound.say(keys);
    tokio::time::sleep(secs(1.5)).await;
    let strong = rms(&b.sound.listen(secs(4.0)).await);
    b.until("a silent", |c| c.speaking.is_empty()).await;
    a.engine.set_filter(Mode::Off, 0.5);
    tokio::time::sleep(secs(1.0)).await;
    let off = rms(&b.sound.listen(secs(4.0)).await);
    println!(
        "speech {speech:.4}, keys off {off:.4}, strong {strong:.6} ({:.1} dB)",
        db(strong, off)
    );
    assert!(speech > 0.03 && off > 0.004);
    assert!(db(strong, off) < -20.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn mute_deafen_and_volume() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::joined(&server, "r", "a", raw()).await;
    let mut b = Client::joined(&server, "r", "b", raw()).await;
    a.sound.say(signals::vowels(48_000, 0.2));
    b.until("a speaks", |c| c.speaking == ["a"]).await;
    let full = rms(&b.sound.listen(secs(2.0)).await);

    b.engine.set_volume("a", 0.5);
    tokio::time::sleep(secs(0.3)).await;
    let half = rms(&b.sound.listen(secs(2.0)).await);
    assert!((db(half, full) + 6.0).abs() < 1.5, "{half} {full}");
    b.engine.set_volume("a", 1.0);
    b.engine.set_local_mute("a", true);
    tokio::time::sleep(secs(0.3)).await;
    assert_eq!(rms(&b.sound.listen(secs(0.5)).await), 0.0);
    b.engine.set_local_mute("a", false);

    // Susturma: parça yayında kalır, sessizlik gider, aygıt az sonra kapanır.
    a.engine.set_mic(false);
    b.until("a muted", |c| c.person("a").is_some_and(|p| p.muted))
        .await;
    tokio::time::sleep(secs(0.5)).await;
    assert!(rms(&b.sound.listen(secs(0.5)).await) < 1e-3);
    assert_eq!(a.sound.open(), (1, 1));
    a.settle(secs(3.0)).await;
    assert_eq!(a.sound.open(), (0, 1));
    assert!(!a.local.mic_open && !a.local.mic_on);

    // Hızlı bas-konuş son isteğe uyar.
    for on in [true, false, true, false, true] {
        a.engine.set_mic(on);
    }
    b.until("a unmuted", |c| c.person("a").is_some_and(|p| !p.muted))
        .await;
    b.until("a speaks again", |c| c.speaking == ["a"]).await;

    // Sağırlık mikrofonu da kapatır, nitelik karşıya gider, bitince mikrofon döner.
    a.engine.set_deafened(true);
    b.until("a deafened", |c| {
        c.person("a").is_some_and(|p| p.deafened && p.muted)
    })
    .await;
    a.until("local deafened", |c| c.local.deafened && !c.local.mic_on)
        .await;
    b.sound.say(signals::vowels(48_000, 0.2));
    tokio::time::sleep(secs(0.5)).await;
    assert_eq!(rms(&a.sound.listen(secs(0.5)).await), 0.0);
    a.engine.set_deafened(false);
    b.until("a back", |c| {
        c.person("a").is_some_and(|p| !p.deafened && !p.muted)
    })
    .await;
    a.until("a hears b", |c| c.speaking.contains(&"b".to_owned()))
        .await;

    // Kapalı mikrofonla sağırlaşan, dönünce de kapalı kalır; mikrofonu açmak sağırlığı kaldırır.
    a.engine.set_mic(false);
    a.engine.set_deafened(true);
    a.engine.set_deafened(false);
    a.settle(secs(0.5)).await;
    assert!(!a.local.mic_on && !a.local.deafened);
    a.engine.set_deafened(true);
    a.engine.set_mic(true);
    a.until("mic undeafens", |c| c.local.mic_on && !c.local.deafened)
        .await;
    assert!(a.errors.is_empty() && b.errors.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn server_mute_and_permission_return() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::joined(&server, "r", "a", raw()).await;
    let mut b = Client::joined(&server, "r", "b", raw()).await;
    a.sound.say(signals::vowels(48_000, 0.2));
    b.until("a speaks", |c| c.speaking == ["a"]).await;

    server.set_can_speak("r", "a", false);
    a.until("a not allowed", |c| !c.local.can_speak && !c.local.mic_on)
        .await;
    b.until("b sees it", |c| {
        c.person("a").is_some_and(|p| p.server_muted && p.muted)
    })
    .await;
    a.engine.set_mic(true);
    a.settle(secs(1.0)).await;
    assert!(!a.local.mic_on);
    assert_eq!(a.sound.open(), (0, 1));
    assert_eq!(rms(&b.sound.listen(secs(0.5)).await), 0.0);

    server.set_can_speak("r", "a", true);
    a.until("a allowed", |c| c.local.can_speak).await;
    assert!(!a.local.mic_on);
    a.engine.set_mic(true);
    b.until("a speaks again", |c| c.speaking == ["a"]).await;
    assert!(a.errors.is_empty(), "{:?}", a.errors);
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_keep_everything() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::joined(&server, "r", "a", raw()).await;
    let mut b = Client::joined(&server, "r", "b", raw()).await;
    a.sound.say(signals::vowels(48_000, 0.2));
    a.engine.start_camera(None);
    b.engine.subscribe_video("a", VideoKind::Camera, true);
    b.until("video", |c| !c.videos.is_empty()).await;
    for scenario in [
        SimulateScenario::SignalReconnect,
        SimulateScenario::FullReconnect,
    ] {
        for who in ["a", "b"] {
            let client = if who == "a" { &mut a } else { &mut b };
            client.statuses.clear();
            let room = client.engine.room().await;
            let begin = Instant::now();
            let _ = room.simulate_scenario(scenario).await;
            drop(room);
            client
                .until("reconnected", |c| {
                    c.statuses.contains(&Status::Reconnecting) && c.status == Status::Connected
                })
                .await;
            println!("{scenario:?} {who}: {:?}", begin.elapsed());
            b.settle(secs(2.0)).await;
            b.until("a present", |c| {
                c.person("a").is_some_and(|p| !p.muted && p.camera)
            })
            .await;
            let level = rms(&b.sound.listen(secs(1.0)).await);
            assert!(level > 0.02, "{scenario:?} {who}: {level}");
            b.until("video lives", |c| !c.videos.is_empty()).await;
            let slot = b.videos.values().next().unwrap().clone();
            let seen = slot.version();
            assert!(timeout(WAIT, slot.changed(seen)).await.unwrap().is_some());
        }
    }
    assert!(
        a.errors.is_empty() && b.errors.is_empty(),
        "{:?} {:?}",
        a.errors,
        b.errors
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn fast_switching_leaves_nothing_behind() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::new(raw());
    for room in ["one", "two", "one", "two", "three"] {
        a.engine.join(server.url(), token(room, "a"));
        a.settle(secs(0.03)).await;
    }
    a.engine.leave();
    a.engine.join(server.url(), token("four", "a"));
    a.until("in four", |c| {
        c.status == Status::Connected && c.person("a").is_some()
    })
    .await;
    a.settle(secs(1.0)).await;
    assert_eq!(a.engine.room().await.name(), "four");
    for room in ["one", "two", "three"] {
        assert_eq!(server.people(room), 0, "{room}");
    }
    assert_eq!(server.people("four"), 1);

    // Aynı odaya yeniden katılmak kendini atmaz.
    a.engine.join(server.url(), token("four", "a"));
    a.settle(secs(0.02)).await;
    a.engine.join(server.url(), token("four", "a"));
    a.until("connecting", |c| c.status == Status::Connecting)
        .await;
    a.until("back in four", |c| c.status == Status::Connected)
        .await;
    a.settle(secs(2.0)).await;
    assert_eq!((a.status, server.people("four")), (Status::Connected, 1));
    assert!(a.errors.is_empty(), "{:?}", a.errors);

    // Başka yerden aynı kimlikle girilince düşer.
    let mut other = Client::joined(&server, "four", "a", raw()).await;
    a.until("kicked", |c| c.status == Status::Idle).await;
    assert_eq!(
        a.errors,
        [VoiceError::Disconnected(
            DisconnectReason::DuplicateIdentity
        )]
    );
    assert!(a.people.is_empty() && a.videos.is_empty());
    a.settle(secs(0.3)).await;
    assert_eq!(a.sound.open(), (0, 0));

    // Kapanan motor odada iz bırakmaz.
    other.engine.leave();
    other.until("idle", |c| c.status == Status::Idle).await;
    other.engine.join(server.url(), token("four", "a"));
    let sound = other.sound.clone();
    timeout(WAIT, other.engine.shutdown()).await.unwrap();
    assert_eq!((sound.open(), server.people("four")), ((0, 0), 0));
    let last = Client::joined(&server, "four", "a", raw()).await;
    drop(last);
    tokio::time::sleep(secs(1.0)).await;
    assert_eq!(server.people("four"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_token_and_unreachable_server_fail_cleanly() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::new(raw());
    let bad = format!("{}x", token("r", "a"));
    let begin = Instant::now();
    a.engine.join(server.url(), &bad);
    a.until("rejected", |c| c.status == Status::Failed).await;
    println!("token rejected in {:?}", begin.elapsed());
    assert_eq!(a.errors, [VoiceError::TokenRejected]);
    a.errors.clear();
    a.engine.join("ws://127.0.0.1:1", &bad);
    a.until("retrying", |c| c.status == Status::Connecting)
        .await;
    a.until("unreachable", |c| c.status == Status::Failed).await;
    assert!(matches!(&a.errors[..], [VoiceError::ConnectFailed(text)] if !text.contains(&bad)));
    assert!(!a.local.mic_on);
    a.settle(secs(0.2)).await;
    assert_eq!(a.sound.open(), (0, 0));
}

/// SDK vazgeçene kadar bir dakika dener.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "yavaş"]
async fn a_lost_server_is_reported() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::joined(&server, "r", "a", raw()).await;
    a.settle(secs(1.0)).await;
    drop(server);
    let begin = Instant::now();
    a.until("reconnecting", |c| c.status == Status::Reconnecting)
        .await;
    println!("noticed after {:?}", begin.elapsed());
    while a.status != Status::Idle && begin.elapsed() < Duration::from_secs(180) {
        a.settle(secs(1.0)).await;
    }
    println!("gave up after {:?}: {:?}", begin.elapsed(), a.status);
    assert_eq!(
        a.errors,
        [VoiceError::Disconnected(DisconnectReason::ConnectionLost)]
    );
    a.settle(secs(0.5)).await;
    assert_eq!(a.sound.open(), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn screen_and_camera() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::joined(&server, "r", "a", raw()).await;
    let mut b = Client::joined(&server, "r", "b", raw()).await;
    a.pictures.denied.store(true, SeqCst);
    a.engine.start_screen(ScreenSourceId::Display(1));
    a.until("denied", |c| {
        c.errors == [VoiceError::ScreenPermissionDenied]
    })
    .await;
    a.pictures.denied.store(false, SeqCst);
    a.errors.clear();

    a.engine.start_screen(ScreenSourceId::Display(1));
    a.engine.start_camera(None);
    a.until("previews", |c| c.videos.len() == 2).await;
    b.until("announced", |c| {
        c.person("a").is_some_and(|p| p.screen && p.camera)
    })
    .await;
    b.settle(secs(0.5)).await;
    assert!(
        b.videos.is_empty(),
        "video must not flow before it is asked for"
    );
    // Ekran durağan; geç abone de görmeli.
    for kind in [VideoKind::Screen, VideoKind::Camera] {
        b.engine.subscribe_video("a", kind, true);
        b.engine.set_video_size("a", kind, 1920, 1080);
    }
    b.until("both videos", |c| c.videos.len() == 2).await;
    for (key, slot) in &b.videos {
        let begin = Instant::now();
        let (mut seen, mut size) = (0, (0, 0));
        // Kalite kademeli yükselir.
        while size.1 < 720 {
            let next = timeout(WAIT, slot.changed(seen)).await;
            assert!(next.is_ok_and(|n| n.is_some()), "{key:?} stuck at {size:?}");
            let Some(image) = slot.take_newer(&mut seen) else {
                continue;
            };
            size = (image.width, image.height);
            #[cfg(target_os = "macos")]
            {
                let row = size.1 as usize / 2;
                let quarter = size.0 as usize / 4;
                let (dark, light) = (image.luma(quarter, row), image.luma(quarter * 3, row));
                assert!(dark < 60 && light > 190, "{key:?}: {dark} {light}");
            }
        }
        println!("{key:?}: {size:?} after {:?}", begin.elapsed());
    }

    b.engine.subscribe_video("a", VideoKind::Camera, false);
    b.until("camera unsubscribed", |c| c.videos.len() == 1)
        .await;
    // Paylaşılan pencere kapandı.
    a.pictures.closed.store(true, SeqCst);
    a.until("window gone", |c| {
        c.errors.contains(&VoiceError::ScreenSourceGone)
    })
    .await;
    b.until("screen removed", |c| {
        c.videos.is_empty() && c.person("a").is_some_and(|p| !p.screen)
    })
    .await;
    a.pictures.closed.store(false, SeqCst);
    // Aç-kapa-aç son isteğe uyar; ayrılınca yakalama biter.
    a.engine.start_camera(None);
    a.engine.stop_camera();
    a.engine.start_camera(Some("other".into()));
    a.engine.start_screen(ScreenSourceId::Window(5));
    a.until("shares", |c| c.videos.len() == 2).await;
    b.until("camera again", |c| {
        c.person("a").is_some_and(|p| p.camera && p.screen)
    })
    .await;
    a.engine.leave();
    a.until("left", |c| c.status == Status::Idle).await;
    assert!(a.videos.is_empty());
    a.settle(secs(1.0)).await;
    assert_eq!(a.pictures.running.load(SeqCst), 0);
    b.until("a gone", |c| c.people.len() == 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn listens_without_a_microphone_and_tests_outside_a_room() {
    log();
    let Some(server) = Server::start() else {
        return;
    };
    let mut a = Client::joined(&server, "r", "a", raw()).await;
    let mut b = Client::new(raw());
    b.sound.no_input.store(true, SeqCst);
    b.engine.join(server.url(), token("r", "b"));
    b.until("missing mic", |c| c.errors == [VoiceError::MicMissing])
        .await;
    b.until("listener", |c| {
        c.status == Status::Connected && !c.local.mic_on
    })
    .await;
    a.sound.say(signals::vowels(48_000, 0.2));
    b.until("still hears", |c| c.speaking == ["a"]).await;
    a.until("b muted", |c| c.person("b").is_some_and(|p| p.muted))
        .await;
    b.engine.leave();
    b.until("left", |c| c.status == Status::Idle).await;

    b.sound.no_input.store(false, SeqCst);
    b.sound.say(signals::vowels(48_000, 0.2));
    b.engine.start_mic_test(true);
    b.until("level", |c| c.level > 0.02).await;
    tokio::time::sleep(secs(0.3)).await;
    assert!(rms(&b.sound.listen(secs(1.0)).await) > 0.02);
    b.engine.stop_mic_test();
    b.settle(secs(0.5)).await;
    assert_eq!((b.sound.open(), b.level), ((0, 0), 0.0));
}

/// Ölçüm: ağız-kulak gecikmesi (aygıt tamponları 10 ms) ve işlemci.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "ölçüm"]
async fn measure() {
    let Some(server) = Server::start() else {
        return;
    };
    let a = Client::joined(&server, "r", "a", VoiceConfig::default()).await;
    let mut b = Client::joined(&server, "r", "b", raw()).await;
    b.until("a visible", |c| c.person("a").is_some_and(|p| !p.muted))
        .await;
    let voice = signals::vowels(48_000 * 4, 0.4);
    for mode in [Mode::Off, Mode::Standard, Mode::Strong] {
        a.engine.set_filter(mode, 0.5);
        let mut delays = Vec::new();
        for _ in 0..6 {
            a.sound.say(vec![]);
            tokio::time::sleep(secs(1.2)).await;
            b.sound.hears.lock().unwrap().clear();
            let begin = a.sound.say(voice.clone());
            tokio::time::sleep(secs(1.0)).await;
            let end = begin.elapsed().as_secs_f32();
            let heard = std::mem::take(&mut *b.sound.hears.lock().unwrap());
            // İlk 20 ms'nin çıkış yerini ilinti ile bul.
            let score = |at: usize| -> f32 {
                let part = &heard[at..at + 9_600];
                let dot: f32 = part.iter().zip(&voice[2_400..]).map(|(x, y)| x * y).sum();
                dot / (rms(part) + 1e-3)
            };
            let last = heard.len() - 9_600;
            let best = (0..last.min(30_000))
                .step_by(8)
                .max_by(|x, y| score(*x).total_cmp(&score(*y)))
                .unwrap();
            let position = end - (heard.len() - best) as f32 / 48_000.0 - 0.05;
            delays.push((position * 1000.0).round());
        }
        println!("latency {mode:?}: {delays:?} ms");
    }
    for (what, mode) in [
        ("off", Mode::Off),
        ("standard", Mode::Standard),
        ("strong", Mode::Strong),
    ] {
        a.engine.set_filter(mode, 0.5);
        tokio::time::sleep(secs(1.0)).await;
        println!(
            "cpu two engines, a talks, {what}: {:.2} %",
            cpu(secs(8.0)).await
        );
    }
    a.engine.leave();
    b.engine.leave();
    tokio::time::sleep(secs(2.0)).await;
    println!("cpu two idle engines: {:.2} %", cpu(secs(8.0)).await);
}

#[cfg(unix)]
async fn cpu(length: Duration) -> f64 {
    fn used() -> f64 {
        // SAFETY: çağrı yapıyı doldurur.
        let usage = unsafe {
            let mut usage = std::mem::zeroed::<libc::rusage>();
            libc::getrusage(libc::RUSAGE_SELF, &mut usage);
            usage
        };
        let secs = |t: libc::timeval| t.tv_sec as f64 + f64::from(t.tv_usec) / 1e6;
        secs(usage.ru_utime) + secs(usage.ru_stime)
    }
    let (before, begin) = (used(), Instant::now());
    tokio::time::sleep(length).await;
    (used() - before) / begin.elapsed().as_secs_f64() * 100.0
}

#[cfg(not(unix))]
async fn cpu(_: Duration) -> f64 {
    f64::NAN
}
