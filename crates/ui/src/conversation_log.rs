// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in conversation logs written to files (`cayenchat_storage::chatlog`):
//! which events become lines, and the settings that switch them on.
//!
//! Only what is sent and received now is logged. Replayed history, the
//! server log, failed sends and CTCP other than ACTION never are.

use crate::{file_dialog, localization::Key};
use std::time::SystemTime;

use cayenchat_app::Kind as MessageKind;
use cayenchat_irc_core::text::strip_formatting;
use cayenchat_model::{ConversationId, NetworkId};
#[cfg(test)]
use cayenchat_runtime::logs::received_time;
pub(crate) use cayenchat_runtime::logs::{ConversationLogs, Notice};
use cayenchat_storage::{
    ConversationLog,
    chatlog::{Kind, Record, Scope},
};
use gpui::{prelude::*, *};

use crate::{ChatWindow, SettingsWindow, settings_theme};

impl ChatWindow {
    /// Follows the saved settings.
    pub(crate) fn apply_conversation_log(&mut self, options: &ConversationLog) {
        self.conversation_logs.apply(options);
    }

    /// Tells every server tab about a logger that failed or is locked out,
    /// once.
    pub(crate) fn announce_conversation_log(&mut self) {
        let Some(notice) = self.conversation_logs.notice() else {
            return;
        };
        let line = match notice {
            Notice::Failed(error) => self.i18n.conversation_log_failed(&error),
            Notice::Locked => self.i18n.text(Key::ConversationLogLocked),
        };
        let networks: Vec<_> = self.sessions.keys().copied().collect();
        for network in networks {
            self.state.append_server_message(network, line.clone());
        }
    }

    fn log_network_name(&self, network: NetworkId) -> Option<String> {
        let session = self.sessions.get(&network)?;
        network_directory(
            &self.saved.servers,
            self.saved.profile(&session.profile_id)?,
        )
    }

    /// The record for one line, or `None` when that kind of conversation
    /// is not logged. Channel records use `channel_id`; private records use
    /// `conversation`. `text` still has IRC formatting.
    #[allow(clippy::too_many_arguments)]
    fn log_record(
        &self,
        network: NetworkId,
        scope: Scope,
        conversation: &str,
        channel_id: Option<ConversationId>,
        kind: Kind,
        nick: &str,
        text: &str,
        time: Option<SystemTime>,
    ) -> Option<Record> {
        if !self.conversation_logs.wants(scope) {
            return None;
        }
        let conversation = match scope {
            Scope::Channel => self
                .conversation_ids
                .resume_name(network, channel_id?)?
                .to_ascii_lowercase(),
            Scope::Private => {
                cayenchat_irc_core::text::nickname_key(self.state.name_rule(network), conversation)
            }
        };
        Some(Record {
            time: time.unwrap_or_else(SystemTime::now),
            network: self.log_network_name(network)?,
            scope,
            conversation,
            kind,
            nick: nick.to_owned(),
            body: strip_formatting(text),
        })
    }

    /// Writes `record` if its kind of log is on now, whenever it was made.
    fn write_log(&self, record: Option<Record>) {
        if let Some(record) = record {
            self.conversation_logs.log(record);
        }
    }

    /// A line of activity (join, part, nick change…) in a conversation.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn log_event(
        &self,
        network: NetworkId,
        scope: Scope,
        conversation: &str,
        channel_id: Option<ConversationId>,
        kind: Kind,
        nick: &str,
        text: &str,
        time: Option<SystemTime>,
    ) {
        let record = self.log_record(
            network,
            scope,
            conversation,
            channel_id,
            kind,
            nick,
            text,
            time,
        );
        self.write_log(record);
    }

    /// Our own quit from every channel we are in, with `reason` (the QUIT
    /// text we sent, or why the connection ended). Call it before the
    /// connection state is reset, while the channels still count as joined.
    pub(crate) fn log_own_quit(&self, network: NetworkId, reason: &str) {
        if !self.conversation_logs.wants(Scope::Channel) {
            return;
        }
        for line in self.state.own_quit_lines(network, reason) {
            self.write_log_line(network, line);
        }
    }

    /// The record for a message, an ACTION or a NOTICE; `text` is what the
    /// conversation shows (an ACTION's own text). CTCP other than ACTION is
    /// not a message.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn message_record(
        &self,
        network: NetworkId,
        scope: Scope,
        conversation: &str,
        channel_id: Option<ConversationId>,
        sender: &str,
        text: &str,
        kind: MessageKind,
        time: Option<SystemTime>,
    ) -> Option<Record> {
        let kind = match kind {
            MessageKind::Action => Kind::Action,
            _ if text.starts_with('\u{1}') => return None,
            MessageKind::Notice => Kind::Notice,
            MessageKind::Message => Kind::Msg,
        };
        self.log_record(
            network,
            scope,
            conversation,
            channel_id,
            kind,
            sender,
            text,
            time,
        )
    }

    /// The record for a message we sent. `text` is what the conversation
    /// shows; `action` is the text of a CTCP ACTION, which `text` only shows
    /// as `* …`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn own_message_record(
        &self,
        network: NetworkId,
        scope: Scope,
        conversation: &str,
        channel_id: Option<ConversationId>,
        own: &str,
        text: &str,
        notice: bool,
        action: Option<&str>,
    ) -> Option<Record> {
        let (kind, body) = match action {
            Some(action) => (Kind::Action, action),
            None if notice => (Kind::Notice, text),
            None => (Kind::Msg, text),
        };
        self.log_record(
            network,
            scope,
            conversation,
            channel_id,
            kind,
            own,
            body,
            None,
        )
    }

    /// A message received (or relayed) just now.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn log_message(
        &self,
        network: NetworkId,
        scope: Scope,
        conversation: &str,
        channel_id: Option<ConversationId>,
        sender: &str,
        text: &str,
        kind: MessageKind,
        time: Option<SystemTime>,
    ) {
        let record = self.message_record(
            network,
            scope,
            conversation,
            channel_id,
            sender,
            text,
            kind,
            time,
        );
        self.write_log(record);
    }

    /// Our own message that the server will echo: logged when it confirms.
    pub(crate) fn hold_own_message(&mut self, network: NetworkId, local_id: u64, record: Record) {
        self.conversation_logs.hold(network, local_id, record);
    }

    /// The echo came: the held message is logged with the server's time and
    /// text.
    pub(crate) fn release_own_message(
        &mut self,
        network: NetworkId,
        local_id: u64,
        text: Option<&str>,
        action: Option<&str>,
        server_time: Option<SystemTime>,
    ) {
        self.conversation_logs
            .release(network, local_id, text, action, server_time);
    }

    /// The server refused the message, or the connection ended first.
    pub(crate) fn drop_own_message(&mut self, network: NetworkId, local_id: u64) {
        self.conversation_logs.drop_pending(network, local_id);
    }

    pub(crate) fn drop_own_messages(&mut self, network: NetworkId) {
        self.conversation_logs.drop_network(network);
    }

    /// Our own message that needs no echo, written straight away.
    pub(crate) fn write_own_message(&self, record: Option<Record>) {
        self.write_log(record);
    }
}

/// The server's name in the log's path: the display name, else the host.
/// Servers that share it, compared without regard to case (many file systems
/// ignore it), are told apart by the end of their profile ID
/// (generated IDs share their `custom-` start).
fn network_directory(
    servers: &[cayenchat_storage::ServerProfile],
    profile: &cayenchat_storage::ServerProfile,
) -> Option<String> {
    let label = |profile: &cayenchat_storage::ServerProfile| {
        if profile.display_name.is_empty() {
            profile.host.clone()
        } else {
            profile.display_name.clone()
        }
    };
    let name = label(profile);
    let folded = name.to_lowercase();
    let shared = servers
        .iter()
        .any(|other| other.id != profile.id && label(other).to_lowercase() == folded);
    Some(if shared {
        let mut short: Vec<char> = profile.id.chars().rev().take(8).collect();
        short.reverse();
        let short: String = short.into_iter().collect();
        format!("{name} ({short})")
    } else {
        name
    })
}

impl SettingsWindow {
    fn choose_log_directory(&mut self, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.i18n.text(Key::ConversationLogChoosePrompt).into()),
            filter: None,
        };
        file_dialog::choose_paths(self.window, options, cx, |this, paths, _, cx| {
            let Some(path) = paths.and_then(|mut paths| paths.pop()) else {
                return;
            };
            this.settings.values.conversation_log.directory = Some(path);
            this.autosave_now(None, cx);
            cx.notify();
        });
    }

    fn open_log_directory(&mut self, cx: &mut Context<Self>) {
        let Some(directory) = self.settings.values.conversation_log.resolved_directory() else {
            return;
        };
        // The folder is made on demand so that there is something to open.
        // The disk (a network share, say) may be slow, so not on this thread.
        let creating = cx.background_spawn({
            let directory = directory.clone();
            async move { cayenchat_storage::chatlog::create_root(&directory) }
        });
        cx.spawn(async move |this, cx| {
            let result = creating.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => cx.reveal_path(&directory),
                Err(error) => {
                    this.feedback = Some(this.i18n.conversation_log_failed(&error.to_string()));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The folder the conversation logs are written to, for display.
    pub(crate) fn log_directory_text(&self) -> String {
        self.settings
            .values
            .conversation_log
            .resolved_directory()
            .map(|directory| directory.display().to_string())
            .unwrap_or_else(|| self.i18n.text(Key::ConversationLogNoDirectory))
    }

    /// The Open folder and Change… buttons of the conversation log row.
    pub(crate) fn log_directory_buttons(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                settings_theme::button("open-conversation-log", false, cx)
                    .debug_selector(|| "open-conversation-log".into())
                    .child(self.i18n.text(Key::ConversationLogOpen))
                    .on_click(cx.listener(|this, _, _, cx| this.open_log_directory(cx))),
            )
            .child(
                settings_theme::button("choose-conversation-log", false, cx)
                    .debug_selector(|| "choose-conversation-log".into())
                    .child(self.i18n.text(Key::ConversationLogChoose))
                    .on_click(cx.listener(|this, _, _, cx| this.choose_log_directory(cx))),
            )
    }

    /// What is wrong with the conversation log writer, when something is.
    /// Remembers the status it read, so a change of it redraws the page.
    pub(crate) fn log_status_text(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let status = self
            .owner
            .read(cx)
            .ok()
            .and_then(|chat| chat.conversation_logs.status());
        self.log_status_shown = status.clone();
        status.and_then(|status| {
            if let Some(error) = status.failure {
                Some(self.i18n.conversation_log_failed(&error))
            } else if status.locked {
                Some(self.i18n.text(Key::ConversationLogLocked))
            } else if status.dropped > 0 {
                Some(
                    self.i18n
                        .conversation_log_dropped(&status.dropped.to_string()),
                )
            } else {
                None
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use cayenchat_storage::Settings;

    use std::time::{Duration, SystemTime};

    use super::{network_directory, received_time};

    #[test]
    fn servers_differing_only_in_case_get_different_directories() {
        let mut settings = Settings::default();
        settings.add_server("a.example.net").display_name = "Libera".into();
        settings.add_server("b.example.net").display_name = "libera".into();
        settings.add_server("c.example.net").display_name = "Other".into();
        let names: Vec<_> = settings
            .servers
            .iter()
            .filter_map(|profile| network_directory(&settings.servers, profile))
            .collect();
        assert_ne!(
            names[0].to_lowercase(),
            names[1].to_lowercase(),
            "{names:?}"
        );
        assert!(names[0].starts_with("Libera (") && names[1].starts_with("libera ("));
        assert_eq!(names[2], "Other");
    }

    #[test]
    fn server_time_is_believed_within_a_day() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let hour = Duration::from_secs(3600);
        let day = Duration::from_secs(48 * 3600);
        assert_eq!(received_time(Some(now + hour), now), now + hour);
        assert_eq!(received_time(Some(now - hour), now), now - hour);
        assert_eq!(received_time(Some(now + day), now), now);
        assert_eq!(received_time(Some(now - day), now), now);
        assert_eq!(received_time(None, now), now);
    }

    #[test]
    fn servers_added_with_the_same_name_get_different_directories() {
        let mut settings = Settings::default();
        for _ in 0..2 {
            settings.add_server("irc.example.net").display_name = "SameNetwork".into();
        }
        let names: Vec<_> = settings
            .servers
            .iter()
            .filter_map(|profile| network_directory(&settings.servers, profile))
            .collect();
        assert_eq!(names.len(), 2);
        assert_ne!(names[0], names[1], "{names:?}");
    }
}
