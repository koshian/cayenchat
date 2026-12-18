// SPDX-License-Identifier: MPL-2.0
//! Two views of one set of conversations: what is shared, and what is each
//! view's own.
use cayenchat_model::{ConversationId, NetworkId};

use crate::{
    AppState, Command, Kind, MessageMeta, NetworkConfig, Selection, ViewId,
    commands::{Effect as CommandEffect, Refusal},
    events::{Effect, Event, EventContext, Incoming, JoinSwitch, Place, RoutedEvent},
    notifications::NotificationRules,
    test_rules,
};

const NET: NetworkId = NetworkId(1);

/// A state with `#a`, `#b` and `#c`, online and joined to `#a` and `#b`,
/// and a second view. Both views start on the same selection.
fn two_views() -> (
    AppState,
    ViewId,
    ConversationId,
    ConversationId,
    ConversationId,
) {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: vec!["#a".into(), "#b".into(), "#c".into()],
        name_rule: test_rules::BRACKETS,
    }]);
    let other = state.open_view();
    let id = |state: &AppState, name: &str| state.channel_id(NET, name).unwrap();
    let (a, b, c) = (id(&state, "#a"), id(&state, "#b"), id(&state, "#c"));
    apply(
        &mut state,
        None,
        Event::Online {
            nickname: "me".into(),
            line: "registered".into(),
        },
    );
    for (channel, conversation) in [("#a", a), ("#b", b)] {
        apply(&mut state, Some(conversation), joined(channel));
    }
    (state, other, a, b, c)
}

fn joined(channel: &str) -> Event {
    Event::Joined {
        channel: channel.into(),
        replayed: false,
        line: format!("joined {channel}"),
    }
}

fn apply(state: &mut AppState, conversation: Option<ConversationId>, event: Event) -> Vec<Effect> {
    let notifications = NotificationRules {
        enabled: true,
        mentions: true,
        ..NotificationRules::default()
    };
    state.apply(
        NET,
        RoutedEvent {
            conversation,
            event,
        },
        &EventContext {
            notifications: &notifications,
            window_active: true,
        },
    )
}

fn said(channel: &str, text: &str, mentioned: bool) -> Event {
    Event::ChannelMessage {
        channel: channel.into(),
        message: Incoming {
            sender: "bob".into(),
            text: text.into(),
            kind: Kind::Message,
            meta: MessageMeta::live(),
            mentioned,
            keyword: false,
        },
    }
}

#[test]
fn views_select_and_read_independently() {
    let (mut state, other, a, b, c) = two_views();
    state.dispatch(Command::SelectChannel(a));
    state.dispatch_in(other, Command::SelectChannel(b));
    assert_eq!(state.selection(), Selection::Channel(a));
    assert_eq!(state.selection_in(other), Selection::Channel(b));

    // Each view marks what it is not showing.
    apply(&mut state, Some(a), said("#a", "one", false));
    apply(&mut state, Some(b), said("#b", "two", false));
    apply(&mut state, Some(c), said("#c", "three", false));
    assert!(!state.is_unread(a) && state.is_unread(b) && state.is_unread(c));
    assert!(state.is_unread_in(other, a) && !state.is_unread_in(other, b));
    assert!(state.is_unread_in(other, c));

    // Opening a conversation in one view reads it there only.
    state.dispatch(Command::SelectChannel(b));
    assert!(!state.is_unread(b));
    assert!(!state.is_unread_in(other, b));
    state.dispatch_in(other, Command::SelectChannel(a));
    assert!(!state.is_unread_in(other, a));
    assert!(state.is_unread_in(other, c) && state.is_unread(c));
    assert_eq!(state.selection(), Selection::Channel(b));
}

#[test]
fn cycling_unread_channels_uses_the_requesting_views_marks() {
    let (mut state, other, a, b, c) = two_views();
    state.dispatch(Command::SelectChannel(a));
    state.dispatch_in(other, Command::SelectChannel(a));
    apply(&mut state, Some(c), said("#c", "three", false));
    state.dispatch(Command::SelectChannel(c));
    // The primary view read `#c`; the other one still has it unread.
    let effects = state.dispatch_in(other, Command::NextUnreadChannel);
    assert_eq!(state.selection_in(other), Selection::Channel(c));
    assert_eq!(effects, [CommandEffect::OpenedUnread(c)]);
    assert_eq!(state.selection(), Selection::Channel(c));
    let _ = b;
}

#[test]
fn notified_lines_are_visited_per_view() {
    let (mut state, other, a, b, _) = two_views();
    state.dispatch(Command::SelectChannel(a));
    state.dispatch_in(other, Command::SelectChannel(a));
    // The window shows `#a` to the primary view only.
    let effects = apply(&mut state, Some(b), said("#b", "hi me", true));
    // One desktop notification, whatever the number of views.
    let received = effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Received(_)))
        .count();
    assert_eq!(received, 1);
    assert!(state.has_attention());
    assert!(state.has_attention_in(other));

    let effects = state.dispatch(Command::NextNotifiedMessage);
    assert!(
        matches!(effects[..], [CommandEffect::Reveal { conversation, .. }] if conversation == b)
    );
    assert_eq!(state.selection(), Selection::Channel(b));
    assert!(!state.has_attention());
    // The other view has not visited it and has not moved.
    assert!(state.has_attention_in(other));
    assert_eq!(state.selection_in(other), Selection::Channel(a));
}

#[test]
fn a_joined_channel_is_selected_only_by_the_view_that_asked() {
    let (mut state, other, a, _, c) = two_views();
    state.dispatch(Command::SelectChannel(a));
    state.dispatch_in(other, Command::SelectChannel(a));
    for view in [ViewId::PRIMARY, other] {
        state.set_join_switch_in(
            view,
            NET,
            Some(JoinSwitch {
                channels: ["#c".to_owned()].into(),
                expected: Selection::Channel(a),
            }),
        );
    }
    // The second view moved on before the answer arrived.
    state.dispatch_in(other, Command::SelectServer(NET));

    let effects = apply(&mut state, Some(c), joined("#c"));
    assert_eq!(
        effects,
        [Effect::JoinSelected {
            view: ViewId::PRIMARY,
            conversation: c
        }]
    );
    assert_eq!(state.selection(), Selection::Channel(c));
    assert_eq!(state.selection_in(other), Selection::Server(NET));
    assert!(state.join_switch(NET).is_none());
    assert!(state.join_switch_in(other, NET).is_none());
}

#[test]
fn a_join_typed_in_one_view_leaves_the_other_alone() {
    let (mut state, other, a, _, c) = two_views();
    state.dispatch(Command::SelectChannel(a));
    state.dispatch_in(other, Command::SelectChannel(a));
    state.dispatch_in(
        other,
        Command::ExpectJoins {
            network: NET,
            channels: &[("#c", Some(c))],
        },
    );
    assert!(state.join_switch(NET).is_none());
    let effects = apply(&mut state, Some(c), joined("#c"));
    assert_eq!(
        effects,
        [Effect::JoinSelected {
            view: other,
            conversation: c
        }]
    );
    assert_eq!(state.selection(), Selection::Channel(a));
    assert_eq!(state.selection_in(other), Selection::Channel(c));
}

#[test]
fn a_send_keeps_its_destination_when_a_view_changes_selection() {
    let (mut state, other, a, b, _) = two_views();
    state.dispatch(Command::SelectChannel(a));
    state.dispatch_in(other, Command::SelectChannel(a));
    let effects = state.dispatch_in(
        other,
        Command::SendText {
            text: "hello",
            notice: false,
        },
    );
    let CommandEffect::SendMessage {
        conversation, text, ..
    } = &effects[0]
    else {
        panic!("{effects:?}");
    };
    assert_eq!((*conversation, text.as_str()), (a, "hello"));

    // Either view selecting something else later does not retarget it: the
    // acceptance names the conversation of the request.
    state.dispatch(Command::SelectChannel(b));
    state.dispatch_in(other, Command::SelectChannel(b));
    let accepted = Event::OutgoingAccepted {
        local_id: Some(7),
        conversation: Some(a),
        target: "#a".into(),
        place: Place::Channel,
        text: "hello".into(),
        notice: false,
        action: None,
    };
    let effects = apply(&mut state, Some(a), accepted);
    assert!(
        matches!(&effects[..], [Effect::OwnMessage(own)] if own.conversation == "#a"),
        "{effects:?}"
    );
    assert_eq!(state.session(NET).unwrap().pending_sends.len(), 1);
    assert!(state.conversation(b).unwrap().messages.is_empty());
}

#[test]
fn a_send_confirmation_or_failure_reaches_the_same_line_once() {
    for fail in [false, true] {
        let (mut state, other, a, b, _) = two_views();
        state.dispatch(Command::SelectChannel(a));
        state.dispatch_in(other, Command::SelectChannel(b));
        apply(
            &mut state,
            Some(a),
            Event::OutgoingAccepted {
                local_id: Some(7),
                conversation: Some(a),
                target: "#a".into(),
                place: Place::Channel,
                text: "helo".into(),
                notice: false,
                action: None,
            },
        );
        let settle = |state: &mut AppState| {
            let event = if fail {
                Event::OutgoingFailed {
                    local_id: 7,
                    line: "not sent".into(),
                }
            } else {
                Event::OutgoingConfirmed {
                    local_id: 7,
                    text: Some("hello".into()),
                    action: None,
                    meta: MessageMeta::live(),
                }
            };
            apply(state, None, event);
        };
        let line = |state: &AppState| {
            state
                .conversation(a)
                .unwrap()
                .messages
                .iter()
                .map(|m| (m.text.clone(), m.delivery_failed))
                .collect::<Vec<_>>()
        };
        settle(&mut state);
        let once = line(&state);
        // Selection changes in either view and a repeated answer change
        // nothing: the line exists once.
        state.dispatch(Command::SelectChannel(b));
        state.dispatch_in(other, Command::SelectChannel(a));
        settle(&mut state);
        assert_eq!(line(&state), once);
        assert_eq!(once.len(), 1, "fail={fail}: {once:?}");
        assert_eq!(once[0].1, fail);
        assert!(state.conversation(b).unwrap().messages.is_empty());
    }
}

#[test]
fn removing_a_conversation_moves_every_view_that_showed_it() {
    let (mut state, other, a, b, _) = two_views();
    state.dispatch(Command::SelectChannel(b));
    state.dispatch_in(other, Command::SelectChannel(b));
    state.dispatch_in(other, Command::SelectChannel(a));
    state.dispatch(Command::RemoveChannel(b));
    assert_eq!(state.selection(), Selection::Server(NET));
    assert_eq!(state.selection_in(other), Selection::Channel(a));
    // `b` was the other view's previous channel and is gone there too.
    state.dispatch_in(other, Command::PreviousSelectedChannel);
    assert_eq!(state.selection_in(other), Selection::Channel(a));
}

#[test]
fn a_send_to_a_server_is_refused_for_that_view_only() {
    let (mut state, other, a, _, _) = two_views();
    state.dispatch(Command::SelectChannel(a));
    state.dispatch_in(other, Command::SelectServer(NET));
    let send = Command::SendText {
        text: "x",
        notice: false,
    };
    assert_eq!(
        state.dispatch_in(other, send),
        [CommandEffect::Refused(Refusal::NoChannel)]
    );
    assert!(matches!(
        state.dispatch(send)[..],
        [CommandEffect::SendMessage { .. }]
    ));
}

#[test]
fn a_closed_view_is_forgotten() {
    let (mut state, other, a, _, _) = two_views();
    state.close_view(other);
    assert_eq!(state.selection_in(other), Selection::None);
    apply(&mut state, Some(a), said("#a", "x", false));
    state.close_view(ViewId::PRIMARY);
    assert_eq!(state.selection(), Selection::Channel(a));
}

#[test]
fn a_closed_view_cannot_change_shared_state() {
    let (mut state, other, a, _, _) = two_views();
    state.dispatch(Command::SelectChannel(a));
    state.close_view(other);
    assert!(
        state
            .dispatch_in(other, Command::RemoveChannel(a))
            .is_empty()
    );
    assert_eq!(state.selection(), Selection::Channel(a));
}

#[test]
fn removing_a_network_drops_its_join_waits_in_every_view() {
    let (mut state, other, _, _, c) = two_views();
    for view in [ViewId::PRIMARY, other] {
        state.dispatch_in(
            view,
            Command::ExpectJoins {
                network: NET,
                channels: &[("#c", Some(c))],
            },
        );
    }
    assert!(state.join_switch_in(other, NET).is_some());
    state.sync_networks(&[]);
    assert!(state.join_switch(NET).is_none());
    assert!(state.join_switch_in(other, NET).is_none());
}
