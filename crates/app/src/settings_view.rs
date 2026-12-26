//! Ayarlar: cihazlar, gürültü filtresi, konuşma kipi, kısayollar ve hesap.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, KeyDownEvent, SharedString, Window, div, px,
    relative,
};

use crate::app::Shell;
use crate::hotkeys::{self, Action};
use crate::settings::{InputMode, NoiseFilter, Shortcuts};
use crate::theme::*;
use crate::ui::*;
use crate::voice::AudioDevice;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Voice,
    Shortcuts,
    Account,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Select {
    Input,
    Output,
    Camera,
}

pub struct SettingsUi {
    pub tab: Tab,
    pub open: Option<Select>,
    pub recording: Option<Action>,
    focus: FocusHandle,
}

impl Shell {
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase != crate::app::Phase::Main || self.settings_ui.is_some() {
            return;
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.overlay = None;
        self.settings_ui = Some(SettingsUi {
            tab: Tab::default(),
            open: None,
            recording: None,
            focus,
        });
        self.load_cameras(cx);
        // Düzey ölçeri için; kapanınca durur.
        self.voice.set_mic_test(true);
        self.sync_video(cx);
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.stop_recording(cx);
        if self.settings_ui.take().is_some() {
            self.voice.set_mic_test(false);
            cx.notify();
        }
    }

    pub fn record_shortcut(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ui) = &mut self.settings_ui else {
            return;
        };
        ui.recording = Some(action);
        ui.focus.focus(window, cx);
        // Kayıt sırasında mevcut kısayollar tuşu yutmasın.
        if let Some(hotkeys) = &mut self.hotkeys {
            hotkeys.clear();
        }
        // Tuş bırakma olayı artık gelmeyebilir.
        self.ptt.reset();
        self.apply_mic();
        cx.notify();
    }

    /// Kayıt sürüyorsa bırakır ve `true` döndürür.
    pub fn stop_recording(&mut self, cx: &mut Context<Self>) -> bool {
        let active = self
            .settings_ui
            .as_mut()
            .and_then(|ui| ui.recording.take())
            .is_some();
        if active {
            self.register_hotkeys(cx);
            cx.notify();
        }
        active
    }

    pub fn set_shortcut(
        &mut self,
        action: Action,
        binding: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let s = &mut self.settings.shortcuts;
        // Aynı tuş iki eyleme bağlanmaz.
        if binding.is_some() {
            for slot in [&mut s.mute, &mut s.deafen, &mut s.push_to_talk] {
                if *slot == binding {
                    *slot = None;
                }
            }
        }
        match action {
            Action::Mute => s.mute = binding,
            Action::Deafen => s.deafen = binding,
            Action::PushToTalk => s.push_to_talk = binding,
        }
        if !self.stop_recording(cx) {
            self.register_hotkeys(cx);
        }
        self.save_settings(cx);
        cx.notify();
    }

    fn on_record_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(action) = self.settings_ui.as_ref().and_then(|ui| ui.recording) else {
            return;
        };
        cx.stop_propagation();
        let k = &event.keystroke;
        let m = k.modifiers;
        match hotkeys::binding_from(&k.key, m.control, m.alt, m.shift, m.platform) {
            Some(binding) => self.set_shortcut(action, Some(binding), cx),
            None => self.show_toast(
                "Harf ve sayılar için Ctrl, Alt ya da ⌘ ile birlikte bas.",
                cx,
            ),
        }
    }

    fn change_setting(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Self)) {
        f(self);
        self.apply_audio_settings();
        self.save_settings(cx);
        cx.notify();
    }

    /// Kamera açıkken seçim değişirse yeni aygıtla yeniden başlar.
    fn set_camera_device(&mut self, id: Option<String>) {
        if self.settings.camera_device == id {
            return;
        }
        if self.call.local().is_some_and(|p| p.camera) {
            self.voice.stop_camera();
            self.voice.start_camera(id.as_deref());
        }
        self.settings.camera_device = id;
    }

    pub fn render_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(ui) = &self.settings_ui else {
            return div().into_any_element();
        };
        let tab = ui.tab;
        let focus = ui.focus.clone();
        let nav = |id: &'static str, label: &'static str, icon_name: &str, target: Tab| {
            menu_item(id, icon_name, label, false)
                .h(px(36.))
                .when(tab == target, |d| d.bg(a(SEL)).text_color(c(FG)))
        };
        let content = match tab {
            Tab::Voice => self.voice_settings(cx),
            Tab::Shortcuts => self.shortcut_settings(cx),
            Tab::Account => self.account_settings(cx),
        };
        div()
            .id("settings-view")
            .track_focus(&focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.on_record_key(event, cx)))
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .top(px(if cfg!(target_os = "macos") { 36. } else { 0. }))
            .occlude()
            .flex()
            .bg(c(BG_MAIN))
            .child(
                div()
                    .w(px(280.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_4()
                    .bg(c(BG_SIDE))
                    .border_r_1()
                    .border_color(a(LINE))
                    .child(overline("AYARLAR").px_2().pb_2())
                    .child(
                        nav("tab-voice", "Ses ve görüntü", "mic", Tab::Voice)
                            .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Voice, cx))),
                    )
                    .child(
                        nav("tab-keys", "Kısayollar", "keyboard", Tab::Shortcuts).on_click(
                            cx.listener(|this, _, _, cx| this.set_tab(Tab::Shortcuts, cx)),
                        ),
                    )
                    .child(
                        nav("tab-account", "Hesap", "user", Tab::Account)
                            .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Account, cx))),
                    ),
            )
            .child(
                div()
                    .id(("settings-content", tab as usize))
                    .flex_1()
                    .min_w_0()
                    .overflow_y_scroll()
                    .px_8()
                    .py_6()
                    .child(
                        div()
                            .max_w(px(640.))
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(content),
                    ),
            )
            .child(div().absolute().top(px(16.)).right(px(16.)).child(
                icon_button("close-settings", "x", "Kapat (Esc)").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.close_settings(cx);
                        this.focus.focus(window, cx);
                        this.sync_video(cx);
                    },
                )),
            ))
            .into_any_element()
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.stop_recording(cx);
        if let Some(ui) = &mut self.settings_ui {
            ui.tab = tab;
            ui.open = None;
        }
        cx.notify();
    }

    fn device_select(
        &mut self,
        select: Select,
        label: &'static str,
        devices: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = match select {
            Select::Input => self.settings.input_device.clone(),
            Select::Output => self.settings.output_device.clone(),
            Select::Camera => self.settings.camera_device.clone(),
        };
        let shown = current
            .as_ref()
            .and_then(|id| devices.iter().find(|d| &d.0 == id))
            .map_or_else(|| "Sistem varsayılanı".to_owned(), |d| d.1.clone());
        let open = self.settings_ui.as_ref().and_then(|ui| ui.open) == Some(select);
        let key = label;
        let mut field = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(field_label(label))
            .child(
                div()
                    .id(key)
                    .h(px(38.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(R_MD)
                    .bg(c(BG_INPUT))
                    .border_1()
                    .border_color(if open { c(ACCENT) } else { a(LINE_STRONG) })
                    .cursor_pointer()
                    .child(div().flex_1().min_w_0().truncate().child(shown))
                    .child(icon("chevron-down", 16., c(FG_3)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ui) = &mut this.settings_ui {
                            ui.open = (ui.open != Some(select)).then_some(select);
                            cx.notify();
                        }
                    })),
            );
        if open {
            let mut options = menu(px(0.)).w_full().shadow_md();
            let all = std::iter::once((None, "Sistem varsayılanı".to_owned()))
                .chain(devices.into_iter().map(|(id, name)| (Some(id), name)));
            for (i, (id, name)) in all.enumerate() {
                let chosen = id == current;
                options = options.child(
                    menu_item(
                        SharedString::from(format!("{key}-{i}")),
                        if chosen { "check" } else { "minus" },
                        name,
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = id.clone();
                        this.change_setting(cx, move |this| {
                            match select {
                                Select::Input => this.settings.input_device = id,
                                Select::Output => this.settings.output_device = id,
                                Select::Camera => this.set_camera_device(id),
                            }
                            if let Some(ui) = &mut this.settings_ui {
                                ui.open = None;
                            }
                        });
                    })),
                );
            }
            field = field.child(options);
        }
        field.into_any_element()
    }

    fn voice_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let devices = self.call.devices.clone();
        let filter = self.settings.noise_filter;
        let sensitivity = self.settings.sensitivity;
        let mode = self.settings.input_mode;
        let echo = self.settings.echo_cancellation;
        let gain = self.settings.auto_gain;
        // Düşük düzeyler de görünsün diye karekök ölçeği.
        let level = self.call.mic_level.clamp(0., 1.).sqrt();
        let audio = |list: &[AudioDevice]| {
            list.iter()
                .map(|d| (d.id.clone(), d.name.clone()))
                .collect::<Vec<_>>()
        };
        let (inputs, outputs) = (audio(&devices.inputs), audio(&devices.outputs));
        let cameras = self
            .call
            .cameras
            .iter()
            .map(|d| (d.id.clone(), d.name.clone()))
            .collect();

        let mut filters = segmented();
        for option in NoiseFilter::ALL {
            filters = filters.child(
                segment(option.label(), option.label(), filter == option).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.change_setting(cx, |this| this.settings.noise_filter = option)
                    },
                )),
            );
        }
        let mut modes = segmented();
        for (option, label) in [
            (InputMode::Activity, "Ses etkinliği"),
            (InputMode::PushToTalk, "Bas-konuş"),
        ] {
            modes = modes.child(segment(label, label, mode == option).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.set_input_mode(option, cx);
                },
            )));
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(title("Ses ve görüntü"))
            .child(self.device_select(Select::Input, "Mikrofon", inputs, cx))
            .child(self.device_select(Select::Output, "Hoparlör", outputs, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field_label("Mikrofon testi"))
                    .child(
                        div()
                            .w_full()
                            .h(px(8.))
                            .rounded_full()
                            .bg(a(LINE_STRONG))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .w(relative(level))
                                    .bg(c(ONLINE)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field_label("Gürültü filtresi"))
                    .child(filters)
                    .when(filter == NoiseFilter::Strong, |d| {
                        d.child(
                            div()
                                .flex()
                                .justify_between()
                                .pt_1()
                                .text_size(px(12.))
                                .text_color(c(FG_3))
                                .child("Hassasiyet")
                                .child(format!("%{}", (sensitivity * 100.).round())),
                        )
                        .child(slider(
                            "sensitivity",
                            sensitivity,
                            cx.listener(|this, value: &f32, _, cx| {
                                let value = (value * 100.).round() / 100.;
                                if this.settings.sensitivity != value {
                                    this.change_setting(cx, |this| {
                                        this.settings.sensitivity = value
                                    });
                                }
                            }),
                        ))
                    }),
            )
            .child(
                setting_row(
                    "Yankı engelleme",
                    "Hoparlörden gelen sesin geri gitmesini önler.",
                )
                .child(switch("echo", echo).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.change_setting(cx, |this| {
                            this.settings.echo_cancellation = !this.settings.echo_cancellation
                        })
                    },
                ))),
            )
            .child(
                setting_row(
                    "Otomatik kazanç",
                    "Sesinin düzeyini kendiliğinden dengeler.",
                )
                .child(switch("agc", gain).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.change_setting(cx, |this| {
                            this.settings.auto_gain = !this.settings.auto_gain
                        })
                    },
                ))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field_label("Konuşma kipi"))
                    .child(modes),
            )
            .child(self.device_select(Select::Camera, "Kamera", cameras, cx))
            .into_any_element()
    }

    fn shortcut_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let recording = self.settings_ui.as_ref().and_then(|ui| ui.recording);
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title("Kısayollar"))
            .child(div().text_color(c(FG_3)).text_size(px(13.)).child(
                "Başka bir uygulama odaktayken de çalışır. Değiştirmek için kısayola tıkla, yeni tuşlara bas; Esc vazgeçer.",
            ));
        for (i, action) in Action::ALL.into_iter().enumerate() {
            let binding = action.binding(&self.settings).cloned();
            let hint = match action {
                Action::PushToTalk if self.settings.input_mode != InputMode::PushToTalk => {
                    "Yalnızca bas-konuş kipinde etkin."
                }
                Action::PushToTalk => "Basılı tuttuğun sürece mikrofon açılır.",
                _ => "",
            };
            let keys: AnyElement = if recording == Some(action) {
                div()
                    .text_color(c(ACCENT_INK))
                    .child("Tuşlara bas…")
                    .into_any_element()
            } else if let Some(binding) = &binding {
                div()
                    .flex()
                    .gap_1()
                    .children(hotkeys::display(binding).into_iter().map(|k| {
                        div()
                            .min_w(px(24.))
                            .h(px(24.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(R_XS)
                            .bg(c(BG_POP))
                            .border_1()
                            .border_color(a(LINE_STRONG))
                            .font_family(MONO)
                            .text_size(px(12.))
                            .child(k)
                    }))
                    .into_any_element()
            } else {
                div()
                    .text_color(c(FG_3))
                    .child("Atanmadı")
                    .into_any_element()
            };
            body = body.child(
                setting_row(action.label(), hint)
                    .child(
                        div()
                            .id(("record", i))
                            .h(px(36.))
                            .min_w(px(160.))
                            .px_3()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(R_MD)
                            .bg(c(BG_INPUT))
                            .border_1()
                            .border_color(if recording == Some(action) {
                                c(ACCENT)
                            } else {
                                a(LINE_STRONG)
                            })
                            .cursor_pointer()
                            .child(keys)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.record_shortcut(action, window, cx)
                            })),
                    )
                    .child(icon_button(("unbind", i), "x", "Kısayolu kaldır").on_click(
                        cx.listener(move |this, _, _, cx| this.set_shortcut(action, None, cx)),
                    )),
            );
        }
        body.child(div().pt_2().flex().child(
            button("reset-keys", "Varsayılanlara dön", Kind::Secondary).on_click(cx.listener(
                |this, _, _, cx| {
                    this.settings.shortcuts = Shortcuts::default();
                    if !this.stop_recording(cx) {
                        this.register_hotkeys(cx);
                    }
                    this.save_settings(cx);
                    cx.notify();
                },
            )),
        ))
        .into_any_element()
    }

    fn account_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.me().map(|m| m.name.clone()).unwrap_or_default();
        let username = self
            .me()
            .and_then(|m| m.username.clone())
            .map(|u| format!("@{u}"))
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(title("Hesap"))
            .child(setting_row(name, username).child(
                button("logout", "Çıkış yap", Kind::Danger).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.sign_out(None, window, cx);
                    },
                )),
            ))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(c(FG_3))
                    .child(concat!("Venhall ", env!("CARGO_PKG_VERSION"))),
            )
            .into_any_element()
    }
}

fn title(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(24.))
        .line_height(px(32.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn field_label(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(FG_2))
        .child(text)
}

fn setting_row(label: impl Into<SharedString>, hint: impl Into<SharedString>) -> gpui::Div {
    let hint: SharedString = hint.into();
    div().flex().items_center().gap_3().py_1().child(
        div()
            .flex_1()
            .min_w_0()
            .child(div().font_weight(FontWeight::MEDIUM).child(label.into()))
            .when(!hint.is_empty(), |d| {
                d.child(div().text_size(px(12.)).text_color(c(FG_3)).child(hint))
            }),
    )
}

fn segmented() -> gpui::Div {
    div()
        .flex()
        .gap(px(2.))
        .p(px(3.))
        .rounded(R_MD)
        .bg(c(BG_INPUT))
        .border_1()
        .border_color(a(LINE))
}

fn segment(id: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_1()
        .h(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(R_SM)
        .cursor_pointer()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if on { c(FG) } else { c(FG_3) })
        .when(on, |d| d.bg(c(BG_POP)))
        .child(label)
}
