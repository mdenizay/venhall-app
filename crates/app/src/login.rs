//! Giriş ekranı: tek düğme, bekleme durumu ve hata metni.

use gpui::prelude::*;
use gpui::{Context, FontWeight, IntoElement, div, px, svg};

use crate::app::{Phase, Shell};
use crate::theme::*;
use crate::ui::*;

impl Shell {
    pub fn render_login(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (waiting, error) = match &self.phase {
            Phase::Login { waiting, error } => (*waiting, error.clone()),
            _ => (false, None),
        };
        let mut card = div()
            .w(px(360.))
            .p_8()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .rounded(R_XL)
            .bg(c(BG_SIDE))
            .border_1()
            .border_color(a(LINE))
            .child(svg().path("logo.svg").size(px(44.)).text_color(c(ACCENT)))
            .child(
                div()
                    .text_size(px(24.))
                    .line_height(px(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Venhall"),
            );
        card = if waiting {
            card.child(
                div()
                    .text_center()
                    .text_color(c(FG_2))
                    .child("Tarayıcıda girişini onayla. Onaylayınca buraya döneceksin."),
            )
            .child(
                button("cancel-login", "Vazgeç", Kind::Secondary)
                    .w_full()
                    .mt_3()
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_login(cx))),
            )
        } else {
            card.child(
                div()
                    .text_center()
                    .text_color(c(FG_2))
                    .child("Arkadaşlarınla sesli sohbet."),
            )
            .child(
                button("login", "Tarayıcıyla giriş yap", Kind::Primary)
                    .w_full()
                    .h(px(42.))
                    .mt_3()
                    .on_click(cx.listener(|this, _, window, cx| this.start_login(window, cx))),
            )
        };
        if let Some(error) = error {
            card = card.child(
                div()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(R_MD)
                    .bg(a(DANGER_SOFT))
                    .text_size(px(13.))
                    .text_color(c(DANGER))
                    .child(error),
            );
        }
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }
}
