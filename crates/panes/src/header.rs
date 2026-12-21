// SPDX-License-Identifier: GPL-3.0-only
//! Conversation information for a native window title or an inline header.

use cayenchat_app::{ChatState, ConnectionStatus, Selection};
use cayenchat_model::{Conversation, Network, display};
use gpui::{Pixels, Rgba, SharedString, div, prelude::*};

pub struct ConversationHeader<'a> {
    network: Option<&'a Network>,
    conversation: Option<&'a Conversation>,
    status: Option<&'a ConnectionStatus>,
}

impl<'a> ConversationHeader<'a> {
    pub fn new(chat: &'a ChatState, selection: Selection) -> Self {
        let conversation = match selection {
            Selection::Channel(id) => chat.conversation(id),
            _ => None,
        };
        let network = match selection {
            Selection::Server(id) => Some(id),
            _ => conversation.map(|c| c.network),
        }
        .and_then(|id| chat.networks().iter().find(|n| n.id == id));
        Self {
            conversation,
            network,
            status: network.and_then(|n| chat.status(n.id)),
        }
    }

    fn topic(&self) -> String {
        self.conversation
            .map(|c| display::strip_formatting(&c.topic))
            .unwrap_or_default()
    }

    /// The host supplies profile aliases and localized text and still applies
    /// its OS title gate when it hands the result to the window system.
    pub fn window_title(
        &self,
        app: &str,
        network_label: impl FnOnce(&Network) -> String,
        disconnected: impl FnOnce() -> String,
    ) -> String {
        let Some(network) = self.network else {
            return app.into();
        };
        // Without a connection the server and channel names would suggest
        // something that can be switched to, so show the state instead.
        if matches!(self.status, None | Some(ConnectionStatus::Disconnected(_))) {
            return format!("{} — {app}", disconnected());
        }
        let network_name = network_label(network);
        match self.conversation {
            Some(channel) => {
                // A channel shows how many members it has, once the roster is known.
                let name = if channel.is_private() || channel.members.is_empty() {
                    channel.name.clone()
                } else {
                    format!("{} ({})", channel.name, channel.members.len())
                };
                let name = display::neutralize_bidi_owned(name);
                // Known, non-empty modes come first; unknown ones are left out.
                let name = match channel.mode_label.as_deref() {
                    Some(label) if !label.is_empty() => format!("[{label}] {name}"),
                    _ => name,
                };
                let topic = self.topic();
                let topic = topic.split_whitespace().collect::<Vec<_>>().join(" ");
                if topic.is_empty() {
                    format!("{name} @ {network_name} — {app}")
                } else {
                    format!("{name} @ {network_name}: {topic} — {app}")
                }
            }
            None => format!("{network_name} — {app}"),
        }
    }

    fn inline_name(&self) -> String {
        self.conversation.map_or_else(
            || "No conversation".to_owned(),
            |conversation| {
                format!(
                    "{} / {}",
                    display::shown_line(self.network_name(), Some(1024)),
                    display::shown_line(&conversation.name, Some(1024))
                )
            },
        )
    }

    pub fn network_name(&self) -> &'a str {
        self.network.map_or("Network", |n| n.name.as_str())
    }

    pub fn status_text(&self) -> &'static str {
        match self.status {
            Some(ConnectionStatus::Connecting) => "Connecting",
            Some(ConnectionStatus::SigningIn) => "Signing in",
            Some(ConnectionStatus::Online) => "Connected",
            Some(ConnectionStatus::Disconnected(_)) => "Disconnected",
            None => "Unavailable",
        }
    }
}

pub enum Notice {
    Info(SharedString),
    Error(SharedString),
}

pub struct InlineHeader<'a> {
    pub info: ConversationHeader<'a>,
    pub muted: Rgba,
    pub max_height: Pixels,
    pub notices: Vec<Notice>,
}

impl InlineHeader<'_> {
    pub(crate) fn draw(self, border: Rgba) -> impl IntoElement + use<> {
        let topic = display::shown_line(&self.info.topic(), Some(1024));
        div()
            .id("header")
            .flex_none()
            .max_h(self.max_height)
            .overflow_y_scroll()
            .px_2()
            .border_b_1()
            .border_color(border)
            .child(self.info.inline_name())
            .child(
                div()
                    .text_sm()
                    .text_color(self.muted)
                    .child(self.info.status_text()),
            )
            .when(!topic.is_empty(), |view| {
                view.child(div().text_sm().whitespace_normal().child(topic))
            })
            .children(self.notices.into_iter().map(|notice| match notice {
                Notice::Info(text) => div().text_sm().whitespace_normal().child(text),
                Notice::Error(text) => div().child(text),
            }))
    }
}
