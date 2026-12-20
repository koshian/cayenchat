// SPDX-License-Identifier: GPL-3.0-only
//! The "Remove #channel?" question of the channel menu's Remove (#1375),
//! drawn in the chat window.
//!
//! Like the part question, the keyboard focus starts on Cancel, so Enter,
//! Space and Escape cancel; removing needs a click, or Tab to the confirm
//! button and Enter. A channel in its server's auto-join list (on or off)
//! also offers to take it out of that list, unticked at first. Confirming
//! leaves a joined channel with the connection's part message, takes the
//! ticked entry out of the list, then removes the channel from the tree, its
//! remembered order and its group. Logs and per-channel settings stay.

use crate::localization::Key;
use cayenchat_model::{ConversationId, NetworkId, display::neutralize_bidi};
use gpui::{prelude::*, *};

use crate::{
    ChatWindow, button_order, channel_settings_dialog::auto_join_listed, dialog, part_dialog,
    settings_file, theme,
};

const BOX_WIDTH: Pixels = px(360.);

pub(crate) struct RemoveChannelPrompt {
    network: NetworkId,
    conversation: ConversationId,
    /// The name the row shows and PART uses (the joined spelling).
    shown: String,
    server: String,
    profile_id: String,
    /// The channel is in the server's auto-join list: the checkbox is shown.
    pub(crate) listed: bool,
    /// Also take it out of the auto-join list.
    pub(crate) drop_auto_join: bool,
    cancel: FocusHandle,
    confirm: FocusHandle,
    auto_join_box: FocusHandle,
    previous: Option<FocusHandle>,
    focus_pending: bool,
    pub(crate) error: Option<String>,
}

impl RemoveChannelPrompt {
    pub(crate) fn network(&self) -> NetworkId {
        self.network
    }
}

impl ChatWindow {
    /// The channel menu's Remove: asks before removing the channel it was
    /// opened on. Private conversations have Close instead.
    pub(crate) fn open_remove_channel_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.channel_menu.take() else {
            return;
        };
        let Some(conversation) = self
            .state
            .read(cx)
            .conversation(menu.conversation)
            .filter(|c| !c.is_private())
        else {
            return;
        };
        let (network, channel) = (conversation.network, conversation.name.clone());
        let shown = self.channel_tree_name(network, menu.conversation, &channel);
        let Some(profile_id) = self
            .sessions
            .get(&network)
            .map(|session| session.profile_id.clone())
        else {
            return;
        };
        let server = self
            .state
            .read(cx)
            .networks()
            .iter()
            .find(|candidate| candidate.id == network)
            .map(|network| self.network_label(network))
            .unwrap_or_default();
        // The file, which the settings window may have changed, else the
        // saved copy, as a channel settings save starts from.
        let loaded = settings_file::load().ok().flatten();
        let settings = loaded
            .as_ref()
            .filter(|settings| settings.profile(&profile_id).is_some())
            .unwrap_or(&self.saved);
        // Entries are this conversation's by the Adapter's match of the
        // configured name, not by comparing them with the registered name.
        let id = menu.conversation;
        let listed = settings.profile(&profile_id).is_some_and(|profile| {
            auto_join_listed(profile, |name| {
                self.conversation_ids
                    .configured_match(self.state.read(cx), network, name)
                    == Some(id)
            })
        });
        self.server_menu = None;
        self.close_member_menu(cx);
        self.log_menu = None;
        self.remove_channel_prompt = Some(RemoveChannelPrompt {
            network,
            conversation: menu.conversation,
            shown,
            server,
            profile_id,
            listed,
            drop_auto_join: false,
            cancel: cx.focus_handle().tab_stop(true),
            confirm: cx.focus_handle().tab_stop(true),
            auto_join_box: cx.focus_handle().tab_stop(true),
            previous: window.focused(cx),
            focus_pending: true,
            error: None,
        });
        cx.notify();
    }

    /// Closes the question without removing, putting the focus back.
    pub(crate) fn close_remove_channel_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prompt) = self.remove_channel_prompt.take()
            && let Some(handle) = prompt.previous
        {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Removes the channel the question was about: PART when joined (not
    /// again while an earlier one is unanswered), the auto-join entry when
    /// ticked, then the channel from the tree. A step that fails keeps the
    /// question open with the reason and the channel in the tree.
    pub(crate) fn confirm_remove_channel_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = self.remove_channel_prompt.as_ref() else {
            return;
        };
        let (network, id, shown) = (prompt.network, prompt.conversation, prompt.shown.clone());
        let (profile_id, drop_auto_join) = (
            prompt.profile_id.clone(),
            prompt.listed && prompt.drop_auto_join,
        );
        // The server may have been removed or started a new session meanwhile.
        if !self
            .state
            .read(cx)
            .conversation(id)
            .is_some_and(|c| c.network == network && !c.is_private())
        {
            self.close_remove_channel_prompt(window, cx);
            return;
        }
        let mapping = self.state.read(cx).name_rule(network);
        let parting = self.sessions.get_mut(&network).is_some_and(|session| {
            part_dialog::expire_pending(&mut session.pending_parts);
            session.pending_parts.contains_key(&mapping.fold(&shown))
        });
        let mut result = Ok(());
        if self.state.read(cx).is_active_channel(id)
            && !parting
            && self.registered_connection(network, cx).is_ok()
        {
            result = self.send_part_for(network, id, None, cx);
        }
        if result.is_ok() && drop_auto_join {
            result = self.remove_auto_join_channel(&profile_id, network, id, window, cx);
        }
        if let Err(error) = result {
            if let Some(prompt) = self.remove_channel_prompt.as_mut() {
                prompt.error = Some(error);
            }
            cx.notify();
            return;
        }
        self.close_remove_channel_prompt(window, cx);
        self.run_command(cayenchat_app::Command::RemoveChannel(id), cx);
    }

    pub(crate) fn toggle_remove_channel_auto_join(&mut self, cx: &mut Context<Self>) {
        if let Some(prompt) = self.remove_channel_prompt.as_mut() {
            prompt.drop_auto_join = !prompt.drop_auto_join;
            cx.notify();
        }
    }

    /// Tab / Shift+Tab: only the checkbox (when shown) and the two buttons
    /// are reachable.
    fn step_remove_channel_focus(&mut self, forward: bool, window: &mut Window, cx: &mut App) {
        let Some(prompt) = self.remove_channel_prompt.as_ref() else {
            return;
        };
        let mut order = vec![&prompt.cancel, &prompt.confirm];
        if prompt.listed {
            order.insert(0, &prompt.auto_join_box);
        }
        let step = if forward { 1 } else { order.len() - 1 };
        let at = order.iter().position(|handle| handle.is_focused(window));
        window.focus(order[at.map_or(0, |at| (at + step) % order.len())], cx);
    }

    pub(crate) fn render_remove_channel_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.remove_channel_prompt.as_mut()?;
        if prompt.focus_pending {
            prompt.focus_pending = false;
            window.focus(&prompt.cancel, cx);
        }
        let theme = theme::current(cx);
        let prompt = self.remove_channel_prompt.as_ref()?;
        let title = self
            .i18n
            .remove_channel_dialog_title(&neutralize_bidi(&prompt.shown));
        let server = self
            .i18n
            .part_dialog_server(&neutralize_bidi(&prompt.server));
        let box_width = dialog::box_width(BOX_WIDTH, window);
        let confirm = dialog::confirm_button(
            "remove-channel-dialog-confirm",
            self.i18n.text(Key::RemoveChannelDialogConfirm),
            &prompt.confirm,
            &theme,
            |this, window, cx| this.confirm_remove_channel_prompt(window, cx),
            cx,
        );
        let cancel = dialog::cancel_button(
            "remove-channel-dialog-cancel",
            self.i18n.text(Key::Cancel),
            &prompt.cancel,
            &theme,
            |this, window, cx| this.close_remove_channel_prompt(window, cx),
            cx,
        );
        let auto_join = prompt.listed.then(|| {
            dialog::check_row(
                "remove-channel-dialog-auto-join",
                self.i18n.text(Key::RemoveChannelDialogAutoJoin),
                prompt.drop_auto_join,
                &prompt.auto_join_box,
                &theme,
                |this, _, cx| this.toggle_remove_channel_auto_join(cx),
                cx,
            )
        });
        let note = prompt.listed.then(|| {
            div()
                .text_color(theme.text_muted)
                .child(self.i18n.text(Key::RemoveChannelDialogRejoinNote))
        });
        Some(
            dialog::overlay("remove-channel-dialog", &theme)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => this.close_remove_channel_prompt(window, cx),
                        "tab" => this.step_remove_channel_focus(
                            !event.keystroke.modifiers.shift,
                            window,
                            cx,
                        ),
                        _ => {}
                    }
                    cx.stop_propagation();
                }))
                .child(
                    dialog::dialog_box(&theme)
                        .debug_selector(|| "remove-channel-dialog-box".into())
                        .w(box_width)
                        .child(div().font_weight(FontWeight::BOLD).child(title))
                        .child(div().child(server))
                        .child(div().child(self.i18n.text(Key::RemoveChannelDialogBody)))
                        .when_some(auto_join, |d, row| d.child(row))
                        .when_some(note, |d, note| d.child(note))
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
