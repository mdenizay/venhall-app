//! Ana pencere düzeni: sunucu şeridi, kanal kenar çubuğu, başlık ve içerik.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, Window, div, px};
use venhall_client::types::ChannelType;

use crate::app::Shell;
use crate::theme::*;
use crate::ui::*;

impl Shell {
    pub fn render_main(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Oda kapanınca tam ekran da kapanır.
        if !self.call.fullscreen && self.call.window_fullscreened {
            self.call.window_fullscreened = false;
            window.toggle_fullscreen();
        }
        if self.call.fullscreen {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.render_voice_view(cx))
                .into_any_element();
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(self.render_rail(cx))
            .child(self.render_sidebar(cx))
            .child(self.render_content(cx))
            .into_any_element()
    }

    fn render_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let channel = self
            .channel()
            .map(|c| (c.name.clone(), c.kind, c.id.clone()));
        let text = channel.as_ref().is_some_and(|c| c.1 == ChannelType::Text);
        let header = channel.as_ref().map(|(name, kind, _)| {
            div()
                .h(HEADER_H)
                .flex_none()
                .px_4()
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(a(LINE))
                .child(icon(
                    if *kind == ChannelType::Voice {
                        "volume-2"
                    } else {
                        "hash"
                    },
                    18.,
                    c(FG_3),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(SharedString::from(name.clone())),
                )
                .when(!self.online, |d| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(c(IDLE))
                            .child("Bağlantı bekleniyor…"),
                    )
                })
                .when(text, |d| {
                    d.child(
                        icon_button("toggle-members", "users", "Üye listesi")
                            .when(self.show_members, |b| b.bg(a(SEL)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_members = !this.show_members;
                                cx.notify();
                            })),
                    )
                })
        });
        let body = match &channel {
            Some((_, ChannelType::Text, _)) => self.render_chat(cx),
            Some(_) => self.render_voice_view(cx),
            None if !self.ready => empty_state("loader", "Yükleniyor…", "").into_any_element(),
            None if self.state.servers().is_empty() => empty_state(
                "users",
                "Henüz bir sunucuda değilsin",
                "Davet bağlantısıyla web uygulamasından bir sunucuya katıl.",
            )
            .into_any_element(),
            None => empty_state("hash", "Kanal yok", "Bu sunucuda gösterilecek kanal yok.")
                .into_any_element(),
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(c(BG_MAIN))
            .children(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().flex_1().min_w_0().flex().flex_col().child(body))
                    .when(text && self.show_members, |d| {
                        d.child(self.render_members(cx))
                    }),
            )
            .into_any_element()
    }
}
