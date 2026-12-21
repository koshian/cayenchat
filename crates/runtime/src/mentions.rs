// SPDX-License-Identifier: MPL-2.0
//! IRC attention matches for live messages and history.

use cayenchat_app::{
    AppState, Kind,
    notifications::{self, NotificationRules},
};
use cayenchat_model::NetworkId;

pub fn notification_rules(settings: &cayenchat_storage::Notifications) -> NotificationRules {
    NotificationRules {
        enabled: settings.enabled,
        mentions: settings.mentions,
        keyword_alerts: settings.keyword_alerts,
        keywords: settings.keywords.clone(),
        exclude_keywords: settings.exclude_keywords.clone(),
        private_messages: settings.private_messages,
        sound: settings.sound,
    }
}

/// What an incoming message's text mentions: found once when it arrives, and
/// shared by the log, the channel tree and notifications.
#[derive(Default)]
pub struct Mentions {
    pub mentioned: bool,
    pub keyword: bool,
    /// Byte ranges of the text as received (`Message::highlights`).
    pub ranges: Vec<std::ops::Range<usize>>,
}

/// Mentions of our nickname and keywords in an incoming message, looked
/// for in its text (the action's own text for a `/me`) without formatting
/// codes. NOTICE and our own lines have none; where a line came from does not matter.
pub fn find_mentions(
    state: &AppState,
    rules: &NotificationRules,
    network: NetworkId,
    sender: &str,
    kind: Kind,
    body: &str,
) -> Mentions {
    use cayenchat_irc_core::text::{mention_ranges, plain_ranges};

    let mapping = state.name_rule(network);
    if kind.is_notice() || state.is_own_nickname(network, sender) {
        return Mentions::default();
    }
    let own = state.own_nickname(network);
    let keywords = &rules.keywords;
    let (mut mentioned, mut keyword) = (false, false);
    let ranges = plain_ranges(body, |plain| {
        let mut ranges = own
            .map(|own| mention_ranges(mapping, plain, own))
            .unwrap_or_default();
        // A nickname inside a link is part of the address, not a mention.
        if !ranges.is_empty() {
            let links = cayenchat_app::links::find(plain);
            // Both lists ascend, so one forward sweep suffices.
            let mut next = 0;
            ranges.retain(|range| {
                while next < links.len() && links[next].0.end <= range.start {
                    next += 1;
                }
                links
                    .get(next)
                    .is_none_or(|(link, _)| range.end <= link.start)
            });
        }
        // The excluded text is searched once for both kinds of match.
        let excluded = &rules.exclude_keywords;
        let cuts = notifications::keyword_ranges(plain, excluded);
        let ranges = notifications::ranges_outside(ranges, &cuts);
        mentioned = !ranges.is_empty();
        let matches = notifications::keyword_ranges_outside(plain, keywords, &cuts);
        keyword = !matches.is_empty();
        let mut ranges = ranges;
        ranges.extend(matches);
        ranges.sort_by_key(|range| range.start);
        ranges
    });
    Mentions {
        mentioned,
        keyword,
        ranges,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_app::NetworkConfig;
    use cayenchat_model::names::NameRule;

    #[test]
    fn matches_in_received_text_skip_links_exclusions_notices_and_our_own_lines() {
        let id = NetworkId(1);
        let mut state = AppState::with_networks_and_ids(
            vec![NetworkConfig {
                id,
                name: "test".into(),
                channels: vec![],
                name_rule: NameRule::ascii_caseless(&[]),
            }],
            vec![],
        );
        state.set_own_nickname(id, "me".into());
        let rules = NotificationRules {
            keywords: vec!["key".into()],
            exclude_keywords: vec!["monkey".into()],
            ..Default::default()
        };
        let text = "あ \x02ME\x02 https://example.org/me monkey key";
        let find = |sender, kind| find_mentions(&state, &rules, id, sender, kind, text);
        let found = find("bob", Kind::Message);
        assert!(found.mentioned && found.keyword);
        assert_eq!(
            found
                .ranges
                .iter()
                .map(|r| &text[r.clone()])
                .collect::<Vec<_>>(),
            ["ME", "key"]
        );
        for ignored in [find("ME", Kind::Message), find("bob", Kind::Notice)] {
            assert!(!ignored.mentioned && !ignored.keyword && ignored.ranges.is_empty());
        }
    }
}
