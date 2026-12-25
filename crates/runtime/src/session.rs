// SPDX-License-Identifier: MPL-2.0
//! GPUI-free state for one configured IRC connection.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime},
};

use cayenchat_app::{
    AppState,
    lifecycle::{self, Lifecycle, Timer},
    own_avatar::OwnAvatar,
};
use cayenchat_irc_core::{
    ChannelEvent, Connection, ConnectionConfig, ConnectionEvent, ConnectionRefusal, Event,
    RosterEvent,
};
use cayenchat_model::NetworkId;
use cayenchat_model::names::NameRule;
use cayenchat_storage::{Secret, ServerProfile};

/// A connection stage log line with the elapsed time since it started.
pub fn stage_line(elapsed: Option<std::time::Duration>, text: &str) -> String {
    match elapsed {
        Some(elapsed) => format!("[{:.1}s] {text}", elapsed.as_secs_f32()),
        None => text.to_owned(),
    }
}

/// A session's avatar state as confirmed by its IRC server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerAvatarConnection {
    pub enabled: bool,
    pub advertised: bool,
    pub answering: Option<String>,
}

/// A refusal the user can answer with a password.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// 464. `sent`: a server password had been sent, so it was wrong.
    Server { sent: bool },
    /// SASL authentication failed; the SASL password was wrong.
    Sasl,
}

impl Refusal {
    /// The password question a `Refused` event raises, if a password answers
    /// it. `server_password_sent`: the connection sent one.
    pub fn of(refusal: &ConnectionRefusal, server_password_sent: bool) -> Option<Self> {
        match refusal {
            ConnectionRefusal::ServerPassword => Some(Self::Server {
                sent: server_password_sent,
            }),
            ConnectionRefusal::SaslFailed => Some(Self::Sasl),
            ConnectionRefusal::SaslKey | ConnectionRefusal::Other(_) => None,
        }
    }

    /// The password of the refusal was given and wrong.
    pub fn rejected(self) -> bool {
        matches!(self, Self::Server { sent: true } | Self::Sasl)
    }
}

/// How an IRC connection ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEnd {
    /// As the connection reported it, not localized.
    pub reason: String,
    /// Set when the server refused us, so it is not retried by itself.
    pub refusal: Option<ConnectionRefusal>,
    /// Set when a password would answer the refusal.
    pub password: Option<Refusal>,
}

impl SessionEnd {
    /// Called once after delivering all events, including a missing disconnect.
    /// A removed session can still have an outstanding JOIN selection.
    pub fn finish(
        self,
        state: &mut AppState,
        network: NetworkId,
        session: Option<&mut Session>,
    ) -> Option<AfterEnd> {
        state.set_join_switch(network, None);
        session.map(|s| s.finish_connection(self.refusal.is_some(), self.password))
    }

    /// `None` for an event that does not end the connection.
    pub fn of(event: &ConnectionEvent, server_password_sent: bool) -> Option<Self> {
        let (reason, refusal) = match event {
            ConnectionEvent::Disconnected(reason) | ConnectionEvent::Closed(reason) => {
                (reason.clone(), None)
            }
            ConnectionEvent::Refused(refusal) => (refusal.reason().to_owned(), Some(refusal)),
            _ => return None,
        };
        Some(Self {
            reason,
            password: refusal.and_then(|refusal| Refusal::of(refusal, server_password_sent)),
            refusal: refusal.cloned(),
        })
    }
}

/// One decision per batch. A refusal wins over a trailing disconnect,
/// including when the worker closes immediately afterwards.
#[derive(Default)]
pub struct BatchEnd(Option<SessionEnd>);

/// Deliver each item before asking for the next. An intermediate member list
/// still invalidates selections even though it will not replace the roster.
pub enum Delivery {
    RetainPresent {
        channel: String,
        users: Vec<cayenchat_model::Member>,
    },
    Apply(Event),
}

impl BatchEnd {
    /// The password flag is fixed at connection start. No session or view
    /// borrow survives into a host's handling of the returned event.
    pub fn ordered<'a>(
        &'a mut self,
        batch: Vec<Event>,
        session: Option<&Session>,
    ) -> impl Iterator<Item = Delivery> + use<'a> {
        let password_sent = session.is_some_and(|s| s.server_password_used);
        let superseded = crate::host::superseded_rosters(&batch);
        batch
            .into_iter()
            .enumerate()
            .map(move |(index, event)| match event {
                Event::Roster(RosterEvent::Names { channel, users })
                    if superseded.contains(&index) =>
                {
                    Delivery::RetainPresent { channel, users }
                }
                event => {
                    if let Event::Connection(connection) = &event {
                        self.observe(connection, password_sent);
                    }
                    Delivery::Apply(event)
                }
            })
    }

    fn observe(&mut self, event: &ConnectionEvent, password_sent: bool) {
        if let Some(end) = SessionEnd::of(event, password_sent)
            && (self.0.is_none() || end.refusal.is_some())
        {
            self.0 = Some(end);
        }
    }

    /// Deliver this through the ordinary event path before finishing.
    pub fn missing_disconnect(&mut self, closed: bool) -> Option<cayenchat_irc_core::Event> {
        if !closed || self.0.is_some() {
            return None;
        }
        let event = ConnectionEvent::Disconnected("IRC worker stopped unexpectedly.".into());
        self.0 = SessionEnd::of(&event, false);
        Some(cayenchat_irc_core::Event::Connection(event))
    }

    pub fn end(self) -> Option<SessionEnd> {
        self.0
    }
}

/// What the host does once the events of an ended connection are applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterEnd {
    /// Run the retry, when there is one to run.
    Retry(Option<cayenchat_app::lifecycle::Effect>),
    /// Retrying rejected credentials risks account lockout or a ban.
    Refused,
    /// Not retried by itself, but the user can give the password.
    PasswordRefused(Refusal),
}

/// A channel JOIN waiting for the server's answer.
pub struct KeyJoin {
    /// Channel spelling sent to IRC, compared under the server's casemapping.
    pub channel: String,
    /// A key typed for the current JOIN, if any.
    pub typed: Option<Secret>,
    /// Whether to save `typed` after JOIN succeeds.
    pub remember: bool,
    /// Whether a saved key was used and refused.
    pub stale: bool,
}

impl KeyJoin {
    pub fn untyped(channel: &str, stale: bool) -> Self {
        Self {
            channel: channel.to_owned(),
            typed: None,
            remember: false,
            stale,
        }
    }
}

/// Connection and lifecycle state for one saved server profile.
pub struct Session {
    /// Settings profile this session belongs to.
    pub profile_id: String,
    /// The live IRC connection, when one is running.
    pub irc: Option<Connection>,
    /// Configuration of the last attempt, reused by reconnects. It holds no passwords.
    pub active_config: Option<ConnectionConfig>,
    /// Whether the last attempt sent a server password.
    pub server_password_used: bool,
    /// Passwords the last attempt sent, held only until registration or
    /// disconnect.
    pub sent_secrets: (Option<Secret>, Option<Secret>),
    /// Retry and stale-attempt state for this connection only.
    pub lifecycle: Lifecycle,
    pub starting: bool,
    pub reading_saved: bool,
    pub pending_whois: HashSet<String>,
    pub pending_parts: HashMap<String, Instant>,
    pub key_joins: Vec<KeyJoin>,
    pub connection_started: Option<Instant>,
    pub disconnected_at: Option<SystemTime>,
    pub channel_key_revision: u64,
    pub channel_key_write_revisions: HashMap<String, u64>,
    pub channel_key_writes_pending: usize,
    pub key_read_failed: HashSet<String>,
    pub own_avatar: OwnAvatar,
    pub metadata_requested: bool,
    pub filehost: Option<String>,
    pub peer_avatars: PeerAvatarConnection,
}

/// The host can start waiting later than the effect that requested it.
pub struct TimerWait {
    pub timer: Timer,
    since: Option<Instant>,
    after: Duration,
}

impl TimerWait {
    pub fn remaining(&self) -> Duration {
        self.after
            .saturating_sub(self.since.map_or(Duration::ZERO, |start| start.elapsed()))
    }
}

impl Session {
    /// Hold retries and signal the worker immediately. The OS host owns
    /// any shared deadline for waiting on the workers after signalling all.
    pub fn prepare_for_sleep(&mut self) -> lifecycle::Sleep {
        let action = self.lifecycle.sleep(self.irc.is_some());
        if let (lifecycle::Sleep::Quit, Some(irc)) = (action, self.irc.as_ref()) {
            if let Some(config) = &self.active_config {
                irc.sleep(&config.checked_sleep_quit_message());
            } else {
                irc.shutdown();
            }
        }
        action
    }

    /// A live worker may still be registering. Only a registered connection
    /// can be probed after wake or used for interactive commands.
    pub fn registered(&self, state: &AppState, network: NetworkId) -> Option<&Connection> {
        self.irc
            .as_ref()
            .filter(|_| state.status(network) == Some(&cayenchat_app::ConnectionStatus::Online))
    }

    pub fn timer_wait(&self, timer: Timer, after: Duration) -> Option<TimerWait> {
        let since = match timer {
            Timer::Stall { .. } => Some(self.connection_started?),
            Timer::Retry { .. } => None,
        };
        Some(TimerWait {
            timer,
            since,
            after,
        })
    }

    pub fn timer_due(&mut self, timer: Timer) -> Vec<lifecycle::Effect> {
        self.lifecycle.timer_due(timer, self.irc.is_some())
    }

    pub fn new(profile_id: String) -> Self {
        Self {
            profile_id,
            irc: None,
            active_config: None,
            server_password_used: false,
            sent_secrets: (None, None),
            lifecycle: Lifecycle::default(),
            starting: false,
            reading_saved: false,
            pending_whois: HashSet::new(),
            pending_parts: HashMap::new(),
            key_joins: Vec::new(),
            connection_started: None,
            disconnected_at: None,
            channel_key_revision: 0,
            channel_key_write_revisions: HashMap::new(),
            channel_key_writes_pending: 0,
            key_read_failed: HashSet::new(),
            own_avatar: OwnAvatar::default(),
            metadata_requested: false,
            filehost: None,
            peer_avatars: PeerAvatarConnection::default(),
        }
    }

    /// The FILEHOST endpoint this connection announced, when the connection
    /// is to `profile`'s host. After the host is changed, the old host's
    /// announcement is not used with the new host's settings and passwords.
    pub fn announced_filehost(&self, profile: &ServerProfile) -> Option<&str> {
        let config = self.active_config.as_ref()?;
        if profile.host_differs(&config.host) {
            return None;
        }
        self.filehost.as_deref()
    }

    /// Records the runtime features requested when a connection starts.
    pub fn connection_starting(&mut self, config: &ConnectionConfig) {
        self.filehost = None;
        self.metadata_requested = config.ircv3.metadata;
        self.peer_avatars = PeerAvatarConnection {
            enabled: config.ircv3.peer_avatars,
            advertised: config.marks_avatar(),
            answering: config
                .shared_avatar
                .clone()
                .filter(|_| config.ircv3.peer_avatars),
        };
    }

    /// Keeps the GPUI-free session facts synchronized with connection events.
    /// An event that ends the connection also records that it is over, and
    /// that we closed it, and is returned for the host to apply
    /// ([`crate::events::apply_session_end`]).
    pub fn observe_connection_event(&mut self, event: &ConnectionEvent) -> Option<SessionEnd> {
        match event {
            ConnectionEvent::TransportConnected => {
                self.lifecycle.transport_up();
                self.filehost = None;
            }
            ConnectionEvent::Registered { .. } => {
                self.lifecycle.registered();
                self.disconnected_at = None;
                // Registered: no refusal can follow, so sent passwords are
                // not needed again.
                self.sent_secrets = (None, None);
            }
            ConnectionEvent::FileHost(endpoint) => self.filehost.clone_from(endpoint),
            ConnectionEvent::Closed(_) => self.lifecycle.closed_by_us(),
            _ => {}
        }
        let end = SessionEnd::of(event, self.server_password_used)?;
        self.ended();
        self.filehost = None;
        self.own_avatar.connection_ended();
        Some(end)
    }

    /// Records that the connection ended, or could not be started.
    pub fn ended(&mut self) {
        self.lifecycle.ended();
        self.disconnected_at.get_or_insert_with(SystemTime::now);
        self.pending_whois.clear();
    }

    /// Releases the worker of an ended connection and decides what follows,
    /// once per batch of its last events. `refused` and `password` are those
    /// of the [`SessionEnd`]s seen.
    fn finish_connection(&mut self, refused: bool, password: Option<Refusal>) -> AfterEnd {
        self.irc = None;
        self.filehost = None;
        self.key_joins.clear();
        // Only a refused password uses them again.
        if let Some(refusal) = password {
            return AfterEnd::PasswordRefused(refusal);
        }
        self.sent_secrets = (None, None);
        if refused {
            AfterEnd::Refused
        } else {
            AfterEnd::Retry(self.schedule_retry())
        }
    }

    /// Clears per-channel PART tracking when the server confirms a departure.
    pub fn observe_channel_event(&mut self, event: &ChannelEvent, rule: NameRule) {
        let channel = match event {
            ChannelEvent::Parted { channel } | ChannelEvent::OwnParted { channel, .. } => channel,
            _ => return,
        };
        self.pending_parts.remove(&rule.fold(channel));
    }

    /// Writes a diagnostic to the network's server log.
    pub fn push_diagnostic(&self, state: &mut AppState, network: NetworkId, text: String) {
        let elapsed = self
            .connection_started
            .filter(|_| self.lifecycle.opening())
            .map(|started| started.elapsed());
        state.append_diagnostic_message(network, stage_line(elapsed, &text));
    }

    /// Stop a live worker or cancel a pending attempt. Keep the worker
    /// attached until its final events (including our QUIT) are delivered.
    pub fn disconnect(&mut self) -> Result<lifecycle::Stop, String> {
        self.sent_secrets = (None, None);
        let stop = self.lifecycle.disconnect(self.irc.is_some());
        if let Some(irc) = &self.irc {
            irc.disconnect()?;
        }
        Ok(stop)
    }

    /// Whether this profile has an active connection or a prior attempt.
    pub fn used(&self) -> bool {
        self.irc.is_some() || self.active_config.is_some()
    }

    /// Ignore a late batch both after replacement and after the worker's
    /// final event (the receiver may still report that its queue closed).
    pub fn accepts_events(&self, generation: u64) -> bool {
        self.irc.is_some() && self.lifecycle.is_current(generation)
    }

    /// Decides whether an ended connection can be retried with its saved
    /// configuration and records that retry in the lifecycle state.
    pub fn schedule_retry(&mut self) -> Option<cayenchat_app::lifecycle::Effect> {
        self.lifecycle.schedule_retry(self.active_config.is_some())
    }

    /// Stops the worker and cancels retry state, returning the connection so
    /// a host that is exiting can wait for its QUIT flush.
    pub fn close(&mut self) -> Option<Connection> {
        self.sent_secrets = (None, None);
        self.lifecycle.close();
        self.filehost = None;
        self.own_avatar.connection_ended();
        let connection = self.irc.take()?;
        let _ = connection.disconnect();
        Some(connection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_close_only_supplies_a_missing_end_and_never_overrides_a_refusal() {
        let mut batch = BatchEnd::default();
        assert!(batch.missing_disconnect(false).is_none());
        assert!(batch.missing_disconnect(true).is_some());
        assert!(batch.missing_disconnect(true).is_none());
        assert!(batch.end().unwrap().refusal.is_none());

        let mut batch = BatchEnd::default();
        let events = vec![
            Event::Connection(ConnectionEvent::Refused(ConnectionRefusal::SaslFailed)),
            Event::Connection(ConnectionEvent::Disconnected("lost".into())),
        ];
        assert_eq!(batch.ordered(events, None).count(), 2);
        assert!(batch.missing_disconnect(true).is_none());
        assert_eq!(batch.end().unwrap().password, Some(Refusal::Sasl));
    }

    #[test]
    fn late_stall_and_superseded_retry_use_different_clocks() {
        let mut session = Session::new("profile".into());
        session.lifecycle.connecting();
        session.connection_started = Some(Instant::now() - Duration::from_secs(60));
        let lifecycle::Effect::StartTimer { timer, after } = session.lifecycle.watch() else {
            panic!("missing watchdog");
        };
        assert_eq!(
            session.timer_wait(timer, after).unwrap().remaining(),
            Duration::ZERO
        );
        assert!(matches!(
            session.timer_due(timer).as_slice(),
            [
                lifecycle::Effect::ReportStall,
                lifecycle::Effect::StartTimer { .. }
            ]
        ));
        session.ended();
        let Some(lifecycle::Effect::StartTimer { timer, after }) =
            session.lifecycle.schedule_retry(true)
        else {
            panic!("missing retry");
        };
        assert_eq!(session.timer_wait(timer, after).unwrap().remaining(), after);
        assert_eq!(session.prepare_for_sleep(), lifecycle::Sleep::RetryHeld);
        assert!(session.timer_due(timer).is_empty());
        assert_eq!(session.lifecycle.wake(), lifecycle::Wake::Reconnect);
        assert!(session.timer_due(timer).is_empty());
    }

    #[test]
    fn connection_events_update_session_lifecycle_and_filehost_state() {
        let mut session = Session::new("profile".into());
        session.lifecycle.connecting();
        session.observe_connection_event(&ConnectionEvent::TransportConnected);
        assert!(!session.lifecycle.opening());

        session.observe_connection_event(&ConnectionEvent::FileHost(Some(
            "https://files.example".into(),
        )));
        assert_eq!(session.filehost.as_deref(), Some("https://files.example"));

        session.disconnected_at = Some(SystemTime::UNIX_EPOCH);
        session.observe_connection_event(&ConnectionEvent::Registered {
            nickname: "me".into(),
        });
        assert!(session.disconnected_at.is_none());
    }
}
