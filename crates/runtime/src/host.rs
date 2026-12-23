// SPDX-License-Identifier: MPL-2.0
//! What every host of the saved servers does the same way: setting up the
//! configured networks, resuming a reconnect and quitting.

use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use cayenchat_app::{AppState, NetworkConfig};
use cayenchat_irc_core::{
    CaseMapping, Connection, ConnectionConfig, ConnectionEvent, Event, HistoryResume,
    MessageReference, QUIT_WAIT, RosterEvent,
};
use cayenchat_model::{ConversationId, NetworkId, Timestamp};
use cayenchat_storage::Settings;

use crate::{ConversationIds, Session};

/// Ask for one older page when the user reaches the top of a joined log.
/// False means that the log cannot be paged now, including a pending page.
pub fn older_history<'a>(
    state: &mut AppState,
    ids: &'a ConversationIds,
    sessions: &HashMap<NetworkId, Session>,
    id: ConversationId,
) -> Result<bool, (NetworkId, &'a str, String)> {
    let Some(network) = state.conversation(id).map(|c| c.network) else {
        return Ok(false);
    };
    let Some(channel) = ids.resume_name(network, id) else {
        return Ok(false);
    };
    let Some(irc) = sessions.get(&network).and_then(|s| s.irc.as_ref()) else {
        return Ok(false);
    };
    let Some(page) = state.request_older_history(id) else {
        return Ok(false);
    };
    let reference = MessageReference {
        msgid: page.native_id.map(|id| id.as_str().to_owned()),
        time: page.timestamp.map(Timestamp::to_system_time),
    };
    if let Err(reason) = irc.request_older_history(channel, page.request, reference, page.limit) {
        state.older_history_failed(id, page.request);
        return Err((network, channel, reason));
    }
    Ok(true)
}

/// The application state of a host that has connected to nothing yet.
pub struct Configured {
    pub sessions: HashMap<NetworkId, Session>,
    pub state: AppState,
    pub conversation_ids: ConversationIds,
}

/// Every configured server is a network, connected or not, numbered from 1 in
/// tree order.
pub fn configured_networks(settings: &Settings) -> Configured {
    let mut sessions = HashMap::new();
    let mut networks = Vec::new();
    for (index, profile) in settings.ordered_servers().enumerate() {
        let id = NetworkId(index as u32 + 1);
        sessions.insert(id, Session::new(profile.id.clone()));
        networks.push(NetworkConfig {
            id,
            name: profile.host.clone(),
            channels: profile.channels(),
            name_rule: CaseMapping::default().rule(),
        });
    }
    let mut conversation_ids = ConversationIds::empty();
    let channel_ids = networks
        .iter()
        .flat_map(|network| conversation_ids.initial_channels(network))
        .collect();
    Configured {
        sessions,
        state: AppState::with_networks_and_ids(networks, channel_ids),
        conversation_ids,
    }
}

/// The IDs of the profiles marked to connect at startup, in tree order.
pub fn startup_profiles(settings: &Settings) -> Vec<String> {
    settings
        .ordered_servers()
        .filter(|profile| profile.connect_on_startup)
        .map(|profile| profile.id.clone())
        .collect()
}

/// A network's name for people outside the host: the profile's display name,
/// or a generic one. The connection host is not shown.
pub fn public_name(
    sessions: &HashMap<NetworkId, Session>,
    settings: &Settings,
    id: NetworkId,
) -> String {
    sessions
        .get(&id)
        .and_then(|session| settings.profile(&session.profile_id))
        .map(|profile| profile.display_name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("Network")
        .to_owned()
}

/// Makes a reconnect recover what was missed: the channels the last
/// connection was cut off in, if the server offers history.
pub fn resume_history(
    config: &mut ConnectionConfig,
    session: &Session,
    state: &AppState,
    ids: &ConversationIds,
    network: NetworkId,
) {
    config.history_targets_since = session.disconnected_at;
    config.resume_history = state
        .history_resume(network)
        .into_iter()
        .map(|resume| HistoryResume {
            channel: ids
                .resume_name(network, resume.conversation)
                .unwrap_or(&resume.name)
                .to_owned(),
            after: MessageReference {
                msgid: resume.native_id.map(|id| id.as_str().to_owned()),
                time: resume.timestamp.map(Timestamp::to_system_time),
            },
        })
        .collect();
}

/// A connection closed because the host is exiting.
pub struct Quitting {
    pub connection: Connection,
    /// The QUIT text we send, when we were in channels to quit from; the
    /// host logs it.
    pub logged_reason: Option<String>,
}

/// Closes `network`'s session for good. `None` when it had no connection.
pub fn close_for_quit(
    session: &mut Session,
    state: &AppState,
    network: NetworkId,
) -> Option<Quitting> {
    let reason = session
        .active_config
        .as_ref()
        .map(ConnectionConfig::wire_quit_message);
    let logged_reason = reason.filter(|_| state.is_online(network));
    session.close().map(|connection| Quitting {
        connection,
        logged_reason,
    })
}

/// Sends QUIT on the closed connections and waits briefly for it to be
/// written, since the process ends next. The queues may be full and nobody
/// drains events any more, so the workers are asked directly.
pub fn flush_quits(closing: &[Connection]) {
    for connection in closing {
        connection.shutdown();
    }
    let deadline = Instant::now() + QUIT_WAIT;
    for connection in closing {
        connection.wait_closed(deadline.saturating_duration_since(Instant::now()));
    }
}

/// Positions in `batch` of member lists that a later member list of the same
/// channel in the batch replaces. A change of case mapping can make the same
/// name another conversation, so no member list is dropped across one.
pub fn superseded_rosters(batch: &[Event]) -> HashSet<usize> {
    let mut later = HashSet::new();
    let mut superseded = HashSet::new();
    for (index, event) in batch.iter().enumerate().rev() {
        match event {
            Event::Roster(RosterEvent::Names { channel, .. }) => {
                if !later.insert(channel.as_str()) {
                    superseded.insert(index);
                }
            }
            Event::Connection(ConnectionEvent::NameRule(_))
            | Event::Connection(ConnectionEvent::TransportConnected) => later.clear(),
            _ => {}
        }
    }
    superseded
}
