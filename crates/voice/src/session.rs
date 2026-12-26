//! Tek bir oda oturumunun görevleri: bağlanma, paylaşım yayını, uzak görüntü okuma.
//! Kararları `engine` verir; buradakiler yalnızca sonucu bildirir.

use std::{sync::Arc, time::Duration};

use futures_util::StreamExt;
use livekit::{
    Room, RoomError, RoomEvent, RoomOptions,
    options::{DegradationPreference, TrackPublishOptions, screenshare, video},
    rtc_engine::EngineError,
    track::{LocalAudioTrack, LocalTrack, LocalVideoTrack, TrackSource},
    webrtc::{
        video_source::{RtcVideoSource, VideoResolution, native::NativeVideoSource},
        video_stream::native::{NativeVideoStream, NativeVideoStreamOptions},
        video_track::RtcVideoTrack,
    },
};
use livekit_signaling::SignalError;
use tokio::{
    sync::{mpsc::UnboundedReceiver, watch},
    task::{JoinError, JoinHandle},
    time::{MissedTickBehavior, interval, timeout},
};

use crate::{
    capture::{Captures, Feed, Request},
    types::{VideoKind, VoiceError},
    video::{SlotWriter, VideoSlot},
};

// Gönderirken kutulanıyor.
#[allow(clippy::large_enum_variant)]
pub enum SessionMsg {
    Connected(Arc<Room>),
    Failed(VoiceError),
    Room(RoomEvent),
    MicPublished(Result<livekit::publication::LocalTrackPublication, String>),
}

/// İptal edilen bağlanma denemesine tanınan süre; sonra arka planda kapatılır.
const CONNECT_GRACE: Duration = Duration::from_secs(3);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const FIRST_FRAME: Duration = Duration::from_secs(10);

/// Düşünce görevi keser.
pub struct AbortOnDrop(pub JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type Joined = Result<(Arc<Room>, UnboundedReceiver<RoomEvent>), RoomError>;

async fn connect(url: String, token: String) -> Joined {
    let mut options = RoomOptions::default();
    options.auto_subscribe = false;
    options.dynacast = true;
    let (room, events) = Room::connect(&url, &token, options).await?;
    Ok((Arc::new(room), events))
}

/// Önceki oturum tamamen kapanınca bağlanır, iptale kadar olayları iletir ve odayı kapatır.
pub async fn run(
    previous: Option<JoinHandle<()>>,
    url: String,
    token: String,
    mut cancel: watch::Receiver<bool>,
    report: impl Fn(SessionMsg),
) {
    if let Some(previous) = previous {
        let _ = previous.await;
    }
    if *cancel.borrow() {
        return;
    }
    let mut connecting = tokio::spawn(connect(url, token.clone()));
    let joined = tokio::select! {
        joined = &mut connecting => Some(joined),
        _ = cancel.wait_for(|cancel| *cancel) => None,
    };
    let Some(joined) = joined else {
        return abandon(connecting).await;
    };
    let (room, mut events) = match joined {
        Ok(Ok(joined)) => joined,
        Ok(Err(error)) => return report(SessionMsg::Failed(map_error(&error, &token))),
        Err(_) => {
            let text = "connection task failed".to_owned();
            return report(SessionMsg::Failed(VoiceError::ConnectFailed(text)));
        }
    };
    report(SessionMsg::Connected(room.clone()));
    loop {
        tokio::select! {
            biased;
            _ = cancel.wait_for(|cancel| *cancel) => break,
            event = events.recv() => match event {
                Some(event) => report(SessionMsg::Room(event)),
                None => break,
            },
        }
    }
    close(&room).await;
}

/// Yarım kalan bağlanma kesilmez: sonuçlanınca oda kapatılır ki sunucuda hayalet kalmasın.
async fn abandon(mut connecting: JoinHandle<Joined>) {
    async fn finish(joined: Result<Joined, JoinError>) {
        if let Ok(Ok((room, _))) = joined {
            close(&room).await;
        }
    }
    match timeout(CONNECT_GRACE, &mut connecting).await {
        Ok(joined) => finish(joined).await,
        Err(_) => {
            tokio::spawn(async move { finish(connecting.await).await });
        }
    }
}

async fn close(room: &Room) {
    if timeout(CLOSE_TIMEOUT, room.close()).await.is_err() {
        log::warn!("oda zamanında kapanmadı");
    }
}

fn map_error(error: &RoomError, token: &str) -> VoiceError {
    if let RoomError::Engine(EngineError::Signal(signal)) = error {
        match signal {
            SignalError::TokenFormat => return VoiceError::TokenRejected,
            SignalError::Client(status, _) if matches!(status.as_u16(), 401 | 403) => {
                return VoiceError::TokenRejected;
            }
            _ => {}
        }
    }
    // Hata metni bağlantı adresini, dolayısıyla jetonu içerebilir.
    let mut text = error.to_string();
    if !token.is_empty() {
        text = text.replace(token, "***");
    }
    VoiceError::ConnectFailed(text)
}

pub async fn publish_mic(
    room: Arc<Room>,
    track: LocalAudioTrack,
) -> Result<livekit::publication::LocalTrackPublication, String> {
    let options = TrackPublishOptions {
        source: TrackSource::Microphone,
        dtx: true,
        red: true,
        ..Default::default()
    };
    room.local_participant()
        .publish_track(LocalTrack::Audio(track), options)
        .await
        .map_err(|error| error.to_string())
}

/// Uzak görüntüyü yuvaya aktarır.
pub fn watch_video(track: RtcVideoTrack, writer: SlotWriter) -> AbortOnDrop {
    let options = NativeVideoStreamOptions {
        queue_size_frames: Some(1),
    };
    let mut stream = NativeVideoStream::with_options(track, options);
    AbortOnDrop(tokio::spawn(async move {
        while let Some(frame) = stream.next().await {
            writer.put(Arc::new(frame));
        }
    }))
}

// ---- ekran ve kamera paylaşımı ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    No,
    /// Oda açık kalıyor; yayın geri çekilmeli.
    Unpublish,
    /// Oda kapanıyor.
    Leave,
}

pub enum ShareMsg {
    Started(VideoSlot),
    Ended(Option<VoiceError>),
}

fn video_options(kind: VideoKind) -> TrackPublishOptions {
    match kind {
        VideoKind::Camera => TrackPublishOptions {
            source: TrackSource::Camera,
            video_encoding: Some(video::H720.encoding),
            simulcast: true,
            simulcast_layers: Some(vec![video::H180, video::H360]),
            ..Default::default()
        },
        VideoKind::Screen => TrackPublishOptions {
            source: TrackSource::Screenshare,
            video_encoding: Some(screenshare::H1080_FPS30.encoding),
            simulcast: false,
            degradation_preference: Some(DegradationPreference::MaintainResolution),
            ..Default::default()
        },
    }
}

pub struct Share {
    pub previous: Option<JoinHandle<()>>,
    pub kind: VideoKind,
    pub request: Request,
    pub room: Arc<Room>,
    pub captures: Arc<dyn Captures>,
    pub stop: watch::Receiver<Stop>,
}

impl Share {
    pub async fn run(mut self, report: impl Fn(ShareMsg)) {
        if let Some(previous) = self.previous.take() {
            let _ = previous.await;
        }
        let result = self.stream(&report).await;
        report(ShareMsg::Ended(result.err()));
    }

    async fn stream(&self, report: &impl Fn(ShareMsg)) -> Result<(), VoiceError> {
        let (feed, slot) = Feed::new();
        let mut stop = self.stop.clone();
        // İptalde yarım kalan açılış kendi başına biter ve düşünce kapanır.
        let capture = tokio::select! {
            biased;
            _ = stop.wait_for(|stop| *stop != Stop::No) => return Ok(()),
            capture = self.captures.start(self.request.clone(), feed.clone()) => capture?,
        };
        let result = self.publish(&feed, &slot, capture.as_ref(), report).await;
        // Yakalamayı durdurmak bekletebilir.
        let _ = tokio::task::spawn_blocking(move || drop(capture)).await;
        if *self.stop.borrow() != Stop::Leave {
            self.unpublish().await;
        }
        result
    }

    async fn publish(
        &self,
        feed: &Feed,
        slot: &VideoSlot,
        capture: &dyn crate::capture::Capture,
        report: &impl Fn(ShareMsg),
    ) -> Result<(), VoiceError> {
        let mut stop = self.stop.clone();
        // Boyut ilk kareden: katmanlar ona göre kuruluyor.
        tokio::select! {
            biased;
            _ = stop.wait_for(|stop| *stop != Stop::No) => return Ok(()),
            error = feed.ended() => return error.map_or(Ok(()), Err),
            first = timeout(FIRST_FRAME, slot.changed(0)) => if first.is_err() {
                return Err(self.failed("no frames arrived"));
            },
        }
        let Some((width, height)) = slot.size() else {
            return Err(self.failed("no frames arrived"));
        };
        let screen = self.kind == VideoKind::Screen;
        let source = NativeVideoSource::new(VideoResolution { width, height }, screen);
        let name = if screen { "screen" } else { "camera" };
        let track =
            LocalVideoTrack::create_video_track(name, RtcVideoSource::Native(source.clone()));
        // Yayından önce bağla ki kodlayıcı siyah kareyle başlamasın.
        feed.attach(source);
        self.room
            .local_participant()
            .publish_track(LocalTrack::Video(track), video_options(self.kind))
            .await
            .map_err(|error| VoiceError::PublishFailed(error.to_string()))?;
        report(ShareMsg::Started(slot.clone()));

        let mut tick = interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut ticks = 0u32;
        loop {
            tokio::select! {
                biased;
                _ = stop.wait_for(|stop| *stop != Stop::No) => return Ok(()),
                error = feed.ended() => return error.map_or(Ok(()), Err),
                _ = tick.tick() => {
                    ticks += 1;
                    if ticks.is_multiple_of(4) {
                        capture.check()?;
                    }
                    if screen {
                        feed.repeat(Duration::from_millis(300));
                    }
                }
            }
        }
    }

    fn failed(&self, text: &str) -> VoiceError {
        match self.kind {
            VideoKind::Camera => VoiceError::CameraFailed(text.to_owned()),
            VideoKind::Screen => VoiceError::ScreenFailed(text.to_owned()),
        }
    }

    /// Yeniden bağlanma kimliği değiştirmiş olabilir; yayın türünden bulunur.
    async fn unpublish(&self) {
        let local = self.room.local_participant();
        for (sid, publication) in local.track_publications() {
            if VideoKind::from_source(publication.source()) == Some(self.kind) {
                let _ = timeout(CLOSE_TIMEOUT, local.unpublish_track(&sid)).await;
            }
        }
    }
}
