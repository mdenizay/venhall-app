//! Açılır katmanlar: kullanıcı menüsü, tepki ve GIF seçici, ekran seçici, silme onayı.

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Context, Entity, FontWeight, MouseButton, ObjectFit, Pixels, Point,
    SharedString, Subscription, Task, Window, anchored, canvas, div, img, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use venhall_client::types::{Gif, VoiceAction};

use crate::app::Shell;
use crate::call::Sources;
use crate::settings::UserAudio;
use crate::theme::*;
use crate::ui::*;
use crate::video_view;
use crate::voice::{Picture, ScreenSource, ScreenSourceId};
use crate::voice_rules;

pub const EMOJI: [&str; 12] = [
    "👍", "❤️", "😂", "😮", "😢", "🙏", "🔥", "🎉", "👀", "✅", "❌", "💯",
];

pub enum Overlay {
    User { user: String, at: Point<Pixels> },
    Reactions { message: String, at: Point<Pixels> },
    Gifs(Gifs),
    Screens,
    ConfirmDelete { message: String },
}

pub struct Gifs {
    pub input: Entity<InputState>,
    pub results: Option<Vec<Gif>>,
    pub failed: Option<String>,
    search: Option<Task<()>>,
    _subscription: Subscription,
}

impl Shell {
    pub fn open_gifs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (input, subscription) = self.input("GIF ara", window, cx, |this, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_gifs(true, window, cx);
            }
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        self.overlay = Some(Overlay::Gifs(Gifs {
            input,
            results: None,
            failed: None,
            search: None,
            _subscription: subscription,
        }));
        self.search_gifs(false, window, cx);
        cx.notify();
    }

    /// Yazarken her tuşta istek atmamak için kısa bekleme.
    fn search_gifs(&mut self, debounce: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Gifs(gifs)) = &mut self.overlay else {
            return;
        };
        let input = gifs.input.clone();
        gifs.search = Some(cx.spawn_in(window, async move |this, cx| {
            if debounce {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
            }
            let Ok(task) = this.update(cx, |this, cx| {
                let query = input.read(cx).value().to_string();
                this.backend.gifs(&query)
            }) else {
                return;
            };
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Overlay::Gifs(gifs)) = &mut this.overlay {
                    match result {
                        Ok(found) => {
                            gifs.results = Some(found.unwrap_or_default());
                            gifs.failed = None;
                        }
                        Err(error) => gifs.failed = Some(error),
                    }
                    cx.notify();
                }
            });
        }));
    }

    pub fn send_gif(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(cx);
        let Some(channel) = self.open_text_channel() else {
            return;
        };
        if !venhall_client::content::is_gif_url(url) {
            return;
        }
        let reply_to = self.chat.reply.take().map(|r| r.id);
        self.submit(&channel, url.to_owned(), reply_to, window, cx);
    }

    pub fn render_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (body, modal): (AnyElement, bool) = match self.overlay.as_ref()? {
            Overlay::User { user, at } => {
                let (user, at) = (user.clone(), *at);
                (place(at, self.user_menu(user, cx)), false)
            }
            Overlay::Reactions { message, at } => {
                let (message, at) = (message.clone(), *at);
                (place(at, self.reaction_picker(message, cx)), false)
            }
            Overlay::Gifs(_) => (self.gif_picker(window, cx), false),
            Overlay::Screens => (center(self.screen_picker(cx)), true),
            Overlay::ConfirmDelete { message } => {
                let message = message.clone();
                (center(self.confirm_delete(message, cx)), true)
            }
        };
        Some(
            div()
                .id("backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .when(modal, |d| d.bg(a(OVERLAY)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.close_overlay(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| this.close_overlay(cx)),
                )
                .child(body)
                .into_any_element(),
        )
    }

    fn user_menu(&mut self, user: String, cx: &mut Context<Self>) -> AnyElement {
        let server = self.server.clone().unwrap_or_default();
        let person = self.call.participants.iter().find(|p| p.identity == user);
        let in_call = person.is_some();
        let call_channel = self.call.channel_id().map(str::to_owned);
        let channel = call_channel.clone().or_else(|| {
            let detail = self.state.server(&server)?;
            detail
                .voice
                .iter()
                .find(|(_, list)| list.iter().any(|p| p.user_id == user))
                .map(|(id, _)| id.clone())
        });
        let server_muted = person.map_or_else(
            || {
                channel.as_deref().is_some_and(|c| {
                    self.state
                        .voice_participants(&server, c)
                        .iter()
                        .any(|p| p.user_id == user && p.server_muted)
                })
            },
            |p| p.server_muted,
        );
        let fallback = person.map_or("Konuk".to_owned(), |p| p.name.clone());
        let name = self.author_name(&user, &fallback);
        let my_rank = self.state.server(&server).map_or(0, |s| s.my_role.rank());
        let their_rank = self
            .state
            .member(&server, &user)
            .map_or(0, |m| m.role.rank());
        let can_moderate = my_rank > 0 && my_rank > their_rank;
        let audio = self.settings.users.get(&user).copied().unwrap_or_default();

        let mut body = menu(px(224.)).child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        );
        if in_call {
            let target = user.clone();
            let target_mute = user.clone();
            body = body
                .child(
                    div()
                        .px_2()
                        .pt_1()
                        .flex()
                        .justify_between()
                        .text_size(px(12.))
                        .text_color(c(FG_3))
                        .child("Kullanıcı ses düzeyi")
                        .child(format!("%{}", (audio.volume * 100.).round())),
                )
                .child(div().px_2().pb_1().child(slider(
                    "volume",
                    audio.volume / 2.,
                    cx.listener(move |this, fraction: &f32, _, cx| {
                        // %5'lik adımlar
                        let volume = (fraction * 40.).round() / 20.;
                        let audio = this
                            .settings
                            .users
                            .get(&target)
                            .copied()
                            .unwrap_or_default();
                        if audio.volume != volume {
                            this.set_user_audio(&target, UserAudio { volume, ..audio }, cx);
                        }
                    }),
                )))
                .child(
                    div()
                        .id("local-mute")
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(32.))
                        .px_2()
                        .rounded(R_SM)
                        .cursor_pointer()
                        .hover(|s| s.bg(a(SEL)))
                        .text_size(px(13.5))
                        .child("Benim için sustur")
                        .child(checkbox(audio.muted))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let muted = !audio.muted;
                            this.set_user_audio(&target_mute, UserAudio { muted, ..audio }, cx);
                        })),
                );
        }
        if let (true, Some(channel)) = (can_moderate, channel) {
            let (mute_channel, mute_user) = (channel.clone(), user.clone());
            let action = if server_muted {
                VoiceAction::Unmute
            } else {
                VoiceAction::Mute
            };
            body = body
                .child(separator())
                .child(
                    menu_item(
                        "server-mute",
                        if server_muted { "mic" } else { "mic-off" },
                        if server_muted {
                            "Susturmayı kaldır"
                        } else {
                            "Sunucuda sustur"
                        },
                        false,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_overlay(cx);
                        this.moderate(&mute_channel, &mute_user, action, window, cx);
                    })),
                )
                .child(
                    menu_item("disconnect", "phone-off", "Kanaldan çıkar", true).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.close_overlay(cx);
                            this.moderate(&channel, &user, VoiceAction::Disconnect, window, cx);
                        }),
                    ),
                );
        } else if !in_call {
            body = body.child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(12.))
                    .text_color(c(FG_3))
                    .child("Ses ayarları için aynı kanala katıl."),
            );
        }
        solid(body)
    }

    fn reaction_picker(&mut self, message: String, cx: &mut Context<Self>) -> AnyElement {
        let mut grid = menu(px(224.)).flex_row().flex_wrap();
        for (i, emoji) in EMOJI.into_iter().enumerate() {
            let message = message.clone();
            grid = grid.child(
                div()
                    .id(("emoji", i))
                    .size(px(35.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(R_SM)
                    .cursor_pointer()
                    .hover(|s| s.bg(a(SEL)))
                    .text_size(px(18.))
                    .child(emoji)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_overlay(cx);
                        this.toggle_reaction(&message, emoji, window, cx);
                    })),
            );
        }
        solid(grid)
    }

    fn gif_picker(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(Overlay::Gifs(gifs)) = &self.overlay else {
            return div().into_any_element();
        };
        let input = gifs.input.clone();
        let failed = gifs.failed.clone();
        let results = gifs.results.clone();
        let content: AnyElement = match (failed, results) {
            (Some(error), _) => {
                empty_state("triangle-alert", "GIF alınamadı", &error).into_any_element()
            }
            (None, None) => empty_state("loader", "Aranıyor…", "").into_any_element(),
            (None, Some(list)) if list.is_empty() => {
                empty_state("search", "Sonuç yok", "").into_any_element()
            }
            (None, Some(list)) => {
                let mut columns = [div().flex_1(), div().flex_1()]
                    .map(|d| d.min_w_0().flex().flex_col().gap(px(6.)));
                let mut heights = [0f32; 2];
                for (i, gif) in list.into_iter().take(24).enumerate() {
                    let column = usize::from(heights[1] < heights[0]);
                    let height = 178. * gif.height as f32 / gif.width.max(1) as f32;
                    let height = height.clamp(60., 220.);
                    heights[column] += height;
                    let image = self.image(&gif.preview_url, cx);
                    let url = gif.url.clone();
                    let cell = div()
                        .id(("gif", i))
                        .h(px(height))
                        .w_full()
                        .rounded(R_SM)
                        .overflow_hidden()
                        .cursor_pointer()
                        .bg(c(BG_RAISE))
                        .when_some(image, |d, image| {
                            d.child(
                                img(image)
                                    .size_full()
                                    .rounded(R_SM)
                                    .object_fit(ObjectFit::Cover),
                            )
                        })
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.send_gif(&url, window, cx)),
                        );
                    let [left, right] = columns;
                    columns = if column == 0 {
                        [left.child(cell), right]
                    } else {
                        [left, right.child(cell)]
                    };
                }
                div()
                    .id("gif-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().flex().gap(px(6.)).children(columns))
                    .into_any_element()
            }
        };
        let body = menu(px(380.))
            .h(px(420.))
            .gap_2()
            .child(Input::new(&input))
            .child(div().flex_1().min_h_0().flex().flex_col().child(content))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(c(FG_3))
                    .child("GIPHY ile"),
            );
        div()
            .absolute()
            .right(px(16.))
            .bottom(px(72.))
            .child(solid(body))
            .into_any_element()
    }

    fn screen_picker(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div()
            .id("sources")
            .max_h(px(360.))
            .overflow_y_scroll()
            .flex()
            .flex_col();
        let note = |text: String| {
            div()
                .py_4()
                .text_color(c(FG_3))
                .child(text)
                .into_any_element()
        };
        let body: AnyElement = match &self.call.sources {
            Sources::Loading => note("Ekranlar ve pencereler listeleniyor…".into()),
            Sources::Failed(error) => {
                let url = voice_rules::settings_url(error);
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded(R_MD)
                    .bg(a(IDLE_SOFT))
                    .text_size(px(13.))
                    .child(voice_rules::error_text(error))
                    .when_some(url, |d, url| {
                        d.child(
                            div().flex().child(
                                button("screen-settings", "Ayarları aç", Kind::Secondary)
                                    .on_click(move |_, _, cx| cx.open_url(url)),
                            ),
                        )
                    })
                    .into_any_element()
            }
            Sources::Ready(sources) if sources.is_empty() => {
                note("Paylaşılabilecek ekran ya da pencere bulunamadı.".into())
            }
            Sources::Ready(sources) => {
                for (window_group, title) in [(false, "EKRANLAR"), (true, "PENCERELER")] {
                    let group: Vec<_> = sources
                        .iter()
                        .filter(|s| matches!(s.id, ScreenSourceId::Window(_)) == window_group)
                        .collect();
                    if group.is_empty() {
                        continue;
                    }
                    list = list.child(overline(title).px_2().pt_2().pb_1());
                    for (index, source) in group.into_iter().enumerate() {
                        list = list.child(self.source_row(source, index, cx));
                    }
                }
                list.into_any_element()
            }
        };
        let body = menu(px(440.))
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Ekranını paylaş"),
            )
            .child(body)
            .child(
                div().flex().justify_end().child(
                    button("cancel-screen", "Vazgeç", Kind::Secondary)
                        .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx))),
                ),
            );
        solid(body)
    }

    fn source_row(
        &self,
        source: &ScreenSource,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = source.id;
        let window = matches!(id, ScreenSourceId::Window(_));
        let title = match (source.title.trim(), &source.app) {
            ("", Some(app)) => app.clone(),
            ("", None) if window => format!("Pencere {}", index + 1),
            ("", None) => format!("Ekran {}", index + 1),
            (title, _) => title.to_owned(),
        };
        // Küçük resim yoksa (Windows, eski macOS) simge yeter.
        let preview: AnyElement = match self.call.thumbnails.get(&id) {
            Some(picture) => thumbnail(picture.clone()),
            None => {
                icon(if window { "app-window" } else { "monitor" }, 16., c(FG_3)).into_any_element()
            }
        };
        div()
            .id(SharedString::from(format!("source-{id}")))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(R_SM)
            .cursor_pointer()
            .hover(|d| d.bg(a(HOVER)))
            .child(
                div()
                    .w(px(64.))
                    .h(px(40.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(preview),
            )
            .child(div().flex_1().min_w_0().truncate().child(title))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.voice.start_screen(id);
                this.close_overlay(cx);
            }))
            .into_any_element()
    }

    fn confirm_delete(&mut self, message: String, cx: &mut Context<Self>) -> AnyElement {
        let body = menu(px(400.))
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Mesaj silinsin mi?"),
            )
            .child(div().text_color(c(FG_2)).child("Bu işlem geri alınamaz."))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("keep", "Vazgeç", Kind::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx))),
                    )
                    .child(button("delete", "Sil", Kind::Danger).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.close_overlay(cx);
                            this.delete_message(&message, window, cx);
                        },
                    ))),
            );
        solid(body)
    }
}

/// İçeriğe tıklamak arka plandaki kapatmayı tetiklemesin.
fn solid(content: gpui::Div) -> AnyElement {
    content
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .into_any_element()
}

fn place(at: Point<Pixels>, content: AnyElement) -> AnyElement {
    anchored()
        .anchor(Anchor::TopLeft)
        .position(at)
        .snap_to_window_with_margin(px(8.))
        .child(content)
        .into_any_element()
}

fn center(content: AnyElement) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(content)
        .into_any_element()
}

/// Kaynak listesindeki küçük resim; 64×40 alana sığdırılır.
fn thumbnail(picture: Picture) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| video_view::paint(bounds, &picture, false, None, window),
    )
    .size_full()
    .into_any_element()
}
