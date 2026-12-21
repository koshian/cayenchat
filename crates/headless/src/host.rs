// SPDX-License-Identifier: MPL-2.0
//! The host loop: one task owns the application state and takes, one at a
//! time, what the IRC workers, the timers and the WebUI ask of it. The shared
//! work is `cayenchat-runtime`'s, as for the desktop; here there is nobody to
//! ask and nothing to draw, so what needs a person is only reported.

use std::{collections::HashMap, path::Path, sync::Arc, time::Instant};

use cayenchat_app::{
    AppState, ConnectionStatus,
    events::{self as app, EventContext, Incoming},
    lifecycle,
    notifications::NotificationRules,
    stream::SubscriptionId,
    timeline::TimelineLine,
};
use cayenchat_irc_core::{
    ChannelActivityKind, ConnectionConfig, ConnectionEvent, DiagnosticEvent, Event, HistoryMessage,
    NickCollision, OpRegainStatus, RealNameFailure, RosterEvent,
};
use cayenchat_model::{NetworkId, display};
use cayenchat_runtime::{
    ConversationIds, Session, connection,
    events::{self, DisconnectWording},
    host::{self, Configured},
    logs::{ConversationLogs, LogSource, Notice},
    session::{AfterEnd, SessionEnd},
    stage_line,
};
use cayenchat_storage::{CredentialStore, Settings};
use cayenchat_webui_server::{
    Assets, Batch, EventOpen, Server, SnapshotReply, UPDATE_INTERVAL, capture, poll, subscribe,
};
use tokio::sync::{mpsc, oneshot};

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
    Snapshot(SnapshotReply),
    Subscribe(EventOpen),
    Poll {
        subscription: SubscriptionId,
        reply: oneshot::Sender<Option<Vec<cayenchat_app::stream::Item>>>,
    },
    Unsubscribe(SubscriptionId),
    /// The log writer has something to tell.
    LogNotice,
}

struct Host {
    settings: Settings,
    state: AppState,
    ids: ConversationIds,
    sessions: HashMap<NetworkId, Session>,
    /// What each started server connects with, passwords included, read once
    /// at startup. Never printed.
    configs: HashMap<NetworkId, ConnectionConfig>,
    logs: ConversationLogs,
    notifications: NotificationRules,
    messages: mpsc::Sender<Message>,
}

/// Runs until `stop` resolves, then quits every server and writes the logs.
/// `store` is read once, before the first connection.
pub async fn run(
    settings: Settings,
    store: &CredentialStore,
    assets: Option<&Path>,
    stop: impl Future<Output = ()>,
) -> Result<(), String> {
    let (messages, mut inbox) = mpsc::channel(64);
    // Bound before anything connects: a port already in use (another copy of
    // this daemon) stops here.
    let server = start_webui(&settings, assets, &messages)?;

    let mut host = Host::new(settings, messages);
    host.connect_startup(store);

    let mut stop = std::pin::pin!(stop);
    loop {
        tokio::select! {
            () = &mut stop => break,
            Some(message) = inbox.recv() => host.handle(message),
        }
        host.report_log_notice();
    }

    report("stopping");
    drop(server);
    host.quit();
    Ok(())
}

/// Starts the WebUI the settings ask for, if any, and the tasks that pass its
/// requests to the host.
fn start_webui(
    settings: &Settings,
    assets: Option<&Path>,
    messages: &mpsc::Sender<Message>,
) -> Result<Option<Server>, String> {
    let experimental = &settings.experimental;
    if !experimental.webui_enabled {
        report("the WebUI is off (\"experimental.webui_enabled\" in the settings)");
        return Ok(None);
    }
    let directory = assets.ok_or(
        "The WebUI is enabled but its files were not found; name their directory with \
         --webui-assets.",
    )?;
    let assets = Assets::load(directory)
        .map_err(|error| format!("Could not read the WebUI files: {error}"))?;
    let (mut server, mut snapshots, mut subscriptions) = Server::start(
        experimental.webui_port,
        &experimental.webui_proxy_origins,
        Some(assets),
    )
    .map_err(|error| format!("The WebUI could not start: {error}"))?;
    report(&format!("WebUI: http://{}/", server.address()));
    if let Some(failure) = server.take_failure_receiver() {
        tokio::spawn(async move {
            if let Ok(error) = failure.await {
                report(&format!("the WebUI stopped: {error}"));
            }
        });
    }
    let sender = messages.clone();
    tokio::spawn(async move {
        while let Some(reply) = snapshots.recv().await {
            if sender.send(Message::Snapshot(reply)).await.is_err() {
                break;
            }
        }
    });
    let sender = messages.clone();
    tokio::spawn(async move {
        while let Some(request) = subscriptions.recv().await {
            if sender.send(Message::Subscribe(request)).await.is_err() {
                break;
            }
        }
    });
    Ok(Some(server))
}

/// Gives one `GET /api/events` connection its updates until either end goes.
async fn follow(
    request: EventOpen,
    subscription: SubscriptionId,
    items: Vec<cayenchat_app::stream::Item>,
    messages: mpsc::Sender<Message>,
) {
    // Room for the sync is always free in the new feed's queue.
    request
        .feed()
        .send(Batch {
            subscription,
            items,
        })
        .await;
    let feed = request.respond(true);
    while feed.news().await {
        // Let a burst of changes become one update.
        tokio::time::sleep(UPDATE_INTERVAL).await;
        let (reply, items) = oneshot::channel();
        let poll = Message::Poll {
            subscription,
            reply,
        };
        if messages.send(poll).await.is_err() {
            return;
        }
        match items.await {
            Ok(Some(items)) if items.is_empty() => {}
            Ok(Some(items)) => {
                let batch = Batch {
                    subscription,
                    items,
                };
                if !feed.send(batch).await {
                    break;
                }
            }
            _ => break,
        }
    }
    let _ = messages.send(Message::Unsubscribe(subscription)).await;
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
                let current = self
                    .sessions
                    .get(&network)
                    // Nothing follows the end of a connection, whose worker then
                    // only closes.
                    .is_some_and(|session| {
                        session.irc.is_some() && session.lifecycle.is_current(generation)
                    });
                if current {
                    self.handle_events(network, events, closed);
                }
            }
            Message::Timer { network, timer } => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    let connected = session.irc.is_some();
                    let effects = session.lifecycle.timer_due(timer, connected);
                    self.run_lifecycle(network, effects);
                }
            }
            Message::Snapshot(reply) => {
                let (sessions, settings) = (&self.sessions, &self.settings);
                let capture = capture(&mut self.state, |id| {
                    host::public_name(sessions, settings, id)
                });
                tokio::task::spawn_blocking(move || {
                    let snapshot = capture.ok_or(()).and_then(|capture| {
                        capture.encode().map_err(|error| {
                            report(&format!("WebUI snapshot could not be encoded: {error}"));
                        })
                    });
                    let _ = reply.send(snapshot);
                });
            }
            Message::Subscribe(request) => {
                let opened = subscribe(&mut self.state, request.selected())
                    .filter(|id| self.state.watch_subscription(*id, request.feed().waker()))
                    .and_then(|id| self.poll(id).map(|items| (id, items)));
                match opened {
                    Some((id, items)) => {
                        tokio::spawn(follow(request, id, items, self.messages.clone()));
                    }
                    None => {
                        request.respond(false);
                    }
                }
            }
            Message::Poll {
                subscription,
                reply,
            } => {
                let _ = reply.send(self.poll(subscription));
            }
            Message::Unsubscribe(subscription) => {
                self.state.unsubscribe(subscription);
            }
            Message::LogNotice => {}
        }
    }

    fn poll(&mut self, subscription: SubscriptionId) -> Option<Vec<cayenchat_app::stream::Item>> {
        let (sessions, settings) = (&self.sessions, &self.settings);
        poll(&mut self.state, subscription, |network| {
            host::public_name(sessions, settings, network)
        })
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

    fn connect_startup(&mut self, store: &CredentialStore) {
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
            match self.prepare(&profile_id, store) {
                Ok(config) => {
                    self.configs.insert(network, config);
                    self.connect(network);
                }
                Err(error) => {
                    self.report_server(network, &format!("not connected: {error}"));
                    self.state
                        .set_status(network, ConnectionStatus::Disconnected(error));
                }
            }
        }
    }

    /// The connection a saved profile and its saved credentials make.
    fn prepare(
        &self,
        profile_id: &str,
        store: &CredentialStore,
    ) -> Result<ConnectionConfig, String> {
        let profile = self
            .settings
            .profile(profile_id)
            .ok_or("The server is not in the settings.")?;
        let (mut config, missing, readable) = connection::prepare_saved_config(
            profile,
            // Sharing an avatar with peers needs the desktop.
            None,
            connection::saved_connection_secrets(profile, store),
            connection::stored_channel_keys(profile, store),
            false,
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
    fn connect(&mut self, network: NetworkId) {
        let (Some(config), Some(session)) =
            (self.configs.get(&network), self.sessions.get_mut(&network))
        else {
            return;
        };
        let mut config = config.clone();
        host::resume_history(&mut config, session, &self.state, &self.ids, network);
        session.server_password_used = config.server_password.is_some();
        if let Some(connection) = session.irc.take() {
            let _ = connection.disconnect();
        }
        session.lifecycle.connecting();
        session.connection_starting(&config);
        session.connection_started = Some(Instant::now());
        // What the session keeps holds no passwords.
        let mut kept = config.clone();
        kept.server_password = None;
        kept.channel_keys.clear();
        if let Some(sasl) = kept.sasl.as_mut() {
            sasl.password.clear();
        }
        session.active_config = Some(kept);
        self.state.connection_starting(network);
        self.state.set_status(network, ConnectionStatus::Connecting);
        self.state
            .append_server_message(network, "Connecting…".into());
        self.report_server(network, "connecting");
        match connection::connect(config) {
            Ok(mut irc) => {
                let events = irc.take_events();
                irc.set_detailed_version(self.settings.detailed_ctcp_version);
                let Some(session) = self.sessions.get_mut(&network) else {
                    return;
                };
                session.irc = Some(irc);
                let generation = session.lifecycle.generation();
                let watch = session.lifecycle.watch();
                if let Some(mut events) = events {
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
                }
                self.run_lifecycle(network, [watch]);
            }
            Err(error) => {
                self.report_server(network, &format!("could not connect: {error}"));
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.ended();
                }
                self.apply(network, events::disconnected(disconnect_wording(error)));
                let retry = self
                    .sessions
                    .get_mut(&network)
                    .and_then(Session::schedule_retry);
                self.run_lifecycle(network, retry);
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
                    self.start_timer(network, timer, after);
                }
                lifecycle::Effect::StartStallTimer { timer, since_start } => {
                    if let Some(started) = session.connection_started {
                        self.start_timer(
                            network,
                            timer,
                            since_start.saturating_sub(started.elapsed()),
                        );
                    }
                }
                lifecycle::Effect::Reconnect => self.connect(network),
                lifecycle::Effect::ReportStall => {
                    self.report_server(network, "the server has not answered yet");
                }
            }
        }
    }

    fn start_timer(&self, network: NetworkId, timer: lifecycle::Timer, after: std::time::Duration) {
        let messages = self.messages.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let _ = messages.send(Message::Timer { network, timer }).await;
        });
    }

    fn handle_events(&mut self, network: NetworkId, batch: Vec<Event>, closed: bool) {
        let mut disconnected = false;
        let mut refused = false;
        let mut password = None;
        let superseded = host::superseded_rosters(&batch);
        let missing_end = closed.then(|| {
            Event::Connection(ConnectionEvent::Disconnected(
                "IRC worker stopped unexpectedly.".into(),
            ))
        });
        for (index, event) in batch.into_iter().enumerate() {
            if superseded.contains(&index) {
                continue;
            }
            if let Event::Connection(event) = &event
                && let Some(end) = self.end_of(network, event)
            {
                disconnected = true;
                refused |= end.refused;
                if end.refused {
                    password = end.password;
                }
            }
            self.handle_event(network, event);
        }
        if !disconnected && let Some(Event::Connection(event)) = missing_end {
            self.end_of(network, &event);
            self.handle_event(network, Event::Connection(event));
        }
        if !(disconnected || closed) {
            return;
        }
        self.state.set_join_switch(network, None);
        let after = self
            .sessions
            .get_mut(&network)
            .map(|session| session.finish_connection(refused, password));
        match after {
            Some(AfterEnd::Retry(retry)) => self.run_lifecycle(network, retry),
            Some(AfterEnd::Refused | AfterEnd::PasswordRefused(_)) => {
                self.report_server(
                    network,
                    "refused by the server; not retrying. Fix the settings and restart.",
                );
            }
            None => {}
        }
    }

    fn end_of(&self, network: NetworkId, event: &ConnectionEvent) -> Option<SessionEnd> {
        let session = self.sessions.get(&network)?;
        SessionEnd::of(event, session.server_password_used)
    }

    fn handle_event(&mut self, network: NetworkId, event: Event) {
        let translated = match event {
            Event::Connection(event) => {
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
                                window_active: false,
                            },
                        );
                        self.persist(network, &effects);
                        None
                    }
                    None => events::translate_connection_event(event, &Words(&self.sessions)),
                }
            }
            Event::Channel(event) => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.observe_channel_event(&event, self.state.name_rule(network));
                }
                events::translate_channel_event(event, &Words(&self.sessions))
            }
            Event::Roster(event) => {
                if let RosterEvent::ChannelActivity {
                    channel,
                    kind: ChannelActivityKind::JoinFailed { .. },
                    ..
                } = &event
                {
                    self.report_server(network, &format!("could not join {channel}"));
                }
                Some(events::translate_roster_event(event))
            }
            Event::Message(event) => Some(events::translate_message_event(
                network,
                event,
                &Words(&self.sessions),
            )),
            Event::History(event) => {
                events::translate_history_event(network, event, &Words(&self.sessions))
            }
            Event::Diagnostic(event) => match event {
                DiagnosticEvent::Diagnostic {
                    elapsed, message, ..
                } => Some(app::Event::Diagnostic(stage_line(Some(elapsed), &message))),
                DiagnosticEvent::ServerLine(line) => Some(app::Event::ServerNotice(line)),
                DiagnosticEvent::CtcpLine(line) => Some(app::Event::SystemNotice(line)),
                // The raw lines are never asked for, and nothing is sent.
                DiagnosticEvent::Wire { .. }
                | DiagnosticEvent::SendFailed { .. }
                | DiagnosticEvent::CommandRejected { .. } => None,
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
                window_active: false,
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

/// The wording of shared events. The daemon speaks English, and finds no
/// mentions: it shows no notifications and the WebUI no highlights.
struct Words<'a>(&'a HashMap<NetworkId, Session>);

impl Words<'_> {
    fn channel(&self, network: NetworkId, name: &str) -> bool {
        self.0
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

    fn incoming(
        &self,
        _: NetworkId,
        sender: String,
        text: String,
        notice: bool,
        server_time: Option<std::time::SystemTime>,
        msgid: Option<&str>,
        account: Option<&str>,
        replayed: bool,
    ) -> Incoming {
        let (kind, shown) = events::received_kind(&text, notice);
        // Only an action's own text is a part of what arrived.
        let action = (shown.len() != text.len()).then(|| shown.to_owned());
        Incoming {
            sender,
            text: action.unwrap_or(text),
            kind,
            meta: events::message_meta(
                server_time,
                msgid,
                account,
                events::event_provenance(replayed),
            ),
            mentioned: false,
            keyword: false,
        }
    }

    fn queued_notice(&self, target: &str) -> String {
        format!("Message to {target} is queued.")
    }

    fn failed_notice(&self, reason: String) -> String {
        format!("Message was not sent: {reason}")
    }
}

impl events::HistoryContext for Words<'_> {
    fn is_channel(&self, network: NetworkId, name: &str) -> bool {
        self.channel(network, name)
    }

    fn history_line(&self, _: NetworkId, _: bool, message: HistoryMessage) -> Option<TimelineLine> {
        let (kind, shown) = events::received_kind(&message.text, message.notice);
        let action = kind.is_action().then(|| shown.to_owned());
        Some(events::history_timeline_line(
            message,
            action,
            Vec::new(),
            false,
        ))
    }

    fn gap_note(&self) -> String {
        events::HISTORY_GAP_NOTE.to_owned()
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
    use cayenchat_storage::ServerProfile;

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
        host.configs.insert(network, config);
        host.connect(network);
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
}
