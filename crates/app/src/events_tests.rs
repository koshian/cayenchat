// SPDX-License-Identifier: MPL-2.0
use cayenchat_model::Message;

use super::*;
use crate::{NetworkConfig, test_rules};

const NET: NetworkId = NetworkId(1);
const OTHER_NET: NetworkId = NetworkId(2);

fn state() -> AppState {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#a".into(), "#b".into()],
        name_rule: test_rules::BRACKETS,
    }]);
    state.set_own_nickname(NET, "me".into());
    state
}

fn rules() -> NotificationRules {
    NotificationRules {
        enabled: true,
        mentions: true,
        keyword_alerts: true,
        private_messages: true,
        ..NotificationRules::default()
    }
}

/// Applies `event` as a focused or unfocused window with every notification
/// on would.
fn apply_in(state: &mut AppState, event: Event, window_active: bool) -> Vec<Effect> {
    let notifications = rules();
    state.apply(
        NET,
        event,
        &EventContext {
            notifications: &notifications,
            window_active,
        },
    )
}

fn apply(state: &mut AppState, event: Event) -> Vec<Effect> {
    apply_in(state, event, false)
}

fn incoming(sender: &str, text: &str) -> Incoming {
    Incoming {
        sender: sender.into(),
        text: text.into(),
        kind: Kind::Message,
        meta: MessageMeta::live(),
        mentioned: false,
        keyword: false,
    }
}

fn id(state: &AppState, channel: &str) -> ConversationId {
    state.channel_id(NET, channel).unwrap()
}

fn messages<'a>(state: &'a AppState, channel: &str) -> &'a [Message] {
    &state.conversation(id(state, channel)).unwrap().messages
}

fn texts(state: &AppState, channel: &str) -> Vec<String> {
    messages(state, channel)
        .iter()
        .map(|message| message.text.clone())
        .collect()
}

fn server_texts(state: &AppState) -> Vec<String> {
    state
        .server_messages(NET)
        .iter()
        .map(|message| message.text.clone())
        .collect()
}

fn online(state: &mut AppState) {
    apply(
        state,
        Event::Online {
            nickname: "me".into(),
            line: "registered".into(),
        },
    );
}

fn joined(channel: &str) -> Event {
    Event::Joined {
        channel: channel.into(),
        replayed: false,
        line: format!("joined {channel}"),
    }
}

#[test]
fn part_after_casemapping_change_clears_the_exact_channel_row() {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#room[".into(), "#room{".into()],
        name_rule: test_rules::ASCII,
    }]);
    let square = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "#room[")
        .unwrap()
        .id;
    let curly = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "#room{")
        .unwrap()
        .id;
    state.joined_channel(NET, "#room[");
    state.joined_channel(NET, "#room{");
    state.set_members(NET, "#room[", vec![Member::plain("square-member")]);
    state.set_members(NET, "#room{", vec![Member::plain("curly-member")]);
    state.set_name_rule(NET, test_rules::BRACKETS);

    let effects = apply(
        &mut state,
        Event::Parted {
            channel: "#room{".into(),
            line: "me left #room{".into(),
        },
    );

    assert_eq!(effects, [Effect::Parted(curly)]);
    assert!(state.is_active_channel(square));
    assert!(!state.is_active_channel(curly));
    assert_eq!(
        state.conversation(square).unwrap().members[0].nickname,
        "square-member"
    );
    assert!(state.conversation(curly).unwrap().members.is_empty());
}

#[test]
fn own_part_activity_stays_with_departed_row_without_cross_event_state() {
    let mut state = AppState::with_networks(vec![
        NetworkConfig {
            id: NET,
            name: "net".into(),
            channels: vec!["#room[".into(), "#room{".into()],
            name_rule: test_rules::ASCII,
        },
        NetworkConfig {
            id: OTHER_NET,
            name: "other".into(),
            channels: vec!["#other".into()],
            name_rule: test_rules::ASCII,
        },
    ]);
    let square = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "#room[")
        .unwrap()
        .id;
    let curly = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "#room{")
        .unwrap()
        .id;
    state.joined_channel(NET, "#room[");
    state.joined_channel(NET, "#room{");
    state.set_name_rule(NET, test_rules::BRACKETS);

    let effects = apply(
        &mut state,
        Event::OwnParted {
            channel: "#room{".into(),
            line: "me left #room{".into(),
            activity: "me left #room{".into(),
            meta: MessageMeta::live(),
            log: vec![ActivityLog {
                kind: LogKind::Part,
                nick: "me".into(),
                body: String::new(),
            }],
        },
    );
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0], Effect::Parted(id) if id == curly));
    assert!(matches!(&effects[1], Effect::Log(line) if line.conversation == "#room{"));
    assert!(state.is_active_channel(square));
    assert!(!state.is_active_channel(curly));
    assert_eq!(
        state.conversation(curly).unwrap().messages[0].text,
        "me left #room{"
    );

    let notifications = rules();
    state.apply(
        OTHER_NET,
        Event::ServerNotice("other server event".into()),
        &EventContext {
            notifications: &notifications,
            window_active: false,
        },
    );

    let effects = apply(
        &mut state,
        Event::ChannelActivity {
            channel: "#room{".into(),
            text: "bob left #room{".into(),
            level: ActivityLevel::Note,
            meta: MessageMeta::live(),
            log: vec![ActivityLog {
                kind: LogKind::Part,
                nick: "bob".into(),
                body: String::new(),
            }],
        },
    );

    assert_eq!(
        state.conversation(square).unwrap().messages[0].text,
        "bob left #room{"
    );
    assert!(matches!(
        &effects[..],
        [Effect::Log(line)] if line.conversation == "#room{"
    ));
}

#[test]
fn activity_uses_the_folded_channel_row_when_exact_row_is_unjoined() {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#room[".into(), "#room{".into()],
        name_rule: test_rules::BRACKETS,
    }]);
    let square = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "#room[")
        .unwrap()
        .id;
    let curly = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "#room{")
        .unwrap()
        .id;
    state.joined_channel(NET, "#room{");

    let effects = apply(
        &mut state,
        Event::ChannelActivity {
            channel: "#room{".into(),
            text: "bob left #room{".into(),
            level: ActivityLevel::Note,
            meta: MessageMeta::live(),
            log: vec![ActivityLog {
                kind: LogKind::Part,
                nick: "bob".into(),
                body: String::new(),
            }],
        },
    );

    assert_eq!(state.conversation(square).unwrap().messages.len(), 1);
    assert!(state.conversation(curly).unwrap().messages.is_empty());
    assert!(matches!(
        &effects[..],
        [Effect::Log(line)] if line.conversation == "#room{"
    ));
}

#[test]
fn part_clears_the_only_joined_folded_channel_when_exact_row_is_unjoined() {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#room[".into(), "#room{".into()],
        name_rule: test_rules::BRACKETS,
    }]);
    let square = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "#room[")
        .unwrap()
        .id;
    let curly = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "#room{")
        .unwrap()
        .id;

    // With the RFC 1459 rule active, the server confirms JOIN using the
    // spelling of the still-unjoined row, while the folded index selects #room[.
    state.joined_channel(NET, "#room{");
    assert!(state.is_active_channel(square));
    assert!(!state.is_active_channel(curly));
    state.set_members(NET, "#room{", vec![Member::plain("square-member")]);
    state.set_channel_mode_label(NET, "#room{", "+nt");

    let effects = apply(
        &mut state,
        Event::Parted {
            channel: "#room{".into(),
            line: "me left #room{".into(),
        },
    );

    assert_eq!(effects, [Effect::Parted(square)]);
    assert!(!state.is_active_channel(square));
    let square = state.conversation(square).unwrap();
    assert!(square.members.is_empty());
    assert_eq!(square.mode_label, None);
}

fn said(channel: &str, message: Incoming) -> Event {
    Event::ChannelMessage {
        channel: channel.into(),
        message,
    }
}

#[test]
fn signing_in_and_registering_change_the_status_and_server_log() {
    let mut state = state();
    assert!(
        apply(
            &mut state,
            Event::SigningIn {
                name_rule: test_rules::ASCII,
                line: "connected".into(),
            },
        )
        .is_empty()
    );
    assert_eq!(state.status(NET), Some(&ConnectionStatus::SigningIn));
    assert_eq!(state.name_rule(NET), test_rules::ASCII);
    apply(
        &mut state,
        Event::Online {
            nickname: "me_".into(),
            line: "registered".into(),
        },
    );
    assert_eq!(state.status(NET), Some(&ConnectionStatus::Online));
    assert_eq!(state.own_nickname(NET), Some("me_"));
    assert_eq!(server_texts(&state), ["connected", "registered"]);
}

#[test]
fn a_channel_message_marks_unread_and_asks_for_a_log_and_notification() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, joined("#a"));
    apply(&mut state, joined("#b"));
    let b = id(&state, "#b");
    let mut message = incoming("bob", "me: hi");
    message.mentioned = true;
    let effects = apply(&mut state, said("#b", message));
    assert_eq!(
        effects,
        [Effect::Received(Received {
            channel: Some("#b".into()),
            sender: "bob".into(),
            text: "me: hi".into(),
            kind: Kind::Message,
            server_time: None,
            log: true,
            notify: Some(Trigger::Mention),
        })]
    );
    assert!(state.is_unread(b));
    assert!(state.is_highlighted(b));
    assert!(state.has_attention());
    assert_eq!(texts(&state, "#b"), ["me: hi"]);
}

#[test]
fn a_message_in_front_of_the_user_is_not_notified() {
    let mut state = state();
    online(&mut state);
    let a = id(&state, "#a");
    state.dispatch(Command::SelectChannel(a));
    let mut message = incoming("bob", "me: hi");
    message.mentioned = true;
    let effects = apply_in(&mut state, said("#a", message.clone()), true);
    assert!(
        matches!(&effects[..], [Effect::Received(received)] if received.notify.is_none()),
        "{effects:?}"
    );
    assert!(!state.has_attention());
    // The same selection in a window the user is not in front of.
    let effects = apply(&mut state, said("#a", message));
    assert!(
        matches!(&effects[..], [Effect::Received(received)] if received.notify.is_some()),
        "{effects:?}"
    );
    assert!(state.has_attention());
}

#[test]
fn replayed_and_repeated_messages() {
    let mut state = state();
    online(&mut state);
    let mut message = incoming("bob", "me: old");
    message.mentioned = true;
    message.meta = MessageMeta {
        native_id: cayenchat_model::NativeMessageId::new("m1"),
        ..MessageMeta::with_provenance(Provenance::Replayed)
    };
    // History is neither logged nor notified, and a mention in it does not
    // mark the channel.
    assert!(apply(&mut state, said("#b", message.clone())).is_empty());
    assert!(!state.is_highlighted(id(&state, "#b")));
    // The same message again is dropped with its effects.
    assert!(apply(&mut state, said("#b", message)).is_empty());
    assert_eq!(texts(&state, "#b"), ["me: old"]);
}

#[test]
fn older_history_stays_with_its_conversation_when_name_rules_change() {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#room[".into(), "#room{".into()],
        name_rule: test_rules::ASCII,
    }]);
    online(&mut state);
    state.joined_channel(NET, "#room[");
    state.joined_channel(NET, "#room{");
    state.set_history_paging(NET, true);
    let second = state.channel_id(NET, "#room{").unwrap();
    state.append_channel_message_at(
        NET,
        "#room{",
        "bob",
        "existing",
        Kind::Message,
        MessageMeta {
            native_id: cayenchat_model::NativeMessageId::new("m500"),
            ..MessageMeta::with_provenance(Provenance::Live)
        },
    );
    let request = state.request_older_history(second).unwrap().request;

    apply(&mut state, Event::NameRule(test_rules::BRACKETS));
    apply(
        &mut state,
        Event::HistoryLine {
            name: "#room{".into(),
            channel: true,
            request: Some(request),
            line: Box::new(TimelineLine {
                sender: "alice".into(),
                text: "older".into(),
                notice: false,
                action: false,
                attention: false,
                meta: MessageMeta {
                    native_id: cayenchat_model::NativeMessageId::new("m100"),
                    provenance: Provenance::Requested,
                    ..MessageMeta::default()
                },
            }),
        },
    );
    apply(
        &mut state,
        Event::OlderHistoryEnded {
            channel: "#room{".into(),
            request,
            outcome: OlderHistory::More,
        },
    );

    assert_eq!(
        state.conversation(second).unwrap().messages[0].text,
        "older"
    );
    assert_eq!(state.older_history_in_flight(second), None);
    let first = state.channel_id(NET, "#room[").unwrap();
    assert!(state.conversation(first).unwrap().messages.is_empty());

    assert!(state.request_older_history(second).is_some());
    let delayed_request = state.older_history_in_flight(second).unwrap();
    let effects = apply(
        &mut state,
        Event::Parted {
            channel: "#room{".into(),
            line: "parted #room{".into(),
        },
    );
    assert_eq!(effects, [Effect::Parted(second)]);
    assert_eq!(state.older_history_target(NET, delayed_request), None);

    let line_count = state.conversation(second).unwrap().messages.len();
    apply(
        &mut state,
        Event::HistoryLine {
            name: "#room{".into(),
            channel: true,
            request: Some(delayed_request),
            line: Box::new(TimelineLine {
                sender: "alice".into(),
                text: "delayed".into(),
                notice: false,
                action: false,
                attention: false,
                meta: MessageMeta {
                    native_id: cayenchat_model::NativeMessageId::new("m50"),
                    provenance: Provenance::Requested,
                    ..MessageMeta::default()
                },
            }),
        },
    );
    apply(
        &mut state,
        Event::OlderHistoryEnded {
            channel: "#room{".into(),
            request: delayed_request,
            outcome: OlderHistory::More,
        },
    );
    assert_eq!(
        state.conversation(second).unwrap().messages.len(),
        line_count
    );
    assert_eq!(state.older_history_in_flight(second), None);
    assert!(state.request_older_history(second).is_none());
}

#[test]
fn part_after_older_history_completion_targets_the_named_conversation() {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#room[".into(), "#room{".into()],
        name_rule: test_rules::ASCII,
    }]);
    online(&mut state);
    state.joined_channel(NET, "#room[");
    state.joined_channel(NET, "#room{");
    state.set_history_paging(NET, true);
    let second = state.channel_id(NET, "#room{").unwrap();
    state.append_channel_message_at(
        NET,
        "#room{",
        "bob",
        "existing",
        Kind::Message,
        MessageMeta {
            native_id: cayenchat_model::NativeMessageId::new("m500"),
            ..MessageMeta::with_provenance(Provenance::Live)
        },
    );
    let request = state.request_older_history(second).unwrap().request;

    apply(&mut state, Event::NameRule(test_rules::BRACKETS));
    apply(
        &mut state,
        Event::HistoryLine {
            name: "#room{".into(),
            channel: true,
            request: Some(request),
            line: Box::new(TimelineLine {
                sender: "alice".into(),
                text: "older".into(),
                notice: false,
                action: false,
                attention: false,
                meta: MessageMeta {
                    native_id: cayenchat_model::NativeMessageId::new("m100"),
                    provenance: Provenance::Requested,
                    ..MessageMeta::default()
                },
            }),
        },
    );
    apply(
        &mut state,
        Event::OlderHistoryEnded {
            channel: "#room{".into(),
            request,
            outcome: OlderHistory::More,
        },
    );

    let effects = apply(
        &mut state,
        Event::Parted {
            channel: "#room{".into(),
            line: "parted #room{".into(),
        },
    );
    assert_eq!(effects, [Effect::Parted(second)]);
    assert!(!state.is_active_channel(second));
    assert!(state.is_active_channel(state.channel_id(NET, "#room[").unwrap()));
    assert!(state.request_older_history(second).is_none());
}

#[test]
fn part_with_an_equivalent_spelling_cancels_the_unique_joined_history_request() {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#room[".into(), "#room{".into()],
        name_rule: test_rules::ASCII,
    }]);
    online(&mut state);
    let square = id(&state, "#room[");
    state.joined_channel(NET, "#room[");
    state.set_history_paging(NET, true);
    state.append_channel_message_at(
        NET,
        "#room[",
        "bob",
        "existing",
        Kind::Message,
        MessageMeta {
            native_id: cayenchat_model::NativeMessageId::new("m500"),
            ..MessageMeta::with_provenance(Provenance::Live)
        },
    );
    let request = state.request_older_history(square).unwrap().request;
    apply(&mut state, Event::NameRule(test_rules::BRACKETS));

    let effects = apply(
        &mut state,
        Event::Parted {
            channel: "#room{".into(),
            line: "parted #room{".into(),
        },
    );
    assert_eq!(effects, [Effect::Parted(square)]);
    assert_eq!(state.older_history_target(NET, request), None);
    assert!(!state.is_active_channel(square));

    apply(
        &mut state,
        Event::HistoryLine {
            name: "#room{".into(),
            channel: true,
            request: Some(request),
            line: Box::new(TimelineLine {
                sender: "alice".into(),
                text: "delayed".into(),
                notice: false,
                action: false,
                attention: false,
                meta: MessageMeta {
                    native_id: cayenchat_model::NativeMessageId::new("m100"),
                    provenance: Provenance::Requested,
                    ..MessageMeta::default()
                },
            }),
        },
    );
    apply(
        &mut state,
        Event::OlderHistoryEnded {
            channel: "#room{".into(),
            request,
            outcome: OlderHistory::More,
        },
    );

    assert_eq!(texts(&state, "#room["), ["existing"]);
    assert!(state.request_older_history(square).is_none());
}

#[test]
fn part_after_history_completion_with_an_equivalent_spelling_stops_the_next_page() {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#room[".into(), "#room{".into()],
        name_rule: test_rules::ASCII,
    }]);
    online(&mut state);
    let square = id(&state, "#room[");
    state.joined_channel(NET, "#room[");
    state.set_history_paging(NET, true);
    state.append_channel_message_at(
        NET,
        "#room[",
        "bob",
        "existing",
        Kind::Message,
        MessageMeta {
            native_id: cayenchat_model::NativeMessageId::new("m500"),
            ..MessageMeta::with_provenance(Provenance::Live)
        },
    );
    let request = state.request_older_history(square).unwrap().request;
    apply(&mut state, Event::NameRule(test_rules::BRACKETS));
    apply(
        &mut state,
        Event::HistoryLine {
            name: "#room[".into(),
            channel: true,
            request: Some(request),
            line: Box::new(TimelineLine {
                sender: "alice".into(),
                text: "older".into(),
                notice: false,
                action: false,
                attention: false,
                meta: MessageMeta {
                    native_id: cayenchat_model::NativeMessageId::new("m100"),
                    provenance: Provenance::Requested,
                    ..MessageMeta::default()
                },
            }),
        },
    );
    apply(
        &mut state,
        Event::OlderHistoryEnded {
            channel: "#room[".into(),
            request,
            outcome: OlderHistory::More,
        },
    );
    assert_eq!(state.older_history_in_flight(square), None);

    let effects = apply(
        &mut state,
        Event::Parted {
            channel: "#room{".into(),
            line: "parted #room{".into(),
        },
    );
    assert_eq!(effects, [Effect::Parted(square)]);
    assert!(state.request_older_history(square).is_none());
}

#[test]
fn replacing_conversations_removes_older_history_routes() {
    let mut state = state();
    online(&mut state);
    state.joined_channel(NET, "#a");
    state.set_history_paging(NET, true);
    let id = state.channel_id(NET, "#a").unwrap();
    state.append_channel_message_at(
        NET,
        "#a",
        "bob",
        "existing",
        Kind::Message,
        MessageMeta {
            native_id: cayenchat_model::NativeMessageId::new("m500"),
            ..MessageMeta::with_provenance(Provenance::Live)
        },
    );
    let request = state.request_older_history(id).unwrap().request;
    assert_eq!(state.older_history_target(NET, request), Some(id));

    state.reset_network(NET, Vec::new());

    assert_eq!(state.older_history_target(NET, request), None);
    assert_eq!(state.older_history_in_flight(id), None);
}

#[test]
fn messages_keep_their_order_of_arrival() {
    let mut state = state();
    online(&mut state);
    for text in ["one", "two", "three"] {
        apply(&mut state, said("#a", incoming("bob", text)));
    }
    assert_eq!(texts(&state, "#a"), ["one", "two", "three"]);
}

#[test]
fn a_private_message_opens_a_conversation_but_a_notice_does_not() {
    let mut state = state();
    online(&mut state);
    let mut notice = incoming("Serv", "welcome");
    notice.kind = Kind::Notice;
    let effects = apply(&mut state, Event::PrivateMessage(notice));
    assert!(state.private_id(NET, "serv").is_none());
    assert_eq!(server_texts(&state).last().unwrap(), "-Serv- welcome");
    // A line only the server log keeps is not written to a file.
    assert!(effects.is_empty(), "{effects:?}");
    let effects = apply(&mut state, Event::PrivateMessage(incoming("Bob", "hi")));
    let bob = state.private_id(NET, "bob").unwrap();
    assert!(state.is_unread(bob));
    assert!(
        matches!(&effects[..], [Effect::Received(received)]
            if received.log && received.notify == Some(Trigger::PrivateMessage)),
        "{effects:?}"
    );
    // A notice that joins an existing conversation is logged.
    let mut notice = incoming("Bob", "away");
    notice.kind = Kind::Notice;
    let effects = apply(&mut state, Event::PrivateMessage(notice));
    assert!(
        matches!(&effects[..], [Effect::Received(received)]
            if received.log && received.notify.is_none()),
        "{effects:?}"
    );
}

#[test]
fn a_private_message_past_the_conversation_limit_is_not_logged() {
    let mut state = state();
    online(&mut state);
    for index in 0..crate::MAX_PRIVATE_CONVERSATIONS_PER_NETWORK {
        apply(
            &mut state,
            Event::PrivateMessage(incoming(&format!("u{index}"), "hi")),
        );
    }
    let effects = apply(&mut state, Event::PrivateMessage(incoming("late", "hello")));
    assert!(state.private_id(NET, "late").is_none());
    assert_eq!(server_texts(&state).last().unwrap(), "<late> hello");
    assert!(
        matches!(&effects[..], [Effect::Received(received)]
            if !received.log && received.notify == Some(Trigger::PrivateMessage)),
        "{effects:?}"
    );
}

#[test]
fn joins_leaves_and_members() {
    let mut state = state();
    online(&mut state);
    state.expect_join(NET, "#A");
    assert!(state.join_expected(NET, "#a"));
    apply(&mut state, joined("#a"));
    assert!(!state.join_expected(NET, "#a"));
    let a = id(&state, "#a");
    assert!(state.is_active_channel(a));
    let effects = apply(
        &mut state,
        Event::Members {
            channel: "#a".into(),
            members: vec![Member::plain("me"), Member::plain("bob")],
        },
    );
    assert_eq!(effects, [Effect::MembersChanged(a)]);
    let revision = state.conversation(a).unwrap().members_revision;
    assert_eq!(revision, 1);
    assert!(
        apply(
            &mut state,
            Event::MemberJoined {
                channel: "#a".into(),
                nickname: "eve".into(),
            },
        )
        .is_empty()
    );
    let joined_revision = state.conversation(a).unwrap().members_revision;
    assert_eq!(joined_revision, revision + 1);
    state.member_joined(NET, "#a", "eve");
    assert_eq!(
        state.conversation(a).unwrap().members_revision,
        joined_revision
    );
    let effects = apply(
        &mut state,
        Event::MemberRenamed {
            channel: "#a".into(),
            from: "eve".into(),
            to: "eva".into(),
        },
    );
    assert_eq!(effects, [Effect::MembersChanged(a)]);
    let effects = apply(
        &mut state,
        Event::MemberLeft {
            channel: "#a".into(),
            nickname: "bob".into(),
        },
    );
    assert_eq!(effects, [Effect::MembersChanged(a)]);
    let members: Vec<_> = state.conversation(a).unwrap().members.clone();
    assert_eq!(members, [Member::plain("eva"), Member::plain("me")]);
    let effects = apply(
        &mut state,
        Event::Parted {
            channel: "#a".into(),
            line: "parted #a".into(),
        },
    );
    assert_eq!(effects, [Effect::Parted(a)]);
    assert!(!state.is_active_channel(a));
    assert_eq!(
        state.conversation(a).unwrap().members_revision,
        joined_revision + 3
    );
    assert_eq!(server_texts(&state).last().unwrap(), "parted #a");
}

#[test]
fn a_typed_join_selects_its_channel_once() {
    let mut state = state();
    online(&mut state);
    let switch = JoinSwitch {
        channels: ["#b".to_owned()].into(),
        expected: state.selection(),
    };
    state.set_join_switch(NET, Some(switch));
    // A join from history confirms nothing.
    let mut replayed = joined("#b");
    if let Event::Joined { replayed, .. } = &mut replayed {
        *replayed = true;
    }
    assert!(apply(&mut state, replayed).is_empty());
    let effects = apply(&mut state, joined("#b"));
    let b = id(&state, "#b");
    assert_eq!(effects, [Effect::JoinSelected(b)]);
    assert_eq!(state.selection(), Selection::Channel(b));
    assert!(state.session(NET).unwrap().join_switch.is_none());
    assert!(apply(&mut state, joined("#b")).is_empty());
}

#[test]
fn a_typed_join_does_not_override_a_later_choice() {
    let mut state = state();
    online(&mut state);
    let a = id(&state, "#a");
    state.dispatch(Command::SelectChannel(a));
    let switch = JoinSwitch {
        channels: ["#b".to_owned()].into(),
        expected: state.selection(),
    };
    state.set_join_switch(NET, Some(switch));
    // The user looks at the server log meanwhile.
    state.dispatch(Command::SelectServer(NET));
    assert!(apply(&mut state, joined("#b")).is_empty());
    assert_eq!(state.selection(), Selection::Server(NET));
}

#[test]
fn channel_activity_is_logged_and_a_refused_join_is_shown() {
    let mut state = state();
    online(&mut state);
    let effects = apply(
        &mut state,
        Event::ChannelActivity {
            channel: "#a".into(),
            text: "bob has joined".into(),
            level: ActivityLevel::Note,
            meta: MessageMeta::live(),
            log: vec![ActivityLog {
                kind: LogKind::Join,
                nick: "bob".into(),
                body: String::new(),
            }],
        },
    );
    assert_eq!(
        effects,
        [Effect::Log(LogLine {
            private: false,
            conversation: "#a".into(),
            kind: LogKind::Join,
            nick: "bob".into(),
            body: String::new(),
            time: None,
        })]
    );
    state.expect_join(NET, "#new");
    apply(
        &mut state,
        Event::ChannelActivity {
            channel: "#new".into(),
            text: "Cannot join".into(),
            level: ActivityLevel::JoinFailed,
            meta: MessageMeta::live(),
            log: Vec::new(),
        },
    );
    assert_eq!(texts(&state, "#new"), ["Cannot join"]);
    assert!(!state.join_expected(NET, "#new"));
}

#[test]
fn a_topic_change_is_logged_but_the_topic_on_joining_is_not() {
    let mut state = state();
    online(&mut state);
    let topic = |changed_by: Option<&str>| Event::Topic {
        channel: "#a".into(),
        topic: "news".into(),
        changed_by: changed_by.map(str::to_owned),
        server_time: None,
    };
    assert!(apply(&mut state, topic(None)).is_empty());
    let effects = apply(&mut state, topic(Some("bob")));
    assert!(
        matches!(&effects[..], [Effect::Log(line)] if line.kind == LogKind::Topic),
        "{effects:?}"
    );
    assert_eq!(state.conversation(id(&state, "#a")).unwrap().topic, "news");
}

#[test]
fn a_rename_and_quit_reach_the_private_conversation() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, Event::PrivateMessage(incoming("bob", "hi")));
    let bob = state.private_id(NET, "bob").unwrap();
    let effects = apply(
        &mut state,
        Event::UserNickChanged {
            from: "Bob".into(),
            to: "rob".into(),
            line: "Bob is now known as rob".into(),
        },
    );
    assert!(
        matches!(&effects[..], [Effect::Log(line)] if line.kind == LogKind::Nick),
        "{effects:?}"
    );
    assert_eq!(state.private_id(NET, "rob"), Some(bob));
    let quit = |nickname: &str| Event::UserQuit {
        nickname: nickname.into(),
        reason: "bye".into(),
        line: "rob has quit (bye)".into(),
    };
    assert_eq!(apply(&mut state, quit("rob")).len(), 1);
    assert!(apply(&mut state, quit("nobody")).is_empty());
}

#[test]
fn a_renamed_peer_keeps_its_id_when_the_new_nickname_has_old_history() {
    let mut state = state();
    online(&mut state);
    apply(
        &mut state,
        Event::PrivateMessage(incoming("alice", "before")),
    );
    let alice = state.private_id(NET, "alice").unwrap();
    apply(
        &mut state,
        Event::PrivateMessage(incoming("bob", "old bob")),
    );
    let old_bob = state
        .conversations()
        .iter()
        .find(|conversation| conversation.name == "bob")
        .unwrap()
        .id;
    assert_ne!(alice, old_bob);

    apply(
        &mut state,
        Event::ConversationNickChanged {
            conversation: alice,
            from: "alice".into(),
            to: "bob".into(),
            line: "alice is now known as bob".into(),
        },
    );
    assert_eq!(state.conversation(alice).unwrap().name, "bob");
    apply(
        &mut state,
        Event::ConversationPrivateMessage {
            conversation: Some(alice),
            message: incoming("bob", "after"),
        },
    );

    let alice_chat = state.conversation(alice).unwrap();
    let bob_chat = state.conversation(old_bob).unwrap();
    assert_eq!(alice_chat.name, "bob");
    assert!(
        alice_chat
            .messages
            .iter()
            .any(|message| message.text == "after")
    );
    assert!(
        !bob_chat
            .messages
            .iter()
            .any(|message| message.text == "after")
    );
}

#[test]
fn id_resolved_private_rename_writes_the_same_nick_log_effect() {
    let mut state = state();
    online(&mut state);
    apply(
        &mut state,
        Event::PrivateMessage(incoming("alice", "before")),
    );
    let alice = state.private_id(NET, "alice").unwrap();

    let effects = apply(
        &mut state,
        Event::ConversationNickChanged {
            conversation: alice,
            from: "alice".into(),
            to: "rob".into(),
            line: "alice is now known as rob".into(),
        },
    );

    assert!(matches!(
        &effects[..],
        [Effect::Log(LogLine {
            private: true,
            conversation,
            kind: LogKind::Nick,
            nick,
            body,
            ..
        })] if conversation == "alice" && nick == "alice" && body == "rob"
    ));
    assert_eq!(state.conversation(alice).unwrap().name, "rob");
}

#[test]
fn conversation_identity_survives_reconnect_after_a_nickname_collision() {
    let mut state = state();
    online(&mut state);
    apply(
        &mut state,
        Event::PrivateMessage(incoming("bob", "old bob")),
    );
    let old_bob = state.private_id(NET, "bob").unwrap();
    let carol = ConversationId(999);
    apply(
        &mut state,
        Event::ConversationIdentified {
            id: carol,
            name: "carol".into(),
            kind: ConversationKind::Private {
                peer_key: "bob".into(),
            },
        },
    );
    apply(
        &mut state,
        Event::ConversationNickChanged {
            conversation: carol,
            from: "carol".into(),
            to: "bob".into(),
            line: "carol is now known as bob".into(),
        },
    );
    assert_eq!(state.conversation(carol).unwrap().name, "bob");
    assert!(state.conversation(old_bob).is_some());

    let rule = state.name_rule(NET);
    apply(
        &mut state,
        Event::SigningIn {
            name_rule: rule,
            line: "reconnected".into(),
        },
    );

    assert_eq!(state.conversation(carol).unwrap().name, "bob");
    assert!(state.conversation(old_bob).is_some());
}

#[test]
fn an_accepted_message_is_confirmed_once() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, joined("#a"));
    let effects = apply(
        &mut state,
        Event::OutgoingAccepted {
            local_id: Some(7),
            target: "#a".into(),
            place: Place::Channel,
            text: "helo".into(),
            notice: false,
            action: None,
        },
    );
    assert_eq!(
        effects,
        [Effect::OwnMessage(OwnMessage {
            local_id: Some(7),
            private: false,
            conversation: "#a".into(),
            own_nickname: "me".into(),
            text: "helo".into(),
            notice: false,
            action: None,
        })]
    );
    let confirmed = || Event::OutgoingConfirmed {
        local_id: 7,
        text: Some("hello".into()),
        action: None,
        meta: MessageMeta::live(),
    };
    apply(&mut state, confirmed());
    assert_eq!(texts(&state, "#a"), ["hello"]);
    assert!(state.session(NET).unwrap().pending_sends.is_empty());
    // A second confirmation changes no line.
    apply(&mut state, confirmed());
    assert_eq!(texts(&state, "#a"), ["hello"]);
}

#[test]
fn an_ended_session_fails_unconfirmed_messages_and_disconnecting_marks_the_logs() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, joined("#a"));
    apply(
        &mut state,
        Event::OutgoingAccepted {
            local_id: Some(1),
            target: "#a".into(),
            place: Place::Channel,
            text: "lost".into(),
            notice: false,
            action: None,
        },
    );
    apply(
        &mut state,
        Event::UserAccount {
            nickname: "Bob".into(),
            account: Some("bob".into()),
            realname: None,
        },
    );
    let effects = apply(&mut state, Event::SessionEnded);
    assert_eq!(effects, [Effect::DropOwnMessages]);
    assert!(messages(&state, "#a")[0].delivery_failed);
    assert!(state.session(NET).unwrap().user_accounts.is_empty());
    let disconnected = || Event::Disconnected {
        diagnostic: "Disconnected: gone".into(),
        reason: "gone".into(),
        line: "disconnected (gone)".into(),
    };
    let effects = apply(&mut state, disconnected());
    assert!(
        matches!(&effects[..], [Effect::Log(line)]
            if line.kind == LogKind::Quit && line.conversation == "#a" && line.body == "gone"),
        "{effects:?}"
    );
    assert_eq!(
        state.status(NET),
        Some(&ConnectionStatus::Disconnected("gone".into()))
    );
    let lines = texts(&state, "#a").len();
    // A failed retry says so in the server log only.
    assert!(apply(&mut state, disconnected()).is_empty());
    assert_eq!(texts(&state, "#a").len(), lines);
    assert_eq!(server_texts(&state).last().unwrap(), "disconnected (gone)");
}

#[test]
fn history_goes_to_its_conversation_and_stays_quiet() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, joined("#a"));
    apply(
        &mut state,
        Event::HistoryRequested {
            name: "carol".into(),
            channel: false,
            resumed: false,
        },
    );
    let carol = state.private_id(NET, "carol").unwrap();
    let line = Event::HistoryLine {
        name: "Carol".into(),
        channel: false,
        request: None,
        line: Box::new(TimelineLine {
            sender: "carol".into(),
            text: "earlier".into(),
            notice: false,
            action: false,
            attention: false,
            meta: MessageMeta::with_provenance(Provenance::Replayed),
        }),
    };
    assert!(apply(&mut state, line).is_empty());
    let effects = apply(
        &mut state,
        Event::HistoryEnded {
            name: "carol".into(),
            channel: false,
            gap_note: None,
        },
    );
    assert!(effects.is_empty());
    assert_eq!(state.conversation(carol).unwrap().messages.len(), 1);
    assert!(!state.is_unread(carol));
}

#[test]
fn history_response_stays_with_its_id_after_a_private_rename_collision() {
    let mut state = state();
    let renamed = ConversationId(40);
    let old_bob = ConversationId(41);
    apply(
        &mut state,
        Event::ConversationIdentified {
            id: renamed,
            name: "alice".into(),
            kind: ConversationKind::Private {
                peer_key: "alice".into(),
            },
        },
    );
    apply(
        &mut state,
        Event::HistoryRequested {
            name: "alice".into(),
            channel: false,
            resumed: false,
        },
    );
    apply(
        &mut state,
        Event::ConversationIdentified {
            id: old_bob,
            name: "bob".into(),
            kind: ConversationKind::Private {
                peer_key: "bob".into(),
            },
        },
    );
    apply(
        &mut state,
        Event::UserNickChanged {
            from: "alice".into(),
            to: "bob".into(),
            line: "alice is now known as bob".into(),
        },
    );

    apply(
        &mut state,
        Event::ConversationHistoryLine {
            conversation: renamed,
            request: None,
            line: Box::new(TimelineLine {
                sender: "alice".into(),
                text: "requested before the rename".into(),
                notice: false,
                action: false,
                attention: false,
                meta: MessageMeta::with_provenance(Provenance::Replayed),
            }),
        },
    );
    apply(
        &mut state,
        Event::ConversationHistoryEnded {
            conversation: renamed,
            gap_note: None,
        },
    );

    assert!(
        state
            .conversation(renamed)
            .unwrap()
            .messages
            .iter()
            .any(|message| message.text == "requested before the rename")
    );
    assert!(state.conversation(old_bob).unwrap().messages.is_empty());
}

#[test]
fn subscribers_keep_distinct_private_ids_that_share_a_display_name() {
    let active = Event::ConversationIdentified {
        id: ConversationId(70),
        name: "bob".into(),
        kind: ConversationKind::Private {
            peer_key: "bob".into(),
        },
    };
    let history = Event::ConversationIdentified {
        id: ConversationId(71),
        name: "bob".into(),
        kind: ConversationKind::Private {
            peer_key: "bob".into(),
        },
    };
    for events in [
        [active.clone(), history.clone()],
        [history.clone(), active.clone()],
    ] {
        let mut state = state();
        for event in events {
            apply(&mut state, event);
        }
        assert!(state.conversation(ConversationId(70)).is_some());
        assert!(state.conversation(ConversationId(71)).is_some());
    }
}

#[test]
fn private_messages_apply_to_the_conversation_id_selected_by_the_adapter() {
    let mut state = state();
    online(&mut state);
    apply(
        &mut state,
        Event::ConversationIdentified {
            id: ConversationId(10),
            name: "bob".into(),
            kind: ConversationKind::Private {
                peer_key: "bob".into(),
            },
        },
    );
    apply(
        &mut state,
        Event::ConversationPrivateMessage {
            conversation: Some(ConversationId(10)),
            message: incoming("bob", "older bob"),
        },
    );

    // The adapter's current route can have a larger ID than the history row.
    apply(
        &mut state,
        Event::ConversationIdentified {
            id: ConversationId(11),
            name: "bob".into(),
            kind: ConversationKind::Private {
                peer_key: "bob".into(),
            },
        },
    );
    apply(
        &mut state,
        Event::ConversationPrivateMessage {
            conversation: Some(ConversationId(11)),
            message: incoming("bob", "current bob"),
        },
    );

    assert_eq!(
        state.conversation(ConversationId(10)).unwrap().messages[0].text,
        "older bob"
    );
    assert_eq!(
        state.conversation(ConversationId(11)).unwrap().messages[0].text,
        "current bob"
    );
    assert_eq!(
        state
            .conversation(ConversationId(10))
            .unwrap()
            .messages
            .len(),
        1
    );
    assert_eq!(
        state
            .conversation(ConversationId(11))
            .unwrap()
            .messages
            .len(),
        1
    );
}

#[test]
fn conversation_history_request_uses_its_adapter_resolved_id() {
    let mut state = state();
    let id = ConversationId(27);
    apply(
        &mut state,
        Event::ConversationIdentified {
            id,
            name: "alice".into(),
            kind: ConversationKind::Private {
                peer_key: "alice".into(),
            },
        },
    );
    apply(
        &mut state,
        Event::ConversationHistoryRequested {
            conversation: id,
            resumed: false,
        },
    );

    apply(
        &mut state,
        Event::ConversationHistoryLine {
            conversation: id,
            request: None,
            line: Box::new(TimelineLine {
                sender: "alice".into(),
                text: "pinned history".into(),
                notice: false,
                action: false,
                attention: false,
                meta: MessageMeta::with_provenance(Provenance::Replayed),
            }),
        },
    );
    apply(
        &mut state,
        Event::ConversationHistoryEnded {
            conversation: id,
            gap_note: None,
        },
    );

    assert!(
        state
            .conversation(id)
            .unwrap()
            .messages
            .iter()
            .any(|message| { message.text == "pinned history" })
    );
}
