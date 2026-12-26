//! Gerçek donanımı elle denemek için; mikrofonu, kamerayı ve ekranı açar.
//!
//! cargo run --release -p venhall-voice --example probe -- <komut>
//!   list               ses aygıtları, kameralar, ekran ve pencereler
//!   mic [saniye]       süzgeç sonrası düzey ve mikrofonun açılma süresi (5 kez)
//!   monitor [saniye]   aynısı, sesi hoparlöre verir (kulaklık takın)
//!   room [saniye]      odaya girip konuşur; LIVEKIT_URL ve LIVEKIT_TOKEN ortamdan
//!   camera | screen <kaynak> [saniye]   odada kamera ya da ekran paylaşır

use std::{env, error::Error, time::Duration};

use tokio::{sync::mpsc::UnboundedReceiver, time::Instant};
use venhall_voice::{
    ScreenSourceId, Status, VoiceConfig, VoiceEngine, VoiceEvent, cameras, permission,
    screen_sources,
};

type Events = UnboundedReceiver<VoiceEvent>;

/// Olayları süre dolana ya da `done` doğru olana kadar yazar.
async fn watch(events: &mut Events, seconds: u64, done: impl Fn(&VoiceEvent) -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(seconds);
    while let Ok(Some(event)) = tokio::time::timeout_at(end, events.recv()).await {
        match &event {
            VoiceEvent::MicLevel { level, speaking } => {
                let bar = "#".repeat((level.sqrt() * 60.0) as usize);
                println!("{} {bar}", if *speaking { "*" } else { " " });
            }
            other => println!("{other:?}"),
        }
        if done(&event) {
            return true;
        }
    }
    false
}

async fn list(events: &mut Events) {
    println!(
        "izinler: mikrofon {:?}, kamera {:?}, ekran {:?}",
        permission::microphone(),
        permission::camera(),
        permission::screen()
    );
    watch(events, 3, |e| matches!(e, VoiceEvent::DevicesChanged(_))).await;
    println!("{:#?}", cameras().await);
    match screen_sources().await {
        Ok(sources) => {
            for source in sources {
                println!("{}  {:?}  {}", source.id, source.app, source.title);
            }
        }
        Err(error) => println!(
            "ekran: {error:?}; izin istendi: {}",
            permission::request_screen()
        ),
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let command = args.first().map_or("", String::as_str);
    let seconds = |at: usize| args.get(at).and_then(|s| s.parse().ok()).unwrap_or(20);
    let runtime = tokio::runtime::Handle::current();
    let (engine, mut events) = VoiceEngine::new(runtime, VoiceConfig::default());
    match command {
        "list" => list(&mut events).await,
        "mic" => {
            for _ in 0..5 {
                engine.start_mic_test(false);
                watch(&mut events, 5, |e| {
                    matches!(e, VoiceEvent::MicStarted { .. })
                })
                .await;
                engine.stop_mic_test();
                watch(&mut events, 1, |_| false).await;
            }
            engine.start_mic_test(false);
            watch(&mut events, seconds(1), |_| false).await;
        }
        "monitor" => {
            engine.start_mic_test(true);
            watch(&mut events, seconds(1), |_| false).await;
        }
        "room" | "camera" | "screen" => {
            engine.join(env::var("LIVEKIT_URL")?, env::var("LIVEKIT_TOKEN")?);
            let connected = |e: &VoiceEvent| matches!(e, VoiceEvent::Status(Status::Connected));
            if !watch(&mut events, 15, connected).await {
                return Err("bağlanamadı".into());
            }
            let mut length = seconds(1);
            match command {
                "camera" => engine.start_camera(None),
                "screen" => {
                    let id: ScreenSourceId = args
                        .get(1)
                        .and_then(|s| s.parse().ok())
                        .ok_or("kaynak gerekli, ör. display:1")?;
                    engine.start_screen(id);
                    length = seconds(2);
                }
                _ => {}
            }
            watch(&mut events, length, |_| false).await;
        }
        _ => println!("komutlar: list, mic, monitor, room, camera, screen <kaynak>"),
    }
    engine.shutdown().await;
    Ok(())
}
