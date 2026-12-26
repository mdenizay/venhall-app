//! `EngineVoice` uyarlayıcısını gerçek bir livekit-server ile dener. Karşı taraf `livekit`
//! kütüphanesidir. Jetonda mikrofon yayını yoktur: motor mikrofonu hiç açmaz; kamera ve ekran
//! da açılmaz. Hoparlör aygıtı açılabilir ama kimse ses göndermez. Sunucu yoksa deneme atlanır.

use std::collections::HashMap;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD as B64};
use hmac::{Hmac, KeyInit, Mac};
use livekit::options::{TrackPublishOptions, VideoCodec};
use livekit::track::{LocalTrack, LocalVideoTrack, TrackSource};
use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::{Room, RoomEvent, RoomOptions};
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;
use venhall::settings::Settings;
use venhall::voice::{
    DisconnectReason, Event, Feed, LocalState, Participant, Picture, Status, VideoKind, Voice,
    VoiceError,
};
use venhall::voice_engine::{self, EngineVoice};

const WAIT: Duration = Duration::from_secs(20);
const ME: &str = "uygulama";
const OTHER: &str = "karsi";

struct Server {
    child: Child,
    url: String,
}

impl Server {
    fn start() -> Option<Self> {
        // Boş bir kapı üçlüsü bul.
        let port = (27_900..28_400).step_by(10).find(|p| {
            TcpListener::bind(("127.0.0.1", *p)).is_ok()
                && TcpListener::bind(("127.0.0.1", p + 1)).is_ok()
                && UdpSocket::bind(("127.0.0.1", p + 2)).is_ok()
        })?;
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
            })?;
        let server = Self {
            child,
            url: format!("ws://127.0.0.1:{port}"),
        };
        let start = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(start.elapsed() < WAIT, "livekit-server açılmadı");
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(server)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `--dev` kipinin herkesçe bilinen anahtarıyla jeton.
fn token(identity: &str, sources: Option<&[&str]>) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("saat")
        .as_secs();
    let mut grant = json!({
        "room": "deneme", "roomJoin": true, "canPublish": true, "canSubscribe": true,
        "canUpdateOwnMetadata": true,
    });
    if let Some(sources) = sources {
        grant["canPublishSources"] = json!(sources);
    }
    let claims = json!({
        "iss": "devkey", "sub": identity, "name": identity,
        "nbf": now - 10, "exp": now + 600, "video": grant,
    });
    let head = B64.encode(json!({"alg": "HS256", "typ": "JWT"}).to_string());
    let text = format!("{head}.{}", B64.encode(claims.to_string()));
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(b"secret").expect("anahtar");
    mac.update(text.as_bytes());
    format!("{text}.{}", B64.encode(mac.finalize().into_bytes()))
}

/// Motorun gözlenen durumu.
#[derive(Default)]
struct Seen {
    status: Status,
    local: LocalState,
    people: Vec<Participant>,
    videos: HashMap<(String, VideoKind), Feed>,
    errors: Vec<VoiceError>,
    mic_was_open: bool,
}

struct App {
    voice: EngineVoice,
    events: UnboundedReceiver<Event>,
    seen: Seen,
}

impl App {
    async fn until(&mut self, what: &str, done: impl Fn(&Seen) -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !done(&self.seen) {
            let event = tokio::time::timeout_at(deadline, self.events.recv())
                .await
                .unwrap_or_else(|_| panic!("zaman aşımı: {what}"))
                .expect("olay akışı kapandı");
            let seen = &mut self.seen;
            match event {
                Event::Status(status) => seen.status = status,
                Event::Local(local) => {
                    // `mic_on` bağlanırken geçici olarak doğru olabilir; aygıtı `mic_open` gösterir.
                    seen.mic_was_open |= local.mic_open;
                    seen.local = local;
                }
                Event::Participants(people) => seen.people = people,
                Event::VideoAdded(who, kind, feed) => {
                    seen.videos.insert((who, kind), feed);
                }
                Event::VideoRemoved(who, kind) => {
                    seen.videos.remove(&(who, kind));
                }
                Event::Error(error) => seen.errors.push(error),
                Event::Speaking(_) | Event::MicLevel(_) | Event::Devices(_) => {}
            }
        }
        println!("✓ {what}");
    }
}

fn person<'a>(seen: &'a Seen, who: &str) -> Option<&'a Participant> {
    seen.people.iter().find(|p| p.identity == who)
}

async fn until_room(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "zaman aşımı: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    println!("✓ {what}");
}

fn has_app(room: &Room) -> bool {
    room.remote_participants()
        .values()
        .any(|p| p.identity().as_str() == ME)
}

async fn connect(url: &str, token: &str) -> (Arc<Room>, UnboundedReceiver<RoomEvent>) {
    let (room, events) = Room::connect(url, token, RoomOptions::default())
        .await
        .expect("karşı taraf bağlanamadı");
    (Arc::new(room), events)
}

#[test]
fn the_adapter_works_against_a_real_server() {
    let Some(server) = Server::start() else {
        eprintln!("livekit-server yok, deneme atlandı");
        return;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio");
    let settings = Settings {
        echo_cancellation: false,
        ..Settings::default()
    };
    let voice = EngineVoice::new(runtime.handle().clone(), voice_engine::config(&settings));
    let events = voice.events().expect("olaylar");
    let mut app = App {
        voice,
        events,
        seen: Seen::default(),
    };
    // Mikrofon yayını olmayan jeton: sunucuda susturulmuş kullanıcı.
    let mine = token(ME, Some(&["camera", "screen_share", "screen_share_audio"]));

    let other = runtime.block_on(async {
        let (other, _other_events) = connect(&server.url, &token(OTHER, None)).await;
        app.voice.join(&server.url, &mine);
        app.voice.set_mic(true);
        app.until("katılma", |s| {
            s.status == Status::Connected && s.people.len() == 2
        })
        .await;
        assert!(!app.seen.local.can_speak && !app.seen.local.mic_on);
        assert!(app.seen.people[0].is_local && app.seen.people[0].identity == ME);
        until_room("karşı taraf beni görüyor", || has_app(&other)).await;

        // Karşı taraf sentetik kamera yayınlar.
        let source = NativeVideoSource::new(
            VideoResolution {
                width: 640,
                height: 360,
            },
            false,
        );
        let track =
            LocalVideoTrack::create_video_track("kamera", RtcVideoSource::Native(source.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        let pump = {
            let (source, stop) = (source.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(SeqCst) {
                    let mut buffer = I420Buffer::new(640, 360);
                    let (y, u, v) = buffer.data_mut();
                    y.fill(150);
                    u.fill(128);
                    v.fill(128);
                    source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer));
                    std::thread::sleep(Duration::from_millis(33));
                }
            })
        };
        other
            .local_participant()
            .publish_track(
                LocalTrack::Video(track),
                TrackPublishOptions {
                    source: TrackSource::Camera,
                    video_codec: VideoCodec::VP8,
                    ..Default::default()
                },
            )
            .await
            .expect("yayın");
        app.until("kamera bayrağı", |s| {
            person(s, OTHER).is_some_and(|p| p.camera)
        })
        .await;
        assert!(app.seen.videos.is_empty(), "abone olmadan görüntü gelmez");

        app.voice.subscribe_video(OTHER, VideoKind::Camera, true);
        app.voice.set_video_size(OTHER, VideoKind::Camera, 640, 360);
        let key = (OTHER.to_owned(), VideoKind::Camera);
        app.until("görüntü yuvası", |s| s.videos.contains_key(&key))
            .await;
        let Some(Feed::Live(slot)) = app.seen.videos.get(&key).cloned() else {
            panic!("canlı yuva bekleniyordu");
        };
        let mut seen = 0;
        let picture = tokio::time::timeout(WAIT, async {
            loop {
                slot.changed(seen).await.expect("yuva kapandı");
                if let Some(frame) = slot.take_newer(&mut seen) {
                    break Picture::from_frame(frame).expect("kare");
                }
            }
        })
        .await
        .expect("kare gelmedi");
        let (width, height) = picture.size();
        assert!(width > 0 && height > 0);
        println!("✓ kare alındı {width}x{height}");

        app.voice.subscribe_video(OTHER, VideoKind::Camera, false);
        app.until("abonelik bırakıldı", |s| s.videos.is_empty())
            .await;
        stop.store(true, SeqCst);
        let _ = pump.join();

        app.voice.set_deafened(true);
        app.until("sağır", |s| s.local.deafened).await;
        until_room("sağırlık karşıya bildirildi", || {
            other.remote_participants().values().any(|p| {
                p.identity().as_str() == ME
                    && p.attributes().get("deafened").is_some_and(|v| v == "1")
            })
        })
        .await;
        app.voice.set_deafened(false);
        app.until("sağırlık kalktı", |s| !s.local.deafened).await;

        app.voice.leave();
        app.until("ayrılma", |s| s.status == Status::Idle).await;
        until_room("karşı taraf ayrıldığımı görüyor", || {
            !has_app(&other)
        })
        .await;

        // Aynı kimlikle ikinci cihaz.
        app.voice.join(&server.url, &mine);
        app.until("yeniden katılma", |s| s.status == Status::Connected)
            .await;
        let (twin, _twin_events) = connect(&server.url, &token(ME, None)).await;
        let duplicate = VoiceError::Disconnected(DisconnectReason::DuplicateIdentity);
        app.until("başka cihaz uyarısı", |s| {
            s.status == Status::Idle && s.errors.contains(&duplicate)
        })
        .await;
        let _ = twin.close().await;

        app.voice.join(&server.url, "gecersiz");
        app.until("geçersiz jeton", |s| {
            s.status == Status::Failed && s.errors.contains(&VoiceError::TokenRejected)
        })
        .await;

        app.voice.join(&server.url, &mine);
        app.until("son katılma", |s| s.status == Status::Connected)
            .await;
        until_room("karşı taraf beni yine görüyor", || has_app(&other)).await;
        assert!(!app.seen.mic_was_open, "mikrofon aygıtı hiç açılmamalı");
        assert!(!app.seen.local.mic_on && !app.seen.local.can_speak);

        other
    });

    // Uygulamadaki gibi: kapanış tokio dışındaki iş parçacığından beklenir.
    let start = Instant::now();
    app.voice.shutdown();
    let took = start.elapsed();
    println!("✓ kapanış {took:?}");
    assert!(took < Duration::from_millis(2500));
    runtime.block_on(until_room("kapanınca odadan çıktım", || {
        !has_app(&other)
    }));
    drop(other);
}
