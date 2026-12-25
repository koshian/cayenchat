// SPDX-License-Identifier: MPL-2.0
//! A single interactive view of the in-process host. No HTTP listener.

use super::{Host, Message, connect::Interactive};
use cayenchat_app::{ChatState, Command, Selection, ViewId};
use cayenchat_model::ConversationId;
use cayenchat_runtime::{KeyJoin, input_history::InputHistory, mentions, send};
use cayenchat_storage::{CredentialStore, Settings};
use std::{
    fmt,
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::sync::mpsc;

pub use send::Error as SendError;

/// Why [`Client::select`], [`Client::submit`] or [`Client::paste`] did nothing
/// or failed. `Display` gives an English line for a front end that does not
/// word its own.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputError {
    /// No conversation has this ID.
    UnknownConversation,
    /// The paste looks like it holds credentials, so it was not sent.
    Sensitive,
    /// The line could not be sent. The text in [`SendError::Irc`] may repeat
    /// input or server text: pass it through `cayenchat_model::display`.
    Send(SendError),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownConversation => "Unknown conversation",
            Self::Sensitive => "Refusing to paste possible credentials as chat text",
            Self::Send(SendError::Offline) => "Not connected",
            Self::Send(SendError::Registering) => "Waiting for registration",
            Self::Send(SendError::NotJoined) => "Waiting for JOIN",
            Self::Send(SendError::NoTarget) => "Select a conversation",
            Self::Send(SendError::Irc(reason)) => reason,
        })
    }
}

impl std::error::Error for InputError {}

impl From<SendError> for InputError {
    fn from(error: SendError) -> Self {
        Self::Send(error)
    }
}

/// For callers that only show the line.
impl From<InputError> for String {
    fn from(error: InputError) -> Self {
        error.to_string()
    }
}

/// The embedded host. See the [crate documentation](crate) for what an
/// embedding client may depend on.
pub struct Client {
    pub(super) host: Host,
    inbox: mpsc::Receiver<Message>,
    history: InputHistory,
}

impl Client {
    /// Call inside a Tokio runtime. Only profiles marked for startup connect.
    ///
    /// Their saved credentials are read here, on the calling thread, and the
    /// store is not read again: load `settings` just before this call, and
    /// open a new client to use later changes to either. Other profiles never
    /// use saved credentials; answer their password requests. One that needs
    /// a SASL private key cannot connect.
    pub fn open(settings: Settings, store: &CredentialStore) -> Result<Self, String> {
        let (messages, inbox) = mpsc::channel(64);
        let mut host = Host::new(settings, store, messages);
        host.interactive = Some(Interactive::default());
        host.notifications = mentions::notification_rules(&host.settings.notifications);
        host.state.set_view_in_front(ViewId::PRIMARY, true);
        host.connect_startup(None);
        Ok(Self {
            host,
            inbox,
            history: InputHistory::default(),
        })
    }

    /// Wait at most `wait`, then drain a bounded batch so input cannot starve.
    pub async fn poll(&mut self, wait: Duration) -> Result<bool, String> {
        let Ok(Some(message)) = tokio::time::timeout(wait, self.inbox.recv()).await else {
            return Ok(false);
        };
        self.batch(Some(message), Waker::noop())
    }

    /// Process queued updates without waiting. Call once after opening, then
    /// whenever the waker posts an event to your GUI thread. Returns true if
    /// a batch was handled. The waker may run on any thread and must only
    /// schedule a later drain, never call back into the client synchronously.
    ///
    /// Enter a running Tokio runtime for each call. Use this instead of
    /// `poll`: the receiver remembers only the most recent waker.
    pub fn drain(&mut self, wake: &Waker) -> Result<bool, String> {
        self.batch(None, wake)
    }

    fn batch(&mut self, first: Option<Message>, wake: &Waker) -> Result<bool, String> {
        const LIMIT: usize = 16;
        let mut cx = Context::from_waker(wake);
        let mut count = 0;
        if let Some(message) = first {
            self.host.handle(message);
            count += 1;
        }
        while count < LIMIT {
            let Poll::Ready(Some(message)) = self.inbox.poll_recv(&mut cx) else {
                break;
            };
            self.host.handle(message);
            count += 1;
        }
        if count == 0 {
            return Ok(false);
        }
        if count == LIMIT {
            // No pending receive registered the waker. Yield to user input
            // and continue even if this burst is the last thing sent.
            wake.wake_by_ref();
        }
        self.host.report_log_notice();
        Ok(true)
    }

    /// Most recent asynchronous error in the batch, for the status line.
    pub fn take_failure(&mut self) -> Option<&'static str> {
        self.take_problem().map(|(_, problem)| problem.message())
    }

    /// Borrow the host's retained data for all conversations until the
    /// next mutable call. Do not forward the in-process model to the wire.
    pub fn chat(&self) -> &ChatState {
        self.host.state.chat()
    }

    pub fn network_name(&self, id: ConversationId) -> Option<String> {
        Some(self.host.name(self.chat().conversation(id)?.network))
    }

    pub fn selected(&self) -> Option<ConversationId> {
        self.host.state.selected_channel().map(|row| row.id)
    }

    /// Request a page before the earliest known message in a joined channel.
    /// Returns false if paging is unavailable, already pending or exhausted.
    /// Continue polling or draining for the result. Read the updated log by ID.
    pub fn request_older_history(&mut self, id: ConversationId) -> Result<bool, super::Failure> {
        let host = &mut self.host;
        cayenchat_runtime::host::older_history(&mut host.state, &host.ids, &host.sessions, id)
            .map_err(|_| super::Failure::Send)
    }

    pub fn unread(&self, id: ConversationId) -> bool {
        self.host.state.is_unread(id)
    }

    pub fn highlighted(&self, id: ConversationId) -> bool {
        self.host.state.is_highlighted(id)
    }

    pub fn select(&mut self, id: ConversationId) -> Result<(), InputError> {
        self.chat()
            .conversation(id)
            .ok_or(InputError::UnknownConversation)?;
        self.host.state.dispatch(Command::SelectChannel(id));
        Ok(())
    }

    pub fn next_unread(&mut self) -> Result<(), String> {
        self.host.state.dispatch(Command::NextUnreadChannel);
        Ok(())
    }

    /// Keep the current selection when a pending JOIN is confirmed. An
    /// editor calls this on input, before it next polls, so a draft keeps
    /// its destination.
    pub fn hold_selection(&mut self) {
        for &network in self.host.sessions.keys() {
            self.host
                .state
                .set_join_switch_in(ViewId::PRIMARY, network, None);
        }
    }

    pub fn recall(&mut self, previous: bool, draft: &str) -> Option<String> {
        let scope = match self.host.state.selection() {
            Selection::Channel(id) => u64::from(id.0),
            Selection::Server(id) => (1 << 32) | u64::from(id.0),
            Selection::None => return None,
        };
        if previous {
            self.history.previous(scope, draft)
        } else {
            self.history.next(scope, draft)
        }
    }

    /// Use the history policy to decide whether a draft needs masking.
    pub fn sensitive(&self, text: &str) -> bool {
        cayenchat_runtime::input_history::is_sensitive(text, self.host.private_peer())
    }

    /// A confirmed paste remains literal even if it looks like a command.
    pub fn paste(&mut self, id: ConversationId, text: &str) -> Result<(), InputError> {
        let host = &self.host;
        let row = host
            .state
            .conversation(id)
            .ok_or(InputError::UnknownConversation)?;
        let peer = host.ids.peer_name(row.network, id);
        if cayenchat_runtime::input_history::is_sensitive(text, peer) {
            return Err(InputError::Sensitive);
        }
        send::paste(
            &host.state,
            &host.ids,
            |network| host.sessions.get(&network)?.irc.as_ref(),
            row.network,
            id,
            &[text.to_owned()],
            false,
        )?;
        Ok(())
    }

    /// Return local feedback separately from the server's message stream.
    pub fn submit(&mut self, text: &str) -> Result<Option<&'static str>, InputError> {
        let host = &mut self.host;
        let result = send::typed(
            &mut host.state,
            ViewId::PRIMARY,
            &host.ids,
            |network| host.sessions.get(&network)?.irc.as_ref(),
            text,
            false,
            None,
        )?;
        let (select, sent) = match result {
            send::Outcome::Help(_) => {
                return Ok(Some(
                    "/join #channel   /msg nick text   /me action   /notice nick text",
                ));
            }
            send::Outcome::Charset(_) => {
                return Ok(Some("Change the channel encoding in the desktop settings."));
            }
            send::Outcome::Join(network, channels, selection) => {
                let session = host.sessions.get_mut(&network).ok_or(SendError::Offline)?;
                let rule = host.state.name_rule(network);
                let keyed: Vec<_> = channels.into_iter().map(|name| (name, ())).collect();
                let sent = send::join_channels(
                    &mut host.state,
                    ViewId::PRIMARY,
                    network,
                    selection.request_id,
                    &keyed,
                    |name, ()| {
                        let key = session
                            .active_config
                            .as_ref()
                            .and_then(|c| c.channel_keys.get(name));
                        session
                            .irc
                            .as_ref()
                            .ok_or("Not connected")?
                            .join_channel(name, key.map(String::as_str))?;
                        session.track_key_join(KeyJoin::untyped(name, false));
                        if let Some(client) = &mut host.interactive {
                            client.clear_key(network, name, rule);
                        }
                        Ok(())
                    },
                );
                (selection.select, sent)
            }
            send::Outcome::Sent {
                network,
                joins,
                select,
            } => {
                if let Some(session) = host.sessions.get_mut(&network) {
                    for name in joins {
                        session.track_key_join(KeyJoin::untyped(name, false));
                        if let Some(client) = &mut host.interactive {
                            client.clear_key(network, name, host.state.name_rule(network));
                        }
                    }
                }
                (select, Ok(()))
            }
        };
        if sent.is_ok() {
            self.history.record(text, host.private_peer());
        }
        if let Some(id) = select {
            host.state.dispatch(Command::SelectChannel(id));
        }
        sent.map_err(SendError::Irc)?;
        Ok(None)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.host.quit();
    }
}

impl Host {
    fn private_peer(&self) -> Option<&str> {
        let row = self
            .state
            .selected_channel()
            .filter(|row| row.is_private())?;
        self.ids.peer_name(row.network, row.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_storage::{CredentialBackendKind, credentials::MemoryBackend};
    use std::{sync::Arc, task::Wake};

    #[tokio::test]
    async fn borrowed_chat_matches_the_selected_stream_and_retains_other_details() {
        use cayenchat_app::stream::{ChatStateSync, Scope};
        use cayenchat_model::Member;
        use cayenchat_storage::ServerProfile;

        let mut settings = Settings::default();
        settings.servers.push(ServerProfile {
            id: "test".into(),
            host: "localhost".into(),
            connect_on_startup: false,
            ..Default::default()
        });
        let store = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            settings.credential_backend,
        )));
        let mut client = Client::open(settings, &store).unwrap();
        let net = client.chat().networks()[0].id;
        let state = &mut client.host.state;
        state.joined_channel(net, "#a");
        state.joined_channel(net, "#b");
        let a = state.channel_id(net, "#a").unwrap();
        let b = state.channel_id(net, "#b").unwrap();
        for i in 0..110 {
            state.append_conversation_activity(a, i.to_string());
        }
        client.select(a).unwrap();
        let sub = client
            .host
            .state
            .subscribe(&Scope {
                detail: vec![a],
                lines: 100,
                ..Default::default()
            })
            .unwrap();
        let mut sync = ChatStateSync::default();
        let mut remote = ChatState::default();
        for live in [false, true] {
            if live {
                client
                    .host
                    .state
                    .set_members(net, "#a", vec![Member::plain("alice")]);
                client
                    .host
                    .state
                    .append_conversation_activity(a, "live".into());
            }
            loop {
                let items = client.host.state.poll_subscription(sub, 256).unwrap();
                if items.is_empty() {
                    break;
                }
                for item in items {
                    sync.feed(&mut remote, sub, item);
                }
            }
            assert!(sync.is_ready());
            let local = client.chat();
            let rows = |chat: &ChatState| {
                chat.conversations()
                    .iter()
                    .map(|c| {
                        (
                            c.id,
                            c.network,
                            c.name.clone(),
                            chat.is_active_channel(c.id),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(rows(local), rows(&remote));
            assert_eq!(local.members(a), remote.members(a));
            let tail = |chat: &ChatState| {
                chat.lines(a)
                    .unwrap()
                    .iter()
                    .rev()
                    .take(100)
                    .map(|m| (m.sequence, m.sender.clone(), m.text.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(tail(local), tail(&remote));
        }
        client.select(b).unwrap();
        assert_eq!(client.selected(), Some(b));
        assert_eq!(client.chat().lines(a).unwrap().len(), 111);
        assert!(remote.lines(b).is_none());
    }

    #[tokio::test]
    async fn an_idle_client_wakes_and_drains_a_burst_without_a_timer() {
        struct Window(tokio::sync::Notify);
        impl Wake for Window {
            fn wake(self: Arc<Self>) {
                self.0.notify_one();
            }
        }
        let window = Arc::new(Window(tokio::sync::Notify::new()));
        let wake = Waker::from(window.clone());
        let store = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        let mut client = Client::open(Settings::default(), &store).unwrap();
        assert!(!client.drain(&wake).unwrap());
        for n in [17, 1] {
            for _ in 0..n {
                client.host.messages.try_send(Message::LogNotice).unwrap();
            }
            let mut batches = 0;
            while !client.inbox.is_empty() {
                tokio::time::timeout(Duration::from_secs(1), window.0.notified())
                    .await
                    .unwrap();
                assert!(client.drain(&wake).unwrap());
                batches += 1;
            }
            assert_eq!(batches, if n == 17 { 2 } else { 1 });
        }
    }
}
