//! Demo verisiyle ana ekranları ekran dışında çizip PNG kaydeder:
//! `cargo run -p venhall --example screens -- <klasör>`
//! Ağa, mikrofona, ekrana ve sistem izinlerine dokunmaz.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AnyWindowHandle, Context, Entity, HeadlessAppContext, Window, point, px, size};
use venhall::app::{Options, Shell};
use venhall::assets::Assets;
use venhall::backend::{Backend, demo::Demo};
use venhall::overlay::Overlay;
use venhall::settings::Settings;
use venhall::settings_view::Tab;
use venhall::voice::{Event, VideoKind, VoiceError};
use venhall::window;

struct Stage {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    out: PathBuf,
}

impl Stage {
    fn new(signed_in: bool, out: &Path) -> anyhow::Result<Self> {
        Self::sized(signed_in, out, (1280., 800.))
    }

    fn sized(signed_in: bool, out: &Path, (w, h): (f32, f32)) -> anyhow::Result<Self> {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_platform::current_platform(true).text_system(),
            Arc::new(Assets),
            gpui_platform::current_headless_renderer,
        );
        cx.allow_parking();
        cx.update(window::init);
        let slot: Rc<RefCell<Option<Entity<Shell>>>> = Rc::default();
        let store = slot.clone();
        let handle = cx.open_window(size(px(w), px(h)), move |window, cx| {
            let backend: Rc<dyn Backend> = Rc::new(Demo::new(signed_in));
            let options = Options {
                settings_path: None,
                hotkeys: None,
            };
            let (shell, root) =
                window::build_root(backend, Settings::default(), options, window, cx);
            *store.borrow_mut() = Some(shell);
            root
        })?;
        cx.run_until_parked();
        let shell = slot
            .borrow_mut()
            .take()
            .ok_or_else(|| anyhow::anyhow!("görünüm yok"))?;
        Ok(Self {
            cx,
            window: handle.into(),
            shell,
            out: out.to_owned(),
        })
    }

    fn act(
        &mut self,
        f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>),
    ) -> anyhow::Result<()> {
        let shell = self.shell.clone();
        self.cx.update_window(self.window, |_, window, cx| {
            shell.update(cx, |shell, cx| {
                f(shell, window, cx);
                cx.notify();
            })
        })?;
        self.cx.run_until_parked();
        Ok(())
    }

    fn shot(&mut self, name: &str) -> anyhow::Result<()> {
        // İki kare: ilkinde görüntü istekleri başlar, ikincisinde çizilir.
        for _ in 0..3 {
            self.cx
                .update_window(self.window, |_, window, _| window.refresh())?;
            self.cx.run_until_parked();
            self.cx.capture_screenshot(self.window)?;
        }
        let image = self.cx.capture_screenshot(self.window)?;
        image.save(self.out.join(format!("{name}.png")))?;
        println!("{name}");
        Ok(())
    }
}

fn main() -> anyhow::Result<()> {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or_else(|| anyhow::anyhow!("kullanım: screens <klasör>"))?,
    );
    std::fs::create_dir_all(&out)?;

    let mut login = Stage::new(false, &out)?;
    login.shot("01-giris")?;
    login.act(|s, window, cx| s.start_login(window, cx))?;
    login.shot("02-giris-bekliyor")?;

    let mut app = Stage::new(true, &out)?;
    app.act(|s, window, cx| s.select_channel("c-genel", window, cx))?;
    app.shot("03-metin-kanali")?;
    app.act(|s, window, cx| s.select_channel("v-salon", window, cx))?;
    app.shot("04-ses-lobisi")?;
    app.act(|s, window, cx| s.join_voice("v-salon", window, cx))?;
    app.shot("05-ses-odasi")?;
    app.act(|s, window, cx| s.focus_video(Some(("u-mert".into(), VideoKind::Screen)), window, cx))?;
    app.shot("06-paylasim-odakta")?;
    app.act(|s, window, cx| s.toggle_fullscreen(window, cx))?;
    app.shot("07-tam-ekran")?;
    app.act(|s, window, cx| s.toggle_fullscreen(window, cx))?;
    app.act(|s, _, cx| {
        let at = point(px(560.), px(240.));
        s.open_menu(
            Overlay::User {
                user: "u-mert".into(),
                at,
            },
            cx,
        )
    })?;
    app.shot("08-kullanici-menusu")?;
    app.act(|s, _, cx| {
        s.close_overlay(cx);
        s.toggle_screen(cx);
    })?;
    app.shot("09-ekran-secici")?;
    app.act(|s, window, cx| {
        s.close_overlay(cx);
        s.select_channel("c-genel", window, cx);
    })?;
    app.shot("10-sesteyken-metin")?;
    app.act(|s, window, cx| s.open_gifs(window, cx))?;
    app.shot("11-gif-secici")?;
    app.act(|s, window, cx| {
        s.close_overlay(cx);
        s.open_settings(window, cx);
    })?;
    app.shot("12-ayarlar-ses")?;
    app.act(|s, _, cx| s.set_tab(Tab::Shortcuts, cx))?;
    app.shot("13-ayarlar-kisayollar")?;
    app.act(|s, _, cx| s.set_tab(Tab::Account, cx))?;
    app.shot("14-ayarlar-hesap")?;
    app.act(|s, window, cx| {
        s.close_settings(cx);
        s.select_channel("v-salon", window, cx);
        s.on_voice(Event::Error(VoiceError::MicPermissionDenied), cx);
    })?;
    app.shot("15-izin-uyarisi")?;
    app.act(|s, window, cx| {
        s.call.fault = None;
        s.toggle_camera(cx);
        s.toggle_screen(cx);
        s.close_overlay(cx);
        window.refresh();
    })?;
    app.shot("16-kendi-kamerasi")?;
    // Küçük pencerede etiketler avatarın üstüne binmemeli.
    let mut small = Stage::sized(true, &out, (920., 560.))?;
    small.act(|s, window, cx| s.join_voice("v-salon", window, cx))?;
    small.shot("17-kucuk-kutucuklar")?;
    Ok(())
}
