//! Sunucu şeridi, kanal listesi, ses çubuğu, kullanıcı paneli ve üye listesi.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, MouseDownEvent, SharedString, div,
    px,
};
use venhall_client::types::{ChannelType, Member, Role};

use crate::app::Shell;
use crate::format::{initials, upper_tr};
use crate::overlay::Overlay;
use crate::theme::*;
use crate::ui::*;
use crate::voice::{Participant, Status};

/// Kenar çubuğundaki bir ses katılımcısı.
struct VoiceRow {
    user: String,
    name: String,
    speaking: bool,
    mic_off: bool,
    server_muted: bool,
    deafened: bool,
    screen: bool,
}

impl Shell {
    pub fn render_rail(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let servers: Vec<(String, String)> = self
            .state
            .servers()
            .iter()
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        div()
            .id("rail")
            .w(RAIL_W)
            .flex_none()
            .overflow_y_scroll()
            .py_3()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .bg(c(BG_APP))
            .children(servers.into_iter().map(|(id, name)| {
                let active = self.server.as_deref() == Some(id.as_str());
                let unread = self.server_unread(&id);
                let target = id.clone();
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .justify_center()
                    .when(active || unread.count > 0, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(if active { 10. } else { 18. }))
                                .w(px(4.))
                                .h(px(if active { 24. } else { 8. }))
                                .rounded_r(R_XS)
                                .bg(c(FG)),
                        )
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("server-{id}")))
                            .size(px(44.))
                            .rounded(R_SRV)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(if active {
                                c(FILL)
                            } else {
                                gpui::Hsla::from(color_for(&id)).opacity(0.35)
                            })
                            .hover(|s| s.bg(c(FILL)))
                            .tooltip(tooltip(name.clone()))
                            .child(initials(&name))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_server(&target, window, cx)
                            })),
                    )
                    .when(unread.mentions > 0, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(8.))
                                .bottom(px(-2.))
                                .child(badge(unread.mentions)),
                        )
                    })
            }))
    }

    pub fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.clone().unwrap_or_default();
        let name = self
            .state
            .servers()
            .iter()
            .find(|s| s.id == server)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let channels: Vec<(String, String, ChannelType)> = self
            .state
            .visible_channels(&server)
            .into_iter()
            .map(|c| (c.id.clone(), c.name.clone(), c.kind))
            .collect();
        let mut list = div()
            .id("channels")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_2()
            .flex()
            .flex_col();
        for (kind, title) in [
            (ChannelType::Text, "Metin kanalları"),
            (ChannelType::Voice, "Ses kanalları"),
        ] {
            let group: Vec<_> = channels.iter().filter(|c| c.2 == kind).collect();
            if group.is_empty() {
                continue;
            }
            list = list.child(overline(upper_tr(title)).px_4().pt(px(14.)).pb(px(4.)));
            for (id, channel_name, kind) in group {
                list = list.child(self.channel_row(id, channel_name, *kind, cx));
                if *kind == ChannelType::Voice {
                    for row in self.voice_rows(&server, id) {
                        list = list.child(self.voice_row(row, id, cx));
                    }
                }
            }
        }
        div()
            .w(SIDE_W)
            .flex_none()
            .flex()
            .flex_col()
            .bg(c(BG_SIDE))
            .border_r_1()
            .border_color(a(LINE))
            .child(
                div()
                    .h(HEADER_H)
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(a(LINE))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().truncate().child(name)),
            )
            .child(list)
            .when(self.call.active(), |d| d.child(self.render_voice_bar(cx)))
            .child(self.render_user_panel(cx))
    }

    fn channel_row(
        &mut self,
        id: &str,
        name: &str,
        kind: ChannelType,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.channel().is_some_and(|c| c.id == id);
        let unread = self.unread.get(id).map(|(_, u)| *u).unwrap_or_default();
        let strong = active || unread.count > 0;
        let target = id.to_owned();
        div()
            .id(SharedString::from(format!("channel-{id}")))
            .h(ROW)
            .flex_none()
            .mx_2()
            .my(px(1.))
            .px_2()
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(R_SM)
            .cursor_pointer()
            .text_color(if strong { c(FG) } else { c(FG_3) })
            .when(unread.count > 0, |d| d.font_weight(FontWeight::SEMIBOLD))
            .when(active, |d| d.bg(a(SEL)))
            .hover(|s| s.bg(a(SEL)))
            .child(icon(
                if kind == ChannelType::Voice {
                    "volume-2"
                } else {
                    "hash"
                },
                18.,
                c(FG_3),
            ))
            .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
            .when(unread.mentions > 0, |d| d.child(badge(unread.mentions)))
            .on_click(cx.listener(move |this, _, window, cx| {
                if kind == ChannelType::Voice {
                    this.join_voice(&target, window, cx);
                } else {
                    this.select_channel(&target, window, cx);
                }
            }))
            .into_any_element()
    }

    fn voice_rows(&self, server: &str, channel: &str) -> Vec<VoiceRow> {
        // Bağlı olunan odada canlı durum, diğerlerinde sunucunun bildirdiği liste.
        if self.call.channel_id() == Some(channel) && !self.call.participants.is_empty() {
            return self
                .call
                .participants
                .iter()
                .map(|p| {
                    let (mic_off, deafened) = if p.is_local {
                        (!self.call.mic_on(), self.call.deafened())
                    } else {
                        (p.muted, p.deafened)
                    };
                    VoiceRow {
                        user: p.identity.clone(),
                        name: self.participant_name(p),
                        speaking: self.call.speaking.contains(&p.identity),
                        mic_off,
                        server_muted: p.server_muted,
                        deafened,
                        screen: p.screen,
                    }
                })
                .collect();
        }
        self.state
            .voice_participants(server, channel)
            .iter()
            .map(|p| VoiceRow {
                user: p.user_id.clone(),
                name: self.author_name(&p.user_id, "Konuk"),
                speaking: false,
                mic_off: false,
                server_muted: p.server_muted,
                deafened: false,
                screen: false,
            })
            .collect()
    }

    pub fn participant_name(&self, p: &Participant) -> String {
        self.author_name(&p.identity, &p.name)
    }

    pub fn avatar_of(
        &mut self,
        user: &str,
        cx: &mut Context<Self>,
    ) -> Option<std::sync::Arc<gpui::RenderImage>> {
        let url = self
            .server
            .as_deref()
            .and_then(|s| self.state.member(s, user))
            .and_then(|m| m.user.avatar_url.clone())
            .or_else(|| {
                self.call
                    .participants
                    .iter()
                    .find(|p| p.identity == user)
                    .and_then(|p| p.avatar_url.clone())
            })?;
        self.image(&url, cx)
    }

    fn voice_row(&mut self, row: VoiceRow, channel: &str, cx: &mut Context<Self>) -> AnyElement {
        let image = self.avatar_of(&row.user, cx);
        let style = AvatarStyle {
            speaking: row.speaking,
            presence: None,
        };
        let user = row.user.clone();
        let mic = if row.server_muted {
            Some(("mic-off", c(DANGER)))
        } else {
            row.mic_off.then(|| ("mic-off", c(FG_3)))
        };
        div()
            .id(SharedString::from(format!("vu-{channel}-{}", row.user)))
            .h(px(28.))
            .flex_none()
            .ml(px(34.))
            .mr_2()
            .px_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded(R_SM)
            .hover(|s| s.bg(a(HOVER)))
            .text_size(px(13.))
            .text_color(if row.speaking { c(FG) } else { c(FG_2) })
            .child(avatar(&row.user, &row.name, image, 20., style))
            .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
            .when(row.screen, |d| {
                d.child(icon("screen-share", 14., c(ACCENT_INK)))
            })
            .when_some(mic, |d, (name, color)| d.child(icon(name, 14., color)))
            .when(row.deafened, |d| {
                d.child(icon("headphone-off", 14., c(FG_3)))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if user != this.my_id() {
                        this.open_menu(
                            Overlay::User {
                                user: user.clone(),
                                at: event.position,
                            },
                            cx,
                        );
                    }
                }),
            )
            .into_any_element()
    }

    fn render_voice_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (label, color) = match self.call.status {
            Status::Connected => ("Ses bağlantısı kuruldu", ONLINE),
            Status::Reconnecting => ("Yeniden bağlanılıyor…", IDLE),
            _ => ("Bağlanılıyor…", IDLE),
        };
        let place = self
            .call
            .channel
            .as_ref()
            .and_then(|(server, channel)| {
                let detail = self.state.server(server)?;
                let channel = detail.channels.iter().find(|c| &c.id == channel)?;
                Some(format!("{} · {}", channel.name, detail.name))
            })
            .unwrap_or_default();
        let local = self.call.local();
        let camera = local.is_some_and(|p| p.camera);
        let screen = local.is_some_and(|p| p.screen);
        let target = self.call.channel.clone();
        let toggle = |id: &'static str, name: &str, text: &'static str, on: bool| {
            icon_button(id, name, text)
                .flex_1()
                .bg(if on { a(ACCENT_SOFT) } else { c(BG_RAISE) })
        };
        div()
            .flex_none()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(a(LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("call-place")
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(c(FG_3))
                                    .child(place),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some((server, channel)) = &target {
                                    this.close_settings(cx);
                                    this.select_server(server, window, cx);
                                    this.select_channel(channel, window, cx);
                                }
                            })),
                    )
                    .child(
                        icon_button("leave", "phone-off", "Bağlantıyı kes")
                            .bg(a(DANGER_SOFT))
                            .on_click(cx.listener(|this, _, _, cx| this.leave_voice(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        toggle(
                            "camera",
                            if camera { "video" } else { "video-off" },
                            if camera {
                                "Kamerayı kapat"
                            } else {
                                "Kamerayı aç"
                            },
                            camera,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_camera(cx))),
                    )
                    .child(
                        toggle(
                            "screen",
                            "screen-share",
                            if screen {
                                "Paylaşımı durdur"
                            } else {
                                "Ekranını paylaş"
                            },
                            screen,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_screen(cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_user_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let id = self.my_id();
        let name = self.me().map(|m| m.name.clone()).unwrap_or_default();
        let username = self
            .me()
            .and_then(|m| m.username.clone())
            .map(|u| format!("@{u}"))
            .unwrap_or_default();
        let url = self.me().and_then(|m| m.avatar_url.clone());
        let image = url.and_then(|u| self.image(&u, cx));
        let speaking = self.call.speaking.contains(&id);
        let server_muted = self.call.server_muted();
        let mic_on = self.call.mic_on();
        let muted = !mic_on || server_muted;
        let alert = self.mic_alert();
        let deafened = self.call.deafened();
        let mic_label = if server_muted {
            "Bir moderatör seni sunucuda susturdu"
        } else if muted {
            "Mikrofonu aç"
        } else {
            "Mikrofonu kapat"
        };
        div()
            .h(px(56.))
            .flex_none()
            .px_2()
            .flex()
            .items_center()
            .gap(px(2.))
            .bg(c(BG_APP))
            .border_t_1()
            .border_color(a(LINE))
            .child(avatar(
                &id,
                &name,
                image,
                32.,
                AvatarStyle {
                    speaking,
                    presence: Some((self.online, BG_APP)),
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ml_2()
                    .line_height(px(16.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(c(FG_3))
                            .child(username),
                    ),
            )
            .child(
                icon_button("mute", if muted { "mic-off" } else { "mic" }, mic_label)
                    .when(alert, |d| d.bg(a(DANGER_SOFT)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
            )
            .child(
                icon_button(
                    "deafen",
                    if deafened {
                        "headphone-off"
                    } else {
                        "headphones"
                    },
                    if deafened {
                        "Sağırlaştırmayı kaldır"
                    } else {
                        "Sağırlaştır"
                    },
                )
                .when(deafened, |d| d.bg(a(DANGER_SOFT)))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_deafen(cx))),
            )
            .child(
                icon_button("settings", "settings", "Ses ve görüntü ayarları")
                    .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
            .into_any_element()
    }

    pub fn render_members(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.clone().unwrap_or_default();
        let groups = self.state.member_groups(&server);
        let online: Vec<Member> = groups.online.into_iter().cloned().collect();
        let offline: Vec<Member> = groups.offline.into_iter().cloned().collect();
        let mut list = div()
            .id("members")
            .w(MEMBERS_W)
            .flex_none()
            .overflow_y_scroll()
            .px_2()
            .pb_3()
            .flex()
            .flex_col()
            .bg(c(BG_SIDE))
            .border_l_1()
            .border_color(a(LINE));
        for (members, title, is_online) in
            [(online, "Çevrimiçi", true), (offline, "Çevrimdışı", false)]
        {
            if members.is_empty() {
                continue;
            }
            list = list.child(
                overline(upper_tr(&format!("{title} — {}", members.len())))
                    .px_2()
                    .pt(px(14.))
                    .pb(px(4.)),
            );
            for member in members {
                let image = member
                    .user
                    .avatar_url
                    .as_deref()
                    .and_then(|u| self.image(u, cx));
                let role = match member.role {
                    Role::Owner => Some("Sahip"),
                    Role::Admin => Some("Yönetici"),
                    Role::Member | Role::Unknown => None,
                };
                list = list.child(
                    div()
                        .h(px(42.))
                        .flex_none()
                        .px_2()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .rounded(R_SM)
                        .hover(|s| s.bg(a(HOVER)))
                        .when(!is_online, |d| d.opacity(0.5))
                        .child(avatar(
                            &member.user.id,
                            member.display_name(),
                            image,
                            32.,
                            AvatarStyle {
                                speaking: false,
                                presence: Some((is_online, BG_SIDE)),
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(member.display_name().to_owned()),
                        )
                        .when_some(role, |d, role| {
                            d.child(div().text_size(px(11.)).text_color(c(FG_3)).child(role))
                        }),
                );
            }
        }
        list
    }
}
