//! `--demo`: ağ, mikrofon ve anahtar zinciri olmadan çalışan bellek verisi.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::rc::Rc;
use std::sync::Mutex;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use image::{ImageFormat, Rgba, RgbaImage};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use venhall_client::CancellationToken;
use venhall_client::api::OutgoingMessage;
use venhall_client::types::{
    Channel, ChannelType, Gif, Me, Member, Message, Reaction, ReplyPreview, Role, Server,
    ServerDetail, ServerEvent, User, VoiceAction, VoiceParticipant, VoiceToken,
};
use venhall_client::ws::WsEvent;

use super::{Backend, Task};
use crate::settings::NoiseFilter;
use crate::voice::{
    AudioDevice, AudioDevices, CameraDevice, Event, Feed, LocalState, Participant, Picture,
    ScreenSource, ScreenSourceId, Status, VideoKind, Voice, VoiceError,
};

pub const ME: &str = "u-deniz";

const PEOPLE: [(&str, &str, Role, bool, bool); 6] = [
    (ME, "Deniz Arslan", Role::Admin, true, false),
    ("u-ece", "Ece Yılmaz", Role::Owner, true, true),
    ("u-mert", "Mert Kaya", Role::Member, true, false),
    ("u-selin", "Selin Aksoy", Role::Member, true, true),
    ("u-can", "Can Öztürk", Role::Member, false, false),
    ("u-irem", "İrem Şahin", Role::Member, false, false),
];

fn user(id: &str) -> User {
    let person = PEOPLE.iter().find(|p| p.0 == id);
    User {
        id: id.into(),
        name: person.map_or("Konuk", |p| p.1).into(),
        username: Some(id.trim_start_matches("u-").into()),
        avatar_url: person
            .filter(|p| p.4)
            .map(|_| format!("demo://avatar/{id}")),
    }
}

fn me() -> Me {
    let u = user(ME);
    Me {
        id: u.id,
        name: u.name,
        username: u.username,
        avatar_url: None,
        email: String::new(),
        is_admin: false,
        has_avatar: false,
    }
}

fn channel(id: &str, server: &str, name: &str, kind: ChannelType, campaign: bool) -> Channel {
    Channel {
        id: id.into(),
        server_id: server.into(),
        name: name.into(),
        kind,
        position: 0,
        has_campaign: campaign,
    }
}

fn server(id: &str, name: &str) -> Server {
    Server {
        id: id.into(),
        name: name.into(),
        owner_id: "u-ece".into(),
        created_at: "2026-01-10T10:00:00.000Z".into(),
    }
}

fn message(id: u64, channel: &str, author: &str, at: &str, content: &str) -> Message {
    Message {
        id: id.to_string(),
        channel_id: channel.into(),
        author: user(author),
        content: content.into(),
        roll: None,
        activity: None,
        spell: None,
        secret: false,
        whisper_to: None,
        reply_to: None,
        reactions: Vec::new(),
        created_at: at.into(),
        edited_at: None,
    }
}

fn history() -> Vec<Message> {
    let mut all = Vec::new();
    let filler = [
        "Dünkü oyun çok iyiydi.",
        "Bu akşam kaçta toplanıyoruz?",
        "Ben dokuz gibi gelirim.",
        "Güncelleme inmiş, haberiniz olsun.",
        "Haritayı yine kaybettik 😅",
    ];
    for i in 0..90u64 {
        let author = PEOPLE[1 + (i as usize / 2) % 4].0;
        let at = format!("2026-12-24T{:02}:{:02}:00.000Z", 8 + i / 12, (i * 5) % 60);
        all.push(message(
            100 + i,
            "c-genel",
            author,
            &at,
            filler[i as usize % 5],
        ));
    }
    let day = "2026-12-25T";
    let mut push = |id: u64, author: &str, at: &str, text: &str| {
        all.push(message(
            id,
            "c-genel",
            author,
            &format!("{day}{at}:00.000Z"),
            text,
        ));
    };
    push(
        200,
        "u-ece",
        "17:02",
        "Akşam turnuvası için kayıtlar açıldı.",
    );
    push(
        201,
        "u-ece",
        "17:02",
        "Kurallar burada: https://example.com/turnuva",
    );
    push(202, "u-mert", "17:10", "Ben varım. Takım arayan var mı?");
    push(
        203,
        "u-selin",
        "17:12",
        "https://media.giphy.com/media/demo-kutlama/giphy.gif",
    );
    push(
        204,
        ME,
        "17:15",
        "Salon'a geçiyorum, ekran paylaşımını orada açarız.",
    );
    push(205, "u-can", "17:20", "Yarım saate oradayım.");
    push(
        206,
        "u-selin",
        "17:21",
        "Bu da yalnızca sana: sürprizi kimseye söyleme.",
    );
    let n = all.len();
    all[n - 1].whisper_to = Some(ME.into());
    all[n - 5].reply_to = None;
    all[n - 5].reactions = vec![
        Reaction {
            emoji: "🎉".into(),
            user_ids: vec![ME.into(), "u-ece".into(), "u-selin".into()],
        },
        Reaction {
            emoji: "👍".into(),
            user_ids: vec!["u-can".into()],
        },
    ];
    all[n - 3].reply_to = Some(ReplyPreview {
        id: "202".into(),
        author: user("u-mert"),
        content: "Ben varım. Takım arayan var mı?".into(),
    });
    all[n - 3].edited_at = Some("2026-12-25T17:16:00.000Z".into());
    all
}

fn detail(id: &str) -> ServerDetail {
    let s = if id == "s-gece" {
        server(id, "Gece Kuşları")
    } else if id == "s-kod" {
        server(id, "Kod Atölyesi")
    } else {
        server(id, "Satranç")
    };
    let mut channels = vec![
        channel(&format!("{id}-t"), id, "genel", ChannelType::Text, false),
        channel(&format!("{id}-v"), id, "Sohbet", ChannelType::Voice, false),
    ];
    let mut voice = HashMap::new();
    if id == "s-gece" {
        channels = vec![
            channel("c-genel", id, "genel", ChannelType::Text, false),
            channel("c-oyun", id, "oyun", ChannelType::Text, false),
            channel("c-paylasim", id, "paylaşımlar", ChannelType::Text, false),
            channel("v-salon", id, "Salon", ChannelType::Voice, false),
            channel("v-oyun", id, "Oyun Odası", ChannelType::Voice, false),
            channel("v-zindan", id, "Zindan", ChannelType::Voice, true),
        ];
        let p = |id: &str, muted| VoiceParticipant {
            user_id: id.into(),
            server_muted: muted,
        };
        voice.insert(
            "v-salon".into(),
            vec![p("u-ece", false), p("u-mert", false), p("u-selin", true)],
        );
    }
    ServerDetail {
        id: s.id,
        name: s.name,
        owner_id: s.owner_id,
        created_at: s.created_at,
        my_role: Role::Admin,
        channels,
        members: PEOPLE
            .iter()
            .map(|p| Member {
                user: user(p.0),
                nickname: None,
                role: p.2,
                joined_at: String::new(),
                online: p.3,
                has_server_avatar: false,
            })
            .collect(),
        voice,
    }
}

fn png(width: u32, height: u32, seed: u64) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    let _ = picture(width, height, seed).write_to(&mut out, ImageFormat::Png);
    out.into_inner()
}

fn picture(width: u32, height: u32, seed: u64) -> RgbaImage {
    const HUES: [[u8; 3]; 5] = [
        [108, 92, 231],
        [31, 157, 104],
        [217, 58, 66],
        [200, 128, 20],
        [45, 120, 190],
    ];
    let a = HUES[(seed % 5) as usize];
    let b = HUES[((seed / 5 + 2) % 5) as usize];
    RgbaImage::from_fn(width, height, |x, y| {
        let t = (x + y) as f32 / (width + height) as f32;
        let dx = x as f32 - width as f32 * 0.62;
        let dy = y as f32 - height as f32 * 0.42;
        let glow = if (dx * dx + dy * dy).sqrt() < height as f32 * 0.22 {
            48.0
        } else {
            0.0
        };
        let mix = |i: usize| (a[i] as f32 * (1.0 - t) + b[i] as f32 * t + glow).min(255.0) as u8;
        Rgba([mix(0), mix(1), mix(2), 255])
    })
}

fn seed(text: &str) -> u64 {
    text.bytes()
        .fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)))
}

struct Data {
    messages: Vec<Message>,
    next_id: u64,
}

pub struct Demo {
    signed_in: Cell<bool>,
    data: RefCell<Data>,
    ws: RefCell<Option<UnboundedSender<WsEvent>>>,
    voice: Rc<DemoVoice>,
}

impl Demo {
    pub fn new(signed_in: bool) -> Self {
        Self {
            signed_in: Cell::new(signed_in),
            data: RefCell::new(Data {
                messages: history(),
                next_id: 1000,
            }),
            ws: RefCell::default(),
            voice: Rc::new(DemoVoice::new()),
        }
    }

    pub fn push_ws(&self, event: WsEvent) {
        if let Some(tx) = self.ws.borrow().as_ref() {
            let _ = tx.send(event);
        }
    }

    /// Testlerin sunucu olayı taklit etmesi için.
    pub fn push_event(&self, event: ServerEvent) {
        if let Some(tx) = self.ws.borrow().as_ref() {
            let _ = tx.send(WsEvent::Event(event));
        }
    }

    pub fn demo_voice(&self) -> Rc<DemoVoice> {
        self.voice.clone()
    }

    fn ready<T: Send + 'static>(value: Result<T, String>) -> Task<T> {
        futures::future::ready(value).boxed()
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Message)) -> Task<Message> {
        let mut data = self.data.borrow_mut();
        Self::ready(match data.messages.iter_mut().find(|m| m.id == id) {
            Some(m) => {
                f(m);
                Ok(m.clone())
            }
            None => Err("Mesaj bulunamadı".into()),
        })
    }
}

impl Backend for Demo {
    fn restore(&self) -> Task<Option<Me>> {
        Self::ready(Ok(self.signed_in.get().then(me)))
    }

    fn login(&self, cancel: CancellationToken, _open: oneshot::Sender<String>) -> Task<Me> {
        self.signed_in.set(true);
        async move {
            // Gerçek akış gibi: iptal edilene dek "tarayıcıda onay" bekler.
            cancel.cancelled().await;
            Err("Giriş iptal edildi".into())
        }
        .boxed()
    }

    fn logout(&self) -> Task<()> {
        self.signed_in.set(false);
        Self::ready(Ok(()))
    }

    fn connect(&self) -> Option<UnboundedReceiver<WsEvent>> {
        let (tx, rx) = unbounded_channel();
        let _ = tx.send(WsEvent::Connected { user_id: ME.into() });
        *self.ws.borrow_mut() = Some(tx);
        Some(rx)
    }

    fn servers(&self) -> Task<Vec<Server>> {
        Self::ready(Ok(vec![
            server("s-gece", "Gece Kuşları"),
            server("s-kod", "Kod Atölyesi"),
            server("s-satranc", "Satranç"),
        ]))
    }

    fn server(&self, server_id: &str) -> Task<ServerDetail> {
        Self::ready(Ok(detail(server_id)))
    }

    fn messages(&self, channel_id: &str, before: Option<&str>, limit: u32) -> Task<Vec<Message>> {
        let data = self.data.borrow();
        let before: u64 = before.and_then(|b| b.parse().ok()).unwrap_or(u64::MAX);
        let mut page: Vec<Message> = data
            .messages
            .iter()
            .filter(|m| m.channel_id == channel_id && m.id.parse::<u64>().unwrap_or(0) < before)
            .cloned()
            .collect();
        page.drain(..page.len().saturating_sub(limit as usize));
        Self::ready(Ok(page))
    }

    fn send(&self, channel_id: &str, outgoing: OutgoingMessage) -> Task<Message> {
        let mut data = self.data.borrow_mut();
        data.next_id += 1;
        let mut m = message(
            data.next_id,
            channel_id,
            ME,
            "2026-12-25T17:30:00.000Z",
            &outgoing.content,
        );
        m.whisper_to = outgoing.whisper_to;
        m.reply_to = outgoing.reply_to.and_then(|id| {
            data.messages
                .iter()
                .find(|x| x.id == id)
                .map(|x| ReplyPreview {
                    id: x.id.clone(),
                    author: x.author.clone(),
                    content: x.content.clone(),
                })
        });
        data.messages.push(m.clone());
        Self::ready(Ok(m))
    }

    fn edit(&self, message_id: &str, content: &str) -> Task<Message> {
        let content = content.to_owned();
        self.update(message_id, |m| {
            m.content = content;
            m.edited_at = Some("2026-12-25T17:31:00.000Z".into());
        })
    }

    fn delete(&self, message_id: &str) -> Task<()> {
        self.data
            .borrow_mut()
            .messages
            .retain(|m| m.id != message_id);
        Self::ready(Ok(()))
    }

    fn react(&self, message_id: &str, emoji: &str, add: bool) -> Task<Message> {
        let emoji = emoji.to_owned();
        self.update(message_id, |m| {
            let at = m.reactions.iter().position(|r| r.emoji == emoji);
            match (at, add) {
                (Some(i), true) => m.reactions[i].user_ids.push(ME.into()),
                (Some(i), false) => {
                    m.reactions[i].user_ids.retain(|u| u != ME);
                    if m.reactions[i].user_ids.is_empty() {
                        m.reactions.remove(i);
                    }
                }
                (None, true) => m.reactions.push(Reaction {
                    emoji,
                    user_ids: vec![ME.into()],
                }),
                (None, false) => {}
            }
        })
    }

    fn gifs(&self, query: &str) -> Task<Option<Vec<Gif>>> {
        let gifs = (0..8)
            .map(|i| {
                let id = format!("demo-{query}{i}").replace(' ', "-");
                Gif {
                    url: format!("https://media.giphy.com/media/demo{i}/giphy.gif"),
                    preview_url: format!("demo://gif/{id}"),
                    title: id.clone(),
                    id,
                    width: 200,
                    height: if i % 3 == 0 { 150 } else { 112 },
                }
            })
            .collect();
        Self::ready(Ok(Some(gifs)))
    }

    fn image(&self, url: &str) -> Task<Vec<u8>> {
        let size = if url.contains("avatar") {
            (64, 64)
        } else {
            (240, 135)
        };
        Self::ready(Ok(png(size.0, size.1, seed(url))))
    }

    fn voice_token(&self, channel_id: &str) -> Task<VoiceToken> {
        Self::ready(Ok(VoiceToken {
            url: format!("demo://{channel_id}"),
            token: "demo".into(),
        }))
    }

    fn moderate(&self, _channel_id: &str, user_id: &str, action: VoiceAction) -> Task<()> {
        self.voice.moderate(user_id, action);
        Self::ready(Ok(()))
    }

    fn voice(&self) -> Rc<dyn Voice> {
        self.voice.clone()
    }
}

/// Sahte oda: komutlar hemen olay üretir, ses ve ekran donanımına dokunmaz.
pub struct DemoVoice {
    tx: UnboundedSender<Event>,
    rx: RefCell<Option<UnboundedReceiver<Event>>>,
    people: RefCell<Vec<Participant>>,
    /// Gerçek motor gibi yerel durumu o yönetir.
    local: Cell<LocalState>,
    mic_before_deafen: Cell<bool>,
    subscribed: Mutex<HashSet<(String, VideoKind)>>,
    /// Testlerin gördüğü komut kaydı.
    pub log: RefCell<Vec<String>>,
}

impl DemoVoice {
    fn new() -> Self {
        let (tx, rx) = unbounded_channel();
        Self {
            tx,
            rx: RefCell::new(Some(rx)),
            people: RefCell::default(),
            local: Cell::default(),
            mic_before_deafen: Cell::default(),
            subscribed: Mutex::default(),
            log: RefCell::default(),
        }
    }

    pub fn emit(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    fn publish(&self) {
        self.emit(Event::Participants(self.people.borrow().clone()));
    }

    fn change(&self, identity: &str, f: impl FnOnce(&mut Participant)) {
        if let Some(p) = self
            .people
            .borrow_mut()
            .iter_mut()
            .find(|p| p.identity == identity)
        {
            f(p);
        }
        self.publish();
    }

    fn set_local(&self, mut local: LocalState) {
        local.mic_open = local.mic_on;
        self.local.set(local);
        self.emit(Event::Local(local));
        self.change(ME, |p| {
            p.muted = !local.mic_on;
            p.deafened = local.deafened;
        });
    }

    fn note(&self, text: impl Into<String>) {
        self.log.borrow_mut().push(text.into());
    }

    fn moderate(&self, user_id: &str, action: VoiceAction) {
        match action {
            VoiceAction::Mute => self.change(user_id, |p| {
                p.server_muted = true;
                p.muted = true;
            }),
            VoiceAction::Unmute => self.change(user_id, |p| p.server_muted = false),
            VoiceAction::Disconnect => {
                self.people.borrow_mut().retain(|p| p.identity != user_id);
                self.publish();
            }
        }
    }

    fn still(identity: &str, kind: VideoKind) -> Option<Feed> {
        let mut pixels = picture(480, 270, seed(identity) + kind as u64).into_raw();
        for p in pixels.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        Picture::from_bgra(480, 270, pixels).map(Feed::Still)
    }

    fn show(&self, identity: &str, kind: VideoKind) {
        if let Some(feed) = Self::still(identity, kind) {
            self.emit(Event::VideoAdded(identity.into(), kind, feed));
        }
    }

    fn share(&self, kind: VideoKind, on: bool) {
        self.change(ME, |p| match kind {
            VideoKind::Camera => p.camera = on,
            VideoKind::Screen => p.screen = on,
        });
        if on {
            self.show(ME, kind);
        } else {
            self.emit(Event::VideoRemoved(ME.into(), kind));
        }
    }
}

fn participant(id: &str) -> Participant {
    let u = user(id);
    Participant {
        identity: u.id,
        name: u.name,
        avatar_url: u.avatar_url,
        is_local: id == ME,
        muted: false,
        server_muted: false,
        deafened: false,
        camera: false,
        screen: false,
    }
}

impl Voice for DemoVoice {
    fn events(&self) -> Option<UnboundedReceiver<Event>> {
        self.rx.borrow_mut().take()
    }

    fn join(&self, url: &str, _token: &str) {
        self.note(format!("join {url}"));
        let mut people = vec![participant(ME)];
        if url.ends_with("v-salon") {
            let mut ece = participant("u-ece");
            ece.camera = true;
            let mut mert = participant("u-mert");
            mert.screen = true;
            let mut selin = participant("u-selin");
            selin.muted = true;
            selin.server_muted = true;
            people.extend([ece, mert, selin]);
        }
        *self.people.borrow_mut() = people;
        self.emit(Event::Status(Status::Connecting));
        self.emit(Event::Status(Status::Connected));
        self.set_local(LocalState {
            mic_on: true,
            deafened: false,
            can_speak: true,
            mic_open: true,
        });
        if url.ends_with("v-salon") {
            self.emit(Event::Speaking(vec!["u-ece".into()]));
        }
    }

    fn leave(&self) {
        self.note("leave");
        self.people.borrow_mut().clear();
        if let Ok(mut s) = self.subscribed.lock() {
            s.clear();
        }
        self.local.set(LocalState::default());
        self.emit(Event::Local(LocalState::default()));
        self.publish();
        self.emit(Event::Status(Status::Idle));
    }

    fn set_mic(&self, on: bool) {
        self.note(format!("mic {on}"));
        let mut local = self.local.get();
        if !local.can_speak {
            return;
        }
        local.mic_on = on;
        local.deafened &= !on;
        self.set_local(local);
    }

    fn set_mic_standby(&self, on: bool) {
        self.note(format!("standby {on}"));
    }

    fn set_deafened(&self, on: bool) {
        self.note(format!("deafen {on}"));
        let mut local = self.local.get();
        if !local.can_speak || local.deafened == on {
            return;
        }
        local.deafened = on;
        if on {
            self.mic_before_deafen.set(local.mic_on);
            local.mic_on = false;
        } else {
            local.mic_on = self.mic_before_deafen.take();
        }
        self.set_local(local);
    }

    fn set_filter(&self, filter: NoiseFilter, sensitivity: f32) {
        self.note(format!("filter {} {sensitivity:.2}", filter.label()));
    }

    fn set_processing(&self, echo_cancellation: bool, auto_gain: bool) {
        self.note(format!("processing {echo_cancellation} {auto_gain}"));
    }

    fn set_input_device(&self, id: Option<&str>) {
        self.note(format!("input {id:?}"));
    }

    fn set_output_device(&self, id: Option<&str>) {
        self.note(format!("output {id:?}"));
    }

    fn set_volume(&self, identity: &str, volume: f32) {
        self.note(format!("volume {identity} {volume:.2}"));
    }

    fn set_local_mute(&self, identity: &str, muted: bool) {
        self.note(format!("local-mute {identity} {muted}"));
    }

    fn set_mic_test(&self, on: bool) {
        self.note(format!("mic-test {on}"));
        let d = |id: &str, name: &str| AudioDevice {
            id: id.into(),
            name: name.into(),
            is_default: false,
        };
        self.emit(Event::Devices(AudioDevices {
            inputs: vec![d("mic1", "Dahili Mikrofon"), d("mic2", "USB Mikrofon")],
            outputs: vec![d("out1", "Dahili Hoparlör"), d("out2", "Kulaklık")],
        }));
        // Sabit örnek düzey; demo modu boşta yeniden çizim üretmez.
        self.emit(Event::MicLevel(if on { 0.18 } else { 0.0 }));
    }

    fn cameras(&self) -> BoxFuture<'static, Vec<CameraDevice>> {
        futures::future::ready(vec![CameraDevice {
            id: "cam1".into(),
            name: "Dahili Kamera".into(),
        }])
        .boxed()
    }

    fn screens(&self) -> BoxFuture<'static, Result<Vec<ScreenSource>, VoiceError>> {
        let source = |id, title: &str| ScreenSource {
            id,
            title: title.into(),
            app: None,
        };
        use ScreenSourceId::{Display, Window};
        futures::future::ready(Ok(vec![
            source(Display(1), "Ekran 1"),
            source(Display(2), "Ekran 2"),
            source(Window(1), "Tarayıcı — Venhall"),
            source(Window(2), "Kod düzenleyici"),
            source(Window(3), "Terminal"),
        ]))
        .boxed()
    }

    fn thumbnail(&self, id: ScreenSourceId) -> BoxFuture<'static, Option<Picture>> {
        let mut pixels = picture(96, 60, seed(&id.to_string())).into_raw();
        for p in pixels.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        futures::future::ready(Picture::from_bgra(96, 60, pixels)).boxed()
    }

    fn request_screen(&self) {
        self.note("request-screen");
    }

    fn start_screen(&self, source: ScreenSourceId) {
        self.note(format!("screen {source}"));
        self.share(VideoKind::Screen, true);
    }

    fn stop_screen(&self) {
        self.note("screen off");
        self.share(VideoKind::Screen, false);
    }

    fn start_camera(&self, _device: Option<&str>) {
        self.note("camera on");
        self.share(VideoKind::Camera, true);
    }

    fn stop_camera(&self) {
        self.note("camera off");
        self.share(VideoKind::Camera, false);
    }

    fn subscribe_video(&self, identity: &str, kind: VideoKind, on: bool) {
        self.note(format!("video {identity} {kind:?} {on}"));
        if let Ok(mut s) = self.subscribed.lock() {
            if on {
                s.insert((identity.into(), kind));
            } else {
                s.remove(&(identity.into(), kind));
            }
        }
        // Motor gibi: görüntü ancak abone olunca gelir.
        if on {
            self.show(identity, kind);
        } else {
            self.emit(Event::VideoRemoved(identity.into(), kind));
        }
    }

    fn set_video_size(&self, identity: &str, kind: VideoKind, width: u32, height: u32) {
        self.note(format!("size {identity} {kind:?} {width}x{height}"));
    }
}
