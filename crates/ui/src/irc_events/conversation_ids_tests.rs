// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use cayenchat_app::stream::{ChatStateSync, MAX_SYNC_LINES, Scope};
use cayenchat_app::{ChatState, NetworkConfig};
use cayenchat_model::{Member, MemberChange, names::NameRule};
fn dispatch(
    ids: &mut ConversationIds,
    state: &mut AppState,
    network: NetworkId,
    event: app::Event,
) -> Vec<Effect> {
    dispatch_to(ids, state, &mut [], network, event)
}

/// [`dispatch`], and every event it applied is given to the `others`
/// too: independent subscribers that hold other rows.
fn dispatch_to(
    ids: &mut ConversationIds,
    state: &mut AppState,
    others: &mut [&mut AppState],
    network: NetworkId,
    event: app::Event,
) -> Vec<Effect> {
    let notifications = cayenchat_app::notifications::NotificationRules::default();
    let context = EventContext {
        notifications: &notifications,
        window_active: false,
    };
    ids.apply_event(state, network, event, &context, &mut |applied| {
        for other in others.iter_mut() {
            other.apply(network, applied.clone(), &context);
        }
    })
}

fn join(channel: &str) -> app::Event {
    app::Event::Joined {
        channel: channel.into(),
        replayed: false,
    }
}

/// A change to `channel`'s member list that comes with an activity.
fn list_change(channel: &str, change: cayenchat_model::MemberChange) -> app::Event {
    app::Event::ChannelActivity {
        channel: channel.into(),
        actor: "someone".into(),
        change: cayenchat_app::ActivityChange::Joined { mask: None },
        members: vec![change],
        meta: cayenchat_app::MessageMeta::live(),
    }
}

fn drain_replica(
    state: &mut AppState,
    id: cayenchat_app::stream::SubscriptionId,
    chat: &mut ChatState,
    sync: &mut ChatStateSync,
) {
    match state.poll_subscription(id, usize::MAX) {
        Some(items) => items.into_iter().for_each(|item| sync.feed(chat, id, item)),
        None => sync.ended(id),
    }
}

fn part(channel: &str) -> app::Event {
    app::Event::OwnParted {
        channel: channel.into(),
        actor: "me".into(),
        reason: None,
        meta: cayenchat_app::MessageMeta::live(),
    }
}

#[::core::prelude::v1::test]
fn desktop_adapter_path_and_a_second_subscriber_share_the_app_transition() {
    let mut p = pair(NetworkId(40));
    let subscription = p
        .state
        .subscribe(&Scope {
            detail: vec![p.square],
            lines: MAX_SYNC_LINES,
            ..Scope::default()
        })
        .unwrap();
    let mut replica = ChatState::default();
    let mut sync = ChatStateSync::default();

    dispatch(&mut p.ids, &mut p.state, p.network, join("#room["));
    dispatch(
        &mut p.ids,
        &mut p.state,
        p.network,
        app::Event::Topic {
            channel: "#room[".into(),
            topic: "shared topic".into(),
            changed_by: None,
            server_time: None,
        },
    );
    let effects = dispatch(
        &mut p.ids,
        &mut p.state,
        p.network,
        app::Event::ChannelMessage {
            channel: "#room[".into(),
            message: app::Incoming {
                sender: "alice".into(),
                text: "once".into(),
                kind: cayenchat_app::Kind::Message,
                meta: cayenchat_app::MessageMeta::live(),
                mentioned: false,
                keyword: false,
            },
        },
    );
    let accepted = dispatch(
        &mut p.ids,
        &mut p.state,
        p.network,
        app::Event::OutgoingAccepted {
            conversation: Some(p.square),
            target: "#room[".into(),
            place: Place::Channel,
            text: "sent".into(),
            notice: false,
            action: None,
            local_id: Some(17),
        },
    );
    let confirmed = dispatch(
        &mut p.ids,
        &mut p.state,
        p.network,
        app::Event::OutgoingConfirmed {
            local_id: 17,
            text: Some("confirmed".into()),
            action: None,
            meta: cayenchat_app::MessageMeta::live(),
        },
    );
    dispatch(
        &mut p.ids,
        &mut p.state,
        p.network,
        app::Event::Members {
            channel: "#room[".into(),
            members: vec![Member::plain("alice")],
        },
    );
    drain_replica(&mut p.state, subscription, &mut replica, &mut sync);

    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Received(_)))
            .count(),
        1
    );
    assert_eq!(
        accepted
            .iter()
            .filter(|effect| matches!(effect, Effect::OwnMessage(_)))
            .count(),
        1
    );
    assert_eq!(
        confirmed
            .iter()
            .filter(|effect| matches!(effect, Effect::ReleaseOwnMessage { .. }))
            .count(),
        1
    );
    assert!(replica.is_active_channel(p.square));
    assert_eq!(
        replica.conversation(p.square).unwrap().topic,
        "shared topic"
    );
    assert_eq!(replica.members(p.square).unwrap()[0].nickname, "alice");
    assert_eq!(replica.lines(p.square).unwrap().len(), 2);
    assert_eq!(replica.lines(p.square).unwrap()[0].text, "once");
    assert_eq!(replica.lines(p.square).unwrap()[1].text, "confirmed");

    dispatch(&mut p.ids, &mut p.state, p.network, part("#room["));
    drain_replica(&mut p.state, subscription, &mut replica, &mut sync);
    assert!(!replica.is_active_channel(p.square));
    assert!(replica.members(p.square).unwrap().is_empty());
    assert_eq!(replica.lines(p.square).unwrap().len(), 3);
    assert_eq!(p.state.conversation(p.square).unwrap().messages.len(), 3);
}

struct Pair {
    state: AppState,
    ids: ConversationIds,
    network: NetworkId,
    square: ConversationId,
    curly: ConversationId,
}

/// `#room[` and `#room{` configured under ASCII, which RFC1459 later
/// compares equal.
fn pair(network: NetworkId) -> Pair {
    let ascii = NameRule::ascii_caseless(&[]);
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: network,
        name: "pair".into(),
        channels: Vec::new(),
        name_rule: ascii,
    }]);
    let mut ids = ConversationIds::empty();
    let configured =
        ids.configured_channels(&state, network, vec!["#room[".into(), "#room{".into()]);
    let (square, curly) = (configured[0].1.unwrap(), configured[1].1.unwrap());
    state.reset_network_with_ids(
        network,
        configured
            .into_iter()
            .filter_map(|(name, id)| Some((name, id?)))
            .collect(),
    );
    Pair {
        state,
        ids,
        network,
        square,
        curly,
    }
}

fn rfc1459() -> NameRule {
    NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')])
}

fn set_rule(pair: &mut Pair, rule: NameRule) {
    dispatch(
        &mut pair.ids,
        &mut pair.state,
        pair.network,
        app::Event::NameRule(rule),
    );
}

#[::core::prelude::v1::test]
fn a_single_joined_channel_takes_every_spelling_that_compares_equal() {
    let mut p = pair(NetworkId(41));
    set_rule(&mut p, rfc1459());
    let network = p.network;
    dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
    assert!(p.state.is_active_channel(p.curly));
    assert!(!p.state.is_active_channel(p.square));
    // Receiving, sending and updating by the other spelling all reach B.
    assert_eq!(
        p.ids.message_channel(&p.state, network, "#room["),
        Some(p.curly)
    );
    assert_eq!(
        p.ids.joined_channel(&p.state, network, "#room["),
        Some(p.curly)
    );
    dispatch(
        &mut p.ids,
        &mut p.state,
        network,
        app::Event::Members {
            channel: "#room[".into(),
            members: vec![cayenchat_model::Member::plain("alice")],
        },
    );
    dispatch(
        &mut p.ids,
        &mut p.state,
        network,
        app::Event::Topic {
            channel: "#room[".into(),
            topic: "t".into(),
            changed_by: None,
            server_time: None,
        },
    );
    dispatch(
        &mut p.ids,
        &mut p.state,
        network,
        app::Event::ChannelModes {
            channel: "#room[".into(),
            label: "+nt".into(),
        },
    );
    assert_eq!(p.state.conversation(p.curly).unwrap().members.len(), 1);
    assert_eq!(p.state.conversation(p.curly).unwrap().topic, "t");
    assert_eq!(
        p.state.conversation(p.curly).unwrap().mode_label.as_deref(),
        Some("+nt")
    );
    assert!(p.state.conversation(p.square).unwrap().members.is_empty());
    for event in [
        app::Event::ChannelMessage {
            channel: "#room[".into(),
            message: message("alice"),
        },
        app::Event::OutgoingAccepted {
            conversation: None,
            target: "#room[".into(),
            place: Place::Channel,
            text: "reply".into(),
            notice: false,
            action: None,
            local_id: None,
        },
    ] {
        dispatch(&mut p.ids, &mut p.state, network, event);
    }
    assert_eq!(p.state.conversation(p.curly).unwrap().messages.len(), 2);
    assert!(p.state.conversation(p.square).unwrap().messages.is_empty());
    // Leaving by the other spelling ends B's membership and keeps both IDs.
    let effects = dispatch(&mut p.ids, &mut p.state, network, part("#room["));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Parted(id) if *id == p.curly))
    );
    assert!(!p.state.is_active_channel(p.curly));
    assert!(p.state.conversation(p.square).is_some());
    assert!(p.state.conversation(p.curly).is_some());
}

#[::core::prelude::v1::test]
fn a_configured_name_the_state_made_no_row_for_is_forgotten_before_a_join() {
    let mut p = pair(NetworkId(42));
    let network = p.network;
    // An edit of the auto-join list names `#late{`: no row is made for
    // an existing network, so the host forgets the ID again.
    let configured = p
        .ids
        .configured_channels(&p.state, network, vec!["#late{".to_owned()]);
    let late = configured[0].1.unwrap();
    assert!(p.state.conversation(late).is_none());
    p.ids.forget(&[late]);
    // A JOIN of that name makes its own row and not the forgotten ID.
    let joined = p.ids.joined_channel(&p.state, network, "#late{");
    assert_eq!(joined, None);
    dispatch(&mut p.ids, &mut p.state, network, join("#late{"));
    let joined = p.ids.joined_channel(&p.state, network, "#late{").unwrap();
    assert_ne!(joined, late);
    assert!(p.state.is_active_channel(joined));
}

#[::core::prelude::v1::test]
fn two_joined_channels_that_now_compare_equal_are_never_picked_by_id_or_order() {
    let mut p = pair(NetworkId(42));
    let network = p.network;
    dispatch(&mut p.ids, &mut p.state, network, join("#room["));
    dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
    set_rule(&mut p, rfc1459());
    assert_eq!(
        p.ids.message_channel(&p.state, network, "#room["),
        Some(p.square)
    );
    assert_eq!(
        p.ids.message_channel(&p.state, network, "#room{"),
        Some(p.curly)
    );
    // No exact spelling and two candidates: neither is left.
    let effects = dispatch(&mut p.ids, &mut p.state, network, part("#ROOM{"));
    assert!(effects.is_empty());
    assert!(p.state.is_active_channel(p.square));
    assert!(p.state.is_active_channel(p.curly));
    // After A is gone, the other spelling reaches the one left.
    dispatch(&mut p.ids, &mut p.state, network, part("#room["));
    assert!(!p.state.is_active_channel(p.square));
    assert_eq!(
        p.ids.message_channel(&p.state, network, "#ROOM{"),
        Some(p.curly)
    );
    assert_eq!(
        p.ids.joined_channel(&p.state, network, "#ROOM{"),
        Some(p.curly)
    );
}

#[::core::prelude::v1::test]
fn leaving_one_of_two_channels_keeps_the_selection_clean_in_the_other() {
    use crate::member_selection::{Click, MemberSelection};

    let rule = rfc1459();
    for (leaves, stays, stay_id_is_square) in
        [("#room[", "#room{", false), ("#room{", "#room[", true)]
    {
        // The remaining channel's updates are delivered by whichever
        // spelling the server uses, here the other case.
        for update in ["left", "renamed", "names", "names-skipped"] {
            let mut p = pair(NetworkId(43));
            let network = p.network;
            dispatch(&mut p.ids, &mut p.state, network, join("#room["));
            dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
            set_rule(&mut p, rule);
            let remaining = if stay_id_is_square { p.square } else { p.curly };
            for channel in ["#room[", "#room{"] {
                dispatch(
                    &mut p.ids,
                    &mut p.state,
                    network,
                    app::Event::Members {
                        channel: channel.into(),
                        members: vec![
                            cayenchat_model::Member::plain("alice"),
                            cayenchat_model::Member::plain("bob"),
                        ],
                    },
                );
            }
            dispatch(&mut p.ids, &mut p.state, network, part(leaves));
            assert!(p.state.is_active_channel(remaining));

            let mut selection = MemberSelection::default();
            let members = p.state.conversation(remaining).unwrap().members.clone();
            selection.click(rule, remaining, &members, 0, Click::Only);
            assert!(selection.contains(rule, remaining, &members[0]));
            let chosen = members[0].nickname.clone();

            let names = |nicks: &[&str]| app::Event::Members {
                channel: stays.into(),
                members: nicks
                    .iter()
                    .map(|nick| cayenchat_model::Member::plain(*nick))
                    .collect(),
            };
            let event = match update {
                "left" => list_change(
                    stays,
                    MemberChange::Left {
                        nickname: chosen.clone(),
                    },
                ),
                "renamed" => list_change(
                    stays,
                    MemberChange::Renamed {
                        from: chosen.clone(),
                        to: "renamed".into(),
                    },
                ),
                _ => names(&["bob"]),
            };
            let effects = if update == "names-skipped" {
                // A roster skipped inside a batch: the adapter still
                // resolves the channel and the selection follows it.
                let id = p.ids.joined_channel(&p.state, network, stays);
                assert_eq!(id, Some(remaining));
                let users = vec![cayenchat_model::Member::plain("bob")];
                assert!(selection.retain_present(rule, remaining, &users));
                Vec::new()
            } else {
                dispatch(&mut p.ids, &mut p.state, network, event)
            };
            for effect in effects {
                if let Effect::MembersChanged(id) = effect {
                    let members = p.state.conversation(id).unwrap().members.clone();
                    selection.retain_present(rule, id, &members);
                }
            }
            // Somebody else takes the nickname: nothing is chosen for them.
            dispatch(
                &mut p.ids,
                &mut p.state,
                network,
                list_change(
                    stays,
                    MemberChange::Joined {
                        nickname: chosen.clone(),
                    },
                ),
            );
            let members = p.state.conversation(remaining).unwrap().members.clone();
            for member in &members {
                assert!(
                    !selection.contains(rule, remaining, member),
                    "{leaves} left, {update}: {} stayed chosen",
                    member.nickname
                );
            }
        }
    }
}

#[::core::prelude::v1::test]
fn own_part_activity_and_join_failure_go_to_the_resolved_channel() {
    let mut p = pair(NetworkId(44));
    let network = p.network;
    dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
    set_rule(&mut p, rfc1459());
    let effects = dispatch(
        &mut p.ids,
        &mut p.state,
        network,
        app::Event::ChannelActivity {
            channel: "#room[".into(),
            actor: "alice".into(),
            change: cayenchat_app::ActivityChange::Joined { mask: None },
            members: Vec::new(),
            meta: cayenchat_app::MessageMeta::live(),
        },
    );
    assert_eq!(logged_lines(&effects), 1);
    assert_eq!(p.state.conversation(p.curly).unwrap().messages.len(), 1);
    assert!(p.state.conversation(p.square).unwrap().messages.is_empty());

    let mut refused = pair(NetworkId(45));
    let network = refused.network;
    set_rule(&mut refused, rfc1459());
    refused.state.expect_join(network, "#room{");
    dispatch(
        &mut refused.ids,
        &mut refused.state,
        network,
        app::Event::ChannelActivity {
            channel: "#room{".into(),
            actor: "server".into(),
            change: cayenchat_app::ActivityChange::JoinFailed {
                banned: false,
                reason: "full".into(),
            },
            members: Vec::new(),
            meta: cayenchat_app::MessageMeta::live(),
        },
    );
    assert_eq!(
        refused
            .state
            .conversation(refused.curly)
            .unwrap()
            .messages
            .len(),
        1
    );
    assert!(
        refused
            .state
            .conversation(refused.square)
            .unwrap()
            .messages
            .is_empty()
    );
}

#[::core::prelude::v1::test]
fn self_kick_activity_uses_the_id_resolved_before_membership_ended() {
    let mut p = pair(NetworkId(441));
    let network = p.network;
    dispatch(&mut p.ids, &mut p.state, network, join("#room["));
    dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
    set_rule(&mut p, rfc1459());
    dispatch(
        &mut p.ids,
        &mut p.state,
        network,
        app::Event::Parted {
            channel: "#room[".into(),
        },
    );
    dispatch(
        &mut p.ids,
        &mut p.state,
        network,
        app::Event::ChannelActivity {
            channel: "#room[".into(),
            actor: "op".into(),
            change: cayenchat_app::ActivityChange::Kicked {
                target: "me".into(),
                reason: None,
                own: true,
            },
            members: Vec::new(),
            meta: cayenchat_app::MessageMeta::live(),
        },
    );
    assert!(!p.state.is_active_channel(p.square));
    assert!(p.state.is_active_channel(p.curly));
    assert_eq!(p.state.conversation(p.square).unwrap().messages.len(), 1);
    assert!(p.state.conversation(p.curly).unwrap().messages.is_empty());
}
#[::core::prelude::v1::test]
fn the_last_joined_name_is_what_a_rejoin_matches() {
    let (
        Pair {
            mut ids,
            mut state,
            network,
            ..
        },
        a,
        b,
    ) = registered_name_shared_by_a_and_b();
    assert!(state.is_active_channel(a));
    assert_eq!(ids.joined_channel(&state, network, "#room{"), Some(a));

    // The connection drops; both rejoin by what they last were.
    dispatch(&mut ids, &mut state, network, app::Event::SessionEnded);
    for channel in ["#room{", "#room["] {
        assert_eq!(ids.joined_channel(&state, network, channel), None);
    }
    for order in [["#room[", "#room{"], ["#room{", "#room["]] {
        dispatch(&mut ids, &mut state, network, app::Event::SessionEnded);
        for channel in order {
            dispatch(&mut ids, &mut state, network, join(channel));
        }
        assert_eq!(ids.joined_channel(&state, network, "#room["), Some(b));
        assert_eq!(ids.joined_channel(&state, network, "#room{"), Some(a));
    }
}

/// D128's example: `#room[` is the only configured name, `#room{` was
/// joined under RFC1459 (A, registered `#room[`) and `#room[` under ASCII
/// (B).
fn registered_name_shared_by_a_and_b() -> (Pair, ConversationId, ConversationId) {
    let network = NetworkId(140);
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: network,
        name: "d128".into(),
        channels: Vec::new(),
        name_rule: rfc1459(),
    }]);
    let mut ids = ConversationIds::empty();
    let configured = ids.configured_channels(&state, network, vec!["#room[".into()]);
    state.reset_network_with_ids(
        network,
        configured
            .into_iter()
            .filter_map(|(name, id)| Some((name, id?)))
            .collect(),
    );
    dispatch(&mut ids, &mut state, network, join("#room{"));
    let a = ids.joined_channel(&state, network, "#room{").unwrap();
    let ascii = NameRule::ascii_caseless(&[]);
    dispatch(&mut ids, &mut state, network, app::Event::NameRule(ascii));
    dispatch(&mut ids, &mut state, network, join("#room["));
    let b = ids.joined_channel(&state, network, "#room[").unwrap();
    assert_ne!(a, b);
    let pair = Pair {
        state,
        ids,
        network,
        square: b,
        curly: a,
    };
    (pair, a, b)
}

/// The auto-join entries one conversation owns, by the Adapter's match:
/// removing A's must not take B's setting, in either configuration.
#[::core::prelude::v1::test]
fn removing_a_conversation_takes_only_its_own_auto_join_entries() {
    use crate::channel_settings_dialog::{auto_join_listed, remove_auto_join};
    let (p, a, b) = registered_name_shared_by_a_and_b();
    let network = p.network;
    let conversation_count = p.state.conversations().len();
    assert_eq!(p.ids.configured_match(&p.state, network, "#room["), Some(b));
    assert_eq!(p.ids.configured_match(&p.state, network, "#room{"), Some(a));
    assert_eq!(p.ids.configured_match(&p.state, network, "#room#"), None);
    assert_eq!(
        p.state.conversations().len(),
        conversation_count,
        "matching assigns no ID"
    );
    let owns = |id| {
        let (state, ids) = (&p.state, &p.ids);
        move |name: &str| ids.configured_match(state, network, name) == Some(id)
    };
    // Only B's `#room[` is configured: removing A changes nothing.
    let mut profile = crate::settings_with_channels("#room[")
        .selected_profile()
        .unwrap()
        .clone();
    assert!(!auto_join_listed(&profile, owns(a)));
    assert!(!remove_auto_join(&mut profile, owns(a)));
    assert_eq!(profile.channels, "#room[");
    assert!(auto_join_listed(&profile, owns(b)));
    assert!(remove_auto_join(&mut profile, owns(b)));
    assert_eq!(profile.channels, "");
    // Both configured: removing A leaves B's.
    let mut profile = crate::settings_with_channels("#room[,-#room{")
        .selected_profile()
        .unwrap()
        .clone();
    assert!(remove_auto_join(&mut profile, owns(a)));
    assert_eq!(profile.channels, "#room[");
}

/// A configured name that now compares equal to two conversations is
/// neither matched nor numbered, and no conversation changes.
#[::core::prelude::v1::test]
fn an_ambiguous_configured_name_matches_nothing_and_assigns_nothing() {
    let (mut p, a, b) = registered_name_shared_by_a_and_b();
    let network = p.network;
    set_rule(&mut p, rfc1459());
    let conversation_count = p.state.conversations().len();
    assert_eq!(p.ids.configured_match(&p.state, network, "#ROOM{"), None);
    let result = p
        .ids
        .configured_channels(&p.state, network, vec!["#ROOM{".into()]);
    assert_eq!(result, vec![("#ROOM{".to_owned(), None)]);
    assert_eq!(
        p.ids
            .configured_channels(&p.state, network, vec!["#fresh".into()])[0]
            .1,
        Some(cayenchat_model::ConversationId(3)),
        "an ambiguous lookup must not consume an ID"
    );
    assert_eq!(p.state.conversations().len(), conversation_count);
    assert!(p.state.conversation(a).is_some());
    assert!(p.state.conversation(b).is_some());
}

/// A topic or mode prompt opened on A sends only while A is joined under
/// the name it showed; after A is gone the Adapter names nothing for it,
/// even though B now answers to that spelling.
#[::core::prelude::v1::test]
fn a_prompt_opened_on_a_is_refused_once_a_has_left() {
    let (mut p, a, b) = registered_name_shared_by_a_and_b();
    let network = p.network;
    let shown = p.ids.send_channel_name(network, a).map(str::to_owned);
    assert_eq!(shown.as_deref(), Some("#room{"));
    dispatch(&mut p.ids, &mut p.state, network, part("#room{"));
    set_rule(&mut p, rfc1459());
    assert_eq!(p.ids.send_channel_name(network, a), None);
    assert_eq!(p.ids.send_channel_name(network, b), Some("#room["));
    assert_ne!(p.ids.send_channel_name(network, a), shown.as_deref());
}

fn subscriber() -> AppState {
    AppState::with_networks_and_ids(
        [NetworkId(1), NetworkId(2)]
            .into_iter()
            .map(|id| NetworkConfig {
                id,
                name: format!("net{}", id.0),
                channels: vec![],
                name_rule: rfc1459(),
            })
            .collect(),
        vec![],
    )
}

fn message(sender: &str) -> Incoming {
    Incoming {
        sender: sender.into(),
        text: "hello".into(),
        kind: cayenchat_app::Kind::Message,
        meta: cayenchat_app::MessageMeta::live(),
        mentioned: false,
        keyword: false,
    }
}

#[::core::prelude::v1::test]
fn two_networks_and_reverse_discovery_keep_the_same_ids_before_the_first_message() {
    let mut ids = ConversationIds::empty();
    let mut state = subscriber();
    let mut other = subscriber();
    let mut stream = vec![];
    let notifications = cayenchat_app::notifications::NotificationRules::default();
    let context = EventContext {
        notifications: &notifications,
        window_active: false,
    };
    for net in [NetworkId(1), NetworkId(2)] {
        ids.apply_event(&mut state, net, join("#chat"), &context, &mut |event| {
            stream.push((net, event.clone()))
        });
    }
    let (groups, remaining) = stream.as_chunks::<2>();
    assert!(remaining.is_empty());
    for group in groups.iter().rev() {
        for (net, event) in group {
            other.apply(*net, event.clone(), &context);
        }
    }
    assert_eq!(state.conversations().len(), 2);
    assert_ne!(state.conversations()[0].id, state.conversations()[1].id);
    for row in state.conversations() {
        let copy = other.conversation(row.id).unwrap();
        assert_eq!((copy.network, copy.name.as_str()), (row.network, "#chat"));
        assert!(copy.messages.is_empty());
        assert!(other.is_active_channel(row.id));
    }
}

#[::core::prelude::v1::test]
fn rename_collision_preserves_both_histories_and_only_the_new_owner_gets_messages() {
    let mut ids = ConversationIds::empty();
    let (mut state, mut other) = (subscriber(), subscriber());
    let net = NetworkId(1);
    for nick in ["alice", "bob"] {
        dispatch_to(
            &mut ids,
            &mut state,
            &mut [&mut other],
            net,
            app::Event::PrivateMessage(message(nick)),
        );
    }
    let alice = ids.existing_peer(&state, net, "alice").unwrap();
    let bob = ids.existing_peer(&state, net, "bob").unwrap();
    dispatch_to(
        &mut ids,
        &mut state,
        &mut [&mut other],
        net,
        app::Event::PrivateMessage(message("Alice")),
    );
    for sub in [&state, &other] {
        assert_eq!(sub.conversation(alice).unwrap().name, "Alice");
    }
    for event in [
        app::Event::UserNickChanged {
            from: "alice".into(),
            to: "bob".into(),
        },
        app::Event::SessionEnded,
        app::Event::SigningIn {
            name_rule: NameRule::ascii_caseless(&[]),
            line: "connecting".into(),
        },
        app::Event::PrivateMessage(message("bob")),
        app::Event::OutgoingAccepted {
            conversation: None,
            target: "bob".into(),
            place: Place::Private,
            text: "reply".into(),
            notice: false,
            action: None,
            local_id: None,
        },
    ] {
        dispatch_to(&mut ids, &mut state, &mut [&mut other], net, event);
    }
    assert_eq!(ids.existing_peer(&state, net, "Bob"), Some(alice));
    assert_eq!(ids.peer_name(net, bob), None);
    for sub in [&state, &other] {
        let owner = sub.conversation(alice).unwrap();
        assert_eq!(owner.name, "bob");
        assert_eq!(owner.messages.len(), 5);
        assert_eq!(sub.conversation(bob).unwrap().messages.len(), 1);
    }
    assert!(state.close_private(alice));
    ids.forget(&[alice]);
    dispatch(
        &mut ids,
        &mut state,
        net,
        app::Event::PrivateMessage(message("bob")),
    );
    let fresh = ids.existing_peer(&state, net, "bob").unwrap();
    assert!(![alice, bob].contains(&fresh));
}

#[::core::prelude::v1::test]
fn a_delayed_send_acceptance_does_not_recreate_a_closed_private_conversation() {
    let network = NetworkId(7);
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: network,
        name: "test".into(),
        channels: Vec::new(),
        name_rule: NameRule::ascii_caseless(&[]),
    }]);
    let mut ids = ConversationIds::empty();
    dispatch(
        &mut ids,
        &mut state,
        network,
        app::Event::PrivateMessage(message("bob")),
    );
    let closed = ids.existing_peer(&state, network, "bob").unwrap();
    assert!(state.close_private(closed));
    ids.forget(&[closed]);

    dispatch(
        &mut ids,
        &mut state,
        network,
        app::Event::PrivateMessage(message("bob")),
    );
    let recreated = ids.existing_peer(&state, network, "bob").unwrap();
    assert_ne!(closed, recreated);
    let before = state.conversation(recreated).unwrap().messages.len();

    dispatch(
        &mut ids,
        &mut state,
        network,
        app::Event::OutgoingAccepted {
            conversation: Some(closed),
            target: "bob".into(),
            place: Place::Private,
            text: "delayed".into(),
            notice: false,
            action: None,
            local_id: None,
        },
    );

    assert_eq!(
        state.conversation(recreated).unwrap().messages.len(),
        before
    );
}

#[::core::prelude::v1::test]
fn history_follows_the_id_even_after_a_rename_and_reuse_of_the_old_nick() {
    let mut ids = ConversationIds::empty();
    let mut state = subscriber();
    let net = NetworkId(1);
    dispatch(
        &mut ids,
        &mut state,
        net,
        app::Event::HistoryRequested {
            name: "alice".into(),
            channel: false,
            resumed: false,
        },
    );
    let id = ids.existing_peer(&state, net, "alice").unwrap();
    for event in [
        app::Event::UserNickChanged {
            from: "alice".into(),
            to: "bob".into(),
        },
        app::Event::PrivateMessage(message("alice")),
        app::Event::HistoryLine {
            name: "alice".into(),
            channel: false,
            request: None,
            line: Box::new(cayenchat_app::timeline::TimelineLine {
                sender: "alice".into(),
                text: "earlier".into(),
                notice: false,
                action: false,
                attention: false,
                meta: cayenchat_app::MessageMeta::with_provenance(
                    cayenchat_model::Provenance::Replayed,
                ),
            }),
        },
        app::Event::HistoryEnded {
            name: "alice".into(),
            channel: false,
            gap_note: None,
        },
    ] {
        dispatch(&mut ids, &mut state, net, event);
    }
    assert!(
        state
            .conversation(id)
            .unwrap()
            .messages
            .iter()
            .any(|line| line.text == "earlier")
    );
    let fresh = ids.existing_peer(&state, net, "alice").unwrap();
    assert_eq!(state.conversation(fresh).unwrap().messages.len(), 1);
}

#[::core::prelude::v1::test]
fn offline_channel_keeps_its_id_until_removal_and_late_history_cannot_reopen_it() {
    let net = NetworkId(1);
    let config = NetworkConfig {
        id: net,
        name: "offline".into(),
        channels: vec!["#chat".into()],
        name_rule: rfc1459(),
    };
    let mut ids = ConversationIds::empty();
    let initial = ids.initial_channels(&config);
    let mut state = AppState::with_networks_and_ids(vec![config], initial);
    let offline = state.conversations()[0].id;
    assert!(!state.is_active_channel(offline));
    dispatch(&mut ids, &mut state, net, join("#CHAT"));
    assert_eq!(ids.joined_channel(&state, net, "#chat"), Some(offline));
    let request = || app::Event::HistoryRequested {
        name: "#chat".into(),
        channel: true,
        resumed: false,
    };
    dispatch(&mut ids, &mut state, net, request());
    assert_eq!(ids.pending_history_target(net), Some(offline));
    dispatch(&mut ids, &mut state, net, part("#CHAT"));
    assert_eq!(state.remove_channel(offline), Some(net));
    ids.forget(&[offline]);
    dispatch(&mut ids, &mut state, net, request());
    assert!(state.conversations().is_empty());
    dispatch(&mut ids, &mut state, net, join("#chat"));
    assert_ne!(state.conversations()[0].id, offline);
}

fn logged_lines(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Log(_)))
        .count()
}

#[::core::prelude::v1::test]
fn the_current_member_list_logs_no_joins() {
    let mut p = pair(NetworkId(42));
    let network = p.network;
    dispatch(&mut p.ids, &mut p.state, network, join("#room["));
    let effects = dispatch(
        &mut p.ids,
        &mut p.state,
        network,
        app::Event::Members {
            channel: "#room[".into(),
            members: vec![
                cayenchat_model::Member::plain("alice"),
                cayenchat_model::Member::plain("bob"),
            ],
        },
    );
    assert_eq!(logged_lines(&effects), 0);
}
