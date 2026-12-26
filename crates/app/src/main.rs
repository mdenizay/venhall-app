// Windows'ta konsol penceresi açılmasın.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt;
use gpui::App;
use venhall::app::Options;
use venhall::assets::Assets;
use venhall::backend::{Backend, demo::Demo, live::Live};
use venhall::hotkeys::Hotkeys;
use venhall::instance::{self, Acquire};
use venhall::settings::Settings;
use venhall::voice_engine::{self, EngineVoice};
use venhall::window;
use venhall_client::session::KeychainStore;

fn main() {
    let started = std::time::Instant::now();
    // `--demo`: ağ, anahtar zinciri ve ayar dosyası kullanılmaz.
    let demo = std::env::args().any(|a| a == "--demo");

    let settings_path = if demo { None } else { Settings::default_path() };
    let (instance_tx, mut instance_rx) = futures::channel::mpsc::unbounded::<()>();
    let mut lock = None;
    if let Some(dir) = settings_path.as_deref().and_then(|p| p.parent()) {
        match instance::acquire(dir) {
            Ok(Acquire::Secondary) => return,
            Ok(Acquire::Primary(first)) => {
                lock = first
                    .watch(move || {
                        let _ = instance_tx.unbounded_send(());
                    })
                    .ok();
            }
            // Kilit kurulamazsa uygulama yine de açılır.
            Err(_) => {}
        }
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return eprintln!("Venhall başlatılamadı: {error}"),
    };
    let handle = runtime.handle().clone();

    let app = gpui_platform::application().with_assets(Assets);
    app.on_reopen(|cx: &mut App| cx.activate(true));
    app.run(move |cx: &mut App| {
        window::init(cx);
        let settings = settings_path
            .as_deref()
            .map(Settings::load)
            .unwrap_or_default();
        let backend: Rc<dyn Backend> = if demo {
            Rc::new(Demo::new(true))
        } else {
            let base = std::env::var("VENHALL_API_URL")
                .unwrap_or_else(|_| venhall_client::DEFAULT_BASE_URL.to_owned());
            // Bilerek günlükçü kurulmuyor: `livekit` hata ayıklama düzeyinde
            // katılma yanıtını belirteçle birlikte yazar.
            let voice = EngineVoice::new(handle.clone(), voice_engine::config(&settings));
            Rc::new(Live::new(
                handle.clone(),
                base,
                Arc::new(KeychainStore::default()),
                Rc::new(voice),
            ))
        };
        let options = Options {
            settings_path,
            hotkeys: if demo { None } else { Hotkeys::new() },
        };
        let opening = window::open(backend, settings, options, cx);
        cx.spawn(async move |cx| {
            let Ok((window, shell)) = opening.await else {
                eprintln!("Venhall penceresi açılamadı.");
                cx.update(|cx| cx.quit());
                return;
            };
            cx.update(|cx| {
                window::install_lifecycle(shell, cx);
                cx.activate(true);
                // Ölçüm için: ilk karenin süresi.
                if std::env::var_os("VENHALL_TRACE_STARTUP").is_some() {
                    let _ = window.update(cx, |_, window, _| {
                        window.on_next_frame(move |_, _| {
                            eprintln!("ilk kare: {} ms", started.elapsed().as_millis());
                        });
                    });
                }
            });
            while instance_rx.next().await.is_some() {
                cx.update(|cx| {
                    cx.activate(true);
                    let _ = window.update(cx, |_, window, _| window.activate_window());
                });
            }
        })
        .detach();
    });
    drop(lock);
    drop(runtime);
}
