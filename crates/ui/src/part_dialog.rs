// SPDX-License-Identifier: GPL-3.0-only
//! The "Leave #channel?" question of a double click on a joined channel row
//! (#451), drawn in the chat window.
//!
//! Like the quit question, the keyboard focus starts on Cancel, so Enter,
//! Space and Escape cancel; leaving needs a click, Enter in the reason field,
//! or Tab to the confirm button and Enter. The reason field starts empty and
//! shows the server's configured part message as its placeholder; an empty
//! field leaves with that default, and a typed reason is used for this one
//! PART only.

use crate::localization::Key;
use std::time::{Duration, Instant};

use cayenchat_model::{ConversationId, NetworkId, display::neutralize_bidi};
use gpui::{prelude::*, *};

use crate::{
    ChatWindow, FocusNextField, FocusPreviousField, button_order, dialog, input::TextInput,
    notices, theme,
};

const BOX_WIDTH: Pixels = px(340.);
/// Longest wait for the server's answer to a PART before the row can be
/// double-clicked again.
const PENDING_PART: Duration = Duration::from_secs(10);
/// Most channels remembered as being left, so the map stays bounded.
const PENDING_PARTS_LIMIT: usize = 32;

pub(crate) struct PartPrompt {
    network: NetworkId,
    conversation: ConversationId,
    pub(crate) channel: String,
    server: String,
    pub(crate) input: Entity<TextInput>,
    cancel: FocusHandle,
    confirm: FocusHandle,
    dont_ask_box: FocusHandle,
    pub(crate) dont_ask: bool,
    previous: Option<FocusHandle>,
    focus_pending: bool,
    pub(crate) error: Option<String>,
}

impl PartPrompt {
    pub(crate) fn network(&self) -> NetworkId {
        self.network
    }
}

/// Channels with a PART sent and no answer yet, by case-folded name.
pub(crate) fn expire_pending(parts: &mut std::collections::HashMap<String, Instant>) {
    parts.retain(|_, sent| sent.elapsed() < PENDING_PART);
}

impl ChatWindow {
    /// A double click on a channel row: joins a channel we are not in, asks
    /// before leaving one we are in. Does nothing for a private conversation,
    /// a server that is not registered, or a JOIN/PART still unanswered.
    pub(crate) fn activate_channel_row(
        &mut self,
        id: ConversationId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation) = self.state.read(cx).conversation(id) else {
            return;
        };
        if conversation.is_private() || self.part_prompt.is_some() {
            return;
        }
        let (network, name) = (conversation.network, conversation.name.clone());
        if self.registered_connection(network, cx).is_err() {
            return;
        }
        let folded = self.state.read(cx).name_rule(network).fold(&name);
        let Some(session) = self.sessions.get_mut(&network) else {
            return;
        };
        expire_pending(&mut session.pending_parts);
        if session.pending_parts.contains_key(&folded) {
            return;
        }
        if self.state.read(cx).is_active_channel(id) {
            if self.confirm_channel_dblclick_part {
                self.open_part_prompt(id, window, cx);
            } else if let Err(error) = self.send_part_for(network, id, None, cx) {
                self.raise_error(Some(network), error, notices::Origin::User, cx);
            }
        } else if !self.state.read(cx).join_expected(network, &name) {
            let result = self.join_channel_id(network, id, cx);
            if let Err(error) = result {
                self.raise_error(Some(network), error, notices::Origin::User, cx);
            }
        }
    }

    /// Whether the question's reason field has the keyboard focus.
    pub(crate) fn part_prompt_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.part_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.input.focus_handle(cx).is_focused(window))
    }

    fn open_part_prompt(
        &mut self,
        id: ConversationId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation) = self.state.read(cx).conversation(id) else {
            return;
        };
        let network = conversation.network;
        let channel = self
            .conversation_ids
            .send_channel_name(network, id)
            .unwrap_or(&conversation.name)
            .to_owned();
        let server = self
            .state
            .read(cx)
            .networks()
            .iter()
            .find(|candidate| candidate.id == network)
            .map(|network| self.network_label(network))
            .unwrap_or_default();
        // What an empty field sends: the part message of the connection.
        let configured = self
            .sessions
            .get(&network)
            .and_then(|session| session.active_config.as_ref())
            .map(|config| config.part_message.trim())
            .filter(|message| !message.is_empty());
        let placeholder = configured.map_or_else(
            || self.i18n.text(Key::PartMessagePlaceholder),
            |message| neutralize_bidi(message).into_owned(),
        );
        let input = cx.new(|cx| TextInput::new_field(&placeholder, "", false, cx));
        self.server_menu = None;
        self.close_member_menu(cx);
        self.channel_menu = None;
        self.log_menu = None;
        self.part_prompt = Some(PartPrompt {
            network,
            conversation: id,
            channel,
            server,
            input,
            cancel: cx.focus_handle().tab_stop(true),
            confirm: cx.focus_handle().tab_stop(true),
            dont_ask_box: cx.focus_handle().tab_stop(true),
            dont_ask: false,
            previous: window.focused(cx),
            focus_pending: true,
            error: None,
        });
        cx.notify();
    }

    /// Closes the question without leaving, putting the focus back.
    pub(crate) fn close_part_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = self.part_prompt.take()
            && let Some(handle) = prompt.previous
        {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Sends the PART the question was about. An empty reason leaves with the
    /// connection's default; a typed one is checked like `/part` and used for
    /// this PART only. A failure keeps the question open with the reason.
    pub(crate) fn confirm_part_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.part_prompt.as_ref() else {
            return;
        };
        if prompt.input.read(cx).is_composing() {
            return;
        }
        let (network, id) = (prompt.network, prompt.conversation);
        let reason = prompt.input.read(cx).text().trim().to_owned();
        // The channel may have been left or the server lost while it was open.
        if !self.state.read(cx).is_active_channel(id) {
            self.close_part_prompt(window, cx);
            return;
        }
        let dont_ask = prompt.dont_ask;
        match self.send_part_for(
            network,
            id,
            (!reason.is_empty()).then_some(reason.as_str()),
            cx,
        ) {
            Ok(()) => {
                self.prompt_feedback = None;
                self.close_part_prompt(window, cx);
                if dont_ask {
                    self.confirm_channel_dblclick_part = false;
                    self.save_view_setting(
                        |settings| settings.confirm_channel_dblclick_part = false,
                        cx,
                    );
                }
            }
            Err(error) => {
                if let Some(prompt) = self.part_prompt.as_mut() {
                    prompt.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    /// Sends a PART (`None`: the connection's part message) and marks the
    /// channel as being left until the server answers.
    pub(crate) fn send_part(
        &mut self,
        network: NetworkId,
        channel: &str,
        reason: Option<&str>,
        cx: &App,
    ) -> Result<(), String> {
        self.registered_connection(network, cx)
            .and_then(|connection| connection.part_channel(channel, reason))?;
        let folded = self.state.read(cx).name_rule(network).fold(channel);
        if let Some(session) = self.sessions.get_mut(&network) {
            expire_pending(&mut session.pending_parts);
            if session.pending_parts.len() >= PENDING_PARTS_LIMIT {
                session.pending_parts.clear();
            }
            session.pending_parts.insert(folded, Instant::now());
        }
        Ok(())
    }

    pub(crate) fn send_part_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        reason: Option<&str>,
        cx: &App,
    ) -> Result<(), String> {
        let channel = self
            .conversation_ids
            .send_channel_name(network, id)
            .ok_or_else(|| self.i18n.text(Key::WaitJoin))?
            .to_owned();
        self.send_part(network, &channel, reason, cx)
    }

    pub(crate) fn toggle_part_dont_ask(&mut self, cx: &mut Context<Self>) {
        if let Some(prompt) = self.part_prompt.as_mut() {
            prompt.dont_ask = !prompt.dont_ask;
            cx.notify();
        }
    }

    /// Tab / Shift+Tab: only the field, the checkbox and the two buttons are
    /// reachable.
    fn step_part_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.part_prompt.as_ref() else {
            return;
        };
        let order = [
            prompt.input.focus_handle(cx),
            prompt.dont_ask_box.clone(),
            prompt.cancel.clone(),
            prompt.confirm.clone(),
        ];
        let step = if forward { 1 } else { order.len() - 1 };
        let at = order.iter().position(|handle| handle.is_focused(window));
        window.focus(&order[at.map_or(0, |at| (at + step) % order.len())], cx);
    }

    pub(crate) fn render_part_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.part_prompt.as_mut()?;
        if prompt.focus_pending {
            prompt.focus_pending = false;
            window.focus(&prompt.cancel, cx);
        }
        let theme = theme::current(cx);
        let prompt = self.part_prompt.as_ref()?;
        let title = self
            .i18n
            .part_dialog_title(&neutralize_bidi(&prompt.channel));
        let server = self
            .i18n
            .part_dialog_server(&neutralize_bidi(&prompt.server));
        let box_width = dialog::box_width(BOX_WIDTH, window);
        let confirm = dialog::confirm_button(
            "part-dialog-confirm",
            self.i18n.text(Key::PartDialogConfirm),
            &prompt.confirm,
            &theme,
            |this, window, cx| this.confirm_part_prompt(window, cx),
            cx,
        );
        let cancel = dialog::cancel_button(
            "part-dialog-cancel",
            self.i18n.text(Key::Cancel),
            &prompt.cancel,
            &theme,
            |this, window, cx| this.close_part_prompt(window, cx),
            cx,
        );
        let dont_ask = dialog::check_row(
            "part-dialog-dont-ask",
            self.i18n.text(Key::DontAskAgain),
            prompt.dont_ask,
            &prompt.dont_ask_box,
            &theme,
            |this, _, cx| this.toggle_part_dont_ask(cx),
            cx,
        );
        Some(
            dialog::overlay("part-dialog", &theme)
                // Only the keys handled here are consumed; typing reaches the field.
                .key_context("PartDialog")
                .on_action(cx.listener(|this, _: &FocusNextField, window, cx| {
                    this.step_part_focus(true, window, cx);
                }))
                .on_action(cx.listener(|this, _: &FocusPreviousField, window, cx| {
                    this.step_part_focus(false, window, cx);
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_part_prompt(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    dialog::dialog_box(&theme)
                        .debug_selector(|| "part-dialog-box".into())
                        .w(box_width)
                        .child(div().font_weight(FontWeight::BOLD).child(title))
                        .child(div().child(server))
                        .child(div().child(self.i18n.text(Key::PartDialogReason)))
                        .child(prompt.input.clone())
                        .child(dont_ask)
                        .when_some(prompt.error.clone(), |d, error| {
                            d.child(div().text_color(theme.warning).child(error))
                        })
                        .child(
                            button_order::row(div().flex().gap_2())
                                .child(confirm)
                                .child(cancel),
                        ),
                )
                .into_any_element(),
        )
    }
}
