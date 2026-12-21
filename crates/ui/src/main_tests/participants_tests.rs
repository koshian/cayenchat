// SPDX-License-Identifier: GPL-3.0-only
use crate::member_list::member_menu_choice_count;
use crate::member_selection::Roster;
use crate::support::members;
use cayenchat_model::{Conversation, ConversationId, ConversationKind, Member, NetworkId};
use cayenchat_panes::members::{Participants, conversation_participants};

trait Rows {
    fn rows(&self) -> Vec<String>;
}

impl Rows for Participants<'_> {
    fn rows(&self) -> Vec<String> {
        self.entries().map(|m| m.label().into_owned()).collect()
    }
}

fn conversation(kind: ConversationKind, name: &str) -> Conversation {
    Conversation {
        id: ConversationId(1),
        network: NetworkId(1),
        kind,
        name: name.to_owned(),
        topic: String::new(),
        messages: Vec::new(),
        members: Vec::new(),
        mode_label: None,
        revision: 0,
        members_revision: 0,
    }
}

fn private(peer: &str) -> Conversation {
    let peer_key = peer.to_ascii_lowercase();
    conversation(ConversationKind::Private { peer_key }, peer)
}

#[test]
fn channel_lists_its_members() {
    let mut channel = conversation(ConversationKind::Channel, "#c");
    channel.members = members(&["@op", "bob"]);
    let rows = conversation_participants(
        cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        &channel,
        Some("me"),
    );
    assert_eq!(rows.rows(), ["@op", "bob"]);
}

/// The row at `index` as it is shown.
fn label(rows: &Participants<'_>, index: usize) -> Option<String> {
    rows.get(index).map(|m| m.label().into_owned())
}

fn channel_with(entries: &[&str]) -> Conversation {
    let mut channel = conversation(ConversationKind::Channel, "#c");
    channel.members = members(entries);
    channel
}

#[test]
fn channel_puts_our_row_first_and_keeps_the_rest_in_order() {
    let channel = channel_with(&["@Alice", "@Bob", "+Dave", "Eve", "Frank", "George"]);
    let rows = conversation_participants(
        cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        &channel,
        Some("Frank"),
    );
    assert_eq!(
        rows.rows(),
        ["Frank", "@Alice", "@Bob", "+Dave", "Eve", "George"]
    );
    assert_eq!(rows.len(), 6);
    assert_eq!(label(&rows, 0).as_deref(), Some("Frank"));
    assert_eq!(label(&rows, 1).as_deref(), Some("@Alice"));
    assert_eq!(label(&rows, 4).as_deref(), Some("Eve"));
    assert_eq!(label(&rows, 5).as_deref(), Some("George"));
    assert_eq!(rows.get(6), None);
    assert_eq!(
        channel.members[4],
        Member::plain("Frank"),
        "the roster itself is untouched"
    );
}

#[test]
fn channel_keeps_our_role_prefix_and_matches_with_rfc1459_case() {
    let channel = channel_with(&["a", "b", "@Nick[x]"]);
    let rows = conversation_participants(
        cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        &channel,
        Some("nick{X}"),
    );
    assert_eq!(rows.rows(), ["@Nick[x]", "a", "b"]);
}

#[test]
fn channel_without_us_or_with_us_first_is_unchanged() {
    let channel = channel_with(&["a", "b"]);
    assert_eq!(
        conversation_participants(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &channel,
            Some("me")
        )
        .rows(),
        ["a", "b"]
    );
    assert_eq!(
        conversation_participants(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &channel,
            None
        )
        .rows(),
        ["a", "b"]
    );
    assert_eq!(
        conversation_participants(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &channel,
            Some("a")
        )
        .rows(),
        ["a", "b"]
    );
}

#[test]
fn selection_follows_the_displayed_rows() {
    use crate::member_selection::{Click, MemberSelection};
    let channel = channel_with(&["@Alice", "Bob", "Me", "Carol"]);
    let rows = conversation_participants(
        cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        &channel,
        Some("Me"),
    );
    let id = channel.id;
    let mut selection = MemberSelection::default();
    selection.click(
        cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        id,
        &rows,
        0,
        Click::Only,
    );
    assert_eq!(
        selection.nicknames(cayenchat_irc_core::CaseMapping::Rfc1459.rule(), id, &rows),
        ["Me"]
    );
    assert_eq!(
        selection.anchor_index(cayenchat_irc_core::CaseMapping::Rfc1459.rule(), id, &rows),
        Some(0)
    );
    selection.click(
        cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        id,
        &rows,
        2,
        Click::Range,
    );
    assert_eq!(
        selection.nicknames(cayenchat_irc_core::CaseMapping::Rfc1459.rule(), id, &rows),
        ["Me", "Alice", "Bob"]
    );
    selection.click(
        cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        id,
        &rows,
        3,
        Click::Only,
    );
    assert_eq!(
        selection.nicknames(cayenchat_irc_core::CaseMapping::Rfc1459.rule(), id, &rows),
        ["Carol"]
    );
    assert_eq!(
        selection.anchor_index(cayenchat_irc_core::CaseMapping::Rfc1459.rule(), id, &rows),
        Some(3)
    );
}

#[test]
fn private_lists_us_then_the_peer() {
    let conversation = private("Alice");
    assert_eq!(
        conversation_participants(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &conversation,
            Some("me")
        )
        .rows(),
        ["me", "Alice"]
    );
}

#[test]
fn private_follows_nick_changes() {
    let mut conversation = private("Alice");
    assert_eq!(
        conversation_participants(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &conversation,
            Some("me2")
        )
        .rows(),
        ["me2", "Alice"]
    );
    conversation.name = "Alice_".to_owned();
    assert_eq!(
        conversation_participants(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &conversation,
            Some("me2")
        )
        .rows(),
        ["me2", "Alice_"]
    );
}

#[test]
fn private_without_own_nickname_lists_the_peer() {
    let conversation = private("Alice");
    assert_eq!(
        conversation_participants(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &conversation,
            None
        )
        .rows(),
        ["Alice"]
    );
}

#[test]
fn private_with_same_nickname_ignoring_case_is_one_row() {
    let conversation = private("Me");
    assert_eq!(
        conversation_participants(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &conversation,
            Some("mE")
        )
        .rows(),
        ["Me"]
    );
}

#[test]
fn private_menu_has_only_whois_and_private_message() {
    assert_eq!(member_menu_choice_count(true, 5), 2);
    assert_eq!(member_menu_choice_count(false, 5), 5);
}
