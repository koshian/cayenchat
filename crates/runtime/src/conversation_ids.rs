// SPDX-License-Identifier: MPL-2.0
use cayenchat_app::events::{Effect, EventContext, Place};
use cayenchat_app::{AppState, events as app};
use cayenchat_model::{ConversationId, NetworkId};

use cayenchat_model::names::NameRule;
use std::collections::{HashMap, HashSet};

/// Host-owned IRC conversation identities. One instance covers every IRC
/// network in the window, so discovery order on one network cannot collide
/// with another. Removed keys are forgotten, but `next` never moves back.
#[derive(Default)]
pub struct ConversationIds {
    next: u32,
    /// Channel IDs by the folded name each is looked up with: its joined
    /// name, else its last joined name, else its registered name.
    channels: HashMap<(NetworkId, String), Vec<ConversationId>>,
    /// The name each channel was registered with, in its original spelling.
    channel_names: HashMap<(NetworkId, ConversationId), String>,
    /// Current memberships, cleared on departure or disconnect.
    joined: HashSet<(NetworkId, ConversationId)>,
    /// The most recent joined name, kept after we leave.
    last_joined: HashMap<(NetworkId, ConversationId), String>,
    /// Networks whose server has sent an explicit comparison rule.
    known_rules: HashSet<NetworkId>,
    /// A departure and its immediately following activity (the IRC core emits
    /// these as a pair for a self KICK). Kept by channel spelling for this
    /// network so resolving the activity cannot select a different join.
    departed_activity: HashMap<(NetworkId, String), ConversationId>,
    peers: HashMap<(NetworkId, String), Vec<ConversationId>>,
    /// The current, unfolded peer name for every routable private ID. The
    /// folded lookup is rebuilt from this source when CASEMAPPING changes.
    peer_names: HashMap<(NetworkId, ConversationId), String>,
    /// IRC core allows one recent history request per connection. Pin its
    /// reply to the conversation resolved when the request starts.
    pending_history: HashMap<NetworkId, ConversationId>,
    announced: HashSet<ConversationId>,
}

/// How a channel name resolves among the channels of one network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Found(ConversationId),
    Missing,
    /// Several candidates and no exact spelling: nothing is chosen, and no
    /// ID or order decides.
    Ambiguous,
}

impl Pick {
    fn id(self) -> Option<ConversationId> {
        match self {
            Pick::Found(id) => Some(id),
            _ => None,
        }
    }
}

impl ConversationIds {
    pub fn empty() -> Self {
        Self {
            next: 1,
            ..Self::default()
        }
    }

    fn allocate(&mut self) -> ConversationId {
        let id = ConversationId(self.next);
        self.next = self
            .next
            .checked_add(1)
            .expect("conversation IDs exhausted");
        id
    }

    fn register(&mut self, network: NetworkId, name: &str, rule: NameRule, id: ConversationId) {
        self.channel_names.insert((network, id), name.to_owned());
        self.channels
            .entry((network, rule.fold(name)))
            .or_default()
            .push(id);
    }

    pub fn initial_channels(
        &mut self,
        config: &cayenchat_app::NetworkConfig,
    ) -> Vec<(NetworkId, String, ConversationId)> {
        let mut channels = Vec::new();
        for name in &config.channels {
            if self.pick(config.name_rule, config.id, name, true, |_| true) == Pick::Missing {
                let id = self.allocate();
                self.register(config.id, name, config.name_rule, id);
                channels.push((config.id, name.clone(), id));
            }
        }
        channels
    }

    /// Resolves `name` among the channels `keep` accepts, by their held
    /// names. An exact spelling wins; otherwise only a single candidate that
    /// compares equal is taken, and with `exact_only` (the server's rule not
    /// known yet) nothing else matches. Nothing is allocated.
    fn pick(
        &self,
        rule: NameRule,
        network: NetworkId,
        name: &str,
        exact_only: bool,
        keep: impl Fn(ConversationId) -> bool,
    ) -> Pick {
        let Some(ids) = self.channels.get(&(network, rule.fold(name))) else {
            return Pick::Missing;
        };
        let (mut total, mut exact_count) = (0, 0);
        let (mut first, mut exact) = (None, None);
        for id in ids {
            if !keep(*id) {
                continue;
            }
            let is_exact = self.resume_name(network, *id) == Some(name);
            if exact_only && !is_exact {
                continue;
            }
            total += 1;
            first.get_or_insert(*id);
            if is_exact {
                exact_count += 1;
                exact = Some(*id);
            }
        }
        match (exact_count, total, first, exact) {
            (1, _, _, Some(id)) | (0, 1, Some(id), _) => Pick::Found(id),
            (0, 0, _, _) => Pick::Missing,
            _ => Pick::Ambiguous,
        }
    }

    /// The channel we are in that the server's `name` means. Updates of
    /// members, topic, modes and our own departure use only this.
    pub fn joined_channel(
        &self,
        state: &AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        self.pick_by_membership(state, network, name, true).id()
    }

    /// The server name currently attached to a joined channel ID.
    pub fn joined_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        self.joined
            .contains(&(network, id))
            .then(|| self.resume_name(network, id))
            .flatten()
    }

    /// Resolves a user operation that targets an existing channel ID. A
    /// registered/display spelling is not a valid send target once a JOIN
    /// confirmed a different spelling.
    pub fn send_channel_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        self.joined_name(network, id)
    }

    /// The spelling used to resume a channel's history on this connection.
    pub fn resume_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        self.last_joined
            .get(&(network, id))
            .or_else(|| self.channel_names.get(&(network, id)))
            .map(String::as_str)
    }

    /// The channel a message or a send to `name` belongs to: one we are in
    /// first, and only when there is none, one we are not in.
    fn message_pick(&self, state: &AppState, network: NetworkId, name: &str) -> Pick {
        match self.pick_by_membership(state, network, name, true) {
            Pick::Missing => self.pick_by_membership(state, network, name, false),
            pick => pick,
        }
    }

    /// [`Self::pick`] among the channels we are in (`joined`) or are not in.
    fn pick_by_membership(
        &self,
        state: &AppState,
        network: NetworkId,
        name: &str,
        joined: bool,
    ) -> Pick {
        self.pick(state.name_rule(network), network, name, false, |id| {
            self.joined.contains(&(network, id)) == joined
        })
    }

    pub fn message_channel(
        &self,
        state: &AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        self.message_pick(state, network, name).id()
    }

    /// Rebuilds the folded lookup of `network` from the spellings kept.
    fn rebuild_channels(&mut self, network: NetworkId, rule: NameRule) {
        let ids: Vec<_> = self
            .channel_names
            .keys()
            .filter(|(owner, _)| *owner == network)
            .map(|(_, id)| *id)
            .collect();
        self.channels.retain(|(owner, _), _| *owner != network);
        for id in ids {
            if let Some(name) = self.resume_name(network, id) {
                let key = (network, rule.fold(name));
                self.channels.entry(key).or_default().push(id);
            }
        }
    }

    /// The channel for our own JOIN of `name`: the one it resolves to, or a
    /// new one. `None` when the match is ambiguous or the network is full.
    fn join_channel(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        let id = self.registered_channel(state, network, name)?;
        self.joined.insert((network, id));
        self.last_joined.insert((network, id), name.to_owned());
        Some(id)
    }
    /// The channel for a failed join we asked for: a row the user can see
    /// the refusal in, which is not a membership.
    fn registered_channel(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        match self.message_pick(state, network, name) {
            Pick::Found(id) => Some(id),
            Pick::Ambiguous => None,
            Pick::Missing => {
                let id = self.allocate();
                state.ensure_channel_with_id(network, name, id)?;
                self.register(network, name, state.name_rule(network), id);
                Some(id)
            }
        }
    }

    /// The conversation a configured channel name means, among the names held
    /// now (joined, else last joined, else registered). An exact spelling
    /// wins. Before the server's comparison rule is known nothing else
    /// matches; after, a single candidate that compares equal does. Nothing is
    /// allocated: a name no conversation holds is `Missing`.
    fn configured_pick(&self, state: &AppState, network: NetworkId, name: &str) -> Pick {
        self.pick(
            state.name_rule(network),
            network,
            name,
            !self.known_rules.contains(&network),
            |_| true,
        )
    }

    /// Whether another channel holds a name that compares equal to `name`
    /// under the server's rule (one lookup in the held-name index).
    pub fn held_by_another(
        &self,
        state: &AppState,
        network: NetworkId,
        id: ConversationId,
        name: &str,
    ) -> bool {
        self.channels
            .get(&(network, state.name_rule(network).fold(name)))
            .is_some_and(|ids| ids.iter().any(|other| *other != id))
    }

    /// The conversation a configured channel name stands for now, without
    /// assigning one. Settings edits (an auto-join entry to remove) use it to
    /// tell which entries belong to which conversation.
    pub fn configured_match(
        &self,
        state: &AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        self.configured_pick(state, network, name).id()
    }

    pub fn configured_channels(
        &mut self,
        state: &AppState,
        network: NetworkId,
        channels: Vec<String>,
    ) -> Vec<(String, Option<ConversationId>)> {
        let mut result = Vec::with_capacity(channels.len());
        for name in channels {
            // An ambiguous name is given no ID and changes no conversation.
            let id = match self.configured_pick(state, network, &name) {
                Pick::Found(id) => Some(id),
                Pick::Ambiguous => None,
                Pick::Missing => {
                    let id = self.allocate();
                    self.register(network, &name, state.name_rule(network), id);
                    Some(id)
                }
            };
            result.push((name, id));
        }
        result
    }

    fn peer_pick(&self, state: &AppState, network: NetworkId, name: &str) -> Pick {
        let Some(ids) = self
            .peers
            .get(&(network, state.name_rule(network).fold(name)))
        else {
            return Pick::Missing;
        };
        if let [id] = ids.as_slice() {
            return Pick::Found(*id);
        }
        ids.iter()
            .copied()
            .find(|id| self.peer_name(network, *id) == Some(name))
            .map_or(Pick::Ambiguous, Pick::Found)
    }

    pub fn peer_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        self.peer_names.get(&(network, id)).map(String::as_str)
    }

    /// Resolves an existing private conversation without allocating one.
    pub fn existing_peer(
        &self,
        state: &AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        self.peer_pick(state, network, name).id()
    }

    /// The conversation currently awaiting an IRC history response.
    pub fn pending_history_target(&self, network: NetworkId) -> Option<ConversationId> {
        self.pending_history.get(&network).copied()
    }

    pub fn peer(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        match self.peer_pick(state, network, name) {
            Pick::Found(id) => return Some(id),
            Pick::Ambiguous => return None,
            Pick::Missing => {}
        }
        let key = state.name_rule(network).fold(name);
        let id = self.allocate();
        let conversation = state.private_conversation_with_id(network, &key, name, id)?;
        self.peers
            .entry((network, key))
            .or_default()
            .push(conversation);
        self.peer_names
            .insert((network, conversation), name.to_owned());
        Some(conversation)
    }

    pub fn renamed_peer(
        &mut self,
        state: &AppState,
        network: NetworkId,
        from: &str,
        to: &str,
    ) -> Option<ConversationId> {
        let rule = state.name_rule(network);
        let id = self.peer_pick(state, network, from).id()?;
        self.remove_peer_route(network, &rule.fold(from), id);
        self.peer_names.insert((network, id), to.to_owned());
        if let Some(displaced) = self.peers.insert((network, rule.fold(to)), vec![id]) {
            for other in displaced {
                self.peer_names.remove(&(network, other));
            }
        }
        Some(id)
    }

    fn remove_peer_route(&mut self, network: NetworkId, key: &str, id: ConversationId) {
        if let Some(ids) = self.peers.get_mut(&(network, key.to_owned())) {
            ids.retain(|candidate| *candidate != id);
            if ids.is_empty() {
                self.peers.remove(&(network, key.to_owned()));
            }
        }
    }

    pub fn forget(&mut self, removed: &[ConversationId]) {
        self.forget_except(removed, &[]);
    }

    pub fn forget_except(&mut self, removed: &[ConversationId], kept: &[ConversationId]) {
        let forget = |id: &ConversationId| removed.contains(id) && !kept.contains(id);
        self.channels.retain(|_, ids| {
            ids.retain(|id| !forget(id));
            !ids.is_empty()
        });
        self.channel_names.retain(|(_, id), _| !forget(id));
        self.joined.retain(|(_, id)| !forget(id));
        self.last_joined.retain(|(_, id), _| !forget(id));
        self.departed_activity.retain(|_, id| !forget(id));
        self.peers.retain(|_, ids| {
            ids.retain(|id| !forget(id));
            !ids.is_empty()
        });
        self.peer_names.retain(|(_, id), _| !forget(id));
        self.pending_history.retain(|_, id| !forget(id));
        self.announced.retain(|id| !forget(id));
    }

    fn reindex(&mut self, network: NetworkId, rule: NameRule) {
        self.rebuild_channels(network, rule);
        self.peers.retain(|(owner, _), _| *owner != network);
        for (&(owner, id), name) in &self.peer_names {
            if owner == network {
                self.peers
                    .entry((network, rule.fold(name)))
                    .or_default()
                    .push(id);
            }
        }
    }

    fn history_line_target(
        &self,
        state: &AppState,
        network: NetworkId,
        request: Option<u64>,
    ) -> Option<ConversationId> {
        match request {
            Some(request) => state.older_history_target(network, request),
            None => self.pending_history.get(&network).copied(),
        }
    }

    /// Decides where `event` goes, once, and records what it changes in the
    /// adapter. `None` drops the event; otherwise the inner value is the
    /// channel it resolved to, for the events that concern a channel.
    fn route_event(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        event: &app::Event,
    ) -> Option<Option<ConversationId>> {
        let mut routed = None;
        match event {
            app::Event::NameRule(rule)
            | app::Event::SigningIn {
                name_rule: rule, ..
            } => {
                self.reindex(network, *rule);
                self.known_rules.insert(network);
            }
            app::Event::SessionEnded => {
                self.known_rules.remove(&network);
                self.pending_history.remove(&network);
                self.departed_activity
                    .retain(|(owner, _), _| *owner != network);
                // The connection's memberships end with it; where we were
                // stays as the name to rejoin by.
                self.joined.retain(|(owner, _)| *owner != network);
            }
            app::Event::Joined { channel: name, .. } => {
                routed = self.join_channel(state, network, name);
            }
            app::Event::Parted { channel: name, .. }
            | app::Event::OwnParted { channel: name, .. } => {
                routed = self.joined_channel(state, network, name);
                if let Some(id) = routed {
                    self.joined.remove(&(network, id));
                    if matches!(event, app::Event::Parted { .. }) {
                        self.departed_activity.insert((network, name.clone()), id);
                    }
                }
            }
            app::Event::ChannelModes { channel: name, .. }
            | app::Event::Members { channel: name, .. }
            | app::Event::Topic { channel: name, .. } => {
                routed = self.joined_channel(state, network, name);
            }
            app::Event::ChannelMessage { channel: name, .. }
            | app::Event::ChannelActivity { channel: name, .. } => {
                if matches!(event, app::Event::ChannelActivity { .. }) {
                    routed = self.departed_activity.remove(&(network, name.clone()));
                }
                if routed.is_none() {
                    routed = match self.message_pick(state, network, name) {
                        Pick::Missing
                            if matches!(
                                event,
                                app::Event::ChannelActivity {
                                    change: cayenchat_app::ActivityChange::JoinFailed { .. },
                                    ..
                                }
                            ) && state.join_expected(network, name) =>
                        {
                            self.registered_channel(state, network, name)
                        }
                        pick => pick.id(),
                    };
                }
            }

            app::Event::PrivateMessage(message) if message.kind.is_notice() => {
                routed = self.peer_pick(state, network, &message.sender).id()
            }
            app::Event::PrivateMessage(message) => {
                routed = self.peer(state, network, &message.sender);
                if let Some(id) = routed
                    && self.peer_name(network, id) != Some(message.sender.as_str())
                {
                    // Announce the server's current spelling to every subscriber.
                    self.peer_names
                        .insert((network, id), message.sender.clone());
                    self.announced.remove(&id);
                }
            }
            app::Event::OwnPrivateMessage { target, .. }
            | app::Event::OutgoingAccepted {
                target,
                conversation: None,
                place: Place::Private,
                ..
            } => routed = self.peer(state, network, target),
            app::Event::OutgoingAccepted {
                target,
                conversation: None,
                place: Place::Channel,
                ..
            } => routed = self.message_channel(state, network, target),
            app::Event::OutgoingAccepted {
                conversation: Some(id),
                place,
                ..
            } => {
                let row = state.conversation(*id)?;
                if row.network != network
                    || (place == &Place::Private) != row.is_private()
                    || !matches!(place, Place::Private | Place::Channel)
                {
                    return None;
                }
                routed = Some(*id);
            }
            app::Event::UserNickChanged { from, to, .. } => {
                routed = self.renamed_peer(state, network, from, to)
            }
            app::Event::UserQuit { nickname, .. } => {
                routed = self.peer_pick(state, network, nickname).id()
            }
            app::Event::HistoryRequested { name, channel, .. } => {
                let id = if *channel {
                    self.message_channel(state, network, name)
                } else {
                    self.peer(state, network, name)
                }?;
                self.pending_history.insert(network, id);
                routed = Some(id);
            }
            app::Event::HistoryLine { request, .. } => {
                routed = Some(self.history_line_target(state, network, *request)?)
            }
            app::Event::HistoryEnded { .. } => {
                routed = Some(self.pending_history.remove(&network)?)
            }
            app::Event::OlderHistoryEnded { request, .. } => {
                routed = Some(state.older_history_target(network, *request)?)
            }
            _ => {}
        }
        Some(routed)
    }

    pub fn apply_event(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        event: app::Event,
        context: &EventContext<'_>,
        applied: &mut dyn FnMut(&app::RoutedEvent),
    ) -> Vec<Effect> {
        let Some(conversation) = self.route_event(state, network, &event) else {
            return Vec::new();
        };
        if let Some(id) = conversation
            && self.announced.insert(id)
            && let Some(row) = state.conversation(id)
        {
            let identity = app::RoutedEvent {
                conversation,
                event: app::Event::Identified {
                    name: self.peer_name(network, id).unwrap_or(&row.name).to_owned(),
                    kind: row.kind.clone(),
                },
            };
            applied(&identity);
            state.apply(network, identity, context);
        }
        let event = app::RoutedEvent {
            conversation,
            event,
        };
        applied(&event);
        state.apply(network, event, context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_app::NetworkConfig;

    #[test]
    fn ambiguous_configured_channel_does_not_consume_an_id() {
        let network = NetworkId(40);
        let rule = NameRule::ascii_caseless(&[]);
        let config = NetworkConfig {
            id: network,
            name: "test".into(),
            channels: vec!["#room[".into(), "#room{".into()],
            name_rule: rule,
        };
        let mut state = AppState::with_networks_and_ids(
            vec![config.clone()],
            vec![
                (network, "#room[".into(), ConversationId(1)),
                (network, "#room{".into(), ConversationId(2)),
            ],
        );
        let mut ids = ConversationIds::empty();
        assert_eq!(
            ids.initial_channels(&config),
            vec![
                (network, "#room[".into(), ConversationId(1)),
                (network, "#room{".into(), ConversationId(2)),
            ]
        );
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = app::EventContext {
            notifications: &notifications,
            window_active: false,
        };
        ids.apply_event(
            &mut state,
            network,
            app::Event::NameRule(NameRule::ascii_caseless(&[('[', '{')])),
            &context,
            &mut |_| {},
        );

        assert_eq!(
            ids.configured_channels(&state, network, vec!["#ROOM[".into()]),
            vec![("#ROOM[".into(), None)]
        );
        assert_eq!(
            ids.configured_channels(&state, network, vec!["#fresh".into()]),
            vec![("#fresh".into(), Some(ConversationId(3)))]
        );
    }
}
