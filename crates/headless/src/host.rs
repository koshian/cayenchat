// SPDX-License-Identifier: MPL-2.0
//! The host loop: one task owns the application state and takes, one at a
//! time, what the IRC workers, the timers and the WebUI ask of it. The shared
//! work is `cayenchat-runtime`'s, as for the desktop. An embedded client can
//! answer input requests. The daemon only reports them.

use std::{collections::HashMap, sync::Arc};

use cayenchat_app::{
    AppState,
    events::{self as app, EventContext},
    lifecycle,
    notifications::NotificationRules,
};
use cayenchat_irc_core::{
    ConnectionConfig, ConnectionEvent, DiagnosticEvent, Event, NickCollision, OpRegainStatus,
    RealNameFailure,
};
use cayenchat_model::{NetworkId, display};
use cayenchat_runtime::{
    ConversationIds, Session, connection,
    events::{self, DisconnectWording},
    host::{self, Configured},
    logs::{ConversationLogs, LogSource, Notice},
    session::{AfterEnd, BatchEnd, Delivery, TimerWait},
    stage_line,
    start::{self, Start},
};
use cayenchat_storage::{CredentialStore, Settings};
use tokio::sync::mpsc;

mod client;
pub use client::Client;
mod connect;
pub use connect::{ChannelKeyRequest, Failure, NicknameRequest, PasswordRequest};
#[cfg(feature = "daemon")]
mod daemon;
#[cfg(feature = "daemon")]
pub use daemon::run;

/// Reads the saved settings.
type LoadSettings<'a> = &'a dyn Fn() -> Result<Option<Settings>, String>;

/// How long a stop waits for the logs still queued to be written.
const LOG_FLUSH_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Writes one line of what the daemon does. Text from servers passes through
/// the display gate, so it cannot drive the terminal it is read in.
pub fn report(line: &str) {
    eprintln!("cayenchatd: {}", display::shown_line(line, Some(500)));
}

/// What the other tasks ask of the host.
enum Message {
    /// Events of one connection attempt.
    Irc {
        network: NetworkId,
        generation: u64,
        events: Vec<Event>,
        closed: bool,
    },
    Timer {
        network: NetworkId,
        timer: lifecycle::Timer,
    },
    #[cfg(feature = "daemon")]
    Web(daemon::Request),
    /// The log writer has something to tell.
    LogNotice,
}

struct Host {
    settings: Settings,
    state: AppState,
    ids: ConversationIds,
    sessions: HashMap<NetworkId, Session>,
    /// The unattended daemon's configurations, made once at startup.
    configs: HashMap<NetworkId, ConnectionConfig>,
    logs: ConversationLogs,
    interactive: Option<connect::Interactive>,
    notifications: NotificationRules,
    messages: mpsc::Sender<Message>,
}

impl Host {
    fn new(settings: Settings, messages: mpsc::Sender<Message>) -> Self {
        let Configured {
            sessions,
            state,
            conversation_ids,
        } = host::configured_networks(&settings);
        let notify = {
            let messages = messages.clone();
            // A notice that finds the queue full is taken with the next message.
            Arc::new(move || {
                let _ = messages.try_send(Message::LogNotice);
            })
        };
        let logs = ConversationLogs::new(&settings.conversation_log, notify);
        match settings.conversation_log.resolved_directory() {
            Some(directory) if settings.conversation_log.enabled() => {
                report(&format!("conversation logs: {}", directory.display()));
            }
            _ => report("conversation logs are off (\"conversation_log\" in the settings)"),
        }
        Self {
            settings,
            state,
            ids: conversation_ids,
            sessions,
            configs: HashMap::new(),
            logs,
            interactive: None,
            notifications: NotificationRules::default(),
            messages,
        }
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Irc {
                network,
                generation,
                events,
                closed,
            } => {
                if self
                    .sessions
                    .get(&network)
                    .is_some_and(|s| s.accepts_events(generation))
                {
                    self.handle_events(network, events, closed);
                }
            }
            Message::Timer { network, timer } => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    let effects = session.timer_due(timer);
                    self.run_lifecycle(network, effects);
                }
            }
            #[cfg(feature = "daemon")]
            Message::Web(request) => self.handle_web(request),
            Message::LogNotice => {}
        }
    }

    fn name(&self, network: NetworkId) -> String {
        self.sessions
            .get(&network)
            .and_then(|session| self.settings.profile(&session.profile_id))
            .map(|profile| {
                let name = profile.display_name.trim();
                if name.is_empty() {
                    profile.host.clone()
                } else {
                    name.to_owned()
                }
            })
            .unwrap_or_default()
    }

    fn report_server(&self, network: NetworkId, line: &str) {
        report(&format!("{}: {line}", self.name(network)));
    }

    /// `latest` reads the settings as they are saved, for a host whose settings
    /// are that file; an embedding one passes `None`.
    fn connect_startup(&mut self, store: &CredentialStore, latest: Option<LoadSettings<'_>>) {
        let wanted = host::startup_profiles(&self.settings);
        if wanted.is_empty() {
            report("no server is marked to connect on startup");
        }
        for profile_id in wanted {
            let network = self
                .sessions
                .iter()
                .find(|(_, session)| session.profile_id == profile_id)
                .map(|(id, _)| *id);
            let Some(network) = network else { continue };
            if self.interactive.is_some() {
                self.authenticate(network, None);
                continue;
            }
            match self.prepare(&profile_id, store, latest) {
                Ok(config) => {
                    self.configs.insert(network, config.clone());
                    self.start(network, config, true);
                }
                Err(error) => {
                    self.report_server(network, &format!("not connected: {error}"));
                    self.state.connection_not_started(network, error);
                }
            }
        }
    }

    /// The connection a saved profile and its saved credentials make.
    fn prepare(
        &self,
        profile_id: &str,
        store: &CredentialStore,
        latest: Option<LoadSettings<'_>>,
    ) -> Result<ConnectionConfig, String> {
        let profile = self
            .settings
            .profile(profile_id)
            .ok_or("The server is not in the settings.")?;
        let secrets = connection::saved_connection_secrets(profile, store);
        let keys = connection::stored_channel_keys(profile, store);
        // After the reads, so that what moved during them is seen.
        if latest.is_some_and(|load| !connection::startup_read_confirmed(profile, load)) {
            return Err(
                "While the saved password or key was read, the server's destination in the \
                 settings changed or could not be confirmed."
                    .into(),
            );
        }
        let (mut config, missing, readable) = connection::prepare_saved_config(
            profile, // Sharing an avatar with peers needs the desktop.
            None, secrets, keys, false,
        )
        .map_err(|error| match error {
            connection::PreparationError::Configuration(
                connection::ConfigurationError::UsernameRequired,
            ) => "The server has no username.".to_owned(),
            connection::PreparationError::Invalid(error) => error,
        })?;
        if !readable {
            report("the credential store could not be read");
        }
        if missing.sasl_secret() {
            return Err("Its SASL password or key is not saved.".into());
        }
        // Nobody is there to type another nickname.
        if config.nick_collision == NickCollision::Dialog {
            config.nick_collision = NickCollision::Underscore;
        }
        Ok(config)
    }

    /// Connects `network` with its configuration, the first time or again.
    fn start(&mut self, network: NetworkId, mut config: ConnectionConfig, first: bool) {
        let Some(session) = self.sessions.get_mut(&network) else {
            return;
        };
        host::resume_history(&mut config, session, &self.state, &self.ids, network);
        let kind = if first {
            Start::Fresh {
                ids: &mut self.ids,
                keep_channel_keys: self.interactive.is_some(),
            }
        } else {
            Start::Reconnect
        };
        // Both views read conversation membership from the resulting state.
        start::begin(session, &mut self.state, network, &mut config, kind);
        if self.interactive.is_some()
            && !first
            && let Some(active) = &mut session.active_config
        {
            active.channel_keys.clone_from(&config.channel_keys);
        }
        self.state
            .append_server_message(network, "Connecting…".into());
        self.report_server(network, "connecting");
        let Some(session) = self.sessions.get_mut(&network) else {
            return;
        };
        match connection::connect(session, config, |irc| {
            irc.set_detailed_version(self.settings.detailed_ctcp_version)
        }) {
            Ok(connection::Pump {
                mut events,
                generation,
                watch,
            }) => {
                let messages = self.messages.clone();
                tokio::spawn(async move {
                    loop {
                        let batch = connection::receive_batch(&mut events).await;
                        let closed = batch.closed;
                        let message = Message::Irc {
                            network,
                            generation,
                            events: batch.events,
                            closed,
                        };
                        if messages.send(message).await.is_err() || closed {
                            break;
                        }
                    }
                });
                self.run_lifecycle(network, [watch]);
            }
            Err(error) => {
                let failure = format!("could not connect: {error}");
                let failed = start::failed(
                    session,
                    &mut self.ids,
                    &mut self.state,
                    network,
                    disconnect_wording(error),
                    &EventContext {
                        notifications: &self.notifications,
                        window_active: self.interactive.is_some(),
                    },
                );
                self.report_server(network, &failure);
                self.failure(network, Failure::Connect);
                self.persist(network, &failed.effects);
                self.run_lifecycle(network, failed.retry);
            }
        }
    }

    fn run_lifecycle(
        &mut self,
        network: NetworkId,
        effects: impl IntoIterator<Item = lifecycle::Effect>,
    ) {
        for effect in effects {
            let Some(session) = self.sessions.get(&network) else {
                return;
            };
            match effect {
                lifecycle::Effect::StartTimer { timer, after } => {
                    if matches!(timer, lifecycle::Timer::Retry { .. }) {
                        let line = format!("Reconnecting in {} seconds.", after.as_secs());
                        self.report_server(network, &line);
                        self.state.append_server_message(network, line);
                    }
                    if let Some(wait) = session.timer_wait(timer, after) {
                        self.start_timer(network, wait);
                    }
                }
                lifecycle::Effect::Reconnect => {
                    if self.interactive.is_some() {
                        self.authenticate(network, None);
                    } else if let Some(config) = self.configs.get(&network) {
                        self.start(network, config.clone(), false);
                    }
                }
                lifecycle::Effect::ReportStall => {
                    self.report_server(network, "the server has not answered yet");
                }
            }
        }
    }

    fn start_timer(&self, network: NetworkId, wait: TimerWait) {
        let messages = self.messages.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait.remaining()).await;
            let _ = messages
                .send(Message::Timer {
                    network,
                    timer: wait.timer,
                })
                .await;
        });
    }

    fn handle_events(&mut self, network: NetworkId, batch: Vec<Event>, closed: bool) {
        let mut summary = BatchEnd::default();
        for item in summary.ordered(batch, self.sessions.get(&network)) {
            // There are no member selections in this host.
            if let Delivery::Apply(event) = item {
                self.handle_event(network, event);
            }
        }
        if let Some(event) = summary.missing_disconnect(closed) {
            self.handle_event(network, event);
        }
        let Some(end) = summary.end() else {
            return;
        };
        if let Some(client) = &mut self.interactive {
            client.clear_inputs(network);
        }
        let after = end.finish(&mut self.state, network, self.sessions.get_mut(&network));
        match after {
            Some(AfterEnd::Retry(retry)) => self.run_lifecycle(network, retry),
            Some(AfterEnd::PasswordRefused(refusal)) if self.interactive.is_some() => {
                self.authenticate(network, Some(refusal));
            }
            Some(AfterEnd::Refused | AfterEnd::PasswordRefused(_)) => {
                // Nobody here to ask, so the sent passwords are not needed.
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.sent_secrets = (None, None);
                }
                self.failure(network, Failure::Refused);
                self.report_server(
                    network,
                    "refused by the server; not retrying. Fix the settings and restart.",
                );
            }
            None => {}
        }
    }

    fn handle_event(&mut self, network: NetworkId, event: Event) {
        let translated = match event {
            Event::Connection(event) => {
                if let Some(client) = &mut self.interactive
                    && let Some(session) = self.sessions.get_mut(&network)
                    && !session.lifecycle.manual_disconnect()
                {
                    match &event {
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
                if let ConnectionEvent::Registered { nickname } = &event {
                    self.report_server(network, &format!("connected as {nickname}"));
                }
                let end = self
                    .sessions
                    .get_mut(&network)
                    .and_then(|session| session.observe_connection_event(&event));
                match end {
                    Some(end) => {
                        self.report_server(network, &format!("disconnected: {}", end.reason));
                        let effects = events::apply_session_end(
                            &mut self.ids,
                            &mut self.state,
                            network,
                            disconnect_wording(end.reason),
                            &EventContext {
                                notifications: &self.notifications,
                                window_active: self.interactive.is_some(),
                            },
                        );
                        self.persist(network, &effects);
                        None
                    }
                    None => events::translate_connection_event(event, &Words(self)),
                }
            }
            Event::Channel(event) => {
                if let cayenchat_irc_core::ChannelEvent::Joined { channel } = &event
                    && let Some(client) = &mut self.interactive
                    && let Some(session) = self.sessions.get_mut(&network)
                {
                    let rule = self.state.name_rule(network);
                    session.take_key_join(rule, channel);
                    client.clear_key(network, channel, rule);
                }
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.observe_channel_event(&event, self.state.name_rule(network));
                }
                events::translate_channel_event(event, &Words(self))
            }
            Event::Roster(event) => {
                Some(events::translate_roster_event(event, |channel, bad_key| {
                    self.report_server(network, &format!("could not join {channel}"));
                    self.failure(network, Failure::Join);
                    if let Some(client) = &mut self.interactive
                        && let Some(session) = self.sessions.get_mut(&network)
                        && !session.lifecycle.manual_disconnect()
                    {
                        let rule = self.state.name_rule(network);
                        if let Some(join) = session.refused_key_join(rule, channel, bad_key) {
                            return client.ask_key(network, join.channel, rule);
                        }
                    }
                    false
                }))
            }
            Event::Message(event) => Some(events::translate_message_event(
                network,
                event,
                &Words(self),
            )),
            Event::History(event) => Some(events::translate_history_event(
                network,
                event,
                &Words(self),
            )),
            Event::Diagnostic(event) => match event {
                DiagnosticEvent::Diagnostic {
                    elapsed, message, ..
                } => Some(app::Event::Diagnostic(stage_line(Some(elapsed), &message))),
                DiagnosticEvent::ServerLine(line) => Some(app::Event::ServerNotice(line)),
                DiagnosticEvent::CtcpLine(line) => Some(app::Event::SystemNotice(line)),
                // A rejection can be unsolicited. Do not repeat a command or
                // arbitrary server text in the input area.
                DiagnosticEvent::CommandRejected { .. } | DiagnosticEvent::SendFailed { .. } => {
                    self.failure(
                        network,
                        match event {
                            DiagnosticEvent::SendFailed { .. } => Failure::Send,
                            _ => Failure::Command,
                        },
                    );
                    None
                }
                DiagnosticEvent::Wire { .. } => None,
            },
            // Avatars and WHOIS are only drawn by the desktop.
            Event::Metadata(_) | Event::Whois(_) => None,
        };
        if let Some(event) = translated {
            self.apply(network, event);
        }
    }

    fn apply(&mut self, network: NetworkId, event: app::Event) {
        let effects = events::apply_event(
            &mut self.ids,
            &mut self.state,
            network,
            event,
            &EventContext {
                notifications: &self.notifications,
                window_active: self.interactive.is_some(),
            },
        );
        self.persist(network, &effects);
    }

    /// Of what applying an event asks for, only the logs concern a daemon.
    fn persist(&mut self, network: NetworkId, effects: &[app::Effect]) {
        let source = LogSource {
            ids: &self.ids,
            state: &self.state,
            servers: &self.settings.servers,
            profile_id: self
                .sessions
                .get(&network)
                .map(|session| session.profile_id.as_str()),
        };
        for effect in effects {
            self.logs.persist(&source, network, effect);
        }
    }

    fn report_log_notice(&mut self) {
        match self.logs.notice() {
            Some(Notice::Failed(failure)) => {
                report(&format!("conversation log: {failure}"));
            }
            Some(Notice::Locked) => {
                report("conversation log: another program is writing to the log directory");
            }
            None => {}
        }
    }

    /// Sends QUIT everywhere, logs our leaving and writes what is queued.
    fn quit(&mut self) {
        let mut closing = Vec::new();
        for (&network, session) in &mut self.sessions {
            let Some(quitting) = host::close_for_quit(session, &self.state, network) else {
                continue;
            };
            if let Some(reason) = &quitting.logged_reason {
                let source = LogSource {
                    ids: &self.ids,
                    state: &self.state,
                    servers: &self.settings.servers,
                    profile_id: Some(&session.profile_id),
                };
                self.logs.log_own_quit(&source, network, reason);
            }
            closing.push(quitting.connection);
        }
        host::flush_quits(&closing);
        self.logs.finish(LOG_FLUSH_WAIT);
        self.report_log_notice();
    }
}

fn disconnect_wording(reason: String) -> DisconnectWording {
    DisconnectWording {
        line: format!("Disconnected: {reason}"),
        diagnostic_reason: reason.clone(),
        reason,
    }
}

/// The daemon opts out of highlighting. Interactive clients use the
/// profile's rules even when no desktop notification is shown.
struct Words<'a>(&'a Host);

impl Words<'_> {
    fn channel(&self, network: NetworkId, name: &str) -> bool {
        self.0
            .sessions
            .get(&network)
            .and_then(|session| session.irc.as_ref())
            .map_or_else(
                || cayenchat_irc_core::valid_channel(name),
                |irc| irc.is_channel(name),
            )
    }
}

impl events::MessageContext for Words<'_> {
    fn is_channel(&self, network: NetworkId, name: &str) -> bool {
        self.channel(network, name)
    }

    fn attention(&self) -> Option<(&AppState, &NotificationRules)> {
        self.0
            .interactive
            .is_some()
            .then_some((&self.0.state, &self.0.notifications))
    }

    fn queued_notice(&self, target: &str) -> String {
        format!("Message to {target} is queued.")
    }

    fn failed_notice(&self, reason: String) -> String {
        format!("Message was not sent: {reason}")
    }
}

impl events::ConnectionContext for Words<'_> {
    fn transport_connected_line(&self) -> String {
        "Connected to the server; signing in…".into()
    }

    fn registered_line(&self, nickname: &str) -> String {
        format!("Signed in as {nickname}.")
    }

    fn real_name_changed_line(&self, realname: &str) -> String {
        format!("Real name changed to {realname}.")
    }

    fn real_name_failed_line(&self, _: RealNameFailure) -> String {
        "The real name was not changed.".into()
    }

    fn nickname_rejected_line(&self, nickname: &str) -> String {
        format!("The server refused the nickname {nickname}.")
    }
}

impl events::ChannelContext for Words<'_> {
    fn op_regain_line(&self, channel: &str, status: OpRegainStatus) -> String {
        format!("Regaining operator status in {channel}: {status:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_irc_core::{ConnectionRefusal, SaslCredentials, SaslMechanism};
    use cayenchat_storage::ServerProfile;

    #[tokio::test]
    async fn a_saved_password_is_not_used_once_the_settings_moved_the_server() {
        use cayenchat_storage::{CredentialBackendKind, Secret, credentials::MemoryBackend};
        let mut profile = ServerProfile {
            id: "test".into(),
            host: "127.0.0.1".into(),
            // Nothing answers here.
            port: 9,
            use_tls: true,
            nickname: "me".into(),
            username: "me".into(),
            connect_on_startup: true,
            ..ServerProfile::default()
        };
        profile.set_server_password_saved(true);
        let store = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        store
            .set(&profile.server_password_key(), &Secret::new("dummy"))
            .unwrap();
        let mut settings = Settings::default();
        settings.servers.push(profile);
        let mut moved = settings.clone();
        moved.servers[0].host = "moved.example".into();
        let mut renamed = settings.clone();
        renamed.servers[0].display_name = "Renamed".into();

        for (latest, connects) in [
            (Some(Ok(Some(settings.clone()))), true),
            (Some(Ok(Some(renamed))), true),
            // An embedding host's settings are no file.
            (None, true),
            (Some(Ok(Some(moved))), false),
            (Some(Ok(Some(Settings::default()))), false),
            (Some(Ok(None)), false),
            (Some(Err("unreadable".to_owned())), false),
        ] {
            let (messages, _inbox) = mpsc::channel(64);
            let mut host = Host::new(settings.clone(), messages);
            let load = latest.map(|latest| move || latest.clone());
            host.connect_startup(&store, load.as_ref().map(|load| load as LoadSettings));
            assert_eq!(
                !host.configs.is_empty(),
                connects,
                "{:?}",
                host.state.status(NetworkId(1))
            );
            assert_eq!(host.sessions[&NetworkId(1)].irc.is_some(), connects);
        }
    }

    #[tokio::test]
    async fn a_worker_closing_after_its_disconnect_is_not_a_second_one() {
        let mut settings = Settings::default();
        settings.servers.push(ServerProfile {
            id: "test".into(),
            host: "127.0.0.1".into(),
            // Nothing answers here.
            port: 9,
            use_tls: false,
            nickname: "me".into(),
            username: "me".into(),
            ..ServerProfile::default()
        });
        let config = ConnectionConfig {
            use_tls: false,
            port: 9,
            ..ConnectionConfig::tls("127.0.0.1".into(), "me".into(), Vec::new())
        };
        let (messages, _inbox) = mpsc::channel(64);
        let mut host = Host::new(settings, messages);
        let network = NetworkId(1);
        host.start(network, config, true);
        let generation = host.sessions[&network].lifecycle.generation();
        let irc = |events, closed| Message::Irc {
            network,
            generation,
            events,
            closed,
        };

        let gone = Event::Connection(ConnectionEvent::Disconnected("gone".into()));
        host.handle(irc(vec![gone], false));
        host.handle(irc(Vec::new(), true));

        let retries = host
            .state
            .server_messages(network)
            .iter()
            .filter(|message| message.text.starts_with("Reconnecting in"))
            .count();
        assert_eq!(retries, 1);
    }

    #[tokio::test]
    async fn a_refused_password_drops_the_sent_ones_and_is_not_retried() {
        for refusal in [
            ConnectionRefusal::ServerPassword,
            ConnectionRefusal::SaslFailed,
        ] {
            let mut settings = Settings::default();
            settings.servers.push(ServerProfile {
                id: "test".into(),
                host: "127.0.0.1".into(),
                // Nothing answers here.
                port: 9,
                nickname: "me".into(),
                username: "me".into(),
                ..ServerProfile::default()
            });
            let mut config = ConnectionConfig {
                port: 9,
                ..ConnectionConfig::tls("127.0.0.1".into(), "me".into(), Vec::new())
            };
            config.server_password = Some("server".into());
            config.sasl = Some(SaslCredentials {
                mechanism: SaslMechanism::Plain,
                username: "me".into(),
                password: "sasl".into(),
            });
            let (messages, _inbox) = mpsc::channel(64);
            let mut host = Host::new(settings, messages);
            let network = NetworkId(1);
            host.start(network, config, true);
            let session = &host.sessions[&network];
            assert!(session.sent_secrets.0.is_some() && session.sent_secrets.1.is_some());

            host.handle(Message::Irc {
                network,
                generation: session.lifecycle.generation(),
                events: vec![Event::Connection(ConnectionEvent::Refused(refusal))],
                closed: false,
            });

            let session = &host.sessions[&network];
            assert!(session.sent_secrets.0.is_none() && session.sent_secrets.1.is_none());
            assert!(!session.lifecycle.retry_pending());
        }
    }
}
