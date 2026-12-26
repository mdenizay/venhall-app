mod support;

use serde_json::{Value, json};
use support::{channel, member, message, user};
use venhall_client::state::{Change, PendingStatus, State};
use venhall_client::types::{Me, Message, ServerDetail, ServerEvent};

fn msg(id: &str) -> Message {
    serde_json::from_value(message(id, "t", "u2", id)).unwrap()
}

fn event(value: Value) -> ServerEvent {
    serde_json::from_value(value).unwrap()
}

fn created(message: Value) -> ServerEvent {
    event(json!({ "t": "message.created", "serverId": "s", "message": message }))
}

fn ids(state: &State) -> Vec<&str> {
    let feed = state.feed("t").unwrap();
    feed.messages.iter().map(|m| m.id.as_str()).collect()
}

fn detail() -> ServerDetail {
    let mut campaign = channel("dnd", "s", "voice", 1);
    campaign["campaign"] = json!({ "id": "c" });
    serde_json::from_value(json!({
        "id": "s", "name": "S", "ownerId": "u1", "createdAt": "x", "myRole": "owner",
        "channels": [
            channel("v", "s", "voice", 3), channel("t", "s", "text", 0), campaign,
            channel("x", "s", "forum", 2),
        ],
        "members": [
            member("u1", "Zeki", "member", false),
            member("u2", "Ilgaz", "member", true),
            member("u3", "İpek", "member", true),
            member("u4", "Şule", "admin", true),
            member("u5", "Can", "member", false),
        ],
        "voice": {},
    }))
    .unwrap()
}

fn state() -> State {
    let mut state = State::new();
    let me: Me = serde_json::from_value(user("u1", "Zeki")).unwrap();
    state.set_me(me);
    state.set_server_detail(detail());
    state
}

fn names<'a>(members: &[&'a venhall_client::types::Member]) -> Vec<&'a str> {
    members.iter().map(|m| m.display_name()).collect()
}

#[test]
fn channels_and_members_sort_like_the_web() {
    let mut state = state();
    let visible = |s: &State| -> Vec<String> {
        s.visible_channels("s")
            .iter()
            .map(|c| c.id.clone())
            .collect()
    };
    assert_eq!(visible(&state), ["t", "v"]);
    let groups = state.member_groups("s");
    assert_eq!(names(&groups.online), ["Şule", "Ilgaz", "İpek", "Zeki"]);
    assert_eq!(names(&groups.offline), ["Can"]);

    let new = channel("n", "s", "text", 1);
    state.apply(&event(json!({ "t": "channel.created", "channel": new })));
    state.apply(&event(json!({ "t": "channel.created", "channel": new })));
    assert_eq!(visible(&state), ["t", "n", "v"]);
    state.apply(&event(
        json!({ "t": "channel.deleted", "serverId": "s", "id": "n" }),
    ));
    assert_eq!(visible(&state), ["t", "v"]);
}

#[test]
fn members_voice_presence_and_server_events() {
    let mut state = state();
    state.set_latest("t", vec![msg("1")], 50);

    let participants = json!([{ "userId": "u2", "serverMuted": false }]);
    let voice = event(
        json!({ "t": "voice.state", "serverId": "s", "channelId": "v",
                              "participants": participants }),
    );
    assert_eq!(state.apply(&voice), Change::Server("s".into()));
    assert_eq!(state.voice_participants("s", "v").len(), 1);

    let presence = event(json!({ "t": "presence", "userId": "u5", "online": true }));
    assert_eq!(state.apply(&presence), Change::Presence);
    assert!(state.member("s", "u5").unwrap().online);

    let mut updated = member("u2", "Yeni Ad", "admin", true);
    updated["nickname"] = json!("Takma");
    state.apply(&event(
        json!({ "t": "member.updated", "serverId": "s", "member": updated }),
    ));
    assert_eq!(state.member("s", "u2").unwrap().display_name(), "Takma");
    assert_eq!(state.feed("t").unwrap().messages[0].author.name, "Yeni Ad");

    let joined = member("u9", "Yeni", "member", true);
    state.apply(&event(
        json!({ "t": "member.joined", "serverId": "s", "member": joined }),
    ));
    state.apply(&event(
        json!({ "t": "member.left", "serverId": "s", "userId": "u5" }),
    ));
    assert!(state.member("s", "u9").is_some() && state.member("s", "u5").is_none());

    let unknown = event(json!({ "t": "member.joined", "serverId": "z", "member": joined }));
    assert_eq!(state.apply(&unknown), Change::ServersStale);
    assert_eq!(
        state.apply(&event(json!({ "t": "scene.changed" }))),
        Change::None
    );

    let renamed = json!({ "id": "s", "name": "Yeni", "ownerId": "u1", "createdAt": "x" });
    state.apply(&event(json!({ "t": "server.updated", "server": renamed })));
    assert_eq!(state.servers()[0].name, "Yeni");
    assert_eq!(state.server("s").unwrap().name, "Yeni");

    let removed = event(json!({ "t": "server.removed", "id": "s" }));
    assert_eq!(state.apply(&removed), Change::ServerRemoved("s".into()));
    assert!(state.servers().is_empty() && state.server("s").is_none());
    assert!(state.feed("t").is_none());
}

#[test]
fn messages_stay_sorted_unique_and_paginated() {
    let mut state = state();
    // Geçmiş yüklenmeden gelen canlı mesaj saklanır.
    state.apply(&created(message("12", "t", "u2", "12")));
    state.set_latest("t", vec![msg("10"), msg("11")], 2);
    assert_eq!(ids(&state), ["10", "11", "12"]);
    assert!(state.feed("t").unwrap().has_more);

    state.apply(&created(message("100", "t", "u2", "100")));
    state.apply(&created(message("99", "t", "u2", "99")));
    state.apply(&created(message("99", "t", "u2", "99")));
    assert_eq!(ids(&state), ["10", "11", "12", "99", "100"]);

    assert_eq!(state.oldest_id("t"), Some("10"));
    state.prepend_older("t", vec![msg("8"), msg("9")], 2);
    assert!(state.feed("t").unwrap().has_more);
    state.prepend_older("t", vec![msg("7")], 2);
    assert!(!state.feed("t").unwrap().has_more);
    assert_eq!(ids(&state)[..4], ["7", "8", "9", "10"]);

    // Yeniden bağlanma: örtüşen sayfa eski kısmı korur, silinmişi (99) atar.
    state.set_latest("t", vec![msg("12"), msg("100"), msg("101")], 3);
    assert_eq!(ids(&state), ["7", "8", "9", "10", "11", "12", "100", "101"]);
    assert!(!state.feed("t").unwrap().has_more);

    // Boşluk kaldıysa eski kısım atılır.
    state.set_latest("t", vec![msg("200"), msg("201")], 2);
    assert_eq!(ids(&state), ["200", "201"]);
    assert!(state.feed("t").unwrap().has_more);

    // Yüklenmemiş eski mesajın güncellemesi araya girmez.
    let old = event(json!({ "t": "message.updated", "serverId": "s",
                            "message": message("5", "t", "u2", "eski") }));
    assert_eq!(state.apply(&old), Change::None);
    assert_eq!(ids(&state), ["200", "201"]);
}

#[test]
fn deletions_are_final() {
    let mut state = state();
    let mut reply = message("2", "t", "u2", "yanıt");
    reply["replyTo"] = json!({ "id": "1", "author": user("u3", "İpek"), "content": "1" });
    state.set_latest("t", vec![msg("1")], 50);
    state.apply(&created(reply.clone()));
    state.apply(&event(
        json!({ "t": "message.deleted", "serverId": "s", "channelId": "t",
                               "id": "1" }),
    ));
    assert_eq!(ids(&state), ["2"]);
    assert!(state.feed("t").unwrap().messages[0].reply_to.is_none());

    // Geç gelen kopyalar silineni ve alıntısını geri getirmez.
    state.apply(&created(message("1", "t", "u2", "1")));
    state.apply(&created(reply));
    assert_eq!(ids(&state), ["2"]);
    assert!(state.feed("t").unwrap().messages[0].reply_to.is_none());

    state.set_latest("t", vec![], 50);
    assert!(ids(&state).is_empty());
}

#[test]
fn optimistic_sends_resolve_once_in_either_order() {
    let mut state = state();
    state.set_latest("t", vec![], 50);
    let pending = |s: &State| s.feed("t").unwrap().pending.len();
    let own = |id: &str| message(id, "t", "u1", "selam");

    // Olay yanıttan önce.
    let first = state.add_pending("t", " selam ", None, None);
    state.apply(&created(own("1")));
    assert_eq!(pending(&state), 0);
    state.confirm_pending(first, serde_json::from_value(own("1")).unwrap());
    assert_eq!(ids(&state), ["1"]);

    // Yanıt olaydan önce.
    let second = state.add_pending("t", "selam", None, None);
    state.confirm_pending(second, serde_json::from_value(own("2")).unwrap());
    state.apply(&created(own("2")));
    assert_eq!((ids(&state).len(), pending(&state)), (2, 0));

    // Yankı, aynı metinli ikinci bekleyeni düşürmez.
    let a = state.add_pending("t", "selam", None, None);
    state.add_pending("t", "selam", None, None);
    state.confirm_pending(a, serde_json::from_value(own("4")).unwrap());
    state.apply(&created(own("4")));
    assert_eq!(pending(&state), 1);
    state.apply(&created(own("5")));
    assert_eq!(pending(&state), 0);

    // Başkasının aynı metni bekleyeni düşürmez.
    let third = state.add_pending("t", "selam", None, None);
    state.apply(&created(message("3", "t", "u2", "selam")));
    assert_eq!(pending(&state), 1);
    state.fail_pending(third, "Çok hızlı");
    let status = &state.feed("t").unwrap().pending[0].status;
    assert_eq!(*status, PendingStatus::Failed("Çok hızlı".into()));
    state.remove_pending(third);
    assert_eq!(pending(&state), 0);
}
