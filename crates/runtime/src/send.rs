// SPDX-License-Identifier: MPL-2.0
//! Submit typed input or a confirmed literal paste. The application chooses
//! a conversation, the IRC adapter supplies its current server spelling.

use crate::{ConversationIds, charset_command, help_command, reply_guess::ReplyGuess};
use cayenchat_app::{
    AppState, Command, ConnectionStatus, ViewId,
    commands::{Effect, Refusal},
};
use cayenchat_irc_core::{Connection, valid_channel};
use cayenchat_model::{ConversationId, NetworkId};
use std::time::Instant;

/// Work left to the host. Only `Sent` has queued anything on IRC.
#[derive(Debug)]
pub enum Outcome<'a> {
    Help(help_command::Request),
    Charset(Result<charset_command::Request, charset_command::Problem>),
    /// The host can look up saved keys before issuing these JOINs.
    Join(NetworkId, Vec<String>, JoinSelection),
    Sent {
        network: NetworkId,
        /// Already sent. A host offering key prompts can track these attempts.
        joins: Vec<&'a str>,
        select: Option<ConversationId>,
    },
}

#[derive(Debug, Default)]
pub struct JoinSelection {
    /// An already joined conversation the host should open immediately.
    pub select: Option<ConversationId>,
    /// Identifies only this view's outstanding selection, not the IRC send.
    pub request_id: Option<u64>,
}

/// Reserve selection before a key lookup can yield to a manual selection.
pub fn reserve_joins<'a>(
    state: &mut AppState,
    view: ViewId,
    ids: &ConversationIds,
    network: NetworkId,
    names: impl IntoIterator<Item = &'a str>,
) -> JoinSelection {
    let channels: Vec<_> = names
        .into_iter()
        .map(|name| (name, ids.joined_channel(state, network, name)))
        .collect();
    if channels.is_empty() {
        return JoinSelection::default();
    }
    let effects = state.dispatch_in(
        view,
        Command::ExpectJoins {
            network,
            channels: &channels,
        },
    );
    JoinSelection {
        select: effects.into_iter().find_map(|effect| match effect {
            Effect::Select(id) => Some(id),
            _ => None,
        }),
        request_id: state
            .join_switch_in(view, network)
            .map(|switch| switch.request_id),
    }
}

/// Queue resolved JOINs in order. Only an accepted send can be refused by
/// the server. A duplicate in the unsent suffix must not undo a sent name.
pub fn join_channels<K>(
    state: &mut AppState,
    view: ViewId,
    network: NetworkId,
    request_id: Option<u64>,
    keyed: &[(String, K)],
    mut send: impl FnMut(&str, &K) -> Result<(), String>,
) -> Result<(), String> {
    for (index, (name, key)) in keyed.iter().enumerate() {
        if let Err(error) = send(name, key) {
            if let Some(id) = request_id {
                let rule = state.name_rule(network);
                for (unsent, _) in &keyed[index..] {
                    if !keyed[..index]
                        .iter()
                        .any(|(sent, _)| rule.same(sent, unsent))
                    {
                        state.cancel_join_channel_in(view, network, id, unsent);
                    }
                }
            }
            return Err(error);
        }
        state.expect_join(network, name);
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// There is no connection to send on.
    Offline,
    /// The connection has not registered yet.
    Registering,
    /// No conversation that can be addressed: the server row, or a channel
    /// whose server name is no longer known, as after PART or a disconnect.
    NoTarget,
    /// Text typed into a channel that is not joined.
    NotJoined,
    /// The line was not queued, for the reason to show.
    Irc(String),
}

struct Target<'a> {
    name: &'a str,
    private: bool,
}

fn target<'a>(
    state: &AppState,
    ids: &'a ConversationIds,
    network: NetworkId,
    id: ConversationId,
) -> Result<Target<'a>, Error> {
    let row = state
        .conversation(id)
        .filter(|row| row.network == network)
        .ok_or(Error::NoTarget)?;
    let private = row.is_private();
    let name = if private {
        ids.peer_name(network, id)
    } else {
        ids.joined_name(network, id)
    };
    Ok(Target {
        name: name.ok_or(Error::NoTarget)?,
        private,
    })
}

/// Local commands work offline. Resolve a connection only after the view's
/// network is known. The selected ID accompanies the message until its echo.
pub fn typed<'a, 't>(
    state: &mut AppState,
    view: ViewId,
    ids: &ConversationIds,
    connection: impl FnOnce(NetworkId) -> Option<&'a Connection>,
    text: &'t str,
    notice: bool,
    replies: Option<&mut ReplyGuess>,
) -> Result<Outcome<'t>, Error> {
    if let Some(request) = help_command::parse(text) {
        return Ok(Outcome::Help(request));
    }
    if let Some(request) = charset_command::parse(text) {
        return Ok(Outcome::Charset(request));
    }
    let network = state.selected_network_in(view).ok_or(Error::Offline)?.id;
    let connection = connection(network).ok_or(Error::Offline)?;
    if state.status(network) != Some(&ConnectionStatus::Online) {
        return Err(Error::Registering);
    }
    if let Some(channels) = plain_join_channels(text) {
        let selection = reserve_joins(
            state,
            view,
            ids,
            network,
            channels.iter().map(String::as_str),
        );
        return Ok(Outcome::Join(network, channels, selection));
    }
    if text.starts_with('/') {
        let selected = state.selected_channel_in(view);
        let destination = selected.and_then(|row| target(state, ids, network, row.id).ok());
        if destination.is_none()
            && selected.is_some_and(|row| row.is_private())
            && command_uses_selected_peer(text)
        {
            return Err(Error::NoTarget);
        }
        connection.send_command_for(
            text,
            destination.map(|t| t.name),
            selected.map(|row| row.id),
        )
    } else {
        match state
            .dispatch_in(view, Command::SendText { text, notice })
            .pop()
        {
            Some(Effect::SendMessage {
                network,
                conversation,
                text,
                notice,
            }) => {
                let to = target(state, ids, network, conversation)?;
                if to.private {
                    connection.send_private_message_for(to.name, &text, notice, Some(conversation))
                } else {
                    connection.send_message_for(to.name, &text, notice, Some(conversation))
                }
            }
            Some(Effect::Refused(Refusal::NotJoined)) => return Err(Error::NotJoined),
            _ => return Err(Error::NoTarget),
        }
    }
    .map_err(Error::Irc)?;
    if let Some(replies) = replies {
        replies.note(network, [text], Instant::now());
    }
    let joins = expect_command_joins(state, network, text);
    let selection = reserve_joins(state, view, ids, network, joins.iter().copied());
    Ok(Outcome::Sent {
        network,
        joins,
        select: selection.select,
    })
}

/// Send a `/join` a host composed for a network it chose, such as a dialog's
/// channel and key. Returns its channels, whose refusals are now tracked; the
/// selection is not moved.
pub fn join_command<'t>(
    state: &mut AppState,
    network: NetworkId,
    connection: &Connection,
    command: &'t str,
) -> Result<Vec<&'t str>, String> {
    connection.send_command(command, None)?;
    Ok(expect_command_joins(state, network, command))
}

fn expect_command_joins<'t>(
    state: &mut AppState,
    network: NetworkId,
    command: &'t str,
) -> Vec<&'t str> {
    let joins = join_command_channels(command);
    for channel in &joins {
        state.expect_join(network, channel);
    }
    joins
}

/// Send to the conversation captured when the paste began, even when the
/// selection has since changed. A leading slash has no special meaning.
pub fn paste<'a>(
    state: &AppState,
    ids: &ConversationIds,
    connection: impl FnOnce(NetworkId) -> Option<&'a Connection>,
    network: NetworkId,
    id: ConversationId,
    lines: &[String],
    notice: bool,
) -> Result<(), Error> {
    let to = target(state, ids, network, id)?;
    let connection = connection(network)
        .filter(|_| state.status(network) == Some(&ConnectionStatus::Online))
        .ok_or(Error::Offline)?;
    if !state.is_active_channel(id) {
        return Err(Error::NotJoined);
    }
    connection
        .send_lines_for(to.name, lines, notice, to.private, Some(id))
        .map_err(Error::Irc)
}

/// The valid channel names a typed `/join` command lists; none for any other
/// command.
pub fn join_command_channels(command: &str) -> Vec<&str> {
    let Some(command) = command.strip_prefix('/') else {
        return Vec::new();
    };
    let mut words = command.split_whitespace();
    if !words
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("join"))
    {
        return Vec::new();
    }
    words
        .next()
        .map(|channels| {
            channels
                .split(',')
                .filter(|name| valid_channel(name))
                .collect()
        })
        .unwrap_or_default()
}

/// Channels one `/join` may name for a stored key to be looked up for each.
const MAX_JOIN_CHANNELS: usize = 32;

/// The channels of a plain `/join #a,#b` (no key given), or `None` for any
/// other form of the command, which is sent as typed.
pub fn plain_join_channels(text: &str) -> Option<Vec<String>> {
    let mut words = text.strip_prefix('/')?.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("join") {
        return None;
    }
    let channels = words.next()?;
    if words.next().is_some() {
        return None;
    }
    let channels: Vec<String> = channels.split(',').map(str::to_owned).collect();
    (channels.len() <= MAX_JOIN_CHANNELS
        && channels
            .iter()
            .all(|name| cayenchat_irc_core::valid_channel(name)))
    .then_some(channels)
}

fn command_uses_selected_peer(line: &str) -> bool {
    let body = line.strip_prefix('/').unwrap_or_default().trim_start();
    let mut parts = body.splitn(2, char::is_whitespace);
    let verb = parts.next().unwrap_or_default().to_ascii_uppercase();
    let rest = parts.next().unwrap_or_default().trim_start();
    match verb.as_str() {
        "ME" => true,
        "MSG" | "PRIVMSG" | "NOTICE" => {
            rest.starts_with(':') || rest.split_whitespace().count() < 2
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_implicit_peer_commands_from_explicit_targets() {
        for command in ["/me waves", "/msg :hello", "/msg hello", "/notice :hello"] {
            assert!(command_uses_selected_peer(command), "{command}");
        }
        for command in ["/msg carol hello", "/notice carol hello", "/join #room"] {
            assert!(!command_uses_selected_peer(command), "{command}");
        }
    }

    #[test]
    fn only_a_plain_join_of_channels_is_looked_up() {
        assert_eq!(
            plain_join_channels("/join #a,&b"),
            Some(vec!["#a".to_owned(), "&b".to_owned()])
        );
        assert_eq!(
            plain_join_channels("/ JOIN   #a "),
            Some(vec!["#a".to_owned()])
        );
        for text in [
            "/join",
            "/join #a key",
            "/join #a,",
            "/join nochannel",
            "/joinx #a",
            "/msg #a hi",
            "join #a",
        ] {
            assert_eq!(plain_join_channels(text), None, "{text}");
        }
    }
}
