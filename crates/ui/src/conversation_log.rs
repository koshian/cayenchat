// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in conversation logs written to files (`cayenchat_storage::chatlog`):
//! the settings that switch them on. Which events become lines is decided by
//! `cayenchat_runtime::logs`.

use crate::{file_dialog, localization::Key};

use cayenchat_model::NetworkId;
pub(crate) use cayenchat_runtime::logs::{ConversationLogs, LogSource, Notice};
use cayenchat_storage::ConversationLog;
use gpui::{prelude::*, *};

use crate::{ChatWindow, SettingsWindow, settings_theme};

/// A test never writes to the user's own logs: the writer thread of a test
/// that finds them locked by another also wakes GPUI's test scheduler, which
/// fails the test (#2004).
#[cfg(test)]
pub(crate) fn assert_own_test_directory(options: &ConversationLog) {
    assert!(
        !options.enabled() || options.directory.is_some(),
        "a test that logs conversations must set the log directory"
    );
}

impl ChatWindow {
    /// Follows the saved settings.
    pub(crate) fn apply_conversation_log(&mut self, options: &ConversationLog) {
        #[cfg(test)]
        assert_own_test_directory(options);
        self.conversation_logs.apply(options);
    }

    /// Tells every server tab about a logger that failed or is locked out,
    /// once.
    pub(crate) fn announce_conversation_log(&mut self, cx: &mut App) {
        let Some(notice) = self.conversation_logs.notice() else {
            return;
        };
        let line = match notice {
            Notice::Failed(error) => self.i18n.conversation_log_failed(&error),
            Notice::Locked => self.i18n.text(Key::ConversationLogLocked),
        };
        let networks: Vec<_> = self.sessions.keys().copied().collect();
        for network in networks {
            self.state
                .as_mut(cx)
                .append_server_message(network, line.clone());
        }
    }

    /// Our own quit from every channel we are in, with `reason` (the QUIT
    /// text we sent, or why the connection ended). Call it before the
    /// connection state is reset, while the channels still count as joined.
    pub(crate) fn log_own_quit(&mut self, network: NetworkId, reason: &str, cx: &App) {
        let source = LogSource {
            ids: &self.conversation_ids,
            state: self.state.read(cx),
            servers: &self.saved.servers,
            profile_id: self
                .sessions
                .get(&network)
                .map(|session| session.profile_id.as_str()),
        };
        self.conversation_logs
            .log_own_quit(&source, network, reason);
    }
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
