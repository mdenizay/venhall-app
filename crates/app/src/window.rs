//! Uygulama kurulumu: tema, menü, pencere ve kapanış davranışı.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, Bounds, Entity, Menu, MenuItem, QuitMode, Task, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use gpui_component::Root;

use crate::app::{self, Options, Quit, Shell};
use crate::backend::Backend;
use crate::settings::Settings;

/// Pencereden bağımsız hazırlık; testler ve görüntü aracı da kullanır.
pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    crate::theme::install(cx);
    crate::assets::load_fonts(cx);
    app::bind_keys(cx);
}

pub fn open(
    backend: Rc<dyn Backend>,
    settings: Settings,
    options: Options,
    cx: &mut App,
) -> Task<anyhow::Result<(WindowHandle<Root>, Entity<Shell>)>> {
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let window_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(900.), px(560.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Venhall".into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: Some(point(px(12.), px(11.))),
        }),
        app_id: Some("venhall".into()),
        ..Default::default()
    };
    let shell_slot: Rc<std::cell::RefCell<Option<Entity<Shell>>>> = Rc::default();
    let slot = shell_slot.clone();
    let task = cx.open_window(window_options, move |window, cx| {
        let (shell, root) = build_root(backend, settings, options, window, cx);
        *slot.borrow_mut() = Some(shell.clone());
        // macOS'ta pencere kapanınca uygulama açık kalır (ses sürer); Windows'ta çıkar.
        if cfg!(target_os = "macos") {
            window.on_window_should_close(cx, |_, cx| {
                cx.hide();
                false
            });
        }
        root
    });
    cx.spawn(async move |_| {
        let window = task.await?;
        let shell = shell_slot
            .borrow_mut()
            .take()
            .ok_or_else(|| anyhow::anyhow!("pencere açılamadı"))?;
        Ok((window, shell))
    })
}

pub fn build_root(
    backend: Rc<dyn Backend>,
    settings: Settings,
    options: Options,
    window: &mut Window,
    cx: &mut App,
) -> (Entity<Shell>, Entity<Root>) {
    let shell = cx.new(|cx| Shell::new(backend, settings, options, window, cx));
    let view = shell.clone();
    (shell, cx.new(|cx| Root::new(view, window, cx)))
}

/// Menü ve çıkışta temizlik.
pub fn install_lifecycle(shell: Entity<Shell>, cx: &mut App) {
    cx.set_quit_mode(if cfg!(target_os = "macos") {
        QuitMode::Explicit
    } else {
        QuitMode::LastWindowClosed
    });
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus([Menu {
        name: "Venhall".into(),
        items: vec![MenuItem::action("Venhall'dan Çık", Quit)],
        disabled: false,
    }]);
    cx.on_app_quit(move |cx| {
        shell.update(cx, |shell, cx| shell.shutdown(cx));
        // Odadan ayrılma mesajı gidebilsin.
        cx.background_executor()
            .timer(std::time::Duration::from_millis(250))
    })
    .detach();
}
