// SPDX-License-Identifier: MPL-2.0
//! A single interactive view of the in-process host. No HTTP listener.

use super::{Host, Message, SavedSettings, connect::Interactive};
use cayenchat_app::{
    ChatState, Command, Selection, ViewId,
    stream::{ChatStateSync, Scope, SubscriptionId},
};
use cayenchat_model::ConversationId;
use cayenchat_runtime::{KeyJoin, input_history::InputHistory, mentions, send};
use cayenchat_storage::{CredentialStore, Settings};
use std::{
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::sync::mpsc;

pub struct Client {
    pub(super) host: Host,
    inbox: mpsc::Receiver<Message>,
    history: InputHistory,
    chat: ChatState,
    sync: ChatStateSync,
    subscription: Option<SubscriptionId>,
    detail: Option<ConversationId>,
}

impl Client {
    /// Call inside a Tokio runtime. Only profiles marked for startup connect.
    ///
    /// Their saved credentials are read here, on the calling thread, and the
    /// store is not read again: load `settings` just before this call, and
    /// open a new client to use later changes to either. Other profiles never
    /// use saved credentials; answer their password requests. One that needs
    /// a SASL private key cannot connect.
    ///
    /// `saved` reads again where `settings` came from (see [`SavedSettings`]);
    /// a caller whose settings nothing else changes returns a copy of them. A
    /// startup profile moved there meanwhile does not connect.
    pub fn open(
        settings: Settings,
        store: &CredentialStore,
        saved: SavedSettings,
    ) -> Result<Self, String> {
        let (messages, inbox) = mpsc::channel(64);
        let mut host = Host::new(settings, messages);
        host.interactive = Some(Interactive::new(&host.settings, store, saved));
        host.notifications = mentions::notification_rules(&host.settings.notifications);
        host.state.set_view_in_front(ViewId::PRIMARY, true);
        host.connect_startup(store, saved);
        let mut client = Self {
            host,
            inbox,
            history: InputHistory::default(),
            chat: ChatState::default(),
            sync: ChatStateSync::default(),
            subscription: None,
            detail: None,
        };
        client.refresh()?;
        Ok(client)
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
        self.refresh()?;
        Ok(true)
    }

    pub(super) fn refresh(&mut self) -> Result<(), String> {
        let selected = self.selected();
        let state = &mut self.host.state;
        // A new selection changes the detail scope. Replace a lagged
        // subscription once, never spin on an incomplete snapshot.
        for _ in 0..2 {
            if self.subscription.is_none() || selected != self.detail || self.sync.needs_resync() {
                if let Some(id) = self.subscription.take() {
                    state.unsubscribe(id);
                }
                self.detail = selected;
                self.subscription = state.subscribe(&Scope {
                    detail: selected.into_iter().collect(),
                    lines: 100,
                    ..Default::default()
                });
            }
            let id = self.subscription.ok_or("No subscription available")?;
            loop {
                let Some(items) = state.poll_subscription(id, 256) else {
                    self.sync.ended(id);
                    break;
                };
                if items.is_empty() {
                    break;
                }
                for item in items {
                    self.sync.feed(&mut self.chat, id, item);
                }
            }
            if self.sync.is_ready() {
                return Ok(());
            }
            self.sync.ended(id);
            self.subscription = None;
            state.unsubscribe(id);
        }
        Err("Could not synchronize the chat view".into())
    }

    /// Most recent asynchronous error in the batch, for the status line.
    pub fn take_failure(&mut self) -> Option<&'static str> {
        self.take_problem().map(|(_, problem)| problem.message())
    }

    pub fn chat(&self) -> &ChatState {
        &self.chat
    }

    pub fn network_name(&self, id: ConversationId) -> Option<String> {
        Some(self.host.name(self.chat.conversation(id)?.network))
    }

    pub fn selected(&self) -> Option<ConversationId> {
        self.host.state.selected_channel().map(|row| row.id)
    }

    pub fn unread(&self, id: ConversationId) -> bool {
        self.host.state.is_unread(id)
    }

    pub fn highlighted(&self, id: ConversationId) -> bool {
        self.host.state.is_highlighted(id)
    }

    pub fn select(&mut self, id: ConversationId) -> Result<(), String> {
        self.chat.conversation(id).ok_or("Unknown conversation")?;
        self.host.state.dispatch(Command::SelectChannel(id));
        self.refresh()
    }

    pub fn next_unread(&mut self) -> Result<(), String> {
        self.host.state.dispatch(Command::NextUnreadChannel);
        self.refresh()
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
    pub fn paste(&mut self, id: ConversationId, text: &str) -> Result<(), String> {
        let host = &self.host;
        let row = host.state.conversation(id).ok_or("Unknown conversation")?;
        let peer = host.ids.peer_name(row.network, id);
        if cayenchat_runtime::input_history::is_sensitive(text, peer) {
            return Err("Refusing to paste possible credentials as chat text".into());
        }
        send::paste(
            &host.state,
            &host.ids,
            |network| host.sessions.get(&network)?.irc.as_ref(),
            row.network,
            id,
            &[text.to_owned()],
            false,
        )
        .map_err(send_error)
    }

    /// Return local feedback separately from the server's message stream.
    pub fn submit(&mut self, text: &str) -> Result<Option<&'static str>, String> {
        let host = &mut self.host;
        let result = send::typed(
            &mut host.state,
            ViewId::PRIMARY,
            &host.ids,
            |network| host.sessions.get(&network)?.irc.as_ref(),
            text,
            false,
            None,
        )
        .map_err(send_error)?;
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
                let session = host.sessions.get_mut(&network).ok_or("Not connected")?;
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
        self.refresh()?;
        sent?;
        Ok(None)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(id) = self.subscription.take() {
            self.host.state.unsubscribe(id);
        }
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

fn send_error(error: send::Error) -> String {
    match error {
        send::Error::Offline => "Not connected".to_string(),
        send::Error::Registering => "Waiting for registration".into(),
        send::Error::NotJoined => "Waiting for JOIN".into(),
        send::Error::NoTarget => "Select a conversation".into(),
        send::Error::Irc(reason) => reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Failure;
    use cayenchat_storage::{
        CredentialBackendKind, Secret, ServerProfile, credentials::MemoryBackend,
    };
    use std::{sync::Arc, task::Wake};

    /// Another client moved the second server and saved its new password
    /// while the first one's was being read (#1870).
    #[tokio::test]
    async fn a_server_moved_while_credentials_are_read_is_not_sent_the_new_password() {
        let server = |id: &str| ServerProfile {
            id: id.into(),
            host: "127.0.0.1".into(),
            port: 9,
            use_tls: false,
            allow_plaintext_pass: true,
            nickname: "me".into(),
            username: "me".into(),
            connect_on_startup: true,
            server_saved: true,
            ..ServerProfile::default()
        };
        let mut settings = Settings::default();
        settings.servers = vec![server("first"), server("second")];
        let store = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        for profile in &settings.servers {
            store
                .set(&profile.server_password_key(), &Secret::new("for-b"))
                .unwrap();
        }
        let mut moved = settings.clone();
        moved.servers[1].host = "moved.example".into();

        let mut client = Client::open(settings, &store, &|| Ok(Some(moved.clone()))).unwrap();

        let networks = client.chat().networks();
        let (first, second) = (networks[0].id, networks[1].id);
        assert!(client.host.sessions[&first].used());
        assert!(!client.host.sessions[&second].used());
        assert_eq!(client.take_problem(), Some((second, Failure::Settings)));
        assert!(client.password_request(second).is_none(), "nothing to type");
        client.connect(second).unwrap();
        assert!(!client.host.sessions[&second].used());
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
        let mut client = Client::open(Settings::default(), &store, &|| {
            Ok(Some(Settings::default()))
        })
        .unwrap();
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
