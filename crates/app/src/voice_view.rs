//! Ses görünümü: katılımcı ve ekran kutucukları, sabitleme, tam ekran, alt kontroller.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, SharedString, div, px};

use crate::app::Shell;
use crate::call::Key;
use crate::overlay::Overlay;
use crate::settings::InputMode;
use crate::theme::*;
use crate::ui::*;
use crate::voice::{Participant, Status, VideoKind};

struct Tile {
    person: Participant,
    kind: VideoKind,
}

impl Tile {
    fn key(&self) -> Key {
        (self.person.identity.clone(), self.kind)
    }
}

/// Kutucuk sayısına göre sütun sayısı.
fn columns(count: usize) -> usize {
    match count {
        0 | 1 => 1,
        2..=4 => 2,
        5..=9 => 3,
        _ => 4,
    }
}

impl Shell {
    pub fn render_voice_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let channel = self.channel().map(|c| c.id.clone()).unwrap_or_default();
        if self.call.channel_id() != Some(channel.as_str()) {
            return self.render_voice_lobby(&channel, cx);
        }
        let mut tiles = Vec::new();
        for person in self.call.participants.iter().filter(|p| p.screen) {
            tiles.push(Tile {
                person: person.clone(),
                kind: VideoKind::Screen,
            });
        }
        for person in &self.call.participants {
            tiles.push(Tile {
                person: person.clone(),
                kind: VideoKind::Camera,
            });
        }
        let compact = tiles.len() > 9;

        let stage: AnyElement = if tiles.is_empty() {
            let title = match self.call.status {
                Status::Connected => "Odada kimse yok",
                _ => "Bağlanılıyor…",
            };
            empty_state("volume-2", title, "").into_any_element()
        } else if let Some(focus) = self.call.focus.clone() {
            let (main, rest): (Vec<Tile>, Vec<Tile>) =
                tiles.into_iter().partition(|t| t.key() == focus);
            let strip = !self.call.fullscreen && !rest.is_empty();
            let mut column = div().flex_1().min_h_0().flex().flex_col().gap_2();
            for tile in main {
                column = column.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(self.tile(tile, false, cx)),
                );
            }
            if strip {
                let mut row = div()
                    .id("strip")
                    .flex_none()
                    .h(px(112.))
                    .flex()
                    .justify_center()
                    .gap_2()
                    .overflow_x_scroll();
                for tile in rest {
                    row = row.child(
                        div()
                            .w(px(200.))
                            .h_full()
                            .flex_none()
                            .flex()
                            .child(self.tile(tile, true, cx)),
                    );
                }
                column = column.child(row);
            }
            column.into_any_element()
        } else {
            let cols = columns(tiles.len());
            let mut grid = div().flex_1().min_h_0().flex().flex_col().gap_2();
            let mut tiles = tiles.into_iter().peekable();
            while tiles.peek().is_some() {
                let mut row = div().flex_1().min_h_0().flex().gap_2();
                let mut used = 0;
                for tile in tiles.by_ref().take(cols) {
                    row = row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .child(self.tile(tile, compact, cx)),
                    );
                    used += 1;
                }
                // Son satırdaki kutucuklar aynı genişlikte kalsın.
                for _ in used..cols {
                    row = row.child(div().flex_1());
                }
                grid = grid.child(row);
            }
            grid.into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .bg(c(BG_MAIN))
            .child(stage)
            .child(self.render_controls(cx))
            .into_any_element()
    }

    fn render_voice_lobby(&mut self, channel: &str, cx: &mut Context<Self>) -> AnyElement {
        let server = self.server.clone().unwrap_or_default();
        let people: Vec<String> = self
            .state
            .voice_participants(&server, channel)
            .iter()
            .map(|p| p.user_id.clone())
            .collect();
        let mut faces = div().flex().gap_2().justify_center();
        for user in people.iter().take(8) {
            let name = self.author_name(user, "Konuk");
            let image = self.avatar_of(user, cx);
            faces = faces.child(avatar(user, &name, image, 40., AvatarStyle::default()));
        }
        let hint = match people.len() {
            0 => "Odada kimse yok. İlk sen ol.".to_owned(),
            n => format!("Odada {n} kişi var."),
        };
        let target = channel.to_owned();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(faces)
            .child(div().text_color(c(FG_2)).child(hint))
            .child(button("join", "Sese katıl", Kind::Primary).on_click(
                cx.listener(move |this, _, window, cx| this.join_voice(&target, window, cx)),
            ))
            .into_any_element()
    }

    fn tile(&mut self, tile: Tile, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let key = tile.key();
        let person = &tile.person;
        let screen = tile.kind == VideoKind::Screen;
        let mut name = self.participant_name(person);
        if person.is_local {
            name.push_str(" (sen)");
        }
        let speaking = !screen && self.call.speaking.contains(&person.identity);
        let focused = self.call.focus.as_ref() == Some(&key);
        let has_video = self.call.publishes(&key);
        let video = self.call.videos.get(&key).cloned();
        let ready = video.as_ref().is_some_and(|v| v.read(cx).has_picture());
        let deafened = if person.is_local {
            self.call.deafened()
        } else {
            person.deafened
        };
        let mic_off = if person.is_local {
            !self.call.mic_on()
        } else {
            person.muted
        };
        let server_muted = person.server_muted;
        let local_muted = self
            .settings
            .users
            .get(&person.identity)
            .is_some_and(|u| u.muted);
        let body: AnyElement = match video {
            Some(view) => {
                // Kamera kutucuğu doldurur; ekran, etiketin üstünde kalacak şekilde sığar.
                view.update(cx, |view, _| {
                    view.set_corners((!screen).then(|| (R_LG, c(BG_MAIN))));
                });
                let area = div().absolute().inset_0();
                let area = if screen {
                    area.p(px(6.)).pb(px(40.))
                } else {
                    area
                };
                let waiting = (!ready).then(|| {
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(c(FG_3))
                        .child("Görüntü bekleniyor…")
                });
                div()
                    .absolute()
                    .inset_0()
                    .child(area.child(view))
                    .children(waiting)
                    .into_any_element()
            }
            None if has_video => div()
                .text_color(c(FG_3))
                .child("Görüntü bekleniyor…")
                .into_any_element(),
            None => {
                let image = self.avatar_of(&person.identity, cx);
                let style = AvatarStyle {
                    speaking,
                    presence: None,
                };
                let size = if compact { 56. } else { 72. };
                // Alttaki isim etiketine yer bırakılır.
                div()
                    .pb(px(32.))
                    .child(avatar(&person.identity, &name, image, size, style))
                    .into_any_element()
            }
        };
        let label = div()
            .absolute()
            .left(px(8.))
            .bottom(px(8.))
            .max_w_full()
            .h(px(24.))
            .px_2()
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(R_SM)
            .bg(a(OVERLAY))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .when(screen, |d| {
                d.child(icon("screen-share", 14., c(ACCENT_INK)))
            })
            .child(div().truncate().child(if screen {
                format!("{name} · ekran")
            } else {
                name.clone()
            }))
            .when(!screen && mic_off, |d| {
                let color = if server_muted { c(DANGER) } else { c(FG_2) };
                d.child(icon("mic-off", 14., color))
            })
            .when(!screen && deafened, |d| {
                d.child(icon("headphone-off", 14., c(FG_2)))
            })
            .when(local_muted, |d| d.child(icon("volume-x", 14., c(DANGER))));

        let element_id = SharedString::from(format!("tile-{}-{screen}", person.identity));
        let group = element_id.clone();
        let remote = !person.is_local;
        let identity = person.identity.clone();
        let menu_identity = identity.clone();

        let mut actions = div()
            .absolute()
            .top(px(8.))
            .right(px(8.))
            .flex()
            .gap_1()
            .invisible()
            .group_hover(group.clone(), |s| s.visible());
        if has_video {
            let pin = key.clone();
            actions = actions.child(
                icon_button(
                    "pin",
                    if focused { "pin-off" } else { "pin" },
                    if focused {
                        "Sabitlemeyi kaldır"
                    } else {
                        "Sabitle"
                    },
                )
                .bg(a(OVERLAY))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let next = (!focused).then(|| pin.clone());
                    this.focus_video(next, window, cx);
                })),
            );
            let full = key.clone();
            let active = self.call.fullscreen;
            actions = actions.child(
                icon_button(
                    "fullscreen",
                    if active { "minimize" } else { "maximize" },
                    if active {
                        "Tam ekrandan çık (Esc)"
                    } else {
                        "Tam ekran"
                    },
                )
                .bg(a(OVERLAY))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.call.focus = Some(full.clone());
                    this.toggle_fullscreen(window, cx);
                })),
            );
        }
        if remote {
            actions = actions.child(
                icon_button("options", "ellipsis", "Kullanıcı seçenekleri")
                    .bg(a(OVERLAY))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_menu(
                            Overlay::User {
                                user: identity.clone(),
                                at: event.position(),
                            },
                            cx,
                        );
                    })),
            );
        }

        div()
            .id(element_id)
            .group(group)
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .rounded(R_LG)
            .bg(if screen { c(BG_APP) } else { c(BG_RAISE) })
            .child(body)
            .when(speaking, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(R_LG)
                        .border_2()
                        .border_color(c(ONLINE)),
                )
            })
            .child(label)
            .child(actions)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if remote {
                        this.open_menu(
                            Overlay::User {
                                user: menu_identity.clone(),
                                at: event.position,
                            },
                            cx,
                        );
                    }
                }),
            )
            .into_any_element()
    }

    /// Kapalı mikrofon dikkat çekmeli mi? Bas-konuşta tuş beklemek olağandır.
    pub fn mic_alert(&self) -> bool {
        !self.call.mic_on()
            && (self.settings.input_mode != InputMode::PushToTalk
                || self.call.intent.muted
                || self.call.deafened()
                || self.call.server_muted())
    }

    fn render_controls(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let local = self.call.local();
        let camera = local.is_some_and(|p| p.camera);
        let screen = local.is_some_and(|p| p.screen);
        let deafened = self.call.deafened();
        let push = self.settings.input_mode == InputMode::PushToTalk;
        let round = |id: &'static str, name: &str, label: &'static str, bg: gpui::Hsla| {
            icon_button(id, name, label)
                .size(px(42.))
                .rounded_full()
                .bg(bg)
        };
        let idle = c(BG_RAISE);
        let off = a(DANGER_SOFT);
        let mic_on = self.call.mic_on();
        let alert = self.mic_alert();
        let muted_in_push = push && self.call.intent.muted;
        let on = a(ACCENT_SOFT);
        div()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        round(
                            "c-mute",
                            if mic_on { "mic" } else { "mic-off" },
                            "Mikrofonu aç/kapat",
                            if alert { off } else { idle },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                    )
                    .child(
                        round(
                            "c-deafen",
                            if deafened {
                                "headphone-off"
                            } else {
                                "headphones"
                            },
                            "Sağırlaştır",
                            if deafened { off } else { idle },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_deafen(cx))),
                    )
                    .child(
                        round(
                            "c-camera",
                            if camera { "video" } else { "video-off" },
                            "Kamerayı aç/kapat",
                            if camera { on } else { idle },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_camera(cx))),
                    )
                    .child(
                        round(
                            "c-screen",
                            "screen-share",
                            "Ekran paylaşımı",
                            if screen { on } else { idle },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_screen(cx))),
                    )
                    .child(
                        round("c-leave", "phone-off", "Bağlantıyı kes", c(DANGER_FILL))
                            .child(
                                // Kırmızı zemin üstünde simge beyaz olsun.
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(c(DANGER_FILL))
                                    .child(icon("phone-off", 18., gpui::white())),
                            )
                            .relative()
                            .on_click(cx.listener(|this, _, _, cx| this.leave_voice(cx))),
                    ),
            )
            .when(push, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(FG_3))
                        .child(if muted_in_push {
                            "Susturdun: bas-konuş için önce mikrofonu aç."
                        } else {
                            "Bas-konuş açık: konuşmak için kısayolu basılı tut."
                        }),
                )
            })
            .into_any_element()
    }
}
