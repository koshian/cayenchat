// SPDX-License-Identifier: MPL-2.0
use super::test_rules::{ASCII, BRACKETS, TILDE};
use super::*;

/// Jumps to the next notified line and returns the line to show.
fn jump(state: &mut AppState) -> Option<(ConversationId, u64)> {
    state
        .dispatch(Command::NextNotifiedMessage)
        .into_iter()
        .find_map(|effect| match effect {
            commands::Effect::Reveal {
                conversation,
                sequence,
            } => Some((conversation, sequence)),
            _ => None,
        })
}

/// One network (ID 1) with the given channels, connecting.
fn live_state(host: String, channels: Vec<String>) -> AppState {
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: NetworkId(1),
        name: host,
        channels,
        name_rule: TILDE,
    }]);
    state.set_status(NetworkId(1), ConnectionStatus::Connecting);
    state
}

#[test]
fn connection_stages_and_the_mode_label_are_published_while_they_hold() {
    let network = NetworkId(1);
    let mut state = live_state("Libera".into(), vec!["#a".into()]);
    state.set_status(network, ConnectionStatus::SigningIn);
    assert_eq!(state.status(network), Some(&ConnectionStatus::SigningIn));
    assert!(!state.is_online(network));

    state.set_status(network, ConnectionStatus::Online);
    assert!(state.is_online(network));
    state.joined_channel(network, "#a");
    let id = state.channel_id(network, "#a").unwrap();
    let label = |state: &AppState| state.conversation(id).unwrap().mode_label.clone();
    // Unknown until the source states it; the text is kept as given.
    assert_eq!(label(&state), None);
    state.set_channel_mode_label(network, "#a", "+nt");
    assert_eq!(label(&state).as_deref(), Some("+nt"));

    state.set_status(network, ConnectionStatus::Disconnected("gone".into()));
    assert!(!state.is_online(network));
    assert_eq!(label(&state), None);
}

/// Two networks with two channels each (conversation IDs 1 to 4), every
/// channel and server active and #rust and #random unread. The first
/// channel is selected.
fn mock() -> AppState {
    let mut state = AppState::with_networks(vec![
        NetworkConfig {
            id: NetworkId(1),
            name: "Libera".into(),
            channels: vec!["#general".into(), "#rust".into()],
            name_rule: TILDE,
        },
        NetworkConfig {
            id: NetworkId(2),
            name: "Local friends".into(),
            channels: vec!["#general".into(), "#random".into()],
            name_rule: TILDE,
        },
    ]);
    for (network, name, text) in [
        (1, "#general", "Good morning."),
        (1, "#rust", "Application state lives outside the renderer."),
        (
            2,
            "#general",
            "Same channel name, separate conversation ID.",
        ),
        (2, "#random", "Anyone up for coffee?"),
    ] {
        state.append_channel_message(
            NetworkId(network),
            name,
            "alice",
            text,
            Kind::Message,
            Provenance::Live,
        );
    }
    state.chat.active_channels = state.conversations().iter().map(|c| c.id).collect();
    state.active_servers = state.networks().iter().map(|n| n.id).collect();
    state.primary_mut().unread = HashSet::from([ConversationId(2), ConversationId(4)]);
    state
}

/// A roster from entries as the list shows them, with the usual symbols.
fn roster(entries: &[&str]) -> Vec<Member> {
    entries.iter().map(|entry| entry_member(entry)).collect()
}

fn entry_member(entry: &str) -> Member {
    match entry.chars().next() {
        Some(symbol @ ('~' | '&' | '@' | '%' | '+')) => Member {
            nickname: entry[1..].to_owned(),
            symbol: Some(symbol),
            operator: symbol != '+',
        },
        _ => Member::plain(entry),
    }
}

/// The selected channel's member list as it is shown.
fn listed(state: &AppState) -> Vec<String> {
    let members = &state.selected_channel().unwrap().members;
    members.iter().map(|m| m.label().into_owned()).collect()
}

#[test]
fn the_order_and_the_nickname_do_not_depend_on_the_symbol() {
    let mut state = live_state("irc.example.org".into(), vec!["#test".into()]);
    let network = NetworkId(1);
    let ranked = |symbol, operator, nickname: &str| Member {
        nickname: nickname.to_owned(),
        symbol: Some(symbol),
        operator,
    };
    // `PREFIX=(Yov)!+%`: `+` is above voice, `%` is voice.
    state.set_members(
        network,
        "#test",
        vec![
            ranked('%', false, "amy"),
            ranked('!', true, "zoe"),
            Member::plain("aaron"),
            ranked('+', true, "ben"),
            Member::plain("=bob"),
            ranked('@', true, "bob"),
        ],
    );
    assert_eq!(
        listed(&state),
        ["+ben", "@bob", "!zoe", "=bob", "aaron", "%amy"]
    );
    // `=bob` and `bob` are two members.
    state.member_left(network, "#test", "bob");
    assert_eq!(listed(&state), ["+ben", "!zoe", "=bob", "aaron", "%amy"]);
}

#[test]
fn roster_drops_entries_without_a_nickname() {
    let mut state = live_state("irc.example.org".into(), vec!["#test".into()]);
    state.set_members(NetworkId(1), "#test", roster(&["", "@op", "@", "", "bob"]));
    assert_eq!(listed(&state), ["@op", "bob"]);
}

#[test]
fn sorts_roster_after_every_update_with_operators_first() {
    let mut state = live_state("irc.example.org".into(), vec!["#test".into()]);
    state.set_members(
        NetworkId(1),
        "#test",
        roster(&["zoe", "+bob", "@Alice", "%carol"]),
    );
    assert_eq!(listed(&state), ["@Alice", "%carol", "+bob", "zoe"]);
    state.set_members(NetworkId(1), "#test", roster(&["zoe", "@bob", "alice"]));
    assert_eq!(listed(&state), ["@bob", "alice", "zoe"]);
}

#[test]
fn member_deltas_keep_the_roster_sorted_like_a_fresh_list() {
    let mut state = live_state("irc.example.org".into(), vec!["#test".into()]);
    let network = NetworkId(1);
    state.set_members(network, "#test", roster(&["@op", "bob", "zoe"]));
    let members = listed;
    let role = |state: &mut AppState, nickname: &str, symbol: Option<char>| {
        let member = Member {
            nickname: nickname.to_owned(),
            symbol,
            operator: symbol.is_some_and(|symbol| symbol != '+'),
        };
        state.member_role(network, "#test", member);
    };

    state.member_joined(network, "#test", "alice");
    // Already listed: no second row, the role stays.
    state.member_joined(network, "#test", "bob");
    assert_eq!(members(&state), ["@op", "alice", "bob", "zoe"]);

    role(&mut state, "zoe", Some('+'));
    assert_eq!(members(&state), ["@op", "alice", "bob", "+zoe"]);
    role(&mut state, "bob", Some('@'));
    assert_eq!(members(&state), ["@bob", "@op", "alice", "+zoe"]);

    // The role goes with the new nickname.
    state.member_renamed(network, "#test", "bob", "Yan");
    assert_eq!(members(&state), ["@op", "@Yan", "alice", "+zoe"]);

    role(&mut state, "Yan", None);
    state.member_left(network, "#test", "alice");
    state.member_left(network, "#test", "nobody");
    assert_eq!(members(&state), ["@op", "Yan", "+zoe"]);

    // Deltas of a channel not in the tree change nothing.
    state.member_joined(network, "#other", "x");
    assert_eq!(members(&state), ["@op", "Yan", "+zoe"]);
}

#[test]
fn same_named_channels_keep_networks_and_logs_separate() {
    let mut state = mock();
    let original_network = state.selected_network().unwrap().id;
    let original_message = state.selected_channel().unwrap().messages[0].text.clone();
    state.dispatch(Command::SelectChannel(ConversationId(3)));
    assert_eq!(state.selected_channel().unwrap().name, "#general");
    assert_ne!(state.selected_network().unwrap().id, original_network);
    assert_ne!(
        state.selected_channel().unwrap().messages[0].text,
        original_message
    );
    state.dispatch(Command::SelectChannel(ConversationId(999)));
    assert_eq!(state.selection(), Selection::Channel(ConversationId(3)));
}

#[test]
fn unread_navigation_consumes_unread_and_skips_read_channels() {
    let mut state = mock();
    state.dispatch(Command::NextUnreadChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(2)));
    assert!(!state.is_unread(ConversationId(2)));
    state.dispatch(Command::NextUnreadChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(4)));
    state.dispatch(Command::NextUnreadChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(4)));
    state.mark_unread(ConversationId(1));
    state.dispatch(Command::PreviousUnreadChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(1)));
    assert!(!state.is_unread(ConversationId(1)));
}

#[test]
fn previous_selection_toggles_and_active_navigation_filters() {
    let mut state = mock();
    state.chat.active_channels.remove(&ConversationId(2));
    state.dispatch(Command::NextActiveChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(3)));
    state.dispatch(Command::PreviousSelectedChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(1)));
    state.dispatch(Command::PreviousSelectedChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(3)));
    state.dispatch(Command::PreviousActiveChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(1)));
    state.dispatch(Command::SelectServer(NetworkId(2)));
    state.dispatch(Command::PreviousSelectedChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(1)));
}

#[test]
fn channel_and_server_indexing_and_cyclic_navigation() {
    let mut state = mock();
    state.dispatch(Command::PreviousChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(4)));
    state.dispatch(Command::NextChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(1)));
    state.dispatch(Command::SelectChannelAt(1));
    assert_eq!(state.selection(), Selection::Channel(ConversationId(2)));
    state.dispatch(Command::SelectServerAt(1));
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
    state.dispatch(Command::NextChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(3)));
    state.dispatch(Command::SelectServerAt(1));
    state.dispatch(Command::PreviousChannel);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(4)));
    state.dispatch(Command::SelectServerAt(1));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    state.active_servers.remove(&NetworkId(2));
    state.dispatch(Command::NextActiveServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    state.dispatch(Command::SelectServerAt(9));
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
}

#[test]
fn live_events_update_channel_roster_unread_and_connection_state() {
    let mut state = live_state("irc.example.org".into(), vec!["#one".into()]);
    assert_eq!(
        state.status(NetworkId(1)),
        Some(&ConnectionStatus::Connecting)
    );
    state.set_status(NetworkId(1), ConnectionStatus::Online);
    state.joined_channel(NetworkId(1), "#two");
    state.set_members(NetworkId(1), "#two", roster(&["@alice"]));
    state.append_channel_message(
        NetworkId(1),
        "#two",
        "alice",
        "hello",
        Kind::Message,
        Provenance::Live,
    );
    assert_eq!(state.conversations().len(), 2);
    assert!(state.is_unread(ConversationId(2)));
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    assert!(!state.is_unread(ConversationId(2)));
    assert_eq!(listed(&state), ["@alice"]);
    assert_eq!(state.selected_channel().unwrap().messages[0].text, "hello");
    state.parted_channel(NetworkId(1), "#two");
    assert!(!state.is_active_channel(ConversationId(2)));
    assert!(state.selected_channel().unwrap().members.is_empty());
    state.joined_channel(NetworkId(1), "#two");
    assert!(state.is_active_channel(ConversationId(2)));
    state.set_members(NetworkId(1), "#two", roster(&["@alice"]));
    state.set_status(
        NetworkId(1),
        ConnectionStatus::Disconnected("closed".into()),
    );
    assert_eq!(
        state.status(NetworkId(1)),
        Some(&ConnectionStatus::Disconnected("closed".into()))
    );
    assert!(state.chat.active_channels.is_empty());
    assert!(state.selected_channel().unwrap().members.is_empty());
}

#[test]
fn channel_messages_keep_arrival_order_across_channels() {
    let mut state = live_state("irc.example.org".into(), vec!["#one".into(), "#two".into()]);
    state.append_channel_message(
        NetworkId(1),
        "#two",
        "alice",
        "first",
        Kind::Message,
        Provenance::Live,
    );
    state.append_channel_message(
        NetworkId(1),
        "#one",
        "bob",
        "latest",
        Kind::Message,
        Provenance::Live,
    );

    let mut messages: Vec<_> = state
        .conversations()
        .iter()
        .flat_map(|channel| &channel.messages)
        .collect();
    messages.sort_by_key(|message| message.sequence);
    assert_eq!(
        messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        ["first", "latest"]
    );
}

#[test]
fn highlights_mark_unselected_channels_until_selected() {
    let mut state = live_state("irc.example".into(), vec!["#a".into(), "#b".into()]);
    let (a, b) = (state.conversations()[0].id, state.conversations()[1].id);
    state.dispatch(Command::SelectChannel(a));
    state.mark_highlighted(NetworkId(1), "#a");
    state.mark_highlighted(NetworkId(1), "#b");
    state.mark_highlighted(NetworkId(1), "#unknown");
    assert!(!state.is_highlighted(a));
    assert!(state.is_highlighted(b));
    state.dispatch(Command::SelectChannel(b));
    assert!(!state.is_highlighted(b));
}

#[test]
fn channel_activity_is_ordered_without_marking_unread() {
    let mut state = live_state("irc.example.org".into(), vec!["#one".into(), "#two".into()]);
    state.append_channel_activity(NetworkId(1), "#two", "alice has joined (u@h)".into());
    assert!(!state.is_unread(ConversationId(2)));
    state.append_channel_message(
        NetworkId(1),
        "#two",
        "alice",
        "hello",
        Kind::Message,
        Provenance::Live,
    );
    assert!(state.is_unread(ConversationId(2)));
    let channel = &state.conversations()[1];
    assert!(channel.messages[0].activity);
    assert!(channel.messages[0].sequence < channel.messages[1].sequence);
    assert_eq!(channel.messages[0].text, "alice has joined (u@h)");
    assert!(!channel.messages[1].activity);
}

/// Lines and topics are retained without bidirectional controls; the
/// sender is kept as sent, as it identifies the user.
#[test]
fn retained_text_has_no_bidirectional_controls() {
    let mut state = live_state("irc.example.org".into(), vec!["#one".into()]);
    let id = state.channel_id(NetworkId(1), "#one").unwrap();
    state.append_channel_message(
        NetworkId(1),
        "#one",
        "mal\u{202E}lory",
        "see invoice\u{202E}fdp.exe",
        Kind::Message,
        Provenance::Live,
    );
    state.append_server_message(NetworkId(1), "motd \u{2067}x".into());
    state.set_topic(NetworkId(1), "#one", "topic\u{202D}");
    let channel = state.conversations().iter().find(|c| c.id == id).unwrap();
    let message = &channel.messages[0];
    assert_eq!(message.sender, "mal\u{202E}lory");
    assert_eq!(message.text, "see invoice\u{200B}fdp.exe");
    assert_eq!(channel.topic, "topic\u{200B}");
    assert_eq!(
        state.server_messages(NetworkId(1)).last().unwrap().text,
        "motd \u{200B}x"
    );
    // The conversation keeps the server's name: it is what we send to.
    assert_eq!(channel.name, "#one");
}

#[test]
fn server_traffic_for_unjoined_channels_does_not_create_conversations() {
    let mut state = live_state("irc.example.org".into(), vec!["#one".into()]);
    state.append_channel_message(
        NetworkId(1),
        "#stray",
        "mallory",
        "hi",
        Kind::Message,
        Provenance::Live,
    );
    state.append_channel_activity(NetworkId(1), "#stray", "mallory has joined".into());
    state.set_members(NetworkId(1), "#stray", roster(&["mallory"]));
    assert_eq!(state.conversations().len(), 1);
    assert!(
        state
            .server_messages(NetworkId(1))
            .iter()
            .any(|message| message.text == "#stray <mallory> hi")
    );

    for index in 0..MAX_CONVERSATIONS_PER_NETWORK + 10 {
        state.joined_channel(NetworkId(1), &format!("#c{index}"));
    }
    assert_eq!(state.conversations().len(), MAX_CONVERSATIONS_PER_NETWORK);
}

/// Servers compare channel names under RFC 1459 case mapping, so a line
/// for `#FOO{1}` belongs to the joined `#foo[1]`; other networks and
/// removed networks never match.
#[test]
fn channels_are_found_under_irc_case_mapping() {
    let mut state = two_networks();
    state.joined_channel(NetworkId(1), "#foo[1]");
    state.joined_channel(NetworkId(1), "#FOO{1}");
    let id = state.channel_id(NetworkId(1), "#foo[1]").unwrap();
    assert_eq!(state.channel_id(NetworkId(1), "#Foo{1}"), Some(id));
    assert_eq!(state.channel_id(NetworkId(2), "#foo[1]"), None);
    state.append_channel_message(
        NetworkId(1),
        "#FOO{1}",
        "bob",
        "hi",
        Kind::Message,
        Provenance::Live,
    );
    let channel = state.conversations().iter().find(|c| c.id == id).unwrap();
    assert_eq!(channel.messages.len(), 1);
    assert_eq!(
        state
            .conversations()
            .iter()
            .filter(|c| c.network == NetworkId(1) && TILDE.same(&c.name, "#foo[1]"))
            .count(),
        1
    );
    state.reset_network(NetworkId(1), Vec::new());
    assert_eq!(state.channel_id(NetworkId(1), "#foo[1]"), None);
}

/// After a late mapping folds two joined rows alike, a PART whose spelling
/// differs from both by case clears neither; with only one joined it is unique.
#[test]
fn a_folded_part_clears_only_a_unique_joined_row() {
    let network = NetworkId(1);
    let mut state = two_networks();
    state.set_name_rule(network, ASCII);
    state.joined_channel(network, "#room[");
    state.joined_channel(network, "#room{");
    let square = state
        .conversations()
        .iter()
        .find(|c| c.name == "#room[")
        .unwrap()
        .id;
    let curly = state
        .conversations()
        .iter()
        .find(|c| c.name == "#room{")
        .unwrap()
        .id;
    state.set_name_rule(network, BRACKETS);

    assert_eq!(state.parted_channel(network, "#ROOM{"), None);
    assert!(state.is_active_channel(square));
    assert!(state.is_active_channel(curly));

    // An identical spelling is the exact row.
    assert_eq!(state.parted_channel(network, "#room{"), Some(curly));
    assert!(state.is_active_channel(square));
    assert!(!state.is_active_channel(curly));

    // Only one is joined now, so the folded match is unique.
    assert_eq!(state.parted_channel(network, "#ROOM{"), Some(square));
}

/// A network that states another name rule keeps the channels the first
/// rule would merge apart, per network.
#[test]
fn a_changed_name_rule_keeps_distinct_channels_apart() {
    let mut state = two_networks();
    state.set_name_rule(NetworkId(1), ASCII);
    let peer = state
        .private_conversation(NetworkId(1), "bob[", "Bob[", Missing::Create)
        .unwrap();
    state.joined_channel(NetworkId(1), "#foo[1]");
    state.joined_channel(NetworkId(1), "#foo{1}");
    state.joined_channel(NetworkId(2), "#foo[1]");
    state.joined_channel(NetworkId(2), "#foo{1}");
    let square = state.channel_id(NetworkId(1), "#FOO[1]").unwrap();
    let curly = state.channel_id(NetworkId(1), "#Foo{1}").unwrap();
    assert_ne!(square, curly);
    // Another network keeps the rule it was configured with.
    assert_eq!(
        state.channel_id(NetworkId(2), "#foo[1]"),
        state.channel_id(NetworkId(2), "#foo{1}")
    );
    state.append_channel_message(
        NetworkId(1),
        "#foo{1}",
        "bob",
        "hi",
        Kind::Message,
        Provenance::Live,
    );
    let messages = |id| {
        state
            .conversations()
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .messages
            .len()
    };
    assert_eq!((messages(square), messages(curly)), (0, 1));

    // A rule that pairs brackets merges those, but not `~` and `^`.
    state.set_name_rule(NetworkId(1), BRACKETS);
    assert_eq!(
        state.private_id(NetworkId(1), &BRACKETS.fold("bob[")),
        Some(peer)
    );
    state.set_name_rule(NetworkId(1), ASCII);
    assert_eq!(
        state.private_id(NetworkId(1), &ASCII.fold("bob[")),
        Some(peer)
    );
    assert_eq!(state.private_id(NetworkId(1), "bob{"), None);
    state.set_name_rule(NetworkId(1), BRACKETS);
    assert_eq!(
        state.channel_id(NetworkId(1), "#foo[1]"),
        state.channel_id(NetworkId(1), "#foo{1}")
    );
    state.joined_channel(NetworkId(1), "#t~");
    state.joined_channel(NetworkId(1), "#t^");
    assert_ne!(
        state.channel_id(NetworkId(1), "#t~"),
        state.channel_id(NetworkId(1), "#t^")
    );

    // The rule is the backend's: a fresh session leaves it until it says.
    state.reset_network(NetworkId(1), vec!["#x".into()]);
    assert_eq!(state.name_rule(NetworkId(1)), BRACKETS);
}

/// Under an exact rule names differing only in case are two channels and two
/// peers, each selectable on its own.
#[test]
fn an_exact_name_rule_selects_names_differing_in_case_separately() {
    let network = NetworkId(1);
    let mut state = AppState::with_networks(vec![NetworkConfig {
        id: network,
        name: "one.example".into(),
        channels: vec!["#Room".into(), "#room".into()],
        name_rule: NameRule::EXACT,
    }]);
    let upper = state.channel_id(network, "#Room").unwrap();
    let lower = state.channel_id(network, "#room").unwrap();
    assert_ne!(upper, lower);
    assert_eq!(state.channel_id(network, "#ROOM"), None);
    for id in [lower, upper] {
        state.dispatch(Command::SelectChannel(id));
        assert_eq!(state.selection(), Selection::Channel(id));
    }

    // Stating the same rule again keeps them apart.
    state.set_name_rule(network, NameRule::EXACT);
    assert_eq!(state.channel_id(network, "#Room"), Some(upper));
    assert_eq!(state.channel_id(network, "#room"), Some(lower));
}

/// Configured channels exist before the server advertises its mapping;
/// they must not be merged then, or an `ascii` server's two channels
/// could never both be shown.
#[test]
fn configured_channels_are_not_merged_before_the_mapping_is_known() {
    let configured = |channels: &[&str]| NetworkConfig {
        id: NetworkId(1),
        name: "one.example".into(),
        channels: channels.iter().map(|name| (*name).into()).collect(),
        name_rule: TILDE,
    };
    let count = |state: &AppState| state.conversations().len();
    let mut state = AppState::with_networks(vec![configured(&["#foo[1]", "#foo{1}"])]);
    assert_eq!(count(&state), 2);
    state.set_name_rule(NetworkId(1), ASCII);
    let square = state.channel_id(NetworkId(1), "#foo[1]").unwrap();
    let curly = state.channel_id(NetworkId(1), "#foo{1}").unwrap();
    assert_ne!(square, curly);

    // An advertised default mapping also re-keys, and both stay listed.
    let mut state = AppState::with_networks(vec![configured(&["#foo[1]", "#foo{1}"])]);
    state.set_name_rule(NetworkId(1), TILDE);
    assert_eq!(count(&state), 2);
    assert_eq!(
        state.channel_id(NetworkId(1), "#foo{1}"),
        state.channel_id(NetworkId(1), "#foo[1]")
    );

    // A reset keeps them apart as well, and a refused join leaves both.
    state.reset_network(NetworkId(1), vec!["#foo[1]".into(), "#foo{1}".into()]);
    assert_eq!(count(&state), 2);
    state.set_name_rule(NetworkId(1), ASCII);
    assert_ne!(
        state.channel_id(NetworkId(1), "#foo[1]"),
        state.channel_id(NetworkId(1), "#foo{1}")
    );
}

fn two_networks() -> AppState {
    AppState::with_networks(vec![
        NetworkConfig {
            id: NetworkId(1),
            name: "one.example".into(),
            channels: vec!["#a".into(), "#b".into()],
            name_rule: TILDE,
        },
        NetworkConfig {
            id: NetworkId(2),
            name: "two.example".into(),
            channels: vec!["#a".into()],
            name_rule: TILDE,
        },
    ])
}

fn names(state: &AppState) -> Vec<(u32, String)> {
    state
        .conversations()
        .iter()
        .map(|c| (c.network.0, c.name.clone()))
        .collect()
}

fn channel_names(state: &AppState, network: u32) -> Vec<String> {
    state
        .conversations()
        .iter()
        .filter(|c| c.network.0 == network)
        .map(|c| c.name.clone())
        .collect()
}

#[test]
fn channels_move_within_their_server_and_the_order_is_remembered() {
    let mut state = two_networks();
    for name in ["#c", "#d"] {
        state.joined_channel(NetworkId(1), name);
    }
    let a = state.channel_id(NetworkId(1), "#a").unwrap();
    let d = state.channel_id(NetworkId(1), "#d").unwrap();
    // Up at the top and moving onto itself change nothing.
    assert_eq!(state.move_conversation(a, MoveTo::Up), None);
    assert_eq!(state.move_conversation(a, MoveTo::Place(a)), None);
    assert_eq!(
        state.move_conversation(d, MoveTo::First),
        Some(NetworkId(1))
    );
    assert_eq!(channel_names(&state, 1), ["#d", "#a", "#b", "#c"]);
    state.move_conversation(d, MoveTo::Down);
    state.move_conversation(a, MoveTo::Last);
    assert_eq!(channel_names(&state, 1), ["#d", "#b", "#c", "#a"]);
    state.move_conversation(a, MoveTo::Place(d));
    assert_eq!(channel_names(&state, 1), ["#a", "#d", "#b", "#c"]);
    // The other server is untouched and a channel never crosses over.
    assert_eq!(channel_names(&state, 2), ["#a"]);
    let other = state.channel_id(NetworkId(2), "#a").unwrap();
    assert_eq!(state.move_conversation(a, MoveTo::Place(other)), None);
    assert_eq!(state.channel_order(NetworkId(1)), ["#a", "#d", "#b", "#c"]);

    // A new state adopts the saved order; unknown channels go last, and
    // a parted channel's place is kept for when it joins again.
    let mut next = two_networks();
    next.set_channel_order(NetworkId(1), state.channel_order(NetworkId(1)));
    assert_eq!(channel_names(&next, 1), ["#a", "#b"]);
    next.joined_channel(NetworkId(1), "#new");
    next.joined_channel(NetworkId(1), "#D");
    next.joined_channel(NetworkId(1), "#c");
    assert_eq!(channel_names(&next, 1), ["#a", "#D", "#b", "#c", "#new"]);
}

#[test]
fn many_channels_join_by_a_saved_order_without_sorting_each_time() {
    let mut state = two_networks();
    let names: Vec<String> = (0..MAX_CONVERSATIONS_PER_NETWORK - 2)
        .map(|n| format!("#c{n}"))
        .collect();
    // Saved in reverse, so every join lands at the front.
    let order: Vec<String> = names.iter().rev().cloned().collect();
    state.set_channel_order(NetworkId(1), order);
    let started = std::time::Instant::now();
    let id = state.reset_network(NetworkId(1), names.clone());
    drop(id);
    let shown = channel_names(&state, 1);
    assert_eq!(shown.len(), names.len());
    assert_eq!(shown[0], names[names.len() - 1]);
    assert_eq!(shown[shown.len() - 1], "#c0");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_parted_channels_place_survives_another_move() {
    let mut state = two_networks();
    state.set_channel_order(NetworkId(1), vec!["#b".into(), "#gone".into(), "#a".into()]);
    assert_eq!(channel_names(&state, 1), ["#b", "#a"]);
    let a = state.channel_id(NetworkId(1), "#a").unwrap();
    state.move_conversation(a, MoveTo::First);
    assert_eq!(state.channel_order(NetworkId(1)), ["#a", "#b", "#gone"]);
}

#[test]
fn a_removed_channel_leaves_the_tree_the_order_and_its_group() {
    let mut state = two_networks();
    state.set_status(NetworkId(1), ConnectionStatus::Online);
    state.joined_channel(NetworkId(1), "#C");
    state.set_channel_order(NetworkId(1), vec!["#c".into(), "#a".into(), "#b".into()]);
    let c = state.channel_id(NetworkId(1), "#c").unwrap();
    let group = state.create_group("g").unwrap();
    assert!(state.move_to_group(c, group, None));
    state.dispatch(Command::SelectChannel(c));
    let bob = state
        .private_conversation(NetworkId(1), "bob", "bob", Missing::Create)
        .unwrap();
    assert_eq!(state.remove_channel(bob), None, "not a channel");

    assert_eq!(state.remove_channel(c), Some(NetworkId(1)));
    assert_eq!(channel_names(&state, 1), ["#a", "#b", "bob"]);
    assert_eq!(state.channel_order(NetworkId(1)), ["#a", "#b"]);
    assert!(state.group(group).unwrap().members.is_empty());
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    assert!(state.channel_id(NetworkId(1), "#c").is_none());
    assert!(!state.is_active_channel(c));
    assert_eq!(state.remove_channel(c), None, "already gone");
    // A later join comes back at the end, outside the group.
    state.joined_channel(NetworkId(1), "#c");
    assert_eq!(channel_names(&state, 1), ["#a", "#b", "#c", "bob"]);
    let c = state.channel_id(NetworkId(1), "#c").unwrap();
    assert!(!state.is_grouped(c));
    // The other server's channel of the same name stays.
    assert!(state.channel_id(NetworkId(2), "#a").is_some());
}

#[test]
fn private_conversations_stay_after_channels() {
    let mut state = two_networks();
    let query = state
        .private_conversation(NetworkId(1), "alice", "alice", Missing::Create)
        .unwrap();
    let a = state.channel_id(NetworkId(1), "#a").unwrap();
    assert_eq!(state.move_conversation(a, MoveTo::Place(query)), None);
    assert_eq!(state.move_conversation(query, MoveTo::Up), None);
    state.move_conversation(a, MoveTo::Last);
    assert_eq!(channel_names(&state, 1), ["#b", "#a", "alice"]);
}

#[test]
fn configured_networks_start_disconnected_and_keep_channels_grouped() {
    let mut state = two_networks();
    assert_eq!(state.networks().len(), 2);
    for id in [NetworkId(1), NetworkId(2)] {
        assert!(matches!(
            state.status(id),
            Some(ConnectionStatus::Disconnected(_))
        ));
    }
    assert_eq!(state.selected_channel().unwrap().name, "#a");
    // A channel joined later on the first network stays with it, so
    // navigation and numbered shortcuts follow the tree.
    state.joined_channel(NetworkId(1), "#late");
    assert_eq!(
        names(&state),
        [
            (1, "#a".into()),
            (1, "#b".into()),
            (1, "#late".into()),
            (2, "#a".into())
        ]
    );
    state.dispatch(Command::SelectChannelAt(2));
    assert_eq!(state.selected_channel().unwrap().name, "#late");
}

#[test]
fn numbered_shortcuts_count_within_the_selected_server() {
    let mut state = two_networks();
    state.joined_channel(NetworkId(2), "#c");
    let query = state
        .private_conversation(NetworkId(2), "alice", "alice", Missing::Create)
        .unwrap();
    let selected = |state: &AppState| {
        let channel = state.selected_channel().unwrap();
        (channel.network.0, channel.name.clone())
    };
    // From a channel of the first server.
    state.dispatch(Command::SelectChannelAt(1));
    assert_eq!(selected(&state), (1, "#b".into()));
    // From the second server's row.
    state.dispatch(Command::SelectServerAt(1));
    state.dispatch(Command::SelectChannelAt(0));
    assert_eq!(selected(&state), (2, "#a".into()));
    state.dispatch(Command::SelectChannelAt(1));
    assert_eq!(selected(&state), (2, "#c".into()));
    // Private conversations are numbered after the channels.
    state.dispatch(Command::SelectChannelAt(2));
    assert_eq!(state.selection(), Selection::Channel(query));
    // A missing number does nothing, and never reaches another server.
    state.dispatch(Command::SelectChannelAt(3));
    assert_eq!(state.selection(), Selection::Channel(query));
    state.dispatch(Command::SelectServerAt(0));
    state.dispatch(Command::SelectChannelAt(2));
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    // Reordering changes the numbers of that server only.
    let b = state.channel_id(NetworkId(1), "#b").unwrap();
    state.move_conversation(b, MoveTo::First);
    state.dispatch(Command::SelectChannelAt(0));
    assert_eq!(selected(&state), (1, "#b".into()));
}

#[test]
fn resetting_one_network_keeps_the_others() {
    let mut state = two_networks();
    state.append_channel_message(
        NetworkId(2),
        "#a",
        "bob",
        "kept",
        Kind::Message,
        Provenance::Live,
    );
    state.append_channel_message(
        NetworkId(1),
        "#b",
        "bob",
        "dropped",
        Kind::Message,
        Provenance::Live,
    );
    state.append_server_message(NetworkId(1), "old".into());
    let old: Vec<_> = state
        .conversations()
        .iter()
        .filter(|c| c.network == NetworkId(1))
        .map(|c| c.id)
        .collect();
    let selected = state.selection();

    let removed = state.reset_network(NetworkId(1), vec!["#c".into()]);
    assert_eq!(removed, old);
    assert_eq!(names(&state), [(1, "#c".into()), (2, "#a".into())]);
    assert!(state.server_messages(NetworkId(1)).is_empty());
    assert_eq!(
        state.status(NetworkId(1)),
        Some(&ConnectionStatus::Connecting)
    );
    let other = &state.conversations()[1];
    assert_eq!(other.messages[0].text, "kept");
    // The selected channel belonged to the reset network.
    assert_ne!(state.selection(), selected);
    assert_eq!(state.selected_channel().unwrap().name, "#c");
    // IDs are never reused.
    assert!(state.conversations().iter().all(|c| !old.contains(&c.id)));
}

#[test]
fn syncing_networks_adds_renames_reorders_and_removes() {
    let mut state = two_networks();
    state.dispatch(Command::SelectServer(NetworkId(2)));
    let removed = state.sync_networks(&[
        NetworkConfig {
            id: NetworkId(3),
            name: "three.example".into(),
            channels: vec!["#new".into()],
            name_rule: TILDE,
        },
        NetworkConfig {
            id: NetworkId(1),
            name: "renamed.example".into(),
            channels: vec!["#added-to-existing".into()],
            name_rule: TILDE,
        },
    ]);
    assert_eq!(removed.len(), 1, "the second network's #a");
    let networks: Vec<_> = state
        .networks()
        .iter()
        .map(|n| (n.id.0, n.name.clone()))
        .collect();
    assert_eq!(
        networks,
        [(3, "three.example".into()), (1, "renamed.example".into())]
    );
    assert!(matches!(
        state.status(NetworkId(3)),
        Some(ConnectionStatus::Disconnected(_))
    ));
    assert!(state.status(NetworkId(2)).is_none());
    // The selected server disappeared; the first remaining one is shown.
    assert_eq!(state.selection(), Selection::Server(NetworkId(3)));
    // A new network shows its configured channels; an existing one keeps its
    // conversations and gains a row for a configured name it had none for.
    let names: Vec<_> = state
        .conversations()
        .iter()
        .map(|c| (c.network.0, c.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [(3, "#new"), (1, "#a"), (1, "#b"), (1, "#added-to-existing")]
    );
    // Messages for the removed network are ignored.
    state.append_channel_message(
        NetworkId(2),
        "#a",
        "bob",
        "late",
        Kind::Message,
        Provenance::Live,
    );
    assert!(state.server_messages(NetworkId(2)).is_empty());
}

#[test]
fn no_servers_select_nothing_until_one_is_added() {
    let mut state = AppState::with_networks(Vec::new());
    assert_eq!(state.selection(), Selection::None);
    assert!(state.selected_network().is_none());
    for command in [
        Command::NextChannel,
        Command::NextServer,
        Command::NextUnreadChannel,
    ] {
        state.dispatch(command);
    }
    assert_eq!(state.selection(), Selection::None);
    state.sync_networks(&[NetworkConfig {
        id: NetworkId(1),
        name: "one.example".into(),
        channels: Vec::new(),
        name_rule: TILDE,
    }]);
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    state.sync_networks(&[]);
    assert_eq!(state.selection(), Selection::None);
    assert!(state.networks().is_empty());
}

#[test]
fn server_times_show_as_local_time_without_changing_arrival_order() {
    use std::time::{Duration, UNIX_EPOCH};
    let local = |time: SystemTime| {
        let local = jiff::Timestamp::try_from(time)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::system());
        TimeOfDay::new(local.hour() as u8, local.minute() as u8)
    };
    let mut state = live_state("irc.example.org".into(), vec!["#test".into()]);
    let network = state.networks()[0].id;
    let later = UNIX_EPOCH + Duration::from_secs(1_319_042_451);
    let earlier = later - Duration::from_secs(3 * 3600);
    state.append_channel_message_at(
        network,
        "#test",
        "bob",
        "first",
        Kind::Message,
        MessageMeta::at(Some(later)),
    );
    state.append_channel_message_at(
        network,
        "#test",
        "bob",
        "second",
        Kind::Message,
        MessageMeta::at(Some(earlier)),
    );
    state.append_channel_message_at(
        network,
        "#test",
        "bob",
        "third",
        Kind::Message,
        MessageMeta::live(),
    );
    state.append_channel_activity_at(
        network,
        "#test",
        "bob left".into(),
        MessageMeta::at(Some(earlier)),
    );
    state.append_server_message_at(network, "notice".into(), MessageMeta::at(Some(later)));
    let received_now = display_time(None);
    let messages = &state
        .conversations()
        .iter()
        .find(|channel| channel.name == "#test")
        .unwrap()
        .messages;
    let texts: Vec<_> = messages
        .iter()
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(texts, ["first", "second", "third", "bob left"]);
    assert!(
        messages
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    assert_eq!(messages[0].time, local(later));
    assert_eq!(messages[1].time, local(earlier));
    // Missing server time falls back to the receipt time (allow a minute tick).
    let fallback = messages[2].time;
    assert!(fallback == received_now || fallback == display_time(None));
    assert_eq!(messages[3].time, local(earlier));
    assert_eq!(state.server_messages(network)[0].time, local(later));
}

fn meta(millis: Option<u64>, msgid: Option<&str>, provenance: Provenance) -> MessageMeta {
    use std::time::{Duration, UNIX_EPOCH};
    MessageMeta {
        server_time: millis.map(|millis| UNIX_EPOCH + Duration::from_millis(millis)),
        native_id: msgid.and_then(cayenchat_model::NativeMessageId::new),
        account: None,
        provenance,
        highlights: Vec::new(),
    }
}

#[test]
fn highlights_follow_markers_and_server_log_prefixes() {
    let mut state = live_state("irc.example.org".into(), vec!["#a".into()]);
    let network = state.networks()[0].id;
    let alice = 3..8;
    let marked = || MessageMeta {
        highlights: vec![alice.clone()],
        ..MessageMeta::live()
    };
    let lines = [
        ("#a", Kind::Message),
        ("#a", Kind::Notice),
        ("#elsewhere", Kind::Notice),
    ];
    for (channel, kind) in lines {
        let text = "hi alice";
        assert!(state.append_channel_message_at(network, channel, "bob", text, kind, marked()));
    }
    let channel = state.conversations().iter().find(|c| c.name == "#a");
    let logs = channel.unwrap().messages.iter();
    let server = state.server_messages(network).iter();
    for message in logs.chain(server) {
        let [range] = message.highlights.as_slice() else {
            panic!("one highlight in {:?}", message.text);
        };
        assert_eq!(&message.text[range.clone()], "alice", "{:?}", message.text);
    }
}

fn texts(state: &AppState, index: usize) -> Vec<&str> {
    state.conversations()[index]
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect()
}

#[test]
fn retained_messages_keep_full_server_time_identity_and_provenance() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    // 2026-09-27T23:58:31.123Z
    let stamp = 1_790_553_511_123;
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "tagged",
        Kind::Message,
        meta(Some(stamp), Some("abc"), Provenance::Live),
    );
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "plain",
        Kind::Message,
        MessageMeta::live(),
    );
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "played back",
        Kind::Message,
        meta(Some(stamp + 1), None, Provenance::Replayed),
    );
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "requested",
        Kind::Message,
        meta(None, Some("def"), Provenance::Requested),
    );
    let messages = &state.conversations()[0].messages;
    let first = &messages[0];
    assert_eq!(first.timestamp.map(Timestamp::as_millis), Some(stamp));
    assert_eq!(first.native_id.as_ref().map(|id| id.as_str()), Some("abc"));
    assert_eq!(first.provenance, Provenance::Live);
    // The display time is still the local HH:MM of the same instant.
    assert_eq!(
        first.time,
        display_time(first.timestamp.map(Timestamp::to_system_time))
    );
    let plain = &messages[1];
    assert!(plain.timestamp.is_none() && plain.native_id.is_none());
    assert!(!plain.is_history());
    assert_eq!(messages[2].provenance, Provenance::Replayed);
    assert!(messages[2].native_id.is_none());
    assert_eq!(messages[3].provenance, Provenance::Requested);
    assert!(messages[3].timestamp.is_none());
    assert!(messages.iter().skip(2).all(Message::is_history));
    assert!(
        messages
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );

    // Server-log lines (private messages, unknown channels) keep them too.
    state.append_channel_message_at(
        network,
        "#stray",
        "eve",
        "hi",
        Kind::Message,
        meta(Some(stamp), Some("stray1"), Provenance::Replayed),
    );
    let stray = state.server_messages(network).last().unwrap();
    assert_eq!(stray.timestamp.map(Timestamp::as_millis), Some(stamp));
    assert_eq!(stray.native_id.as_ref().unwrap().as_str(), "stray1");
    assert_eq!(stray.provenance, Provenance::Replayed);
}

#[test]
fn duplicates_by_msgid_are_dropped_without_taking_a_sequence_or_unread_mark() {
    let mut state = live_state("irc.example".into(), vec!["#a".into(), "#b".into()]);
    let network = NetworkId(1);
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    assert!(state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "live",
        Kind::Message,
        meta(Some(10), Some("m1"), Provenance::Live),
    ));
    state.dispatch(Command::SelectChannel(ConversationId(1)));
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    assert!(!state.is_unread(ConversationId(1)));
    let before = state.last_message_sequence();
    // Played back and requested copies of the same message.
    for provenance in [Provenance::Replayed, Provenance::Requested] {
        assert!(!state.append_channel_message_at(
            network,
            "#a",
            "bob",
            "live",
            Kind::Message,
            meta(Some(10), Some("m1"), provenance),
        ));
    }
    assert_eq!(state.last_message_sequence(), before);
    assert!(
        !state.is_unread(ConversationId(1)),
        "a duplicate is not news"
    );
    assert_eq!(texts(&state, 0), ["live"]);
    // The same identifier in another conversation is another message
    // (one PRIVMSG to several channels).
    assert!(state.append_channel_message_at(
        network,
        "#b",
        "bob",
        "live",
        Kind::Message,
        meta(Some(10), Some("m1"), Provenance::Live),
    ));
    // Without an identifier, history is matched by its fingerprint only.
    state.append_channel_message_at(
        network,
        "#a",
        "carol",
        "no id",
        Kind::Message,
        meta(Some(20), None, Provenance::Replayed),
    );
    state.append_channel_message_at(
        network,
        "#a",
        "carol",
        "no id",
        Kind::Message,
        meta(Some(20), None, Provenance::Requested),
    );
    state.append_channel_message_at(
        network,
        "#a",
        "carol",
        "no id",
        Kind::Message,
        meta(Some(20), None, Provenance::Live),
    );
    // Nothing identifies lines without a timestamp or msgid; all stay.
    for _ in 0..2 {
        state.append_channel_message(
            network,
            "#a",
            "dave",
            "again",
            Kind::Message,
            Provenance::Replayed,
        );
    }
    assert_eq!(
        texts(&state, 0),
        ["live", "no id", "no id", "again", "again"]
    );
}

#[test]
fn duplicate_state_is_bounded_and_dropped_with_its_conversations() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    for index in 0..timeline::DUPLICATE_KEYS_PER_CONVERSATION * 3 {
        let id = format!("m{index}");
        state.append_channel_message_at(
            network,
            "#a",
            "bob",
            "x",
            Kind::Message,
            meta(None, Some(&id), Provenance::Live),
        );
    }
    let id = state.conversations()[0].id;
    assert_eq!(
        state.duplicates[&id].len(),
        timeline::DUPLICATE_KEYS_PER_CONVERSATION
    );
    // Plain lines create no filter.
    state.joined_channel(network, "#plain");
    state.append_channel_message(
        network,
        "#plain",
        "bob",
        "x",
        Kind::Message,
        Provenance::Live,
    );
    assert_eq!(state.duplicates.len(), 1);
    state.reset_network(network, vec!["#a".into()]);
    assert!(state.duplicates.is_empty());
    // After a reset the old identifiers are new again.
    assert!(state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "x",
        Kind::Message,
        meta(None, Some("m0"), Provenance::Replayed),
    ));
}

fn line(text: &str, millis: Option<u64>, msgid: Option<&str>) -> timeline::TimelineLine {
    timeline::TimelineLine {
        sender: "bob".into(),
        text: text.into(),
        notice: false,
        action: false,
        attention: false,
        meta: meta(millis, msgid, Provenance::Live),
    }
}

#[test]
fn requested_history_follows_processing_order_without_unread_marks() {
    let mut state = live_state("irc.example".into(), vec!["#a".into(), "#b".into()]);
    let network = NetworkId(1);
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    state.append_channel_activity(network, "#a", "alice has joined".into());
    state.history_requested(network, "#a");
    // Live traffic while the request is answered, in #a and elsewhere.
    state.append_channel_message_at(
        network,
        "#a",
        "carol",
        "live",
        Kind::Message,
        meta(Some(30), Some("live1"), Provenance::Live),
    );
    state.append_channel_message(
        network,
        "#b",
        "dave",
        "other channel",
        Kind::Message,
        Provenance::Live,
    );
    state.dispatch(Command::SelectChannel(ConversationId(1)));
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    let added = state.insert_channel_history(
        network,
        "#A",
        vec![
            line("old one", Some(10), Some("h1")),
            line("old two", Some(20), None),
            // The live line again: already shown, not added.
            line("live", Some(30), Some("live1")),
        ],
    );
    assert_eq!(added, 2);
    assert_eq!(
        texts(&state, 0),
        ["alice has joined", "live", "old one", "old two"]
    );
    let messages = &state.conversations()[0].messages;
    assert!(
        messages
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    assert_eq!(messages[1].provenance, Provenance::Live);
    assert_eq!(messages[2].provenance, Provenance::Requested);
    assert_eq!(messages[3].provenance, Provenance::Requested);
    assert!(!state.is_unread(ConversationId(1)), "history is not news");
    // Unrelated channels are untouched, and later lines follow.
    assert_eq!(texts(&state, 1), ["other channel"]);
    state.append_channel_message(
        network,
        "#a",
        "carol",
        "later",
        Kind::Message,
        Provenance::Live,
    );
    let messages = &state.conversations()[0].messages;
    assert_eq!(messages.last().unwrap().text, "later");
    assert!(
        messages
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    // A second reply to the same request is stale.
    assert_eq!(
        state.insert_channel_history(network, "#a", vec![line("again", None, None)]),
        0
    );
}

#[test]
fn requested_history_skips_what_playback_already_delivered() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "played",
        Kind::Message,
        meta(Some(5), None, Provenance::Replayed),
    );
    state.history_requested(network, "#a");
    state.insert_channel_history(
        network,
        "#a",
        vec![line("played", Some(5), None), line("newer", Some(6), None)],
    );
    assert_eq!(texts(&state, 0), ["played", "newer"]);
    // Playback repeating requested history later is dropped too.
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "newer",
        Kind::Message,
        meta(Some(6), None, Provenance::Replayed),
    );
    assert_eq!(texts(&state, 0), ["played", "newer"]);
}

#[test]
fn stale_history_replies_are_ignored() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    // Never requested.
    assert_eq!(
        state.insert_channel_history(network, "#a", vec![line("x", None, None)]),
        0
    );
    // The connection that asked ended.
    state.history_requested(network, "#a");
    state.set_status(network, ConnectionStatus::Disconnected("gone".into()));
    assert_eq!(
        state.insert_channel_history(network, "#a", vec![line("x", None, None)]),
        0
    );
    // A new session replaced the conversation.
    state.history_requested(network, "#a");
    state.reset_network(network, vec!["#a".into()]);
    assert_eq!(
        state.insert_channel_history(network, "#a", vec![line("x", None, None)]),
        0
    );
    assert!(texts(&state, 0).is_empty());
    assert!(state.pending_history.is_empty());
}

#[test]
fn requested_history_is_bounded_by_the_log_limit_only() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    for index in 0..MAX_RETAINED - 10 {
        state.append_channel_message(
            network,
            "#a",
            "bob",
            &format!("live {index}"),
            Kind::Message,
            Provenance::Live,
        );
    }
    state.history_requested(network, "#a");
    state.append_channel_message(
        network,
        "#a",
        "bob",
        "after",
        Kind::Message,
        Provenance::Live,
    );
    let lines = (0..HISTORY_RESERVE + 50)
        .map(|index| line(&format!("h{index}"), None, None))
        .collect();
    assert_eq!(
        state.insert_channel_history(network, "#a", lines),
        HISTORY_RESERVE + 50
    );
    let messages = &state.conversations()[0].messages;
    assert!(messages.len() <= MAX_RETAINED);
    assert_eq!(
        messages.last().unwrap().text,
        format!("h{}", HISTORY_RESERVE + 49)
    );
    assert!(
        messages
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
}

/// A peer's messages as the IRC adapter routes them.
fn private(
    state: &mut AppState,
    network: NetworkId,
    nick: &str,
    text: &str,
) -> Option<ConversationId> {
    let key = nick.to_lowercase();
    let id = state.private_conversation(network, &key, nick, Missing::Create)?;
    state.append_conversation_message(
        id,
        nick,
        text,
        Kind::Message,
        MessageMeta::live(),
        Unread::Mark,
    );
    Some(id)
}

#[test]
fn private_conversations_are_created_once_per_peer_and_network() {
    let mut state = two_networks();
    state.set_status(NetworkId(1), ConnectionStatus::Online);
    let first = private(&mut state, NetworkId(1), "Bob", "hi").unwrap();
    let again = private(&mut state, NetworkId(1), "bob", "again").unwrap();
    assert_eq!(first, again, "the adapter's folded key decides");
    // The same nickname on another server is another person.
    let other = private(&mut state, NetworkId(2), "Bob", "elsewhere").unwrap();
    assert_ne!(first, other);
    let bob = state
        .conversations()
        .iter()
        .find(|c| c.id == first)
        .unwrap();
    assert_eq!(bob.name, "bob", "follows the spelling used now");
    assert!(bob.is_private());
    let texts: Vec<_> = bob.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["hi", "again"]);
    assert!(state.is_unread(first));
    assert!(state.is_active_channel(first), "registered: can send");
    assert!(
        !state.is_active_channel(other),
        "network 2 is not connected"
    );
    // Channels stay first within their network, private ones after.
    state.joined_channel(NetworkId(1), "#late");
    assert_eq!(
        names(&state),
        [
            (1, "#a".into()),
            (1, "#b".into()),
            (1, "#late".into()),
            (1, "bob".into()),
            (2, "#a".into()),
            (2, "Bob".into()),
        ]
    );
    // A channel lookup never finds a private conversation.
    assert!(state.channel_id(NetworkId(1), "bob").is_none());
    state.append_channel_message(
        NetworkId(1),
        "bob",
        "x",
        "y",
        Kind::Message,
        Provenance::Live,
    );
    assert_eq!(
        state
            .conversations()
            .iter()
            .find(|c| c.id == first)
            .unwrap()
            .messages
            .len(),
        2
    );
}

#[test]
fn notices_are_flagged_but_a_privmsg_that_looks_like_one_is_not() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    state.append_channel_message(network, "#a", "bob", "psst", Kind::Notice, Provenance::Live);
    state.append_channel_message(
        network,
        "#a",
        "eve",
        "[NOTICE] psst",
        Kind::Message,
        Provenance::Live,
    );
    let id = state.channel_id(network, "#a").unwrap();
    let messages = &state
        .conversations()
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .messages;
    assert!(messages[0].notice && messages[0].text == "[NOTICE] psst");
    assert!(!messages[1].notice);
}

#[test]
fn notices_are_visible_without_marking_a_channel_unread() {
    let mut state = live_state("irc.example".into(), vec!["#a".into(), "#b".into()]);
    let network = NetworkId(1);
    let id = state.channel_id(network, "#b").unwrap();
    state.append_channel_message(
        network,
        "#b",
        "bob",
        "me: deploy",
        Kind::Notice,
        Provenance::Live,
    );
    assert!(!state.is_unread(id));
    let message = state.conversation(id).unwrap().messages.last().unwrap();
    assert!(message.notice && message.text == "[NOTICE] me: deploy");
    assert!(message.highlights.is_empty());
    state.append_channel_message(
        network,
        "#b",
        "bob",
        "hello",
        Kind::Message,
        Provenance::Live,
    );
    assert!(state.is_unread(id));
}

#[test]
fn notices_and_overflow_do_not_create_private_conversations() {
    let mut state = live_state("irc.example".into(), vec![]);
    let network = NetworkId(1);
    assert!(
        state
            .private_conversation(network, "nickserv", "NickServ", Missing::Ignore)
            .is_none()
    );
    assert!(state.conversations().is_empty());
    for index in 0..MAX_PRIVATE_CONVERSATIONS_PER_NETWORK {
        assert!(private(&mut state, network, &format!("n{index}"), "x").is_some());
    }
    assert!(private(&mut state, network, "one-too-many", "x").is_none());
    // Channels are still allowed.
    state.joined_channel(network, "#room");
    assert!(state.channel_id(network, "#room").is_some());
}

#[test]
fn renames_follow_the_peer_but_never_merge_conversations() {
    let mut state = live_state("irc.example".into(), vec![]);
    let network = NetworkId(1);
    let bob = private(&mut state, network, "bob", "hi").unwrap();
    assert_eq!(
        state.rename_private(network, "bob", "robert", "Robert"),
        Some(bob)
    );
    assert_eq!(state.private_id(network, "robert"), Some(bob));
    assert!(state.private_id(network, "bob").is_none());
    // A new user taking the old nickname starts a new conversation.
    let newcomer = private(&mut state, network, "bob", "who am i").unwrap();
    assert_ne!(newcomer, bob);
    // Renaming into an existing conversation leaves both alone.
    assert_eq!(state.rename_private(network, "robert", "bob", "bob"), None);
    // The live nickname now routes to the renamed peer; the older bob
    // conversation remains in the tree by its own ID without taking messages.
    assert_eq!(state.conversation(bob).unwrap().name, "bob");
    assert!(state.conversation(bob).is_some());
    assert!(state.conversation(newcomer).is_some());
    state.set_status(network, ConnectionStatus::Online);
    state.dispatch(Command::SelectChannel(newcomer));
    assert!(matches!(
        state
            .dispatch(Command::SendText {
                text: "must not reach the renamed user",
                notice: false,
            })
            .as_slice(),
        [commands::Effect::SendMessage{conversation,..}] if *conversation==newcomer
    ));
    state.dispatch(Command::SelectChannel(bob));
    assert!(matches!(
        state
            .dispatch(Command::SendText {
                text: "reaches the renamed user",
                notice: false,
            })
            .as_slice(),
        [commands::Effect::SendMessage{conversation,..}] if *conversation==bob
    ));
    // Unknown users change nothing; a case-only change keeps the key.
    assert_eq!(state.rename_private(network, "carol", "dave", "dave"), None);
    assert_eq!(
        state.rename_private(network, "bob", "bob", "BOB"),
        Some(bob)
    );
    let texts: Vec<_> = state
        .conversations()
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(texts, ["BOB", "bob"]);
}

#[test]
fn private_conversations_end_with_their_session_and_can_be_closed() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    state.set_status(network, ConnectionStatus::Online);
    let bob = private(&mut state, network, "bob", "hi").unwrap();
    state.dispatch(Command::SelectChannel(bob));
    state.set_status(network, ConnectionStatus::Disconnected("gone".into()));
    assert!(
        !state.is_active_channel(bob),
        "cannot send while disconnected"
    );
    state.set_status(network, ConnectionStatus::Online);
    assert!(state.is_active_channel(bob));
    // Channels cannot be closed this way.
    let channel = state.channel_id(network, "#a").unwrap();
    assert!(!state.close_private(channel));
    assert!(state.close_private(bob));
    assert_eq!(state.selection(), Selection::Server(network));
    assert!(!state.is_unread(bob) && !state.is_active_channel(bob));
    // A new session keeps only the configured channels.
    let carol = private(&mut state, network, "carol", "hi").unwrap();
    let removed = state.reset_network(network, vec!["#a".into()]);
    assert!(removed.contains(&carol));
    assert!(state.private_id(network, "carol").is_none());
}

#[test]
fn private_messages_use_timeline_identity_and_bounds() {
    let mut state = live_state("irc.example".into(), vec![]);
    let network = NetworkId(1);
    let bob = state
        .private_conversation(network, "bob", "bob", Missing::Create)
        .unwrap();
    assert!(state.append_conversation_message(
        bob,
        "bob",
        "hi",
        Kind::Message,
        meta(Some(1), Some("p1"), Provenance::Live),
        Unread::Mark,
    ));
    assert!(!state.append_conversation_message(
        bob,
        "bob",
        "hi",
        Kind::Message,
        meta(Some(1), Some("p1"), Provenance::Replayed),
        Unread::Mark,
    ));
    // Our own lines do not mark it unread.
    state.dispatch(Command::SelectServer(network));
    state.dispatch(Command::SelectChannel(bob));
    state.dispatch(Command::SelectServer(network));
    state.append_conversation_message(
        bob,
        "me",
        "sent",
        Kind::Message,
        MessageMeta::live(),
        Unread::Leave,
    );
    assert!(!state.is_unread(bob));
    for index in 0..MAX_RETAINED + 5 {
        state.append_conversation_message(
            bob,
            "bob",
            &index.to_string(),
            Kind::Message,
            MessageMeta::live(),
            Unread::Mark,
        );
    }
    let messages = &state.conversations()[0].messages;
    assert!(messages.len() <= MAX_RETAINED);
    assert!(
        messages
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
}

#[test]
fn avatars_follow_message_sequences_and_network_lifetime() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    state.joined_channel(network, "#a");
    state.append_channel_message(
        network,
        "#a",
        "bob",
        "before",
        Kind::Message,
        Provenance::Live,
    );
    state.set_avatar(network, "bob", Some("https://example.com/b.png"));
    state.append_channel_message(
        network,
        "#a",
        "bob",
        "after",
        Kind::Message,
        Provenance::Live,
    );
    let messages = &state.conversations()[0].messages;
    let avatar = |state: &AppState, index: usize| {
        let message = &state.conversations()[0].messages[index];
        state
            .avatars()
            .for_message(network, "bob", message.sequence)
            .map(|avatar| avatar.to_string())
    };
    assert_eq!(messages.len(), 2);
    assert_eq!(avatar(&state, 0), None);
    assert_eq!(
        avatar(&state, 1).as_deref(),
        Some("https://example.com/b.png")
    );

    // Reconnecting ends the occupancy; the shown message keeps it.
    state.end_avatars(network);
    state.append_channel_message(
        network,
        "#a",
        "bob",
        "reconnected",
        Kind::Message,
        Provenance::Live,
    );
    assert_eq!(
        avatar(&state, 1).as_deref(),
        Some("https://example.com/b.png")
    );
    assert_eq!(avatar(&state, 2), None);

    // A fresh session clears the logs and with them every avatar.
    state.set_avatar(network, "bob", Some("x"));
    state.reset_network(network, vec!["#a".into()]);
    assert_eq!(state.avatars().len(network), (0, 0));
    state.set_avatar(network, "bob", Some("x"));
    state.sync_networks(&[]);
    assert!(state.avatars().is_empty(), "removed server");
}

/// #a joined on a network that can page, with our JOIN, recent history
/// (placed after the JOIN) and one live line.
fn paging_channel() -> (AppState, NetworkId, ConversationId) {
    let mut state = live_state("irc.example".into(), vec!["#a".into(), "#b".into()]);
    let network = NetworkId(1);
    let id = ConversationId(1);
    state.set_history_paging(network, true);
    state.joined_channel(network, "#a");
    state.append_channel_activity_at(
        network,
        "#a",
        "alice has joined".into(),
        meta(Some(1_000), None, Provenance::Live),
    );
    state.history_requested(network, "#a");
    state.insert_channel_history(
        network,
        "#a",
        vec![
            line("h1", Some(500), Some("m500")),
            line("h2", Some(600), Some("m600")),
        ],
    );
    state.append_channel_message_at(
        network,
        "#a",
        "carol",
        "live",
        Kind::Message,
        meta(Some(1_100), Some("m1100"), Provenance::Live),
    );
    (state, network, id)
}

fn page(range: std::ops::Range<u64>) -> Vec<timeline::TimelineLine> {
    range
        .map(|n| line(&format!("p{n}"), Some(n), Some(&format!("m{n}"))))
        .collect()
}

fn ascending(state: &AppState, index: usize) -> bool {
    state.conversations()[index]
        .messages
        .windows(2)
        .all(|pair| pair[0].sequence < pair[1].sequence)
}

#[test]
fn history_lines_flagged_for_attention_are_visited_at_their_own_place() {
    let (mut state, network, id) = paging_channel();
    let index = state
        .conversations()
        .iter()
        .position(|conversation| conversation.id == id)
        .unwrap();
    state.append_channel_message(
        network,
        "#a",
        "dave",
        "live mention",
        Kind::Message,
        Provenance::Live,
    );
    state.note_attention(id);
    let live = state.conversations()[index]
        .messages
        .last()
        .unwrap()
        .sequence;

    let request = state.request_older_history(id).expect("a page");
    let mut lines = page(400..404);
    lines[1].attention = true;
    lines[3].attention = true;
    state.insert_older_history(id, request.request, lines, false);
    let held = &state.conversations()[index].messages;
    let seq = |text: &str| held.iter().find(|m| m.text == text).unwrap().sequence;
    let (first, second) = (seq("p401"), seq("p403"));

    for expected in [first, second, live] {
        assert_eq!(jump(&mut state), Some((id, expected)));
    }
    assert_eq!(jump(&mut state), None);
}

#[test]
fn appending_lines_keeps_the_last_sequence_replaceable() {
    let line = |sequence, text: &str| {
        let mut message = new_message(String::new(), text.into(), Line::Text, MessageMeta::live());
        message.sequence = sequence;
        message
    };
    let mut log = Vec::new();
    assert!(replace_lines(&mut log, 1, 1, [line(1, "one")]).is_empty());
    assert!(replace_lines(&mut log, 3, 5, [line(3, "three"), line(4, "old")]).is_empty());
    let replaced = replace_lines(&mut log, 4, 5, [line(4, "four")]);
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].text, "old");
    assert!(replace_lines(&mut log, 2, 2, [line(2, "two")]).is_empty());
    assert_eq!(
        log.iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        ["one", "two", "three", "four"]
    );
}

#[test]
fn subscribed_lines_track_history_and_corrections_without_exposing_accounts() {
    let (mut state, _, id) = paging_channel();
    let account = cayenchat_model::ServicesAccount::new("alice").unwrap();
    let append = |state: &mut AppState| {
        let mut meta = MessageMeta::live();
        meta.account = Some(account.clone());
        assert!(state.append_conversation_message(
            id,
            "alice",
            "same",
            Kind::Message,
            meta,
            Unread::Leave,
        ));
    };
    append(&mut state);
    let sub = state
        .subscribe(&stream::Scope {
            detail: vec![id],
            lines: stream::MAX_SYNC_LINES,
            ..Default::default()
        })
        .unwrap();
    let mut received = ChatState::default();
    let mut sync = stream::ChatStateSync::default();
    let mut check = |state: &mut AppState| {
        for item in state.poll_subscription(sub, usize::MAX).unwrap() {
            sync.feed(&mut received, sub, item);
        }
        let host = &state.chat().conversation(id).unwrap().messages;
        let lines = received.lines(id).unwrap();
        assert_eq!(lines.len(), host.len());
        for (line, original) in lines.iter().zip(host) {
            assert_eq!(line.sequence, original.sequence);
            assert_eq!(line.text, original.text);
            assert_eq!(line.sender, original.sender);
            assert_eq!(line.time, original.time);
            assert_eq!(line.action, original.action);
            assert_eq!(line.account, None);
        }
        assert_eq!(host.last().unwrap().account.as_ref(), Some(&account));
    };
    check(&mut state);
    append(&mut state);
    let last = state.last_message_sequence();
    check(&mut state);
    let request = state.request_older_history(id).unwrap();
    assert_eq!(
        state.insert_older_history(id, request.request, page(400..403), false),
        3
    );
    check(&mut state);
    assert!(state.confirm_message(
        id,
        last,
        Some("corrected".into()),
        Kind::Action,
        MessageMeta::live()
    ));
    check(&mut state);
}

#[test]
fn older_pages_refer_to_the_oldest_line_and_go_before_everything() {
    let (mut state, network, id) = paging_channel();
    let before: Vec<u64> = state.conversations()[0]
        .messages
        .iter()
        .map(|m| m.sequence)
        .collect();
    let request = state.request_older_history(id).expect("a page");
    // Not our JOIN (first by position) but the oldest by server time.
    assert_eq!(
        request.native_id.as_ref().map(|id| id.as_str()),
        Some("m500")
    );
    assert_eq!(request.timestamp.map(Timestamp::as_millis), Some(500));
    assert_eq!(request.limit, OLDER_PAGE_LIMIT);
    assert!(state.request_older_history(id).is_none(), "one at a time");

    // A live line arrives while the page is on its way.
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    state.append_channel_message(
        network,
        "#a",
        "dave",
        "meanwhile",
        Kind::Message,
        Provenance::Live,
    );
    let last = state.last_message_sequence();
    let revision = state.conversation(id).unwrap().revision;
    let added = state.insert_older_history(id, request.request, page(400..403), false);
    assert_eq!(added, 3);
    assert_ne!(
        state.conversation(id).unwrap().revision,
        revision,
        "a head insertion is a change"
    );
    assert_eq!(
        texts(&state, 0),
        [
            "p400",
            "p401",
            "p402",
            "alice has joined",
            "h1",
            "h2",
            "live",
            "meanwhile"
        ]
    );
    assert!(ascending(&state, 0));
    let messages = &state.conversations()[0].messages;
    assert!(
        messages[..3]
            .iter()
            .all(|m| m.provenance == Provenance::Requested)
    );
    // Nothing already shown moved or was renumbered, and older pages
    // do not count as news.
    let after: Vec<u64> = messages[3..].iter().map(|m| m.sequence).collect();
    assert_eq!(&after[..before.len()], before.as_slice());
    assert_eq!(state.last_message_sequence(), last);
    assert!(!state.is_highlighted(id));
    let rows = state.conversations()[0].messages.len();

    // The next page refers to the new oldest line and goes above it.
    let request = state.request_older_history(id).unwrap();
    assert_eq!(
        request.native_id.as_ref().map(|id| id.as_str()),
        Some("m400")
    );
    state.insert_older_history(id, request.request, page(390..400), false);
    assert_eq!(texts(&state, 0)[..2], ["p390", "p391"]);
    assert_eq!(state.conversations()[0].messages.len(), rows + 10);
    assert!(ascending(&state, 0));
    // Other conversations are untouched.
    assert!(texts(&state, 1).is_empty());
}

#[test]
fn overlapping_older_pages_add_only_new_lines() {
    let (mut state, _, id) = paging_channel();
    let request = state.request_older_history(id).unwrap();
    state.insert_older_history(id, request.request, page(495..500), false);
    let request = state.request_older_history(id).unwrap();
    // The server repeats part of the previous page, recent history
    // (h1 = m500) and a live line, and repeats a line inside the page.
    let mut lines = page(490..498);
    lines.push(line("h1", Some(500), Some("m500")));
    lines.push(line("live", Some(1_100), Some("m1100")));
    lines.push(line("p491", Some(491), Some("m491")));
    let added = state.insert_older_history(id, request.request, lines, false);
    assert_eq!(added, 5);
    assert_eq!(
        texts(&state, 0)[..11],
        [
            "p490",
            "p491",
            "p492",
            "p493",
            "p494",
            "p495",
            "p496",
            "p497",
            "p498",
            "p499",
            "alice has joined"
        ]
    );
    assert!(ascending(&state, 0));
    // Without msgid (legacy encodings), server time, sender and text
    // identify a history repeat of a line already shown.
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    state.set_history_paging(network, true);
    state.joined_channel(network, "#a");
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "x",
        Kind::Message,
        meta(Some(50), None, Provenance::Live),
    );
    let request = state.request_older_history(id).unwrap();
    assert!(request.native_id.is_none());
    assert_eq!(request.timestamp.map(Timestamp::as_millis), Some(50));
    let lines = vec![line("p40", Some(40), None), line("x", Some(50), None)];
    assert_eq!(
        state.insert_older_history(id, request.request, lines, false),
        1
    );
    assert_eq!(texts(&state, 0), ["p40", "x"]);
}

#[test]
fn the_beginning_of_history_and_empty_pages_stop_paging_until_the_next_session() {
    let (mut state, network, id) = paging_channel();
    let request = state.request_older_history(id).unwrap();
    state.insert_older_history(id, request.request, page(400..402), true);
    assert!(
        state.request_older_history(id).is_none(),
        "beginning reached"
    );

    // A page with nothing new would only be asked for again.
    let (mut state, _, id) = paging_channel();
    let request = state.request_older_history(id).unwrap();
    let added = state.insert_older_history(
        id,
        request.request,
        vec![line("h2", Some(600), Some("m600"))],
        false,
    );
    assert_eq!(added, 0);
    assert!(state.request_older_history(id).is_none());

    // A failure also stops, and a wrong answer changes nothing.
    let (mut state, _, id) = paging_channel();
    let request = state.request_older_history(id).unwrap();
    state.older_history_failed(id, request.request + 1);
    assert!(state.request_older_history(id).is_none(), "still in flight");
    state.older_history_failed(id, request.request);
    assert!(state.request_older_history(id).is_none());

    // A new session may try again.
    state.set_status(network, ConnectionStatus::Disconnected("gone".into()));
    assert!(state.request_older_history(id).is_none(), "cannot page");
    state.set_history_paging(network, true);
    state.joined_channel(network, "#a");
    assert!(state.request_older_history(id).is_some());
}

#[test]
fn stale_older_pages_are_ignored() {
    let (mut state, network, id) = paging_channel();
    let rows = state.conversations()[0].messages.len();

    // The connection ended while the page was on its way.
    let request = state.request_older_history(id).unwrap();
    state.set_status(network, ConnectionStatus::Disconnected("gone".into()));
    assert_eq!(
        state.insert_older_history(id, request.request, page(1..3), false),
        0
    );
    // The next session's request is not answered by the old page.
    state.set_history_paging(network, true);
    state.joined_channel(network, "#a");
    let current = state.request_older_history(id).unwrap();
    assert_ne!(current.request, request.request);
    assert_eq!(
        state.insert_older_history(id, request.request, page(1..3), false),
        0
    );
    assert_eq!(state.conversations()[0].messages.len(), rows);

    // The channel was left.
    state.parted_channel(network, "#a");
    assert_eq!(
        state.insert_older_history(id, current.request, page(1..3), false),
        0
    );
    assert!(state.request_older_history(id).is_none(), "not joined");

    // The conversation was replaced by a fresh session.
    state.joined_channel(network, "#a");
    let request = state.request_older_history(id).unwrap();
    state.reset_network(network, vec!["#a".into()]);
    let new_id = state.channel_id(network, "#a").unwrap();
    assert_ne!(new_id, id);
    assert_eq!(
        state.insert_older_history(id, request.request, page(1..3), false),
        0
    );
    assert_eq!(
        state.insert_older_history(new_id, request.request, page(1..3), false),
        0
    );
    assert!(state.older_history.is_empty());
}

#[test]
fn older_pages_wait_for_recent_history_and_skip_private_or_unidentified_logs() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    let id = ConversationId(1);
    state.joined_channel(network, "#a");
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "x",
        Kind::Message,
        meta(Some(5), Some("m5"), Provenance::Live),
    );
    assert!(state.request_older_history(id).is_none(), "no paging yet");
    state.set_history_paging(network, true);
    state.history_requested(network, "#a");
    assert!(
        state.request_older_history(id).is_none(),
        "recent history first"
    );
    state.insert_channel_history(network, "#a", Vec::new());
    assert!(state.request_older_history(id).is_some());

    // Lines without identity give nothing to refer to.
    let mut plain = live_state("irc.example".into(), vec!["#a".into()]);
    plain.set_history_paging(network, true);
    plain.joined_channel(network, "#a");
    plain.append_channel_message(network, "#a", "bob", "x", Kind::Message, Provenance::Live);
    assert!(plain.request_older_history(id).is_none());

    // Private conversations are not paged yet.
    let peer = state
        .private_conversation(network, "bob", "bob", Missing::Create)
        .unwrap();
    state.append_conversation_message(
        peer,
        "bob",
        "hi",
        Kind::Message,
        meta(Some(9), Some("p9"), Provenance::Live),
        Unread::Leave,
    );
    state.set_status(network, ConnectionStatus::Online);
    assert!(state.request_older_history(peer).is_none());
}

#[test]
fn older_pages_stay_within_the_log_bound() {
    let (mut state, _, id) = paging_channel();
    let mut next = 1_000_000u64;
    while let Some(request) = state.request_older_history(id) {
        assert!(request.limit <= OLDER_PAGE_LIMIT && request.limit > 0);
        // A server returning more than asked for.
        let lines = page(next - 80..next);
        next -= 80;
        state.insert_older_history(id, request.request, lines, false);
        assert!(state.conversations()[0].messages.len() <= MAX_RETAINED);
    }
    let messages = &state.conversations()[0].messages;
    assert_eq!(messages.len(), MAX_RETAINED, "filled, never trimmed");
    assert!(ascending(&state, 0));
    assert_eq!(messages.last().unwrap().text, "live", "live lines stay");
    // Live traffic trims the oldest lines as before; paging may resume.
    for index in 0..10 {
        state.append_channel_message(
            NetworkId(1),
            "#a",
            "bob",
            &index.to_string(),
            Kind::Message,
            Provenance::Live,
        );
    }
    assert!(state.conversations()[0].messages.len() <= MAX_RETAINED);
    assert!(state.request_older_history(id).is_some());
    assert!(state.duplicates[&id].len() < timeline::DUPLICATE_KEYS_PER_CONVERSATION);
}

#[test]
fn links_are_found_when_the_text_is_set() {
    let (mut state, network, id) = paging_channel();
    state.append_channel_message(
        network,
        "#a",
        "me",
        "see https://a.example/",
        Kind::Message,
        Provenance::Live,
    );
    let sequence = state.latest_sequence();
    let links = |state: &AppState| {
        let channel = &state.conversations()[0];
        let message = channel.messages.iter().find(|m| m.sequence == sequence);
        message.unwrap().links.as_slice().to_vec()
    };
    assert_eq!(links(&state), [(4..22, "https://a.example/".to_owned())]);
    // The server's echo replaces the text, and the links with it.
    let echoed = Some("see https://b.example/x".into());
    assert!(state.confirm_message(id, sequence, echoed, Kind::Notice, MessageMeta::live()));
    assert_eq!(links(&state), [(13..32, "https://b.example/x".to_owned())]);
}

#[test]
fn a_confirmed_own_message_takes_the_servers_text_id_and_time_once() {
    let (mut state, network, id) = paging_channel();
    state.append_channel_message(
        network,
        "#a",
        "me",
        "hello  world",
        Kind::Message,
        Provenance::Live,
    );
    let sequence = state.latest_sequence();
    // The server collapsed the space and recorded an id and time.
    assert!(state.confirm_message(
        id,
        sequence,
        Some("hello world".into()),
        Kind::Message,
        meta(Some(2_000_000), Some("mine1"), Provenance::Live),
    ));
    let sent = state.conversations()[0]
        .messages
        .iter()
        .find(|m| m.sequence == sequence)
        .unwrap()
        .clone();
    assert_eq!(sent.text, "hello world");
    assert_eq!(sent.native_id.as_ref().map(|id| id.as_str()), Some("mine1"));
    assert!(sent.timestamp.is_some() && !sent.delivery_failed);
    // The same message arriving again as history is a duplicate.
    let before = state.conversations()[0].messages.len();
    let appended = state.append_channel_message_at(
        network,
        "#a",
        "me",
        "hello world",
        Kind::Message,
        meta(Some(2_000_000), Some("mine1"), Provenance::Replayed),
    );
    assert!(!appended);
    assert_eq!(state.conversations()[0].messages.len(), before);
    // A message that is gone (trimmed) is not an error.
    assert!(!state.confirm_message(id, 0, None, Kind::Message, MessageMeta::live()));
}

#[test]
fn a_rejected_own_message_is_marked_and_a_later_confirmation_clears_it() {
    let (mut state, network, id) = paging_channel();
    state.append_channel_message(network, "#a", "me", "oops", Kind::Message, Provenance::Live);
    let sequence = state.latest_sequence();
    state.fail_message(id, sequence);
    let flagged = |state: &AppState| {
        state.conversations()[0]
            .messages
            .iter()
            .find(|m| m.sequence == sequence)
            .unwrap()
            .delivery_failed
    };
    assert!(flagged(&state));
    assert!(state.confirm_message(id, sequence, None, Kind::Message, MessageMeta::live()));
    assert!(!flagged(&state));
}

fn live(state: &mut AppState, text: &str, millis: u64, msgid: Option<&str>) {
    state.append_channel_message_at(
        NetworkId(1),
        "#a",
        "bob",
        text,
        Kind::Message,
        meta(Some(millis), msgid, Provenance::Live),
    );
}

/// #a and #b joined on a session with history, #a with two identified
/// lines, then the link drops.
fn cut_off() -> (AppState, NetworkId, ConversationId) {
    let mut state = live_state("irc.example".into(), vec!["#a".into(), "#b".into()]);
    let network = NetworkId(1);
    state.set_status(network, ConnectionStatus::Online);
    state.set_history_paging(network, true);
    state.joined_channel(network, "#a");
    state.joined_channel(network, "#b");
    live(&mut state, "A0", 900, Some("m900"));
    live(&mut state, "A", 1_000, Some("m1000"));
    // Our own echo carries nothing identifying.
    state.append_channel_message(
        network,
        "#a",
        "alice",
        "mine",
        Kind::Message,
        Provenance::Live,
    );
    state.append_channel_message(
        network,
        "#b",
        "carol",
        "unidentified",
        Kind::Message,
        Provenance::Live,
    );
    state.set_status(network, ConnectionStatus::Disconnected("gone".into()));
    (state, network, ConversationId(1))
}

/// The next session rejoins #a, whose JOIN shows up before the missed
/// lines are asked for.
fn rejoin(state: &mut AppState, network: NetworkId, paging: bool) {
    state.set_status(network, ConnectionStatus::Online);
    state.set_history_paging(network, paging);
    state.joined_channel(network, "#a");
    state.append_channel_activity_at(
        network,
        "#a",
        "alice has joined".into(),
        meta(Some(2_000), None, Provenance::Live),
    );
}

#[test]
fn a_disconnect_records_where_each_joined_channel_was_cut_off() {
    let (state, _, id) = cut_off();
    let resume = state.history_resume(NetworkId(1));
    assert_eq!(resume.len(), 1, "#b has no identified line: {resume:?}");
    assert_eq!(resume[0].conversation, id);
    assert_eq!(resume[0].name, "#a");
    assert_eq!(
        resume[0].native_id.as_ref().map(|id| id.as_str()),
        Some("m1000")
    );
    assert_eq!(resume[0].timestamp.map(Timestamp::as_millis), Some(1_000));

    // Legacy encodings: server time only.
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    state.set_history_paging(NetworkId(1), true);
    state.joined_channel(NetworkId(1), "#a");
    live(&mut state, "A", 1_000, None);
    state.set_status(NetworkId(1), ConnectionStatus::Disconnected("gone".into()));
    let resume = state.history_resume(NetworkId(1));
    assert!(resume[0].native_id.is_none());
    assert_eq!(resume[0].timestamp.map(Timestamp::as_millis), Some(1_000));

    // Left on purpose, or a session without history: nothing to resume.
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    state.set_history_paging(NetworkId(1), true);
    state.joined_channel(NetworkId(1), "#a");
    live(&mut state, "A", 1_000, Some("m1"));
    state.parted_channel(NetworkId(1), "#a");
    state.set_status(NetworkId(1), ConnectionStatus::Disconnected("gone".into()));
    assert!(state.history_resume(NetworkId(1)).is_empty());
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    state.joined_channel(NetworkId(1), "#a");
    live(&mut state, "A", 1_000, Some("m1"));
    state.set_status(NetworkId(1), ConnectionStatus::Disconnected("gone".into()));
    assert!(state.history_resume(NetworkId(1)).is_empty());
}

#[test]
fn missed_lines_follow_the_rejoin_without_duplicates_or_news() {
    let (mut state, network, id) = cut_off();
    rejoin(&mut state, network, true);
    state.history_resumed(network, "#a");
    // Live traffic, and a bouncer's own playback of a missed line,
    // while the missed lines are on their way.
    live(&mut state, "D", 2_100, Some("m2100"));
    state.append_channel_message_at(
        network,
        "#a",
        "bob",
        "C",
        Kind::Message,
        meta(Some(1_600), Some("m1600"), Provenance::Replayed),
    );
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    state.dispatch(Command::SelectChannel(id));
    let added = state.insert_resumed_history(
        network,
        "#a",
        vec![
            line("A", Some(1_000), Some("m1000")),
            line("B", Some(1_500), Some("m1500")),
            line("C", Some(1_600), Some("m1600")),
            line("D", Some(2_100), Some("m2100")),
        ],
        None,
    );
    assert_eq!(added, 1, "only B is new");
    assert_eq!(
        texts(&state, 0),
        ["A0", "A", "mine", "alice has joined", "D", "C", "B"]
    );
    assert!(ascending(&state, 0));
    assert_eq!(
        state.conversations()[0].messages[6].provenance,
        Provenance::Requested
    );
    assert!(!state.is_unread(id), "missed lines are not news");
    assert!(state.history_resume(network).is_empty(), "recovered");
    // The next disconnect cuts at the newest line again.
    state.set_status(network, ConnectionStatus::Disconnected("again".into()));
    assert_eq!(
        state.history_resume(network)[0]
            .native_id
            .as_ref()
            .map(|id| id.as_str()),
        Some("m2100")
    );
}

#[test]
fn a_recovery_that_hit_its_limit_says_lines_may_be_missing() {
    let (mut state, network, _) = cut_off();
    rejoin(&mut state, network, true);
    state.history_resumed(network, "#a");
    state.insert_resumed_history(
        network,
        "#a",
        vec![line("Y", Some(1_900), Some("m1900"))],
        Some("Some messages sent while disconnected are not shown.".into()),
    );
    let messages = &state.conversations()[0].messages;
    // After the rejoin line, in processing order.
    assert_eq!(messages[3].text, "alice has joined");
    let note = &messages[4];
    assert!(note.activity && note.is_history());
    assert!(note.text.starts_with("Some messages"));
    assert_eq!(messages[5].text, "Y");
    assert!(ascending(&state, 0));
}

#[test]
fn results_of_an_earlier_attempt_are_not_applied_to_a_later_one() {
    let (mut state, network, _) = cut_off();
    // Attempt 1 rejoins and asks, then drops before the answer.
    rejoin(&mut state, network, true);
    state.history_resumed(network, "#a");
    live(&mut state, "E", 2_200, Some("m2200"));
    state.set_status(network, ConnectionStatus::Disconnected("again".into()));
    // Its answer arriving late changes nothing.
    let stale = vec![line("B", Some(1_500), Some("m1500"))];
    assert_eq!(state.insert_resumed_history(network, "#a", stale, None), 0);
    // The earliest cut is kept, not the attempt's newest line.
    let resume = state.history_resume(network);
    assert_eq!(
        resume[0].native_id.as_ref().map(|id| id.as_str()),
        Some("m1000")
    );
    // Attempt 2 dies before rejoining: nothing changes.
    state.set_status(network, ConnectionStatus::Online);
    state.set_history_paging(network, true);
    state.set_status(network, ConnectionStatus::Disconnected("third".into()));
    assert_eq!(state.history_resume(network), resume);
    // Attempt 3 gets its answer, recovered from the original cut.
    rejoin(&mut state, network, true);
    state.history_resumed(network, "#a");
    state.insert_resumed_history(
        network,
        "#a",
        vec![
            line("B", Some(1_500), Some("m1500")),
            line("E", Some(2_200), Some("m2200")),
        ],
        None,
    );
    // B was missed since the original cut and follows the last rejoin.
    assert_eq!(texts(&state, 0).last(), Some(&"B"));
    assert_eq!(texts(&state, 0).iter().filter(|t| **t == "B").count(), 1);
    assert_eq!(texts(&state, 0).iter().filter(|t| **t == "E").count(), 1);
    assert!(ascending(&state, 0));
}

#[test]
fn recovery_is_given_up_without_history_or_a_usable_reference() {
    // The next session has no chathistory: its disconnect drops the cut.
    let (mut state, network, _) = cut_off();
    rejoin(&mut state, network, false);
    state.set_status(network, ConnectionStatus::Disconnected("again".into()));
    assert!(state.history_resume(network).is_empty());

    // The server accepts no reference we have: the latest lines are
    // asked for instead and placed as usual, after our JOIN.
    let (mut state, network, _) = cut_off();
    rejoin(&mut state, network, true);
    state.history_requested(network, "#a");
    assert!(state.history_resume(network).is_empty());
    state.insert_channel_history(network, "#a", vec![line("B", Some(1_500), Some("m1500"))]);
    assert_eq!(
        texts(&state, 0),
        ["A0", "A", "mine", "alice has joined", "B"]
    );

    // Another server configuration starts a fresh session.
    let (mut state, network, _) = cut_off();
    state.reset_network(network, vec!["#a".into()]);
    assert!(state.history_resume(network).is_empty());
    assert!(state.resume_points.is_empty());
}

#[test]
fn a_refused_join_of_a_new_channel_opens_it_with_the_alert() {
    let mut state = live_state("irc.example.org".into(), vec!["#one".into()]);
    state.append_channel_alert_at(NetworkId(1), "#new", "dropped".into(), MessageMeta::live());
    assert_eq!(state.channel_id(NetworkId(1), "#new"), None);

    state.append_requested_join_alert_at(
        NetworkId(1),
        "#new",
        "Cannot join: banned".into(),
        MessageMeta::live(),
    );
    let id = state.channel_id(NetworkId(1), "#new").unwrap();
    assert!(!state.is_active_channel(id));
    let messages = &state.conversation(id).unwrap().messages;
    assert_eq!(messages.len(), 1);
    assert!(messages[0].alert);
    assert_eq!(messages[0].text, "Cannot join: banned");
}

#[test]
fn actions_keep_their_own_text_and_kind_on_every_path() {
    let (mut state, network, id) = paging_channel();
    state.append_channel_message(
        network,
        "#a",
        "bob",
        "waves",
        Kind::Action,
        Provenance::Live,
    );
    let last = |state: &AppState| state.conversations()[0].messages.last().unwrap().clone();
    let shown = last(&state);
    assert!(shown.action && !shown.notice);
    assert_eq!(shown.text, "waves");
    // The server's echo of our own action replaces its text, still an action.
    state.append_channel_message(
        network,
        "#a",
        "me",
        "dances",
        Kind::Action,
        Provenance::Live,
    );
    let sequence = state.latest_sequence();
    assert!(state.confirm_message(
        id,
        sequence,
        Some("dances!".into()),
        Kind::Action,
        MessageMeta::live()
    ));
    let confirmed = last(&state);
    assert!(confirmed.action);
    assert_eq!(confirmed.text, "dances!");
    // Not in a conversation: the server log shows it as `* nick action`.
    state.append_channel_message(
        network,
        "#elsewhere",
        "bob",
        "waves",
        Kind::Action,
        Provenance::Live,
    );
    let log = state.server_messages(network);
    assert_eq!(log.last().unwrap().text, "#elsewhere * bob waves");
}

/// Adds a line to `name` of network 1 and notes it as notified.
fn notified(state: &mut AppState, name: &str, text: &str) -> ConversationId {
    state.append_channel_message(
        NetworkId(1),
        name,
        "bob",
        text,
        Kind::Message,
        Provenance::Live,
    );
    let id = state.channel_id(NetworkId(1), name).unwrap();
    state.note_attention(id);
    id
}

#[test]
fn notified_lines_are_visited_oldest_first_across_conversations_then_stop() {
    let mut state = live_state("irc.example.org".into(), vec!["#a".into(), "#b".into()]);
    let a = state.channel_id(NetworkId(1), "#a").unwrap();
    let b = state.channel_id(NetworkId(1), "#b").unwrap();
    let query = state
        .private_conversation(NetworkId(1), "carol", "carol", Missing::Create)
        .unwrap();
    notified(&mut state, "#a", "first");
    notified(&mut state, "#b", "second");
    state.append_conversation_message(
        query,
        "carol",
        "third",
        Kind::Message,
        MessageMeta::live(),
        Unread::Mark,
    );
    state.note_attention(query);
    notified(&mut state, "#a", "fourth");
    assert!(state.has_attention());

    let mut visited = Vec::new();
    while state.has_attention() {
        let (id, sequence) = jump(&mut state).expect("a line to reveal");
        assert_eq!(state.selection(), Selection::Channel(id));
        let text = &state
            .conversation(id)
            .unwrap()
            .messages
            .iter()
            .find(|message| message.sequence == sequence)
            .unwrap()
            .text;
        visited.push((id, text.clone()));
    }
    assert_eq!(
        visited,
        [
            (a, "first".to_owned()),
            (b, "second".to_owned()),
            (query, "third".to_owned()),
            (a, "fourth".to_owned()),
        ]
    );
    // Everything was visited: nothing moves, nothing is revealed.
    state.dispatch(Command::SelectChannel(b));
    assert_eq!(jump(&mut state), None);
    assert_eq!(state.selection(), Selection::Channel(b));
}

#[test]
fn a_line_is_noted_once_and_the_list_is_bounded() {
    let mut state = live_state("irc.example.org".into(), vec!["#a".into()]);
    let a = notified(&mut state, "#a", "one");
    state.note_attention(a);
    state.dispatch(Command::NextNotifiedMessage);
    assert!(!state.has_attention());

    for n in 0..MAX_ATTENTION + 5 {
        notified(&mut state, "#a", &n.to_string());
    }
    assert_eq!(state.primary_mut().attention.len(), MAX_ATTENTION);
    let (id, sequence) = jump(&mut state).unwrap();
    let text = &state
        .conversation(id)
        .unwrap()
        .messages
        .iter()
        .find(|message| message.sequence == sequence)
        .unwrap()
        .text;
    assert_eq!(text, "5");
}

#[test]
fn history_cannot_push_an_unvisited_live_line_out_of_the_full_list() {
    let (mut state, network, id) = paging_channel();
    let index = state
        .conversations()
        .iter()
        .position(|conversation| conversation.id == id)
        .unwrap();
    state.append_channel_message(
        network,
        "#a",
        "dave",
        "live mention",
        Kind::Message,
        Provenance::Live,
    );
    state.note_attention(id);
    let live = state.conversations()[index]
        .messages
        .last()
        .unwrap()
        .sequence;

    // More flagged history lines than the list holds, page by page.
    let mut next = 1_000;
    while next < 1_000 + 2 * MAX_ATTENTION as u64 {
        let request = state.request_older_history(id).expect("a page");
        let mut lines = page(next..next + OLDER_PAGE_LIMIT as u64);
        lines.iter_mut().for_each(|line| line.attention = true);
        state.insert_older_history(id, request.request, lines, false);
        next += OLDER_PAGE_LIMIT as u64;
    }
    assert_eq!(state.primary_mut().attention.len(), MAX_ATTENTION);

    // The live line is still there, and still the last one visited in its
    // conversation (history sits before it).
    let mut visited = Vec::new();
    while state.has_attention() {
        visited.push(jump(&mut state).unwrap());
    }
    assert_eq!(visited.last(), Some(&(id, live)));
    assert!(visited.windows(2).all(|pair| pair[0].1 < pair[1].1));

    // With only live lines queued, a history line is not kept.
    let (mut state, network, id) = paging_channel();
    for n in 0..MAX_ATTENTION {
        state.append_channel_message(
            network,
            "#a",
            "dave",
            &format!("live {n}"),
            Kind::Message,
            Provenance::Live,
        );
        state.note_attention(id);
    }
    let request = state.request_older_history(id).expect("a page");
    let mut lines = page(400..404);
    lines[0].attention = true;
    state.insert_older_history(id, request.request, lines, false);
    assert_eq!(state.primary_mut().attention.len(), MAX_ATTENTION);
    let (_, sequence) = jump(&mut state).unwrap();
    let first = state
        .conversation(id)
        .unwrap()
        .messages
        .iter()
        .find(|m| m.sequence == sequence)
        .unwrap();
    assert_eq!(first.text, "live 0");
}

#[test]
fn trimmed_lines_and_closed_conversations_leave_the_list() {
    let mut state = live_state("irc.example.org".into(), vec!["#a".into(), "#b".into()]);
    notified(&mut state, "#a", "old");
    notified(&mut state, "#b", "kept");
    for n in 0..MAX_RETAINED {
        state.append_channel_message(
            NetworkId(1),
            "#a",
            "bob",
            &n.to_string(),
            Kind::Message,
            Provenance::Live,
        );
    }
    let a = state.channel_id(NetworkId(1), "#a").unwrap();
    assert!(state.conversation(a).unwrap().messages.len() < MAX_RETAINED);
    // "old" went with the trimmed lines; only the line of #b remains.
    assert_eq!(state.primary_mut().attention.len(), 1);
    state.dispatch(Command::NextNotifiedMessage);
    let b = state.channel_id(NetworkId(1), "#b").unwrap();
    assert_eq!(state.selection(), Selection::Channel(b));

    let query = state
        .private_conversation(NetworkId(1), "carol", "carol", Missing::Create)
        .unwrap();
    state.append_conversation_message(
        query,
        "carol",
        "hi",
        Kind::Message,
        MessageMeta::live(),
        Unread::Mark,
    );
    state.note_attention(query);
    assert!(state.has_attention());
    assert!(state.close_private(query));
    assert!(!state.has_attention());
}

#[test]
fn resetting_or_removing_a_network_drops_its_notified_lines() {
    let mut state = two_networks();
    let one = state.channel_id(NetworkId(1), "#a").unwrap();
    let two = state.channel_id(NetworkId(2), "#a").unwrap();
    for (network, name, text) in [
        (NetworkId(1), "#a", "first"),
        (NetworkId(2), "#a", "second"),
        (NetworkId(1), "#a", "third"),
    ] {
        state.append_channel_message(network, name, "bob", text, Kind::Message, Provenance::Live);
        let id = state.channel_id(network, name).unwrap();
        state.note_attention(id);
    }
    assert_eq!(state.primary_mut().attention.len(), 3);

    state.reset_network(NetworkId(1), vec!["#a".into()]);
    assert_eq!(state.primary_mut().attention.len(), 1);
    assert!(jump(&mut state).is_some());
    assert_eq!(state.selection(), Selection::Channel(two));
    assert!(!state.has_attention());
    assert_ne!(one, state.channel_id(NetworkId(1), "#a").unwrap());

    let two_id = state.channel_id(NetworkId(2), "#a").unwrap();
    state.append_channel_message(
        NetworkId(2),
        "#a",
        "bob",
        "later",
        Kind::Message,
        Provenance::Live,
    );
    state.note_attention(two_id);
    state.sync_networks(&[]);
    assert!(!state.has_attention());
    assert_eq!(jump(&mut state), None);
}

#[test]
fn system_messages_reach_the_server_log_and_stay_bounded() {
    let mut state = live_state("irc.example.org".into(), vec!["#one".into()]);
    state.append_system_message(NetworkId(1), "CTCP VERSION request from bob".into());
    state.append_system_message(NetworkId(9), "unknown network".into());
    assert_eq!(state.server_messages(NetworkId(1)).len(), 1);
    assert_eq!(state.system_messages().len(), 1);
    assert_eq!(
        state.system_messages()[0].1.sequence,
        state.server_messages(NetworkId(1))[0].sequence
    );
    for _ in 0..MAX_SYSTEM_MESSAGES + 5 {
        state.append_system_message(NetworkId(1), "CTCP TIME request from bob".into());
    }
    assert_eq!(state.system_messages().len(), MAX_SYSTEM_MESSAGES);
}

#[test]
fn first_join_history_follows_the_join_line() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    state.joined_channel(network, "#a");
    state.append_channel_activity(network, "#a", "alice has joined".into());
    // The request goes out after the join line, with lines already logged.
    state.append_channel_activity(network, "#a", "topic".into());
    state.history_requested(network, "#a");
    live(&mut state, "new", 3_000, Some("m3000"));
    let added = state.insert_channel_history(
        network,
        "#a",
        vec![
            line("A", Some(1_000), Some("m1000")),
            line("B", Some(2_000), Some("m2000")),
        ],
    );
    assert_eq!(added, 2);
    assert_eq!(
        texts(&state, 0),
        ["alice has joined", "topic", "new", "A", "B"]
    );
}

/// Servers 1 and 2 with a group holding #random of 2 then #rust of 1, and an
/// empty group before it, so the headings are: (empty), G, Libera, Friends.
fn grouped_mock() -> (AppState, GroupId) {
    let mut state = mock();
    state.create_group("Empty").unwrap();
    let group = state.create_group("G").unwrap();
    assert!(state.move_to_group(ConversationId(4), group, None));
    assert!(state.move_to_group(ConversationId(2), group, None));
    (state, group)
}

#[test]
fn server_cycle_without_groups_keeps_the_server_order() {
    let mut state = mock();
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    state.dispatch(Command::PreviousServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
}

#[test]
fn server_cycle_visits_groups_in_tree_order_and_wraps() {
    let (mut state, _) = grouped_mock();
    state.dispatch(Command::SelectServer(NetworkId(1)));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
    // Wraps to the group (the empty one is skipped): its first channel.
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(4)));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    state.dispatch(Command::PreviousServer);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(4)));
    state.dispatch(Command::PreviousServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
}

#[test]
fn server_cycle_counts_a_grouped_channel_as_its_group_not_its_network() {
    let (mut state, _) = grouped_mock();
    // #rust belongs to Libera (1) but is shown in the group: next is Libera.
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    state.dispatch(Command::PreviousServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
    // A channel left under its server is that server's.
    state.dispatch(Command::SelectChannel(ConversationId(1)));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
}

#[test]
fn server_cycle_between_groups_picks_the_first_channel() {
    let (mut state, _) = grouped_mock();
    let second = state.create_group("H").unwrap();
    assert!(state.move_to_group(ConversationId(3), second, None));
    state.dispatch(Command::SelectChannel(ConversationId(2)));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(3)));
    state.dispatch(Command::PreviousServer);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(4)));
}

#[test]
fn server_cycle_enters_a_collapsed_group() {
    let (mut state, group) = grouped_mock();
    state.set_group_collapsed(group, true);
    state.dispatch(Command::SelectServer(NetworkId(2)));
    state.dispatch(Command::NextServer);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(4)));
}

#[test]
fn active_server_cycle_needs_an_active_channel_in_a_group() {
    let (mut state, _) = grouped_mock();
    state.dispatch(Command::SelectServer(NetworkId(2)));
    state.chat.active_channels = HashSet::from([ConversationId(2)]);
    state.dispatch(Command::NextActiveServer);
    assert_eq!(state.selection(), Selection::Channel(ConversationId(2)));
    // No active channel in the group: it is passed over.
    state.chat.active_channels.clear();
    state.dispatch(Command::SelectServer(NetworkId(2)));
    state.dispatch(Command::NextActiveServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    state.active_servers.remove(&NetworkId(1));
    state.dispatch(Command::PreviousActiveServer);
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
}

#[test]
fn server_numbers_still_count_only_real_servers() {
    let (mut state, _) = grouped_mock();
    state.dispatch(Command::SelectServerAt(0));
    assert_eq!(state.selection(), Selection::Server(NetworkId(1)));
    state.dispatch(Command::SelectServerAt(1));
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
    state.dispatch(Command::SelectServerAt(2));
    assert_eq!(state.selection(), Selection::Server(NetworkId(2)));
}

#[test]
fn diagnostic_lines_join_the_server_log_in_time_order() {
    let mut state = mock();
    state.append_diagnostic_message(NetworkId(1), "[0.5s] connecting".into());
    state.append_server_message(NetworkId(1), "notice".into());
    state.append_diagnostic_message(NetworkId(1), "← :s 001 me :hi".into());
    state.append_diagnostic_message(NetworkId(9), "unknown".into());
    let log = state.server_messages(NetworkId(1));
    let texts: Vec<_> = log.iter().map(|message| message.text.as_str()).collect();
    assert_eq!(texts, ["[0.5s] connecting", "notice", "← :s 001 me :hi"]);
    assert!(
        log.windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    // Only the diagnostic lines tell themselves apart.
    let senders: Vec<_> = log.iter().map(|message| message.sender.as_str()).collect();
    assert_eq!(senders, [DIAGNOSTIC_SENDER, "server", DIAGNOSTIC_SENDER]);
    // Other servers' logs and the combined log are untouched.
    assert!(state.server_messages(NetworkId(2)).is_empty());
    assert!(state.system_messages().is_empty());
}

#[test]
fn diagnostic_lines_raise_no_unread_highlight_or_notification() {
    let mut state = mock();
    let unread = state.primary_mut().unread.clone();
    let highlighted = state.primary_mut().highlighted.clone();
    state.append_diagnostic_message(NetworkId(1), "← :s PRIVMSG #rust :me: hello".into());
    assert_eq!(state.primary_mut().unread, unread);
    assert_eq!(state.primary_mut().highlighted, highlighted);
    assert!(state.primary_mut().attention.is_empty());
    let line = &state.server_messages(NetworkId(1))[0];
    assert!(line.highlights.as_slice().is_empty());
}

#[test]
fn diagnostic_lines_share_the_server_log_limit_and_neutralize_bidi_controls() {
    let mut state = mock();
    state.append_diagnostic_message(NetworkId(1), "311 mal\u{202E}lory".into());
    assert_eq!(
        state.server_messages(NetworkId(1))[0].text,
        "311 mal\u{200B}lory"
    );
    for n in 0..MAX_RETAINED + 5 {
        state.append_diagnostic_message(NetworkId(1), format!("→ {n}"));
    }
    assert!(state.server_messages(NetworkId(1)).len() <= MAX_RETAINED);
    assert!(state.server_messages(NetworkId(1)).len() > MAX_RETAINED / 2);
}

fn timed_line(text: &str, millis: Option<u64>) -> timeline::TimelineLine {
    line(text, millis, None)
}

#[test]
fn history_lines_are_held_and_appended_in_time_order_when_the_reply_ends() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    let id = ConversationId(1);
    state.append_channel_message_at(
        network,
        "#a",
        "me",
        "my own",
        Kind::Message,
        meta(Some(5_000), None, Provenance::Live),
    );
    state.history_requested(network, "#a");
    // Live lines while the reply is on its way: a clock-skewed one too.
    state.append_channel_message_at(
        network,
        "#a",
        "carol",
        "live",
        Kind::Message,
        meta(Some(1), None, Provenance::Live),
    );
    let sequences = |state: &AppState, text: &str| {
        state.conversations()[0]
            .messages
            .iter()
            .find(|m| m.text == text)
            .map(|m| m.sequence)
            .unwrap()
    };
    let (own, live) = (sequences(&state, "my own"), sequences(&state, "live"));

    // The reply comes newest first.
    assert!(state.push_history_line(id, timed_line("c", Some(30))));
    assert_eq!(texts(&state, 0), ["my own", "live"], "held until the end");
    assert!(state.push_history_line(id, timed_line("b", Some(20))));
    assert!(state.push_history_line(id, timed_line("a", Some(10))));
    assert_eq!(texts(&state, 0), ["my own", "live"]);

    assert_eq!(state.finish_history_for(id, None), 3);
    assert_eq!(texts(&state, 0), ["my own", "live", "a", "b", "c"]);
    assert!(ascending(&state, 0));
    // Nothing outside the block moved.
    assert_eq!(sequences(&state, "my own"), own);
    assert_eq!(sequences(&state, "live"), live);
    // The end is reported once; a second one changes nothing.
    assert_eq!(state.finish_history_for(id, None), 0);
    assert!(!state.push_history_line(id, timed_line("late", Some(1))));
    assert!(!state.is_unread(id), "history is not news");
}

#[test]
fn lines_of_equal_or_missing_time_keep_their_arrival_order() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    let id = ConversationId(1);
    state.history_requested(network, "#a");
    for (text, millis) in [
        ("untimed first", None),
        ("t30", Some(30)),
        ("untimed after t30", None),
        ("t10", Some(10)),
        ("same a", Some(20)),
        ("same b", Some(20)),
        ("untimed after same b", None),
        ("t5", Some(5)),
    ] {
        state.push_history_line(id, timed_line(text, millis));
    }
    state.finish_history_for(id, None);
    assert_eq!(
        texts(&state, 0),
        [
            // No time yet: before every timed line, in arrival order.
            "untimed first",
            "t5",
            "t10",
            "same a",
            "same b",
            "untimed after same b",
            "t30",
            "untimed after t30",
        ]
    );
}

#[test]
fn a_reply_that_fails_keeps_its_lines_and_a_gap_note_goes_first() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    let id = ConversationId(1);
    state.history_requested(network, "#a");
    state.push_history_line(id, timed_line("later", Some(20)));
    state.push_history_line(id, timed_line("earlier", Some(10)));
    state.finish_history_for(id, Some("gap".into()));
    assert_eq!(texts(&state, 0), ["gap", "earlier", "later"]);
    assert!(ascending(&state, 0));
    assert!(state.pending_history.is_empty() && state.history_blocks.is_empty());
}

#[test]
fn older_pages_show_as_they_arrive_and_are_ordered_above_the_log() {
    let (mut state, _network, id) = paging_channel();
    let before = texts(&state, 0)
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    let sequences: Vec<u64> = state.conversations()[0]
        .messages
        .iter()
        .map(|m| m.sequence)
        .collect();
    let request = state.request_older_history(id).expect("a page").request;

    assert!(state.push_older_history_line(id, request, line("p3", Some(300), Some("m300"))));
    assert_eq!(texts(&state, 0)[0], "p3", "shown at once");
    assert!(state.push_older_history_line(id, request, line("p1", Some(100), Some("m100"))));
    assert!(state.push_older_history_line(id, request, line("p2", Some(200), Some("m200"))));
    // Repeated lines (msgid and timestamp) are skipped while streaming, and
    // so is a line the log already has near its top.
    assert!(!state.push_older_history_line(id, request, line("p2", Some(200), Some("m200"))));
    assert!(!state.push_older_history_line(id, request, line("h1", Some(500), Some("m500"))));
    assert_eq!(state.older_history_in_flight(id), Some(request), "not over");

    assert_eq!(state.finish_older_history(id, request, false), 3);
    assert_eq!(state.older_history_in_flight(id), None);
    let after = texts(&state, 0);
    assert_eq!(after[..3], ["p1", "p2", "p3"]);
    assert_eq!(after[3..], before[..]);
    assert!(ascending(&state, 0));
    let kept: Vec<u64> = state.conversations()[0]
        .messages
        .iter()
        .skip(3)
        .map(|m| m.sequence)
        .collect();
    assert_eq!(kept, sequences, "nothing already shown moved");
}

#[test]
fn a_failed_older_page_keeps_the_lines_it_brought() {
    let (mut state, _network, id) = paging_channel();
    let request = state.request_older_history(id).expect("a page").request;
    state.push_older_history_line(id, request, line("p2", Some(200), Some("m200")));
    state.push_older_history_line(id, request, line("p1", Some(100), Some("m100")));
    state.older_history_failed(id, request);
    assert_eq!(texts(&state, 0)[..2], ["p1", "p2"]);
    assert!(ascending(&state, 0));
    assert_eq!(state.older_history_in_flight(id), None);
    assert!(
        state.request_older_history(id).is_none(),
        "paging stops after a failure"
    );
    // A line of the ended request changes nothing.
    assert!(!state.push_older_history_line(id, request, line("p0", Some(50), Some("m50"))));
}

#[test]
fn notified_history_lines_follow_their_line_when_the_block_is_ordered() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    let id = ConversationId(1);
    state.history_requested(network, "#a");
    let mut newer = timed_line("newer", Some(20));
    newer.attention = true;
    state.push_history_line(id, newer);
    state.push_history_line(id, timed_line("older", Some(10)));
    state.finish_history_for(id, None);
    let (revealed, sequence) = jump(&mut state).expect("a notified line");
    assert_eq!(revealed, id);
    let line = state.conversations()[0]
        .messages
        .iter()
        .find(|m| m.sequence == sequence)
        .unwrap();
    assert_eq!(line.text, "newer");
}

#[test]
fn several_notified_lines_of_a_page_are_visited_in_the_order_shown() {
    let visit = |state: &mut AppState| {
        let (id, sequence) = jump(state).expect("a notified line");
        let messages = &state.conversation(id).unwrap().messages;
        let line = messages.iter().find(|m| m.sequence == sequence);
        line.expect("the line is held").text.clone()
    };
    // Nothing visited before the page ends, or one line of it.
    for early in [0, 1] {
        let (mut state, _network, id) = paging_channel();
        notified(&mut state, "#b", "b1");
        let request = state.request_older_history(id).expect("a page").request;
        for millis in [300, 100, 200] {
            let msgid = format!("m{millis}");
            let mut older = line(&millis.to_string(), Some(millis), Some(&msgid));
            older.attention = true;
            assert!(state.push_older_history_line(id, request, older));
        }
        notified(&mut state, "#b", "b2");
        let mut visited: Vec<String> = (0..early * 2).map(|_| visit(&mut state)).collect();
        state.finish_older_history(id, request, false);
        while state.has_attention() {
            visited.push(visit(&mut state));
        }
        let expected = if early == 0 {
            ["b1", "100", "200", "300", "b2"]
        } else {
            // "300" was visited as it arrived, and is not visited again.
            ["b1", "300", "100", "200", "b2"]
        };
        assert_eq!(visited, expected);
    }
}

#[test]
fn lines_are_ordered_by_source_time_but_never_after_their_receipt() {
    let mut state = live_state("irc.example".into(), vec!["#a".into()]);
    let network = NetworkId(1);
    let now = || Timestamp::from_system_time(SystemTime::now()).unwrap();
    let before = now();
    for stamp in [Some(5_000), None, Some(before.as_millis() + 86_400_000)] {
        state.append_channel_message_at(
            network,
            "#a",
            "bob",
            &format!("{stamp:?}"),
            Kind::Message,
            meta(stamp, None, Provenance::Live),
        );
    }
    let after = now();
    let messages = &state.conversations()[0].messages;
    assert_eq!(messages[0].ordered_at, Timestamp::from_millis(5_000));
    for message in &messages[1..] {
        assert!((before..=after).contains(&message.ordered_at));
    }
    // The source's own time stays as sent.
    assert!(messages[2].timestamp.unwrap() > after);
}
