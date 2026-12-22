// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{ConnectionStatus, Kind, NetworkConfig, test_rules::ASCII};
use cayenchat_model::Provenance;

const NET: NetworkId = NetworkId(1);

/// One online network whose channels are all joined.
fn state(channels: &[&str]) -> AppState {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NET,
        name: "net".into(),
        channels: channels.iter().map(|name| (*name).to_owned()).collect(),
        name_rule: ASCII,
    }]);
    state.set_status(NET, ConnectionStatus::Online);
    for channel in channels {
        state.joined_channel(NET, channel);
    }
    state
}

fn id(state: &AppState, channel: &str) -> ConversationId {
    state.channel_id(NET, channel).unwrap()
}

fn message(state: &mut AppState, channel: &str) {
    state.append_channel_message(NET, channel, "bob", "hi", Kind::Message, Provenance::Live);
}

#[test]
fn selecting_an_unread_channel_tells_the_host_once() {
    let mut state = state(&["#a", "#b"]);
    let (a, b) = (id(&state, "#a"), id(&state, "#b"));
    state.dispatch(Command::SelectChannel(a));
    message(&mut state, "#b");

    let effects = state.dispatch(Command::NextUnreadChannel);
    assert_eq!(state.selection(), Selection::Channel(b));
    assert!(!state.is_unread(b));
    assert_eq!(effects, [Effect::OpenedUnread(b)]);

    assert!(state.dispatch(Command::PreviousSelectedChannel).is_empty());
    assert_eq!(state.selection(), Selection::Channel(a));
}

#[test]
fn a_jump_to_a_notified_line_asks_to_show_it_instead() {
    let mut state = state(&["#a", "#b"]);
    let (a, b) = (id(&state, "#a"), id(&state, "#b"));
    state.dispatch(Command::SelectChannel(a));
    message(&mut state, "#b");
    state.note_attention(b);

    let sequence = state.latest_sequence();
    assert_eq!(
        state.dispatch(Command::NextNotifiedMessage),
        [Effect::Reveal {
            conversation: b,
            sequence
        }]
    );
    assert_eq!(state.selection(), Selection::Channel(b));
    assert!(state.dispatch(Command::NextNotifiedMessage).is_empty());
}

#[test]
fn moves_and_groups_ask_for_the_layout_to_be_saved() {
    let mut state = state(&["#a", "#b", "#c"]);
    let (a, b) = (id(&state, "#a"), id(&state, "#b"));
    let saved = [Effect::SaveLayout(Some(NET))];

    let top = Command::MoveConversation {
        id: b,
        to: MoveTo::First,
    };
    assert_eq!(state.dispatch(top), saved);
    assert_eq!(state.display_tree().conversations().next(), Some(b));
    // Already there: nothing changed.
    assert!(state.dispatch(top).is_empty());

    let create = Command::CreateGroup {
        name: "work",
        first: a,
    };
    assert_eq!(state.dispatch(create), saved);
    let group = state.groups()[0].id;
    assert!(state.is_grouped(a));
    assert!(
        state
            .dispatch(Command::CreateGroup {
                name: "  ",
                first: b
            })
            .is_empty()
    );
    // Right after a channel of the group: it joins the group.
    assert_eq!(
        state.dispatch(Command::MoveAfter { id: b, other: a }),
        saved
    );
    assert!(state.is_grouped(b));
    assert_eq!(state.dispatch(Command::ReturnToServer(b)), saved);
    assert!(state.dispatch(Command::ReturnToServer(b)).is_empty());
    assert_eq!(state.dispatch(Command::MoveToGroup { id: b, group }), saved);

    let layout = [Effect::SaveLayout(None)];
    let rename = Command::RenameGroup {
        id: group,
        name: "play",
    };
    assert_eq!(state.dispatch(rename), layout);
    let collapse = Command::SetGroupCollapsed {
        id: group,
        collapsed: true,
    };
    assert_eq!(state.dispatch(collapse), layout);
    assert!(state.dispatch(collapse).is_empty());
    assert_eq!(state.dispatch(Command::DeleteGroup(group)), layout);
    assert!(state.groups().is_empty());
}

#[test]
fn removed_conversations_are_forgotten_by_the_host() {
    let mut state = state(&["#a"]);
    let a = id(&state, "#a");
    state.dispatch(Command::SelectChannel(a));

    let open = Command::OpenPrivate {
        id: ConversationId(2),
        network: NET,
        peer_key: "bob",
        name: "Bob",
    };
    let effects = state.dispatch(open);
    let bob = state.private_id(NET, "bob").unwrap();
    // Opening does not select: the host does, once it can draw it.
    assert_eq!(effects, [Effect::Select(bob)]);
    assert_eq!(state.selection(), Selection::Channel(a));

    // A channel is not closed as a private conversation, nor the reverse.
    assert!(state.dispatch(Command::ClosePrivate(a)).is_empty());
    assert!(state.dispatch(Command::RemoveChannel(bob)).is_empty());
    assert_eq!(
        state.dispatch(Command::ClosePrivate(bob)),
        [Effect::Forget(bob)]
    );
    assert_eq!(
        state.dispatch(Command::RemoveChannel(a)),
        [Effect::Forget(a), Effect::SaveLayout(Some(NET))]
    );
    assert_eq!(state.selection(), Selection::Server(NET));
}

#[test]
fn a_private_conversation_over_the_limit_is_refused() {
    let mut state = state(&[]);
    for n in 0..crate::MAX_PRIVATE_CONVERSATIONS_PER_NETWORK {
        let name = format!("peer{n}");
        state.dispatch(Command::OpenPrivate {
            id: ConversationId(n as u32 + 1),
            network: NET,
            peer_key: &name,
            name: &name,
        });
    }
    assert_eq!(
        state.dispatch(Command::OpenPrivate {
            id: ConversationId(99999),
            network: NET,
            peer_key: "one-more",
            name: "one-more",
        }),
        [Effect::Refused(Refusal::PrivateLimit)]
    );
}

#[test]
fn typed_text_goes_to_the_selected_conversation_once_it_is_joined() {
    let mut state = state(&["#a"]);
    let text = Command::SendText {
        text: "hello",
        notice: true,
    };
    state.dispatch(Command::SelectServer(NET));
    assert_eq!(state.dispatch(text), [Effect::Refused(Refusal::NoChannel)]);

    let a = id(&state, "#a");
    state.dispatch(Command::SelectChannel(a));
    assert_eq!(
        state.dispatch(text),
        [Effect::SendMessage {
            network: NET,
            conversation: a,
            text: "hello".into(),
            notice: true,
        }]
    );

    state.parted_channel(NET, "#a");
    assert_eq!(state.dispatch(text), [Effect::Refused(Refusal::NotJoined)]);
}

#[test]
fn app_state_does_not_resolve_private_send_targets_without_the_adapter() {
    let mut state = state(&[]);
    let old_bob = state
        .private_conversation(NET, "bob", "bob", crate::Missing::Create)
        .unwrap();
    let carol = ConversationId(99);
    state.private_conversation_with_id(NET, "bob", "carol", carol);
    state.rename_private_id(NET, carol, "bob");
    state.dispatch(Command::SelectChannel(old_bob));

    state.set_name_rule(NET, ASCII);

    assert!(state.conversation(old_bob).is_some());
    assert_eq!(
        state.dispatch(Command::SendText {
            text: "must not send",
            notice: false,
        }),
        [Effect::SendMessage {
            network: NET,
            conversation: old_bob,
            text: "must not send".into(),
            notice: false
        }]
    );
}

#[test]
fn a_typed_join_selects_what_is_already_joined_and_waits_for_the_rest() {
    let mut state = state(&["#a", "#b"]);
    let (a, b) = (id(&state, "#a"), id(&state, "#b"));
    state.dispatch(Command::SelectChannel(a));
    let switch = |state: &AppState| state.join_switch(NET).cloned();

    // Every channel is joined: select the last one and wait for nothing.
    let effects = state.dispatch(Command::ExpectJoins {
        network: NET,
        channels: &[("#B", Some(b))],
    });
    assert_eq!(effects, [Effect::Select(b)]);
    assert_eq!(switch(&state), None);

    // A later channel is still to be joined: wait for it, from the
    // selection the host is about to make.
    let effects = state.dispatch(Command::ExpectJoins {
        network: NET,
        channels: &[("#b", Some(b)), ("#new", None)],
    });
    assert_eq!(effects, [Effect::Select(b)]);
    assert_eq!(
        switch(&state),
        Some(JoinSwitch {
            request_id: 1,
            channels: HashSet::from(["#new".to_owned()]),
            expected: Selection::Channel(b),
        })
    );

    // No channel named: an earlier wait stays.
    assert!(
        state
            .dispatch(Command::ExpectJoins {
                network: NET,
                channels: &[],
            })
            .is_empty()
    );
    assert!(switch(&state).is_some());
}

#[test]
fn cancelling_a_delayed_join_does_not_clear_a_newer_join_reservation() {
    let mut state = state(&["#a"]);
    let request = |state: &mut AppState, channel| {
        state.dispatch(Command::ExpectJoins {
            network: NET,
            channels: &[(channel, None)],
        });
        state.join_switch(NET).unwrap().request_id
    };
    let old = request(&mut state, "#old");
    let current = request(&mut state, "#new");
    assert_ne!(old, current);

    state.cancel_join_switch(NET, old);
    assert_eq!(state.join_switch(NET).unwrap().request_id, current);
    assert!(state.join_switch(NET).unwrap().channels.contains("#new"));
}

#[test]
fn a_failed_channel_can_be_removed_without_clearing_sent_channels() {
    let mut state = state(&["#a"]);
    state.dispatch(Command::ExpectJoins {
        network: NET,
        channels: &[("#sent", None), ("#failed", None)],
    });
    let request_id = state.join_switch(NET).unwrap().request_id;

    state.cancel_join_channel(NET, request_id, "#FAILED");
    let switch = state.join_switch(NET).unwrap();
    assert_eq!(switch.request_id, request_id);
    assert!(switch.channels.contains("#sent"));
    assert!(!switch.channels.contains("#failed"));
}
