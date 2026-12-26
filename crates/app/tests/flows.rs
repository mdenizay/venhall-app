//! Demo arka ucuyla durum ve etkileşim testleri. Pencere, ağ ve donanım kullanılmaz.

use std::rc::Rc;
use std::time::Duration;

use gpui::{AppContext, Context, Entity, TestAppContext, VisualTestContext, Window};
use gpui_component::Root;
use venhall::app::{Options, Phase, Shell};
use venhall::backend::{Backend, demo::Demo};
use venhall::hotkeys::Action;
use venhall::settings::{InputMode, Settings};
use venhall::voice::{DisconnectReason, Event, LocalState, Status, VideoKind, VoiceError};
use venhall::window;
use venhall_client::ws::WsEvent;

struct Stage<'a> {
    cx: &'a mut VisualTestContext,
    shell: Entity<Shell>,
    demo: Rc<Demo>,
}

fn stage(cx: &mut TestAppContext, settings: Settings) -> Stage<'_> {
    cx.update(window::init);
    let demo = Rc::new(Demo::new(true));
    let backend: Rc<dyn Backend> = demo.clone();
    let mut slot = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let options = Options {
            settings_path: None,
            hotkeys: None,
        };
        let shell = cx.new(|cx| Shell::new(backend, settings, options, window, cx));
        slot = Some(shell.clone());
        Root::new(shell, window, cx)
    });
    cx.run_until_parked();
    Stage {
        cx,
        shell: slot.expect("görünüm"),
        demo,
    }
}

impl Stage<'_> {
    fn act(&mut self, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>)) {
        let shell = self.shell.clone();
        self.cx
            .update(|window, cx| shell.update(cx, |shell, cx| f(shell, window, cx)));
        self.cx.run_until_parked();
    }

    fn read<T>(&mut self, f: impl FnOnce(&Shell) -> T) -> T {
        self.shell.read_with(self.cx, |shell, _| f(shell))
    }

    fn log_has(&self, line: &str) -> bool {
        self.demo
            .demo_voice()
            .log
            .borrow()
            .iter()
            .any(|l| l == line)
    }

    fn contents(&mut self) -> Vec<String> {
        self.read(|s| {
            s.state
                .feed("c-genel")
                .map(|f| f.messages.iter().map(|m| m.content.clone()).collect())
                .unwrap_or_default()
        })
    }

    fn type_and_send(&mut self, text: &str) {
        let text = text.to_owned();
        self.act(|s, window, cx| {
            s.chat
                .composer
                .update(cx, |c, cx| c.set_value(text, window, cx));
            s.send_message(window, cx);
        });
    }
}

#[gpui::test]
fn campaign_voice_channels_never_appear(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    let names = t.read(|s| {
        s.state
            .visible_channels("s-gece")
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    });
    assert!(names.iter().any(|n| n == "Salon"));
    assert!(!names.iter().any(|n| n == "Zindan"));
    // Doğrudan katılma denemesi de reddedilir.
    t.act(|s, window, cx| s.join_voice("v-zindan", window, cx));
    assert!(t.read(|s| !s.call.active()));
}

#[gpui::test]
fn send_reply_edit_react_delete(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.select_channel("c-genel", window, cx));
    t.type_and_send("  merhaba  ");
    assert_eq!(t.contents().last().map(String::as_str), Some("merhaba"));
    assert!(t.read(|s| {
        s.state
            .feed("c-genel")
            .is_some_and(|f| f.pending.is_empty())
    }));

    t.act(|s, window, cx| s.start_reply("202", window, cx));
    t.type_and_send("yanıt");
    let reply = t.read(|s| {
        let last = s.state.feed("c-genel")?.messages.last()?.clone();
        Some((last.id, last.reply_to.map(|r| r.id)))
    });
    let (id, reply_to) = reply.expect("mesaj");
    assert_eq!(reply_to.as_deref(), Some("202"));
    assert!(t.read(|s| s.chat.reply.is_none()));

    let target = id.clone();
    t.act(|s, window, cx| {
        s.start_edit(&target, window, cx);
        let input = s.chat.editing.as_ref().expect("düzenleme").input.clone();
        input.update(cx, |i, cx| i.set_value("düzeltildi", window, cx));
        s.save_edit(window, cx);
    });
    assert_eq!(t.contents().last().map(String::as_str), Some("düzeltildi"));

    let target = id.clone();
    t.act(|s, window, cx| s.toggle_reaction(&target, "👍", window, cx));
    let count = |t: &mut Stage| {
        t.read(|s| {
            s.state
                .feed("c-genel")
                .and_then(|f| f.messages.last())
                .map_or(0, |m| m.reactions.len())
        })
    };
    assert_eq!(count(&mut t), 1);
    let target = id.clone();
    t.act(|s, window, cx| s.toggle_reaction(&target, "👍", window, cx));
    assert_eq!(count(&mut t), 0);

    t.act(|s, window, cx| s.delete_message(&id, window, cx));
    assert!(!t.contents().iter().any(|c| c == "düzeltildi"));
}

#[gpui::test]
fn too_long_message_is_not_sent(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.select_channel("c-genel", window, cx));
    let before = t.contents().len();
    t.type_and_send(&"a".repeat(5000));
    assert_eq!(t.contents().len(), before);
    assert!(t.read(|s| s.toast.is_some()));
}

#[gpui::test]
fn older_messages_load_on_demand(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.select_channel("c-genel", window, cx));
    let first = t.contents().len();
    t.act(|s, window, cx| s.load_older(window, cx));
    assert!(t.contents().len() > first);
}

#[gpui::test]
fn voice_controls_drive_the_engine(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    assert!(t.log_has("join demo://v-salon"));
    assert_eq!(t.read(|s| s.call.status), Status::Connected);
    assert_eq!(t.read(|s| s.call.participants.len()), 4);

    t.act(|s, _, cx| s.toggle_mute(cx));
    assert!(t.read(|s| !s.call.mic_on() && !s.want_mic()));
    assert!(t.log_has("mic false"));
    t.act(|s, _, cx| s.toggle_mute(cx));

    // Sağırlaştırma mikrofonu kapatır, geri alınca eski durum döner.
    t.act(|s, _, cx| s.toggle_deafen(cx));
    assert!(t.log_has("deafen true"));
    assert!(t.read(|s| !s.call.mic_on()));
    t.act(|s, _, cx| s.toggle_deafen(cx));
    assert!(t.read(|s| s.call.mic_on()));

    t.act(|s, _, cx| s.leave_voice(cx));
    assert!(t.log_has("leave"));
    assert!(t.read(|s| !s.call.active() && s.call.subscribed.is_empty()));
}

#[gpui::test]
fn only_visible_video_is_subscribed(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    assert_eq!(t.read(|s| s.call.subscribed.len()), 2);

    // Başka kanala bakarken hiçbir görüntü indirilmez.
    t.act(|s, window, cx| s.select_channel("c-genel", window, cx));
    assert_eq!(t.read(|s| s.call.subscribed.len()), 0);
    t.act(|s, window, cx| s.select_channel("v-salon", window, cx));
    assert_eq!(t.read(|s| s.call.subscribed.len()), 2);

    // Tam ekranda yalnızca odaktaki görüntü.
    let screen = ("u-mert".to_owned(), VideoKind::Screen);
    let focus = screen.clone();
    t.act(|s, window, cx| s.focus_video(Some(focus), window, cx));
    t.act(|s, window, cx| s.toggle_fullscreen(window, cx));
    assert_eq!(
        t.read(|s| s.call.subscribed.iter().cloned().collect::<Vec<_>>()),
        vec![screen]
    );
}

#[gpui::test]
fn push_to_talk_holds_and_releases_late(cx: &mut TestAppContext) {
    let settings = Settings {
        input_mode: InputMode::PushToTalk,
        ..Settings::default()
    };
    let mut t = stage(cx, settings);
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    assert!(t.read(|s| !s.call.mic_on()));
    t.act(|s, _, cx| s.on_hotkey(Action::PushToTalk, true, cx));
    assert!(t.read(|s| s.call.mic_on()));
    t.act(|s, _, cx| s.on_hotkey(Action::PushToTalk, false, cx));
    t.cx.executor().advance_clock(Duration::from_millis(100));
    t.cx.run_until_parked();
    assert!(t.read(|s| s.call.mic_on()), "sözcük sonu kesilmemeli");
    t.cx.executor().advance_clock(Duration::from_millis(150));
    t.cx.run_until_parked();
    assert!(t.read(|s| !s.call.mic_on()));
}

#[gpui::test]
fn expired_session_leaves_voice_and_shows_login(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    t.demo.push_ws(WsEvent::Unauthorized);
    t.cx.run_until_parked();
    assert!(t.log_has("leave"));
    assert!(t.read(|s| !s.call.active()));
    assert!(t.read(|s| matches!(s.phase, Phase::Login { .. })));
}

/// Motorun gönderdiği bir olayı arayüze uygular.
impl Stage<'_> {
    fn engine(&mut self, event: Event) {
        self.demo.demo_voice().emit(event);
        self.cx.run_until_parked();
    }

    fn joins(&self) -> usize {
        self.demo
            .demo_voice()
            .log
            .borrow()
            .iter()
            .filter(|l| l.starts_with("join "))
            .count()
    }
}

#[gpui::test]
fn shown_mic_state_follows_the_engine(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    assert!(t.read(|s| s.call.mic_on()));
    // İsteğimiz "açık" olsa da motor kapattıysa kapalı gösterilir.
    t.engine(Event::Local(LocalState {
        can_speak: false,
        ..LocalState::default()
    }));
    assert!(t.read(|s| !s.call.mic_on() && s.call.server_muted()));
    // İstenmeden kapalı gösterildiği halde açık kalmaz: motor açık diyorsa açıktır.
    t.engine(Event::Local(LocalState {
        mic_on: true,
        can_speak: true,
        ..LocalState::default()
    }));
    assert!(t.read(|s| s.call.mic_on()));
}

#[gpui::test]
fn joining_twice_does_not_reconnect(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    assert_eq!(t.joins(), 1);
}

#[gpui::test]
fn muted_and_deafened_join_stays_silent(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, _, cx| s.toggle_deafen(cx));
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    assert!(t.read(|s| !s.call.mic_on() && s.call.deafened()));
    assert!(!t.log_has("mic true"));
}

#[gpui::test]
fn another_device_takes_over_without_rejoining(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    t.engine(Event::Status(Status::Idle));
    t.engine(Event::Error(VoiceError::Disconnected(
        DisconnectReason::DuplicateIdentity,
    )));
    assert!(t.read(|s| !s.call.active()));
    assert!(t.read(|s| s.call.fault.is_some()));
    assert_eq!(t.joins(), 1);
}

#[gpui::test]
fn switching_mode_or_losing_the_key_closes_the_mic(cx: &mut TestAppContext) {
    let settings = Settings {
        input_mode: InputMode::PushToTalk,
        ..Settings::default()
    };
    let mut t = stage(cx, settings);
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    assert!(t.log_has("standby true"));
    t.act(|s, _, cx| s.on_hotkey(Action::PushToTalk, true, cx));
    // Kısayol kaydı başlayınca bırakma olayı gelmeyebilir.
    t.act(|s, window, cx| {
        s.open_settings(window, cx);
        s.record_shortcut(Action::Mute, window, cx);
    });
    assert!(t.read(|s| !s.call.mic_on()));
    t.act(|s, _, cx| {
        s.stop_recording(cx);
    });
    t.act(|s, _, cx| s.on_hotkey(Action::PushToTalk, true, cx));
    t.act(|s, _, cx| s.set_input_mode(InputMode::Activity, cx));
    assert!(t.read(|s| !s.call.mic_on()));
    assert!(t.log_has("standby false"));
}

#[gpui::test]
fn hidden_window_drops_video(cx: &mut TestAppContext) {
    let mut t = stage(cx, Settings::default());
    t.act(|s, window, cx| s.join_voice("v-salon", window, cx));
    t.act(|s, _, cx| {
        s.call.hidden = true;
        s.sync_video(cx);
    });
    assert!(t.read(|s| s.call.subscribed.is_empty() && s.call.videos.is_empty()));
    t.act(|s, _, cx| {
        s.call.hidden = false;
        s.sync_video(cx);
    });
    assert_eq!(t.read(|s| s.call.videos.len()), 2);
}
