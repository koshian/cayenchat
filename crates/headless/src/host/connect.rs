// SPDX-License-Identifier: MPL-2.0
//! Interactive connections use the same credential decisions as the desktop.
//! The client owns immutable settings. Its answers are for one attempt only.

use super::{Client, Host, Message};
use cayenchat_irc_core::{ConnectionConfig, NickCollision};
use cayenchat_model::NetworkId;
use cayenchat_runtime::{
    connection::{self, MissingCredentials, ReadError, ReconnectRead, ReconnectSecrets},
    session::Refusal,
};
use cayenchat_storage::{CredentialStore, Secret};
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
    Stale,
    Connect,
    Disconnect,
    Refused,
    Join,
    Send,
    Command,
    View,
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
            Self::Stale => "The request is no longer active.",
            Self::Connect => "Could not connect.",
            Self::Disconnect => "Could not disconnect.",
            Self::Refused => "The server refused the connection.",
            Self::Join => "Could not join the channel.",
            Self::Send => "Could not send the line.",
            Self::Command => "The server reported a command error.",
            Self::View => "Could not synchronize the chat view.",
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

pub(super) struct Interactive {
    store: CredentialStore,
    prompts: HashMap<NetworkId, (Arc<PasswordRequest>, ConnectionConfig)>,
    failure: Option<(NetworkId, Failure)>,
}

impl Interactive {
    pub(super) fn new(store: &CredentialStore) -> Self {
        Self {
            store: store.clone(),
            prompts: HashMap::new(),
            failure: None,
        }
    }
}

impl Client {
    /// Start or manually retry a configured network in a Tokio runtime.
    /// Read the result via drain or poll, then inspect password_request.
    pub fn connect(&mut self, network: NetworkId) -> Result<(), Failure> {
        let session = self
            .host
            .sessions
            .get_mut(&network)
            .ok_or(Failure::UnknownNetwork)?;
        if session.irc.is_some()
            || session.reading_saved
            || self
                .host
                .interactive
                .as_ref()
                .is_some_and(|i| i.prompts.contains_key(&network))
        {
            return Err(Failure::Busy);
        }
        session.lifecycle.reconnect_requested();
        self.host.read_credentials(network, None);
        self.refresh().map_err(|_| Failure::View)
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
        self.refresh().map_err(|_| Failure::View)
    }

    /// Take the latest asynchronous status error, with its source. The
    /// terminal's take_failure consumes the same slot.
    pub fn take_problem(&mut self) -> Option<(NetworkId, Failure)> {
        self.host.interactive.as_mut()?.failure.take()
    }
}

impl Host {
    pub(super) fn failure(&mut self, network: NetworkId, error: Failure) {
        if let Some(client) = &mut self.interactive {
            client.failure = Some((network, error));
        }
    }

    fn not_started(&mut self, network: NetworkId, error: Failure) {
        self.failure(network, error);
        self.state
            .connection_not_started(network, error.message().into());
    }

    pub(super) fn read_credentials(&mut self, network: NetworkId, refused: Option<Refusal>) {
        let (Some(client), Some(session)) = (&self.interactive, self.sessions.get_mut(&network))
        else {
            return;
        };
        if session.lifecycle.manual_disconnect() || session.reading_saved {
            return;
        }
        let Some(profile) = self.settings.profile(&session.profile_id) else {
            return;
        };
        let mut config = match &session.active_config {
            Some(config) => config.clone(),
            None => match connection::connection_config(profile, None) {
                Ok(config) => config,
                Err(_) => return self.not_started(network, Failure::Settings),
            },
        };
        // Preserve the terminal's collision fallback until the host can ask.
        if config.nick_collision == NickCollision::Dialog {
            config.nick_collision = NickCollision::Underscore;
        }
        let Ok(read) = ReconnectRead::begin(session, Some(profile), config, refused) else {
            return self.not_started(network, Failure::Settings);
        };
        session.reading_saved = true;
        let store = client.store.clone();
        let job = read.job();
        let messages = self.messages.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || job(&store)).await.ok();
            let _ = messages
                .send(Message::Credentials(network, Box::new((read, result))))
                .await;
        });
    }

    pub(super) fn credentials_ready(
        &mut self,
        network: NetworkId,
        read: ReconnectRead,
        secrets: Option<ReconnectSecrets>,
    ) {
        let (Some(client), Some(session)) =
            (&mut self.interactive, self.sessions.get_mut(&network))
        else {
            return;
        };
        session.reading_saved = false;
        let profile = self.settings.profile(&session.profile_id);
        let ready = match read.finish(session, profile, secrets) {
            Ok(ready) => ready,
            Err(ReadError::Stale) => return,
            Err(ReadError::SettingsChanged) => return self.not_started(network, Failure::Settings),
            Err(ReadError::Stopped) => return self.not_started(network, Failure::Store),
        };
        if !ready.errors.is_empty() {
            client.failure = Some((network, Failure::Store));
        }
        let mut config = ready.config;
        if connection::while_missing_sasl(&mut config, |c| c.validate()).is_err() {
            return self.not_started(network, Failure::Settings);
        }
        if ready.missing.key {
            return self.not_started(network, Failure::SaslKeyRequired);
        }
        if ready.missing.any() {
            let request = Arc::new(PasswordRequest {
                network,
                missing: ready.missing,
            });
            client.prompts.insert(network, (request, config));
            client.failure = Some((network, Failure::PasswordRequired));
            return;
        }
        let first = !session.used();
        self.start(network, config, first);
    }
}
