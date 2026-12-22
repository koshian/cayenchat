// SPDX-License-Identifier: MPL-2.0
use cayenchat_model::{MemberChange, Message};

use super::*;
use crate::{NetworkConfig, test_rules};

const NET: NetworkId = NetworkId(1);
const OTHER_NET: NetworkId = NetworkId(2);

const A: Option<ConversationId> = Some(ConversationId(1));
const B: Option<ConversationId> = Some(ConversationId(2));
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
fn apply_in(
    state: &mut AppState,
    conversation: Option<ConversationId>,
    event: Event,
    window_active: bool,
) -> Vec<Effect> {
    let notifications = rules();
    state.apply(
        NET,
        RoutedEvent {
            conversation,
            event,
        },
        &EventContext {
            notifications: &notifications,
            window_active,
        },
    )
}

fn apply(state: &mut AppState, conversation: Option<ConversationId>, event: Event) -> Vec<Effect> {
    apply_in(state, conversation, event, false)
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
        None,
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
        Some(curly),
        Event::Parted {
            channel: "#room{".into(),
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
        Some(curly),
        Event::OwnParted {
            channel: "#room{".into(),
            actor: "me".into(),
            reason: None,
            meta: MessageMeta::live(),
        },
    );
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0], Effect::Parted(id) if id == curly));
    assert!(matches!(&effects[1], Effect::Log(line) if line.conversation == "#room{"));
    assert!(state.is_active_channel(square));
    assert!(!state.is_active_channel(curly));
    assert_eq!(
        state.conversation(curly).unwrap().messages[0].text,
        "me has left"
    );

    let notifications = rules();
    state.apply(
        OTHER_NET,
        RoutedEvent {
            conversation: None,
            event: Event::ServerNotice("other server event".into()),
        },
        &EventContext {
            notifications: &notifications,
            window_active: false,
        },
    );

    let effects = apply(
        &mut state,
        Some(square),
        Event::ChannelActivity {
            channel: "#room{".into(),
            actor: "bob".into(),
            change: ActivityChange::Left { reason: None },
            members: Vec::new(),
            meta: MessageMeta::live(),
        },
    );

    assert_eq!(
        state.conversation(square).unwrap().messages[0].text,
        "bob has left"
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
        Some(square),
        Event::ChannelActivity {
            channel: "#room{".into(),
            actor: "bob".into(),
            change: ActivityChange::Left { reason: None },
            members: Vec::new(),
            meta: MessageMeta::live(),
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
        Some(square),
        Event::Parted {
            channel: "#room{".into(),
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
            None,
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
        None,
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
    apply(&mut state, A, joined("#a"));
    apply(&mut state, B, joined("#b"));
    let b = id(&state, "#b");
    let mut message = incoming("bob", "me: hi");
    message.mentioned = true;
    let effects = apply(&mut state, B, said("#b", message));
    assert_eq!(
        effects,
        [Effect::Received(Received {
            channel: Some("#b".into()),
            channel_id: Some(b),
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
    let effects = apply_in(&mut state, A, said("#a", message.clone()), true);
    assert!(
        matches!(&effects[..], [Effect::Received(received)] if received.notify.is_none()),
        "{effects:?}"
    );
    assert!(!state.has_attention());
    // The same selection in a window the user is not in front of.
    let effects = apply(&mut state, A, said("#a", message));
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
    assert!(apply(&mut state, B, said("#b", message.clone())).is_empty());
    assert!(!state.is_highlighted(id(&state, "#b")));
    // The same message again is dropped with its effects.
    assert!(apply(&mut state, B, said("#b", message)).is_empty());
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

    apply(&mut state, None, Event::NameRule(test_rules::BRACKETS));
    apply(
        &mut state,
        Some(second),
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
        Some(second),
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
        Some(second),
        Event::Parted {
            channel: "#room{".into(),
        },
    );
    assert_eq!(effects, [Effect::Parted(second)]);
    assert_eq!(state.older_history_target(NET, delayed_request), None);

    let line_count = state.conversation(second).unwrap().messages.len();
    apply(
        &mut state,
        Some(second),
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
        Some(second),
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

    apply(&mut state, None, Event::NameRule(test_rules::BRACKETS));
    apply(
        &mut state,
        Some(second),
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
        Some(second),
        Event::OlderHistoryEnded {
            channel: "#room{".into(),
            request,
            outcome: OlderHistory::More,
        },
    );

    let effects = apply(
        &mut state,
        Some(second),
        Event::Parted {
            channel: "#room{".into(),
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
    apply(&mut state, None, Event::NameRule(test_rules::BRACKETS));

    let effects = apply(
        &mut state,
        Some(square),
        Event::Parted {
            channel: "#room{".into(),
        },
    );
    assert_eq!(effects, [Effect::Parted(square)]);
    assert_eq!(state.older_history_target(NET, request), None);
    assert!(!state.is_active_channel(square));

    apply(
        &mut state,
        Some(square),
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
        Some(square),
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
    apply(&mut state, None, Event::NameRule(test_rules::BRACKETS));
    apply(
        &mut state,
        Some(square),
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
        Some(square),
        Event::OlderHistoryEnded {
            channel: "#room[".into(),
            request,
            outcome: OlderHistory::More,
        },
    );
    assert_eq!(state.older_history_in_flight(square), None);

    let effects = apply(
        &mut state,
        Some(square),
        Event::Parted {
            channel: "#room{".into(),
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
        apply(&mut state, A, said("#a", incoming("bob", text)));
    }
    assert_eq!(texts(&state, "#a"), ["one", "two", "three"]);
}

#[test]
fn a_private_message_opens_a_conversation_but_a_notice_does_not() {
    let mut state = state();
    online(&mut state);
    let mut notice = incoming("Serv", "welcome");
    notice.kind = Kind::Notice;
    let effects = apply(&mut state, None, Event::PrivateMessage(notice));
    assert!(state.private_id(NET, "serv").is_none());
    assert_eq!(server_texts(&state).last().unwrap(), "-Serv- welcome");
    // A line only the server log keeps is not written to a file.
    assert!(effects.is_empty(), "{effects:?}");
    let bob = state
        .private_conversation_with_id(NET, "bob", "Bob", ConversationId(3))
        .unwrap();
    let effects = apply(
        &mut state,
        Some(bob),
        Event::PrivateMessage(incoming("Bob", "hi")),
    );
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
    let effects = apply(&mut state, Some(bob), Event::PrivateMessage(notice));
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
        let name = format!("u{index}");
        let peer = state
            .private_conversation_with_id(NET, &name, &name, ConversationId(index as u32 + 3))
            .unwrap();
        apply(
            &mut state,
            Some(peer),
            Event::PrivateMessage(incoming(&format!("u{index}"), "hi")),
        );
    }
    let effects = apply(
        &mut state,
        None,
        Event::PrivateMessage(incoming("late", "hello")),
    );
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
    apply(&mut state, A, joined("#a"));
    assert!(!state.join_expected(NET, "#a"));
    let a = id(&state, "#a");
    assert!(state.is_active_channel(a));
    let effects = apply(
        &mut state,
        A,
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
            A,
            list_change(MemberChange::Joined {
                nickname: "eve".into()
            }),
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
        A,
        list_change(MemberChange::Renamed {
            from: "eve".into(),
            to: "eva".into(),
        }),
    );
    assert_eq!(effects, [Effect::MembersChanged(a)]);
    let effects = apply(
        &mut state,
        A,
        list_change(MemberChange::Left {
            nickname: "bob".into(),
        }),
    );
    assert_eq!(effects, [Effect::MembersChanged(a)]);
    let members: Vec<_> = state.conversation(a).unwrap().members.clone();
    assert_eq!(members, [Member::plain("eva"), Member::plain("me")]);
    let effects = apply(
        &mut state,
        A,
        Event::Parted {
            channel: "#a".into(),
        },
    );
    assert_eq!(effects, [Effect::Parted(a)]);
    assert!(!state.is_active_channel(a));
    assert_eq!(
        state.conversation(a).unwrap().members_revision,
        joined_revision + 3
    );
}

/// A change to `#a`'s list that comes with a replayed activity, which logs
/// nothing, so only the list change shows in the effects.
fn list_change(change: MemberChange) -> Event {
    Event::ChannelActivity {
        channel: "#a".into(),
        actor: "x".into(),
        change: ActivityChange::Joined { mask: None },
        members: vec![change],
        meta: MessageMeta::with_provenance(Provenance::Replayed),
    }
}

#[test]
fn a_typed_join_selects_its_channel_once() {
    let mut state = state();
    online(&mut state);
    let switch = JoinSwitch {
        request_id: 1,
        channels: ["#b".to_owned()].into(),
        expected: state.selection(),
    };
    state.set_join_switch(NET, Some(switch));
    // A join from history confirms nothing.
    let mut replayed = joined("#b");
    if let Event::Joined { replayed, .. } = &mut replayed {
        *replayed = true;
    }
    assert!(apply(&mut state, B, replayed).is_empty());
    let effects = apply(&mut state, B, joined("#b"));
    let b = id(&state, "#b");
    assert_eq!(
        effects,
        [Effect::JoinSelected {
            view: ViewId::PRIMARY,
            conversation: b
        }]
    );
    assert_eq!(state.selection(), Selection::Channel(b));
    assert!(state.join_switch(NET).is_none());
    assert!(apply(&mut state, B, joined("#b")).is_empty());
}

#[test]
fn a_typed_join_does_not_override_a_later_choice() {
    let mut state = state();
    online(&mut state);
    let a = id(&state, "#a");
    state.dispatch(Command::SelectChannel(a));
    let switch = JoinSwitch {
        request_id: 1,
        channels: ["#b".to_owned()].into(),
        expected: state.selection(),
    };
    state.set_join_switch(NET, Some(switch));
    // The user looks at the server log meanwhile.
    state.dispatch(Command::SelectServer(NET));
    assert!(apply(&mut state, B, joined("#b")).is_empty());
    assert_eq!(state.selection(), Selection::Server(NET));
}

#[test]
fn channel_activity_is_logged_and_a_refused_join_is_shown() {
    let mut state = state();
    online(&mut state);
    let effects = apply(
        &mut state,
        A,
        Event::ChannelActivity {
            channel: "#a".into(),
            actor: "bob".into(),
            change: ActivityChange::Joined { mask: None },
            members: Vec::new(),
            meta: MessageMeta::live(),
        },
    );
    assert_eq!(
        effects,
        [Effect::Log(LogLine {
            private: false,
            channel_id: Some(id(&state, "#a")),
            conversation: "#a".into(),
            kind: LogKind::Join,
            nick: "bob".into(),
            body: String::new(),
            time: None,
        })]
    );
    state.expect_join(NET, "#new");
    let new_channel = state
        .ensure_channel_with_id(NET, "#new", ConversationId(3))
        .unwrap();
    apply(
        &mut state,
        Some(new_channel),
        Event::ChannelActivity {
            channel: "#new".into(),
            actor: "server".into(),
            change: ActivityChange::JoinFailed {
                banned: false,
                reason: "full".into(),
            },
            members: Vec::new(),
            meta: MessageMeta::live(),
        },
    );
    assert_eq!(texts(&state, "#new"), ["Cannot join: full"]);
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
    assert!(apply(&mut state, A, topic(None)).is_empty());
    let effects = apply(&mut state, A, topic(Some("bob")));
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
    let bob = state
        .private_conversation_with_id(NET, "bob", "Bob", ConversationId(3))
        .unwrap();
    apply(
        &mut state,
        Some(bob),
        Event::PrivateMessage(incoming("bob", "hi")),
    );
    let bob = state.private_id(NET, "bob").unwrap();
    let effects = apply(
        &mut state,
        Some(bob),
        Event::UserNickChanged {
            from: "Bob".into(),
            to: "rob".into(),
        },
    );
    assert!(
        matches!(&effects[..], [Effect::Log(line)] if line.kind == LogKind::Nick),
        "{effects:?}"
    );
    assert_eq!(state.private_id(NET, "rob"), Some(bob));
    let quit = |nickname: &str| Event::UserQuit {
        nickname: nickname.into(),
        reason: Some("bye".into()),
    };
    assert_eq!(apply(&mut state, Some(bob), quit("rob")).len(), 1);
    assert!(apply(&mut state, None, quit("nobody")).is_empty());
}

#[test]
fn an_accepted_message_is_confirmed_once() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, A, joined("#a"));
    let effects = apply(
        &mut state,
        A,
        Event::OutgoingAccepted {
            local_id: Some(7),
            conversation: None,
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
            channel_id: Some(id(&state, "#a")),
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
    apply(&mut state, None, confirmed());
    assert_eq!(texts(&state, "#a"), ["hello"]);
    assert!(state.session(NET).unwrap().pending_sends.is_empty());
    // A second confirmation changes no line.
    apply(&mut state, None, confirmed());
    assert_eq!(texts(&state, "#a"), ["hello"]);
}

#[test]
fn an_ended_session_fails_unconfirmed_messages_and_disconnecting_marks_the_logs() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, A, joined("#a"));
    apply(
        &mut state,
        A,
        Event::OutgoingAccepted {
            local_id: Some(1),
            conversation: None,
            target: "#a".into(),
            place: Place::Channel,
            text: "lost".into(),
            notice: false,
            action: None,
        },
    );
    apply(
        &mut state,
        None,
        Event::UserAccount {
            nickname: "Bob".into(),
            account: Some("bob".into()),
            realname: None,
        },
    );
    let effects = apply(&mut state, None, Event::SessionEnded);
    assert_eq!(effects, [Effect::DropOwnMessages]);
    assert!(messages(&state, "#a")[0].delivery_failed);
    assert!(state.session(NET).unwrap().user_accounts.is_empty());
    let disconnected = || Event::Disconnected {
        diagnostic: "Disconnected: gone".into(),
        reason: "gone".into(),
        line: "disconnected (gone)".into(),
    };
    let effects = apply(&mut state, None, disconnected());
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
    assert!(apply(&mut state, None, disconnected()).is_empty());
    assert_eq!(texts(&state, "#a").len(), lines);
    assert_eq!(server_texts(&state).last().unwrap(), "disconnected (gone)");
}

#[test]
fn history_goes_to_its_conversation_and_stays_quiet() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, A, joined("#a"));
    let carol = state
        .private_conversation_with_id(NET, "carol", "Carol", ConversationId(3))
        .unwrap();
    apply(
        &mut state,
        Some(carol),
        Event::HistoryRequested {
            name: "carol".into(),
            channel: false,
            resumed: false,
        },
    );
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
    assert!(apply(&mut state, Some(carol), line).is_empty());
    let effects = apply(
        &mut state,
        Some(carol),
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

/// A message is logged and notified under the name the server used, not the
/// name its conversation was registered with: two conversations may share a
/// registered name and be told apart only by the joined spelling.
#[test]
fn a_channel_message_is_logged_under_the_name_the_server_used() {
    let mut state = state();
    online(&mut state);
    apply(&mut state, A, joined("#a"));
    let effects = apply(&mut state, A, said("#a{", incoming("bob", "hi")));
    assert!(
        matches!(&effects[..], [Effect::Received(received)]
            if received.channel.as_deref() == Some("#a{")),
        "{effects:?}"
    );
}

#[test]
fn a_replayed_activity_is_shown_but_not_logged_again() {
    let mut state = state();
    online(&mut state);
    let activity = |meta| Event::ChannelActivity {
        channel: "#a".into(),
        actor: "bob".into(),
        change: ActivityChange::Joined { mask: None },
        members: Vec::new(),
        meta,
    };
    let live = apply(&mut state, A, activity(MessageMeta::live()));
    assert!(matches!(&live[..], [Effect::Log(line)] if line.kind == LogKind::Join));
    let replayed = apply(
        &mut state,
        A,
        activity(MessageMeta::with_provenance(Provenance::Replayed)),
    );
    assert!(replayed.is_empty(), "{replayed:?}");
    assert_eq!(texts(&state, "#a"), ["bob has joined", "bob has joined"]);
}

#[test]
fn a_start_given_up_leaves_a_signed_in_connection_alone() {
    let mut state = state();
    state.connection_pending(NET, "Connecting…".into());
    assert_eq!(state.status(NET), Some(&ConnectionStatus::Connecting));
    assert_eq!(state.server_messages(NET).len(), 1);
    state.connection_not_started(NET, "cancelled".into());
    assert_eq!(
        state.status(NET),
        Some(&ConnectionStatus::Disconnected("cancelled".into()))
    );

    online(&mut state);
    state.connection_not_started(NET, "late".into());
    assert_eq!(state.status(NET), Some(&ConnectionStatus::Online));
}

#[test]
fn announcing_and_giving_up_a_start_changes_nothing_after_sign_in() {
    let announce_and_give_up = |state: &mut AppState| {
        let status = state.status(NET).cloned();
        let server_log = state.server_messages(NET).len();
        state.connection_pending(NET, "Connecting…".into());
        state.connection_not_started(NET, "cancelled".into());
        assert_eq!(state.status(NET).cloned(), status);
        assert_eq!(state.server_messages(NET).len(), server_log);
    };

    let mut state = state();
    apply(
        &mut state,
        None,
        Event::SigningIn {
            name_rule: test_rules::ASCII,
            line: "connected".into(),
        },
    );
    announce_and_give_up(&mut state);

    online(&mut state);
    apply(&mut state, A, joined("#a"));
    apply(
        &mut state,
        A,
        Event::OutgoingAccepted {
            local_id: Some(1),
            conversation: None,
            target: "#a".into(),
            place: Place::Channel,
            text: "waiting".into(),
            notice: false,
            action: None,
        },
    );
    announce_and_give_up(&mut state);
    assert!(state.is_online(NET));
    assert!(state.is_active_channel(id(&state, "#a")));
    assert!(state.session(NET).unwrap().pending_sends.contains_key(&1));
    assert!(!messages(&state, "#a")[0].delivery_failed);
}
