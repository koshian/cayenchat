// SPDX-License-Identifier: GPL-3.0-only
//! The dialog about one server or conversation that is drawn over the chat
//! window. There is at most one, so what all of them need (closing the menus,
//! the keyboard focus, going away with the server) is here; what a dialog
//! asks and does is in its own module.
//!
//! A new one gets a [`DialogKind`]; the compiler then names what else it needs.

use cayenchat_model::NetworkId;
use gpui::{prelude::*, *};

use crate::{
    ChatWindow, disconnect_dialog::DisconnectPrompt, input::TextInput, part_dialog::PartPrompt,
    paste_dialog::PastePrompt, remove_channel_dialog::RemoveChannelPrompt,
    translate_dialog::TranslateDialog,
};

pub(crate) enum DialogKind {
    /// The question a double click on a joined channel row opens (#451).
    Part(PartPrompt),
    /// The question of the channel menu's Remove (#1375).
    RemoveChannel(RemoveChannelPrompt),
    /// The question a double click on a registered server row opens (#625).
    Disconnect(DisconnectPrompt),
    /// The question of a multi-line paste (#605).
    Paste(PastePrompt),
    /// "Translate and send" (#1167).
    Translate(TranslateDialog),
}

impl DialogKind {
    fn network(&self) -> NetworkId {
        match self {
            Self::Part(prompt) => prompt.network(),
            Self::RemoveChannel(prompt) => prompt.network(),
            Self::Disconnect(prompt) => prompt.network(),
            Self::Paste(prompt) => prompt.network(),
            Self::Translate(dialog) => dialog.network(),
        }
    }
}

pub(crate) struct OpenDialog {
    kind: DialogKind,
    /// What takes the keyboard focus when the dialog is first drawn.
    first_focus: Option<FocusHandle>,
    /// What had it before.
    previous: Option<FocusHandle>,
}

/// The state of the open dialog when it is of that kind.
macro_rules! accessors {
    ($($get:ident, $get_mut:ident: $kind:ident($state:ty);)*) => {
        impl ChatWindow {
            $(
                pub(crate) fn $get(&self) -> Option<&$state> {
                    match &self.dialog.as_ref()?.kind {
                        DialogKind::$kind(state) => Some(state),
                        _ => None,
                    }
                }

                pub(crate) fn $get_mut(&mut self) -> Option<&mut $state> {
                    match &mut self.dialog.as_mut()?.kind {
                        DialogKind::$kind(state) => Some(state),
                        _ => None,
                    }
                }
            )*
        }
    };
}

accessors! {
    part_prompt, part_prompt_mut: Part(PartPrompt);
    remove_channel_prompt, remove_channel_prompt_mut: RemoveChannel(RemoveChannelPrompt);
    disconnect_prompt, disconnect_prompt_mut: Disconnect(DisconnectPrompt);
    paste_prompt, paste_prompt_mut: Paste(PastePrompt);
    translate_dialog, translate_dialog_mut: Translate(TranslateDialog);
}

impl ChatWindow {
    /// Shows a dialog, with the keyboard focus on `first_focus`. Nothing
    /// happens while another one is open: what is typed there is not lost.
    pub(crate) fn open_dialog(
        &mut self,
        kind: DialogKind,
        first_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog.is_some() {
            return;
        }
        self.server_menu = None;
        self.close_member_menu(cx);
        self.channel_menu = None;
        self.log_menu = None;
        self.dialog = Some(OpenDialog {
            kind,
            first_focus: Some(first_focus),
            previous: window.focused(cx),
        });
        cx.notify();
    }

    /// Closes the dialog without doing what it asks, putting the focus back.
    pub(crate) fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.dialog.take().and_then(|dialog| dialog.previous) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Drops the dialog when it is about `network`, whose session ended.
    pub(crate) fn drop_dialog_of(&mut self, network: NetworkId) {
        self.dialog
            .take_if(|dialog| dialog.kind.network() == network);
    }

    /// The dialog's inputs, for the composition check.
    pub(crate) fn dialog_inputs(&self) -> Vec<&Entity<TextInput>> {
        match self.dialog.as_ref().map(|dialog| &dialog.kind) {
            Some(DialogKind::Part(prompt)) => vec![&prompt.input],
            Some(DialogKind::Paste(prompt)) => prompt.inputs().collect(),
            Some(DialogKind::Translate(dialog)) => dialog.inputs().collect(),
            Some(DialogKind::RemoveChannel(_) | DialogKind::Disconnect(_)) | None => Vec::new(),
        }
    }

    /// Enter in a field of the dialog. Whether the dialog took it.
    pub(crate) fn submit_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.dialog.as_ref().map(|dialog| &dialog.kind) {
            Some(DialogKind::Part(_)) => self.submit_part_prompt_field(window, cx),
            Some(DialogKind::Paste(_)) => self.submit_paste_prompt_field(window, cx),
            Some(DialogKind::Translate(_)) => self.submit_translate_dialog(window, cx),
            Some(DialogKind::RemoveChannel(_) | DialogKind::Disconnect(_)) | None => false,
        }
    }

    pub(crate) fn render_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.dialog.as_mut()?;
        if let Some(focus) = dialog.first_focus.take() {
            window.focus(&focus, cx);
        }
        match dialog.kind {
            DialogKind::Part(_) => self.render_part_prompt(window, cx),
            DialogKind::RemoveChannel(_) => self.render_remove_channel_prompt(window, cx),
            DialogKind::Disconnect(_) => self.render_disconnect_prompt(window, cx),
            DialogKind::Paste(_) => self.render_paste_prompt(window, cx),
            DialogKind::Translate(_) => self.render_translate_dialog(window, cx),
        }
    }
}
