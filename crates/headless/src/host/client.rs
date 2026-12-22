// SPDX-License-Identifier: MPL-2.0
//! A single interactive view of the in-process host. No HTTP listener.

use super::{Host, Message};
use cayenchat_app::{
    ChatState, Command, Selection, ViewId,
    stream::{ChatStateSync, Scope, SubscriptionId},
};
use cayenchat_model::ConversationId;
use cayenchat_runtime::{input_history::InputHistory, mentions, send};
use cayenchat_storage::{CredentialStore, Settings};
use std::time::Duration;
use tokio::sync::mpsc;

pub struct Client {
    host: Host,
    inbox: mpsc::Receiver<Message>,
    history: InputHistory,
    chat: ChatState,
    sync: ChatStateSync,
    subscription: Option<SubscriptionId>,
    detail: Option<ConversationId>,
}

impl Client {
    /// Call inside a Tokio runtime. Only profiles marked for startup connect.
    pub fn open(settings: Settings, store: &CredentialStore) -> Result<Self, String> {
        let (messages, inbox) = mpsc::channel(64);
        let mut host = Host::new(settings, messages);
        host.interactive = true;
        host.notifications = mentions::notification_rules(&host.settings.notifications);
        host.state.set_view_in_front(ViewId::PRIMARY, true);
        host.connect_startup(store);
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
        self.host.handle(message);
        for _ in 1..16 {
            let Ok(message) = self.inbox.try_recv() else {
                break;
            };
            self.host.handle(message);
        }
        self.host.report_log_notice();
        self.refresh()?;
        Ok(true)
    }

    fn refresh(&mut self) -> Result<(), String> {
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
        self.host.last_failure.take()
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
                let config = host.configs.get(&network);
                let keyed: Vec<_> = channels
                    .into_iter()
                    .map(|name| {
                        let key = config
                            .and_then(|c| c.channel_keys.get(&name))
                            .map(String::as_str);
                        (name, key)
                    })
                    .collect();
                let connection = host.sessions.get(&network).and_then(|s| s.irc.as_ref());
                let sent = send::join_channels(
                    &mut host.state,
                    ViewId::PRIMARY,
                    network,
                    selection.request_id,
                    &keyed,
                    |name, key| connection.ok_or("Not connected")?.join_channel(name, *key),
                );
                (selection.select, sent)
            }
            send::Outcome::Sent { select, .. } => (select, Ok(())),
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
