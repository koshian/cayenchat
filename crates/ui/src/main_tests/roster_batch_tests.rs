// SPDX-License-Identifier: GPL-3.0-only
use cayenchat_irc_core::{CaseMapping, Event};
use cayenchat_runtime::host::superseded_rosters;

fn names(channel: &str) -> Event {
    Event::Roster(cayenchat_irc_core::RosterEvent::Names {
        channel: channel.into(),
        users: vec![cayenchat_model::Member::plain("alice")],
    })
}

#[test]
fn only_the_last_roster_of_a_channel_is_applied() {
    let batch = [names("#a"), names("#b"), names("#a")];
    assert_eq!(superseded_rosters(&batch), [0].into());
}

#[test]
fn rosters_are_kept_across_a_case_mapping_change() {
    let batch = [
        names("#foo{1}"),
        Event::Connection(cayenchat_irc_core::ConnectionEvent::NameRule(
            CaseMapping::Rfc1459.rule(),
        )),
        names("#foo{1}"),
        Event::Connection(cayenchat_irc_core::ConnectionEvent::TransportConnected),
        names("#foo{1}"),
    ];
    assert!(superseded_rosters(&batch).is_empty());
}
