// SPDX-License-Identifier: MPL-2.0
//! Every connection of this host, the daemon's too, uses the same credential
//! decisions as the desktop. The host owns immutable settings and the saved
//! credentials read with them. What is missing is asked for when there is
//! somebody to ask, whose answers are for one attempt only.

use super::{Client, Host};
use cayenchat_irc_core::{ConnectionConfig, ConnectionEvent, NickCollision, valid_channel_key};
use cayenchat_model::{NetworkId, names::NameRule};
use cayenchat_runtime::{
    KeyJoin, Session,
    channel_keys::MAX_TRACKED,
    connection::{self, MissingCredentials, ReconnectRead},
    session::Refusal,
};
use cayenchat_storage::Secret;
use std::{collections::HashMap, sync::Arc};

/// A localizable status. No server text, user input or secrets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Failure {
    UnknownNetwork,
    Busy,
    Settings,
    Store,
    SaslKeyRequired,
    PasswordRequired,
    Nickname,
    InvalidKey,
    Stale,
    Connect,
    Disconnect,
    Refused,
    Join,
    Send,
    Command,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Self::UnknownNetwork => "Unknown network.",
            Self::Busy => "A connection or request is already active.",
            Self::Settings => "Check the server and authentication settings.",
            Self::Store => "Could not read the credential store.",
            Self::SaslKeyRequired => "A saved SASL key is required.",
            Self::PasswordRequired => "A password is required.",
            Self::Nickname => "Choose another nickname.",
            Self::InvalidKey => "Invalid channel key.",
            Self::Stale => "The request is no longer active.",
            Self::Connect => "Could not connect.",
            Self::Disconnect => "Could not disconnect.",
            Self::Refused => "The server refused the connection.",
            Self::Join => "Could not join the channel.",
            Self::Send => "Could not send the line.",
            Self::Command => "The server reported a command error.",
        }
    }
}

/// Pass the same request back with the answer. A stale answer cannot satisfy
/// a later prompt, even for the same server.
#[derive(Debug)]
pub struct PasswordRequest {
    pub network: NetworkId,
    pub missing: MissingCredentials,
}

#[derive(Debug)]
pub struct NicknameRequest {
    pub network: NetworkId,
    pub rejected: String,
}

#[derive(Debug)]
pub struct ChannelKeyRequest {
    pub network: NetworkId,
    pub channel: String,
}

#[derive(Default)]
pub(super) struct Interactive {
    prompts: HashMap<NetworkId, (Arc<PasswordRequest>, ConnectionConfig)>,
    nicknames: HashMap<NetworkId, Arc<NicknameRequest>>,
    keys: Vec<Arc<ChannelKeyRequest>>,
    failure: Option<(NetworkId, Failure)>,
}

impl Interactive {
    pub(super) fn clear_inputs(&mut self, network: NetworkId) {
        self.nicknames.remove(&network);
        self.keys.retain(|p| p.network != network);
    }

    pub(super) fn clear_key(&mut self, network: NetworkId, channel: &str, rule: NameRule) {
        self.keys
            .retain(|p| p.network != network || !rule.same(&p.channel, channel));
    }

    pub(super) fn ask_nickname(&mut self, network: NetworkId, rejected: &str) {
        self.nicknames.insert(
            network,
            Arc::new(NicknameRequest {
                network,
                rejected: rejected.into(),
            }),
        );
        self.failure = Some((network, Failure::Nickname));
    }

    pub(super) fn ask_key(&mut self, network: NetworkId, channel: String, rule: NameRule) -> bool {
        self.clear_key(network, &channel, rule);
        if self.keys.iter().filter(|p| p.network == network).count() >= MAX_TRACKED {
            return false;
        }
        self.keys
            .push(Arc::new(ChannelKeyRequest { network, channel }));
        true
    }
}

impl Client {
    /// Start or manually retry a configured network in a Tokio runtime.
    /// Inspect password_request and take_problem on return; connection events
    /// arrive through drain or poll.
    pub fn connect(&mut self, network: NetworkId) -> Result<(), Failure> {
        let session = self
            .host
            .sessions
            .get_mut(&network)
            .ok_or(Failure::UnknownNetwork)?;
        if session.irc.is_some()
            || self
                .host
                .interactive
                .as_ref()
                .is_some_and(|i| i.prompts.contains_key(&network))
        {
            return Err(Failure::Busy);
        }
        session.lifecycle.reconnect_requested();
        self.host.authenticate(network, None);
        Ok(())
    }

    /// Cancel a credential request, scheduled retry or live worker.
    pub fn disconnect(&mut self, network: NetworkId) -> Result<(), Failure> {
        let session = self
            .host
            .sessions
            .get_mut(&network)
            .ok_or(Failure::UnknownNetwork)?;
        if let Some(i) = &mut self.host.interactive {
            i.prompts.remove(&network);
            i.clear_inputs(network);
        }
        session.disconnect().map_err(|_| Failure::Disconnect)?;
        Ok(())
    }

    /// Pending input is per network and survives unrelated status messages.
    pub fn password_request(&self, network: NetworkId) -> Option<Arc<PasswordRequest>> {
        Some(
            self.host
                .interactive
                .as_ref()?
                .prompts
                .get(&network)?
                .0
                .clone(),
        )
    }

    /// Answer only the requested fields. Invalid input leaves the prompt open.
    /// No answer is written to settings or the store.
    pub fn answer_passwords(
        &mut self,
        request: &PasswordRequest,
        server: Option<&Secret>,
        sasl: Option<&Secret>,
    ) -> Result<(), Failure> {
        let network = request.network;
        let prompts = &mut self
            .host
            .interactive
            .as_mut()
            .ok_or(Failure::Stale)?
            .prompts;
        let (current, config) = prompts.get(&network).ok_or(Failure::Stale)?;
        if !std::ptr::eq(current.as_ref(), request) {
            return Err(Failure::Stale);
        }
        let mut config = config.clone();
        let missing = request.missing;
        if connection::fill_secrets(
            &mut config,
            server.filter(|_| missing.server),
            sasl.filter(|_| missing.sasl),
            missing.server,
        )
        .any()
        {
            return Err(Failure::PasswordRequired);
        }
        config.validate().map_err(|_| Failure::Settings)?;
        prompts.remove(&network);
        self.host
            .start(network, config, !self.host.sessions[&network].used());
        Ok(())
    }

    pub fn nickname_request(&self, network: NetworkId) -> Option<Arc<NicknameRequest>> {
        self.host
            .interactive
            .as_ref()?
            .nicknames
            .get(&network)
            .cloned()
    }

    /// Supply a name on this registration only. Disconnect to cancel.
    pub fn answer_nickname(
        &mut self,
        request: &NicknameRequest,
        nickname: &str,
    ) -> Result<(), Failure> {
        let network = request.network;
        let client = self.host.interactive.as_mut().ok_or(Failure::Stale)?;
        if !client
            .nicknames
            .get(&network)
            .is_some_and(|p| std::ptr::eq(p.as_ref(), request))
        {
            return Err(Failure::Stale);
        }
        let nickname = nickname.trim();
        self.host
            .sessions
            .get(&network)
            .and_then(|s| s.irc.as_ref())
            .ok_or(Failure::Stale)?
            .change_nickname(nickname)
            .map_err(|_| Failure::Nickname)?;
        self.host.state.set_own_nickname(network, nickname.into());
        client.nicknames.remove(&network);
        Ok(())
    }

    pub fn channel_key_requests(&self) -> &[Arc<ChannelKeyRequest>] {
        self.host
            .interactive
            .as_ref()
            .map_or(&[], |i| i.keys.as_slice())
    }

    /// Retry the original channel on the original connection, without
    /// selecting it or remembering the key. Pass None to dismiss.
    pub fn answer_channel_key(
        &mut self,
        request: &ChannelKeyRequest,
        key: Option<&Secret>,
    ) -> Result<(), Failure> {
        let index = self
            .channel_key_requests()
            .iter()
            .position(|p| std::ptr::eq(p.as_ref(), request))
            .ok_or(Failure::Stale)?;
        let network = request.network;
        if let Some(key) = key {
            let key = key.expose();
            if !valid_channel_key(key) {
                return Err(Failure::InvalidKey);
            }
            let session = self.host.sessions.get_mut(&network).ok_or(Failure::Stale)?;
            session
                .registered(&self.host.state, network)
                .ok_or(Failure::Stale)?
                .join_channel(&request.channel, Some(key))
                .map_err(|_| Failure::Join)?;
            self.host.state.expect_join(network, &request.channel);
            session.track_key_join(KeyJoin::untyped(&request.channel, false));
        }
        self.host
            .interactive
            .as_mut()
            .ok_or(Failure::Stale)?
            .keys
            .remove(index);
        Ok(())
    }

    /// Take the latest asynchronous status error, with its source. The
    /// terminal's take_failure consumes the same slot.
    pub fn take_problem(&mut self) -> Option<(NetworkId, Failure)> {
        self.host.interactive.as_mut()?.failure.take()
    }
}

impl Host {
    /// Whether there is somebody to ask, at all.
    pub(super) fn has_client(&self) -> bool {
        self.interactive.is_some()
    }

    /// For notifications and unread marks: a client counts as a focused
    /// window, whether or not this connection may still ask it for input.
    pub(super) fn window_active(&self) -> bool {
        self.has_client()
    }

    /// Who to ask on behalf of `network`, with its session. Nobody once the
    /// user has disconnected it.
    fn asking(&mut self, network: NetworkId) -> Option<(&mut Interactive, &mut Session)> {
        let client = self.interactive.as_mut()?;
        let session = self.sessions.get_mut(&network)?;
        (!session.lifecycle.manual_disconnect()).then_some((client, session))
    }

    /// Registration settles what was asked for it, and a refused nickname
    /// asks for another.
    pub(super) fn connection_input(&mut self, network: NetworkId, event: &ConnectionEvent) {
        let Some((client, session)) = self.asking(network) else {
            return;
        };
        match event {
            ConnectionEvent::Registered { .. } => {
                client.clear_inputs(network);
                session.track_auto_joins();
            }
            ConnectionEvent::NicknameRejected { nickname } => {
                client.ask_nickname(network, nickname);
            }
            _ => {}
        }
    }

    /// A joined channel needs no key any more, even after a disconnect.
    pub(super) fn joined_input(&mut self, network: NetworkId, channel: &str) {
        if let Some(client) = &mut self.interactive
            && let Some(session) = self.sessions.get_mut(&network)
        {
            let rule = self.state.name_rule(network);
            session.take_key_join(rule, channel);
            client.clear_key(network, channel, rule);
        }
    }

    /// Asks for the key of a refused join, if it was one a key can answer.
    /// Returns whether it was asked.
    pub(super) fn ask_refused_key(
        &mut self,
        network: NetworkId,
        channel: &str,
        bad_key: bool,
    ) -> bool {
        let rule = self.state.name_rule(network);
        let Some((client, session)) = self.asking(network) else {
            return false;
        };
        session
            .refused_key_join(rule, channel, bad_key)
            .is_some_and(|join| client.ask_key(network, join.channel, rule))
    }

    /// Drops the questions of a connection that ended. A password prompt
    /// stays: it is for the next attempt.
    pub(super) fn clear_inputs(&mut self, network: NetworkId) {
        if let Some(client) = &mut self.interactive {
            client.clear_inputs(network);
        }
    }

    pub(super) fn failure(&mut self, network: NetworkId, error: Failure) {
        if let Some(client) = &mut self.interactive {
            client.failure = Some((network, error));
        }
    }

    /// The reason is for the server log and the daemon's report.
    pub(super) fn not_started(&mut self, network: NetworkId, error: Failure, reason: &str) {
        self.failure(network, error);
        self.report_server(network, &format!("not connected: {reason}"));
        self.state.connection_not_started(network, reason.into());
    }

    fn unusable_settings(&mut self, network: NetworkId) {
        self.not_started(network, Failure::Settings, Failure::Settings.message());
    }

    /// Connect with the credentials the host has, or ask for what is absent.
    /// With nobody to ask it is not connected, and nothing is retried.
    pub(super) fn authenticate(&mut self, network: NetworkId, refused: Option<Refusal>) {
        let Some(session) = self.sessions.get_mut(&network) else {
            return;
        };
        if session.lifecycle.manual_disconnect() {
            return;
        }
        let Some(profile) = self.settings.profile(&session.profile_id) else {
            return;
        };
        let config = match &session.active_config {
            Some(config) => config.clone(),
            None => match connection::connection_config(profile, None) {
                Ok(config) => config,
                Err(connection::ConfigurationError::UsernameRequired) => {
                    let reason = "The server has no username.";
                    return self.not_started(network, Failure::Settings, reason);
                }
            },
        };
        let Ok(read) = ReconnectRead::begin(session, Some(profile), config, refused) else {
            return self.unusable_settings(network);
        };
        // In memory, so there is nothing to wait for.
        let secrets = read.job()(&self.saved);
        let Ok(ready) = read.finish(session, Some(profile), Some(secrets)) else {
            return self.unusable_settings(network);
        };
        let mut config = ready.config;
        let mut missing = ready.missing;
        // Its saved password was not read, so ask before connecting.
        missing.server |= !profile.connect_on_startup
            && profile.server_password_saved()
            && config.server_password.is_none();
        let first = !session.used();
        if !ready.errors.is_empty() {
            self.failure(network, Failure::Store);
            self.report_server(network, "the credential store could not be read");
        }
        if let Err(reason) = connection::while_missing_sasl(&mut config, |c| c.validate()) {
            return self.not_started(network, Failure::Settings, &reason);
        }
        if missing.key {
            let error = Failure::SaslKeyRequired;
            return self.not_started(network, error, error.message());
        }
        if missing.any() {
            let Some(client) = &mut self.interactive else {
                let error = Failure::PasswordRequired;
                return self.not_started(network, error, error.message());
            };
            let request = Arc::new(PasswordRequest { network, missing });
            client.prompts.insert(network, (request, config));
            client.failure = Some((network, Failure::PasswordRequired));
            return;
        }
        // Nobody is there to type another nickname.
        if self.interactive.is_none() && config.nick_collision == NickCollision::Dialog {
            config.nick_collision = NickCollision::Underscore;
        }
        self.start(network, config, first);
    }
}
