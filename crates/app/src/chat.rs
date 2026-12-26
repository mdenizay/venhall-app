//! Metin kanalı: geçmiş, gönderme, yanıt, düzenleme, silme, tepkiler ve sanallaştırılmış liste.

use std::collections::HashMap;

use chrono::NaiveDate;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, CursorStyle, Entity, FontStyle, FontWeight, HighlightStyle,
    InteractiveText, ListAlignment, ListState, ObjectFit, SharedString, StyledText, Subscription,
    UnderlineStyle, Window, div, img, list, px,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use venhall_client::api::OutgoingMessage;
use venhall_client::content::{MESSAGE_MAX, js_trim, utf16_len, validate_content};
use venhall_client::state::PendingStatus;
use venhall_client::types::{Message, MessageBody, Visibility};

use crate::app::{Shell, open_link};
use crate::format;
use crate::overlay::Overlay;
use crate::richtext::{SpanKind, spans};
use crate::theme::*;
use crate::ui::*;

pub use crate::richtext::mentions;

const PAGE: u32 = 50;
/// Sayaç bu uzunluktan sonra görünür.
const COUNTER_FROM: usize = MESSAGE_MAX - 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// Listenin başı: yükleniyor, daha eskisi var ya da kanalın başlangıcı.
    Top {
        loading: bool,
        more: bool,
    },
    Day(NaiveDate),
    Message {
        id: String,
        compact: bool,
    },
    Pending(u64),
}

pub struct Reply {
    pub id: String,
    pub name: String,
    pub text: String,
}

pub struct Editing {
    pub id: String,
    pub input: Entity<TextareaState>,
    _subscription: Subscription,
}

pub struct Chat {
    pub list: ListState,
    pub rows: Vec<Row>,
    pub composer: Entity<TextareaState>,
    pub channel: Option<String>,
    pub reply: Option<Reply>,
    pub editing: Option<Editing>,
    pub loading: bool,
    pub loading_older: bool,
    pub failed: Option<String>,
    drafts: HashMap<String, String>,
    _subscription: Option<Subscription>,
}

impl Chat {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });
        let subscription =
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => this.send_message(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            );
        let list = ListState::new(0, ListAlignment::Bottom, px(400.));
        // En alttayken yeni ve sonradan büyüyen satırları izle.
        list.set_follow_mode(gpui::FollowMode::Tail);
        let shell = cx.weak_entity();
        list.set_scroll_handler(move |event, window, cx| {
            if event.visible_range.start > 2 {
                return;
            }
            let shell = shell.clone();
            // Liste kaydırma sırasında kilitli; yükleme sonraki turda başlar.
            window.defer(cx, move |window, cx| {
                let _ = shell.update(cx, |this, cx| this.load_older(window, cx));
            });
        });
        Self {
            list,
            rows: Vec::new(),
            composer,
            channel: None,
            reply: None,
            editing: None,
            loading: false,
            loading_older: false,
            failed: None,
            drafts: HashMap::new(),
            _subscription: Some(subscription),
        }
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Shell>) {
        self.channel = None;
        self.rows.clear();
        self.list.reset(0);
        self.reply = None;
        self.editing = None;
        self.drafts.clear();
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
    }
}

fn build_rows(shell: &Shell, channel: &str) -> Vec<Row> {
    let Some(feed) = shell.state.feed(channel) else {
        return Vec::new();
    };
    if !feed.loaded {
        return Vec::new();
    }
    let mut rows = vec![Row::Top {
        loading: shell.chat.loading_older,
        more: feed.has_more,
    }];
    let mut previous: Option<&Message> = None;
    let mut day = None;
    for m in &feed.messages {
        let date = format::day_key(&m.created_at);
        if date != day {
            if let Some(date) = date {
                rows.push(Row::Day(date));
            }
            day = date;
            previous = None;
        }
        let compact = previous.is_some_and(|p| {
            p.author.id == m.author.id
                && m.reply_to.is_none()
                && m.visibility() == Visibility::Public
                && p.visibility() == Visibility::Public
                && within_minutes(&p.created_at, &m.created_at, 7)
        });
        rows.push(Row::Message {
            id: m.id.clone(),
            compact,
        });
        previous = Some(m);
    }
    rows.extend(feed.pending.iter().map(|p| Row::Pending(p.local_id)));
    rows
}

fn within_minutes(a: &str, b: &str, minutes: i64) -> bool {
    let parse = chrono::DateTime::parse_from_rfc3339;
    match (parse(a), parse(b)) {
        (Ok(a), Ok(b)) => (b - a).num_minutes() < minutes,
        _ => false,
    }
}

impl Shell {
    pub fn open_chat(&mut self, channel: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.channel.as_deref() == Some(channel) {
            self.sync_rows();
            return;
        }
        let draft = self.chat.drafts.get(channel).cloned().unwrap_or_default();
        let name = self.channel().map(|c| c.name.clone()).unwrap_or_default();
        self.chat.composer.update(cx, |c, cx| {
            c.set_value(draft, window, cx);
            c.set_placeholder(format!("#{name} kanalına mesaj gönder"), window, cx);
        });
        self.chat.channel = Some(channel.to_owned());
        self.chat.reply = None;
        self.chat.editing = None;
        self.chat.loading_older = false;
        self.chat.failed = None;
        self.chat.rows.clear();
        self.chat.list.reset(0);
        self.sync_rows();
        self.load_latest(channel, window, cx);
    }

    pub fn stash_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(channel) = self.chat.channel.clone() {
            let text = self.chat.composer.read(cx).value().to_string();
            if text.is_empty() {
                self.chat.drafts.remove(&channel);
            } else {
                self.chat.drafts.insert(channel, text);
            }
        }
    }

    pub fn load_latest(&mut self, channel: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.loading = true;
        let task = self.backend.messages(channel, None, PAGE);
        let channel = channel.to_owned();
        self.run(task, window, cx, move |this, result, _, _| {
            if this.chat.channel.as_deref() == Some(&channel) {
                this.chat.loading = false;
                this.ready = true;
            }
            match result {
                Ok(page) => {
                    this.state.set_latest(&channel, page, PAGE);
                    this.chat.failed = None;
                }
                Err(error) => this.chat.failed = Some(error),
            }
            this.sync_rows();
        });
    }

    pub fn load_older(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.open_text_channel() else {
            return;
        };
        let has_more = self.state.feed(&channel).is_some_and(|f| f.has_more);
        if !has_more || self.chat.loading_older {
            return;
        }
        let Some(before) = self.state.oldest_id(&channel).map(str::to_owned) else {
            return;
        };
        self.chat.loading_older = true;
        self.sync_rows();
        cx.notify();
        let task = self.backend.messages(&channel, Some(&before), PAGE);
        self.run(task, window, cx, move |this, result, _, cx| {
            this.chat.loading_older = false;
            match result {
                Ok(page) => this.state.prepend_older(&channel, page, PAGE),
                Err(error) => this.show_toast(error, cx),
            }
            this.sync_rows();
        });
    }

    /// Satırları durumla eşitler; yalnızca değişen aralık yeniden ölçülür.
    pub fn sync_rows(&mut self) {
        let rows = match self.open_text_channel() {
            Some(channel) if self.chat.channel.as_deref() == Some(&channel) => {
                build_rows(self, &channel)
            }
            _ => return,
        };
        let old = &self.chat.rows;
        let prefix = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
        let suffix = old[prefix..]
            .iter()
            .rev()
            .zip(rows[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        if prefix + suffix < old.len() || prefix + suffix < rows.len() {
            self.chat
                .list
                .splice(prefix..old.len() - suffix, rows.len() - suffix - prefix);
        }
        self.chat.rows = rows;
        // Aynı satırın içeriği (tepki, düzenleme) değişmiş olabilir.
        self.chat.list.remeasure();
    }

    pub fn send_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.open_text_channel() else {
            return;
        };
        let text = self.chat.composer.read(cx).value().to_string();
        let content = match validate_content(&text) {
            Ok(content) => content.to_owned(),
            Err(error) => {
                if utf16_len(js_trim(&text)) > 0 {
                    self.show_toast(error.message(), cx);
                }
                // Boş satır Enter'ı kutuda kalmasın.
                if js_trim(&text).is_empty() {
                    self.chat
                        .composer
                        .update(cx, |c, cx| c.set_value("", window, cx));
                }
                return;
            }
        };
        self.chat
            .composer
            .update(cx, |c, cx| c.set_value("", window, cx));
        let reply_to = self.chat.reply.take().map(|r| r.id);
        self.submit(&channel, content, reply_to, window, cx);
    }

    pub fn submit(
        &mut self,
        channel: &str,
        content: String,
        reply_to: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = self
            .state
            .add_pending(channel, &content, reply_to.clone(), None);
        self.sync_rows();
        self.chat.list.scroll_to_end();
        cx.notify();
        let task = self.backend.send(
            channel,
            OutgoingMessage {
                content,
                reply_to,
                whisper_to: None,
            },
        );
        self.run(task, window, cx, move |this, result, _, _| {
            match result {
                Ok(message) => this.state.confirm_pending(local, message),
                Err(error) => this.state.fail_pending(local, &error),
            }
            this.sync_rows();
        });
    }

    fn retry_pending(&mut self, local: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.open_text_channel() else {
            return;
        };
        let found = self.state.feed(&channel).and_then(|f| {
            f.pending
                .iter()
                .find(|p| p.local_id == local)
                .map(|p| (p.content.clone(), p.reply_to.clone()))
        });
        if let Some((content, reply_to)) = found {
            self.state.remove_pending(local);
            self.submit(&channel, content, reply_to, window, cx);
        }
    }

    fn message_by_id(&self, id: &str) -> Option<&Message> {
        let channel = self.chat.channel.as_deref()?;
        self.state
            .feed(channel)?
            .messages
            .iter()
            .find(|m| m.id == id)
    }

    pub fn start_reply(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = self.message_by_id(id) else {
            return;
        };
        self.chat.reply = Some(Reply {
            id: id.to_owned(),
            name: self.author_name(&message.author.id, &message.author.name),
            text: snippet(&message.content),
        });
        self.chat.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    pub fn start_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let me = self.my_id();
        let Some(message) = self.message_by_id(id).filter(|m| m.can_edit(&me)) else {
            return;
        };
        let content = message.content.clone();
        let input = self.textarea("", window, cx);
        input.update(cx, |i, cx| {
            i.set_value(content, window, cx);
            i.focus(window, cx);
        });
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                this.save_edit(window, cx);
            }
        });
        self.chat.editing = Some(Editing {
            id: id.to_owned(),
            input,
            _subscription: subscription,
        });
        self.chat.list.remeasure();
        cx.notify();
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.chat.editing = None;
        self.chat.list.remeasure();
        cx.notify();
    }

    pub fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &self.chat.editing else {
            return;
        };
        let (id, text) = (
            editing.id.clone(),
            editing.input.read(cx).value().to_string(),
        );
        let content = match validate_content(&text) {
            Ok(content) => content.to_owned(),
            Err(error) => return self.show_toast(error.message(), cx),
        };
        if self
            .message_by_id(&id)
            .is_some_and(|m| m.content == content)
        {
            return self.cancel_edit(cx);
        }
        self.cancel_edit(cx);
        let task = self.backend.edit(&id, &content);
        self.run(task, window, cx, |this, result, _, cx| {
            match result {
                Ok(message) => this.state.apply_message(message),
                Err(error) => this.show_toast(error, cx),
            }
            this.sync_rows();
        });
    }

    pub fn delete_message(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.chat.channel.clone() else {
            return;
        };
        let id = id.to_owned();
        let task = self.backend.delete(&id);
        self.run(task, window, cx, move |this, result, _, cx| {
            match result {
                Ok(()) => this.state.remove_message(&channel, &id),
                Err(error) => this.show_toast(error, cx),
            }
            this.sync_rows();
        });
    }

    pub fn toggle_reaction(
        &mut self,
        id: &str,
        emoji: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = self.my_id();
        let Some(message) = self.message_by_id(id) else {
            return;
        };
        let mine = message
            .reactions
            .iter()
            .any(|r| r.emoji == emoji && r.user_ids.contains(&me));
        let task = self.backend.react(id, emoji, !mine);
        self.run(task, window, cx, |this, result, _, cx| {
            match result {
                Ok(message) => this.state.apply_message(message),
                Err(error) => this.show_toast(error, cx),
            }
            this.sync_rows();
        });
    }

    /// Sunucudaki takma ad varsa o görünür.
    pub fn author_name(&self, user_id: &str, fallback: &str) -> String {
        self.server
            .as_deref()
            .and_then(|s| self.state.member(s, user_id))
            .map_or_else(|| fallback.to_owned(), |m| m.display_name().to_owned())
    }

    // --- Görünüm ---

    pub fn render_chat(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let loaded = self
            .chat
            .channel
            .as_deref()
            .and_then(|c| self.state.feed(c))
            .is_some_and(|f| f.loaded);
        let body = if !loaded {
            match &self.chat.failed {
                Some(error) => {
                    empty_state("triangle-alert", "Mesajlar yüklenemedi", error).into_any_element()
                }
                None => empty_state("loader", "Mesajlar yükleniyor…", "").into_any_element(),
            }
        } else if self.chat.rows.len() <= 1 {
            empty_state("message-square", "Henüz mesaj yok", "İlk mesajı sen yaz.")
                .into_any_element()
        } else {
            list(
                self.chat.list.clone(),
                cx.processor(|this, ix, _, cx| this.render_row(ix, cx)),
            )
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(body)
            .child(self.render_composer(cx))
            .into_any_element()
    }

    fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.chat.rows.get(ix).cloned() {
            Some(Row::Top { loading, more }) => {
                let text = if loading {
                    "Eski mesajlar yükleniyor…"
                } else if more {
                    "Daha eski mesajları yükle"
                } else {
                    "Kanalın başlangıcı"
                };
                div()
                    .id("feed-top")
                    .w_full()
                    .py_3()
                    .flex()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(c(FG_3))
                    .when(more && !loading, |d| {
                        d.cursor_pointer().hover(|s| s.text_color(c(FG))).on_click(
                            cx.listener(|this, _, window, cx| this.load_older(window, cx)),
                        )
                    })
                    .child(text)
                    .into_any_element()
            }
            Some(Row::Day(date)) => {
                let line = || div().flex_1().h(px(1.)).bg(a(LINE));
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .w_full()
                    .pt(px(10.))
                    .px_4()
                    .pb(px(2.))
                    .child(line())
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(FG_3))
                            .child(format::day(date)),
                    )
                    .child(line())
                    .into_any_element()
            }
            Some(Row::Message { id, compact }) => self.render_message(&id, compact, cx),
            Some(Row::Pending(local)) => self.render_pending(local, cx),
            None => div().into_any_element(),
        }
    }

    fn render_pending(&mut self, local: u64, cx: &mut Context<Self>) -> AnyElement {
        let pending = self
            .chat
            .channel
            .as_deref()
            .and_then(|c| self.state.feed(c))
            .and_then(|f| f.pending.iter().find(|p| p.local_id == local))
            .cloned();
        let Some(pending) = pending else {
            return div().into_any_element();
        };
        let failed = match &pending.status {
            PendingStatus::Failed(error) => Some(error.clone()),
            PendingStatus::Sending => None,
        };
        let link = |id: &'static str, label: &'static str| {
            div()
                .id((id, local as usize))
                .cursor_pointer()
                .text_color(c(ACCENT_INK))
                .child(label)
        };
        div()
            .w_full()
            .pl(px(70.))
            .pr_4()
            .py(px(3.))
            .child(div().text_color(c(FG_3)).child(pending.content.clone()))
            .when_some(failed, |d, error| {
                d.child(
                    div()
                        .flex()
                        .gap_3()
                        .text_size(px(12.))
                        .text_color(c(DANGER))
                        .child(format!("Gönderilemedi: {error}"))
                        .child(link("retry", "Yeniden dene").on_click(cx.listener(
                            move |this, _, window, cx| this.retry_pending(local, window, cx),
                        )))
                        .child(link("discard", "Sil").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.state.remove_pending(local);
                                this.sync_rows();
                                cx.notify();
                            },
                        ))),
                )
            })
            .into_any_element()
    }

    fn render_message(&mut self, id: &str, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(message) = self.message_by_id(id).cloned() else {
            return div().into_any_element();
        };
        let me = self.my_id();
        let server = self.server.clone().unwrap_or_default();
        let member = self.state.member(&server, &message.author.id);
        let elevated = member.is_some_and(|m| m.role.rank() > 0);
        let my_rank = self.state.server(&server).map_or(0, |s| s.my_role.rank());
        let author_rank = member.map_or(0, |m| m.role.rank());
        let name = self.author_name(&message.author.id, &message.author.name);
        let mine = message.author.id == me;
        let can_delete = mine || (my_rank > 0 && my_rank > author_rank);
        let can_edit = message.can_edit(&me);
        let mentioned = self
            .me()
            .and_then(|m| m.username.as_deref())
            .is_some_and(|u| mentions(&message.content, u))
            && !mine;
        let private = match message.visibility() {
            Visibility::Public => None,
            Visibility::Secret => Some("Gizli · yalnızca sen görüyorsun".to_owned()),
            Visibility::Whisper { to } if to == me => {
                Some("Fısıltı · yalnızca sen ve gönderen görüyor".to_owned())
            }
            Visibility::Whisper { to } => {
                let to_name = self.author_name(to, "alıcı");
                Some(format!("Fısıltı · yalnızca sen ve {to_name} görüyor"))
            }
        };

        let avatar_el = (!compact).then(|| {
            let image = message
                .author
                .avatar_url
                .as_deref()
                .and_then(|u| self.image(u, cx));
            avatar(
                &message.author.id,
                &name,
                image,
                40.,
                AvatarStyle::default(),
            )
        });

        let mut content = div().flex_1().min_w_0().flex().flex_col();
        if !compact {
            content = content.child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.5))
                            .when(elevated, |d| d.text_color(c(ACCENT_INK)))
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(c(FG_3))
                            .child(format::time(&message.created_at)),
                    ),
            );
        }
        if let Some(label) = private.clone() {
            content = content.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(IDLE))
                    .child(icon("lock", 12., c(IDLE)))
                    .child(label),
            );
        }
        let editing = self
            .chat
            .editing
            .as_ref()
            .filter(|e| e.id == message.id)
            .map(|e| e.input.clone());
        content = match editing {
            Some(input) => content
                .child(
                    div()
                        .my_1()
                        .p_1()
                        .rounded(R_LG)
                        .bg(c(BG_RAISE))
                        .border_1()
                        .border_color(c(ACCENT))
                        .child(Textarea::new(&input).appearance(false)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(FG_3))
                        .child("Enter: kaydet · Esc: vazgeç"),
                ),
            None => content.child(self.render_body(&message, cx)),
        };
        if !message.reactions.is_empty() {
            let mut chips = div().flex().flex_wrap().gap(px(6.)).mt(px(6.));
            for (i, reaction) in message.reactions.iter().enumerate() {
                let on = reaction.user_ids.contains(&me);
                let names: Vec<String> = reaction
                    .user_ids
                    .iter()
                    .map(|u| self.author_name(u, "Biri"))
                    .collect();
                let (id, emoji) = (message.id.clone(), reaction.emoji.clone());
                chips = chips.child(
                    div()
                        .id(("reaction", i))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(26.))
                        .px(px(9.))
                        .rounded(px(13.))
                        .border_1()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .bg(if on { a(ACCENT_SOFT) } else { c(BG_RAISE) })
                        .border_color(if on { c(ACCENT) } else { a(LINE_STRONG) })
                        .text_color(if on { c(ACCENT_INK) } else { c(FG_2) })
                        .tooltip(tooltip(names.join(", ")))
                        .child(reaction.emoji.clone())
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.5))
                                .child(reaction.user_ids.len().to_string()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_reaction(&id, &emoji, window, cx)
                        })),
                );
            }
            content = content.child(chips);
        }

        let reply = message.reply_to.as_ref().map(|r| {
            let who = self.author_name(&r.author.id, &r.author.name);
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .pl(px(54.))
                .mb(px(2.))
                .text_size(px(12.5))
                .text_color(c(FG_3))
                .child(icon("corner-up-right", 14., c(FG_3)))
                .child(div().font_weight(FontWeight::MEDIUM).child(who))
                .child(div().min_w_0().truncate().child(snippet(&r.content)))
        });

        let tools =
            {
                let button = |name: &str, label: &'static str| {
                    icon_button(SharedString::from(label), name, label).size(px(28.))
                };
                let (react_id, reply_id, edit_id, delete_id) = (
                    message.id.clone(),
                    message.id.clone(),
                    message.id.clone(),
                    message.id.clone(),
                );
                div()
                    .absolute()
                    .top(px(-12.))
                    .right(px(16.))
                    .flex()
                    .p(px(2.))
                    .rounded(R_MD)
                    .bg(c(BG_POP))
                    .border_1()
                    .border_color(a(LINE_STRONG))
                    .invisible()
                    .group_hover("msg", |s| s.visible())
                    .child(button("face-slightly-smiling-plus", "Tepki ekle").on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                            this.open_menu(
                                Overlay::Reactions {
                                    message: react_id.clone(),
                                    at: event.position(),
                                },
                                cx,
                            )
                        }),
                    ))
                    .child(button("reply", "Yanıtla").on_click(cx.listener(
                        move |this, _, window, cx| this.start_reply(&reply_id, window, cx),
                    )))
                    .when(can_edit, |d| {
                        d.child(button("pencil", "Düzenle").on_click(cx.listener(
                            move |this, _, window, cx| this.start_edit(&edit_id, window, cx),
                        )))
                    })
                    .when(can_delete, |d| {
                        d.child(button("trash", "Sil").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.open_menu(
                                    Overlay::ConfirmDelete {
                                        message: delete_id.clone(),
                                    },
                                    cx,
                                )
                            },
                        )))
                    })
            };

        div()
            .id(SharedString::from(format!("msg-{}", message.id)))
            .group("msg")
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .px_4()
            // Liste öğe yüksekliğine dış boşluk katılmaz; aralık iç boşlukla verilir.
            .pt(px(if compact { 3. } else { 12. }))
            .pb(px(3.))
            .hover(|s| s.bg(a(HOVER)))
            .when(mentioned, |d| d.bg(a(ACCENT_SOFT)))
            .when(private.is_some(), |d| {
                d.bg(a(IDLE_SOFT)).border_l_2().border_color(c(IDLE))
            })
            .children(reply)
            .child(
                div()
                    .flex()
                    .gap(px(14.))
                    .map(|d| match avatar_el {
                        Some(el) => d.child(el),
                        None => d.child(div().w(px(40.)).flex_none()),
                    })
                    .child(content),
            )
            .child(tools)
            .into_any_element()
    }

    fn render_body(&mut self, message: &Message, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: &str| {
            div()
                .italic()
                .text_color(c(FG_3))
                .child(text.to_owned())
                .into_any_element()
        };
        match message.body() {
            MessageBody::Text(text) => {
                self.render_text(&message.id, text, message.edited_at.is_some())
            }
            MessageBody::Gif(url) => {
                let url = url.to_owned();
                match self.image(&url, cx) {
                    Some(image) => {
                        let size = image.size(0);
                        let (w, h) = (size.width.0 as f32, size.height.0 as f32);
                        let width = 300f32.min(w.max(160.));
                        let height = (width * h / w.max(1.)).min(300.);
                        img(image)
                            .id(SharedString::from(format!("gif-{}", message.id)))
                            .mt_1()
                            .w(px(width))
                            .h(px(height))
                            .rounded(R_MD)
                            .object_fit(ObjectFit::Cover)
                            .into_any_element()
                    }
                    None => div()
                        .mt_1()
                        .w(px(300.))
                        .h(px(169.))
                        .rounded(R_MD)
                        .bg(c(BG_RAISE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(c(FG_3))
                        .child("GIF")
                        .into_any_element(),
                }
            }
            MessageBody::Roll(_) => note("Zar atışı (web uygulamasında görüntülenir)"),
            MessageBody::Spell(_) => note("Büyü kartı (web uygulamasında görüntülenir)"),
            MessageBody::Activity(_) => note("Oyun etkinliği (web uygulamasında görüntülenir)"),
            MessageBody::Unsupported => note("Bu içerik burada gösterilemiyor"),
        }
    }

    fn render_text(&mut self, id: &str, text: &str, edited: bool) -> AnyElement {
        let members = self
            .server
            .as_deref()
            .and_then(|s| self.state.server(s))
            .map(|s| s.members.as_slice())
            .unwrap_or_default();
        let known: Vec<&str> = members
            .iter()
            .filter_map(|m| m.user.username.as_deref())
            .collect();
        let found = spans(text, &known);
        let mut full = text.to_owned();
        let mut highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = found
            .iter()
            .map(|(range, kind)| {
                let style = HighlightStyle {
                    color: Some(c(ACCENT_INK)),
                    underline: (*kind == SpanKind::Link).then(|| UnderlineStyle {
                        thickness: px(1.),
                        ..Default::default()
                    }),
                    font_weight: (*kind == SpanKind::Mention).then_some(FontWeight::MEDIUM),
                    ..Default::default()
                };
                (range.clone(), style)
            })
            .collect();
        if edited {
            let start = full.len();
            full.push_str("  (düzenlendi)");
            highlights.push((
                start..full.len(),
                HighlightStyle {
                    color: Some(c(FG_3)),
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                },
            ));
        }
        let links: Vec<std::ops::Range<usize>> = found
            .iter()
            .filter(|(_, k)| *k == SpanKind::Link)
            .map(|(r, _)| r.clone())
            .collect();
        let urls: Vec<String> = links.iter().map(|r| text[r.clone()].to_owned()).collect();
        let styled = StyledText::new(full).with_highlights(highlights);
        let body = InteractiveText::new(SharedString::from(format!("text-{id}")), styled).on_click(
            links,
            move |ix, _, cx| {
                if let Some(url) = urls.get(ix) {
                    open_link(url, cx);
                }
            },
        );
        div()
            .cursor(CursorStyle::Arrow)
            .child(body)
            .into_any_element()
    }

    fn render_composer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let text = self.chat.composer.read(cx).value().to_string();
        let length = utf16_len(js_trim(&text));
        let over = length > MESSAGE_MAX;
        let can_send = length > 0 && !over;
        let reply = self.chat.reply.as_ref().map(|r| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .rounded_t(R_LG)
                .bg(c(BG_SIDE))
                .border_1()
                .border_color(a(LINE))
                .text_size(px(12.5))
                .text_color(c(FG_3))
                .child(icon("reply", 14., c(FG_3)))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(FG_2))
                        .child(format!("{} yanıtlanıyor", r.name)),
                )
                .child(div().flex_1().min_w_0().truncate().child(r.text.clone()))
                .child(
                    icon_button("cancel-reply", "x", "Yanıtı iptal et (Esc)")
                        .size(px(24.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.chat.reply = None;
                            cx.notify();
                        })),
                )
        });
        div()
            .flex_none()
            .px_4()
            .pb_3()
            .pt_1()
            .children(reply)
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(2.))
                    .p(px(6.))
                    .rounded(R_LG)
                    .bg(c(BG_RAISE))
                    .border_1()
                    .border_color(if over { c(DANGER) } else { a(LINE) })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Textarea::new(&self.chat.composer).appearance(false)),
                    )
                    .when(self.gif_enabled, |d| {
                        d.child(
                            div()
                                .id("gif-button")
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(32.))
                                .px_2()
                                .rounded(R_SM)
                                .cursor_pointer()
                                .hover(|s| s.bg(a(SEL)))
                                .text_size(px(12.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c(FG_2))
                                .tooltip(tooltip("GIF gönder"))
                                .child("GIF")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.open_gifs(window, cx)),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("send")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .rounded(R_SM)
                            .bg(c(FILL))
                            .when(!can_send, |d| d.opacity(0.4))
                            .when(can_send, |d| d.cursor_pointer())
                            .tooltip(tooltip("Gönder"))
                            .child(icon("send-horizontal", 16., c(WHITE)))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.send_message(window, cx)),
                            ),
                    ),
            )
            .when(length > COUNTER_FROM, |d| {
                d.child(
                    div()
                        .pt_1()
                        .flex()
                        .justify_end()
                        .font_family(MONO)
                        .text_size(px(11.))
                        .text_color(if over { c(DANGER) } else { c(FG_3) })
                        .child(format!("{length} / {MESSAGE_MAX}")),
                )
            })
            .into_any_element()
    }
}

fn snippet(text: &str) -> String {
    if venhall_client::content::is_gif_url(text) {
        return "GIF".into();
    }
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(90) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}
