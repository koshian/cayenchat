// SPDX-License-Identifier: GPL-3.0-only
//! Editing state for the chat draft inputs.

use super::*;

pub(crate) enum DraftInputEvent {
    MultilinePaste(Entity<TextInput>, String),
    ClipboardImagePaste(Entity<TextInput>, ClipboardItem),
    Send(Selection, String, bool),
}

pub(crate) struct DraftInput {
    selection: Selection,
    inputs: HashMap<Selection, Entity<TextInput>>,
    history: input_history::InputHistory,
}

impl DraftInput {
    pub(crate) fn new(
        selection: Selection,
        inputs: HashMap<Selection, Entity<TextInput>>,
        cx: &mut Context<Self>,
    ) -> Self {
        for input in inputs.values() {
            cx.subscribe(input, |_, input, paste: &input::MultilinePaste, cx| {
                cx.emit(DraftInputEvent::MultilinePaste(
                    input.clone(),
                    paste.0.clone(),
                ));
            })
            .detach();
            cx.subscribe(input, |_, input, paste: &input::ClipboardImagePaste, cx| {
                cx.emit(DraftInputEvent::ClipboardImagePaste(
                    input.clone(),
                    paste.0.clone(),
                ));
            })
            .detach();
        }
        Self {
            selection,
            inputs,
            history: Default::default(),
        }
    }

    pub(crate) fn input(&self, selection: Selection) -> Option<Entity<TextInput>> {
        self.inputs.get(&selection).cloned()
    }

    pub(crate) fn selection_of(&self, input: &Entity<TextInput>) -> Option<Selection> {
        self.inputs
            .iter()
            .find_map(|(selection, candidate)| (candidate == input).then_some(*selection))
    }

    #[cfg(test)]
    pub(crate) fn inputs(&self) -> Vec<(Selection, Entity<TextInput>)> {
        self.inputs
            .iter()
            .map(|(selection, input)| (*selection, input.clone()))
            .collect()
    }

    pub(crate) fn ensure_inputs(
        &mut self,
        keys: impl IntoIterator<Item = Selection>,
        placeholder: &str,
        cx: &mut Context<Self>,
    ) {
        for key in keys {
            if let std::collections::hash_map::Entry::Vacant(slot) = self.inputs.entry(key) {
                let input = cx.new(|cx| {
                    let mut input = TextInput::new_live(placeholder, cx);
                    input.enable_upload_action();
                    input
                });
                cx.subscribe(&input, |_, input, paste: &input::MultilinePaste, cx| {
                    cx.emit(DraftInputEvent::MultilinePaste(
                        input.clone(),
                        paste.0.clone(),
                    ));
                })
                .detach();
                cx.subscribe(
                    &input,
                    |_, input, paste: &input::ClipboardImagePaste, cx| {
                        cx.emit(DraftInputEvent::ClipboardImagePaste(
                            input.clone(),
                            paste.0.clone(),
                        ));
                    },
                )
                .detach();
                slot.insert(input);
            }
        }
    }

    pub(crate) fn forget(&mut self, selection: Selection) {
        self.inputs.remove(&selection);
    }

    pub(crate) fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.selection != selection {
            self.selection = selection;
            cx.notify();
        }
    }

    pub(crate) fn request_send(&self, notice: bool, cx: &mut Context<Self>) {
        let Some(input) = self.input(self.selection) else {
            return;
        };
        let input = input.read(cx);
        if input.is_composing() || input.text().trim().is_empty() {
            return;
        }
        cx.emit(DraftInputEvent::Send(
            self.selection,
            input.text().to_owned(),
            notice,
        ));
    }

    pub(crate) fn set_placeholder(&mut self, placeholder: &str, cx: &mut Context<Self>) {
        for input in self.inputs.values() {
            input.update(cx, |input, cx| input.set_placeholder(placeholder, cx));
        }
    }

    pub(crate) fn is_composing(&self, cx: &App) -> bool {
        self.inputs
            .values()
            .any(|input| input.read(cx).is_composing())
    }

    pub(crate) fn record(&mut self, text: &str, private_peer: Option<&str>) {
        self.history.record(text, private_peer);
    }

    pub(crate) fn recall_history(
        &mut self,
        older: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.input(self.selection) else {
            return;
        };
        let input_state = input.read(cx);
        if input_state.is_composing() || !input_state.focus_handle(cx).is_focused(window) {
            return;
        }
        let scope = selection_scope(self.selection);
        let current = input_state.text().to_owned();
        let recalled = if older {
            self.history.previous(scope, &current)
        } else {
            self.history.next(scope, &current)
        };
        if let Some(text) = recalled {
            input.update(cx, |input, cx| input.set_text(&text, cx));
        }
    }
}

impl EventEmitter<DraftInputEvent> for DraftInput {}

impl Render for DraftInput {
    fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.input(self.selection)
            .map(|input| input.into_any_element())
            .unwrap_or_else(|| div().into_any_element())
    }
}

pub(crate) fn selection_scope(selection: Selection) -> u64 {
    match selection {
        Selection::Channel(id) => u64::from(id.0),
        Selection::Server(id) => (1 << 32) + u64::from(id.0),
        Selection::None => u64::MAX,
    }
}
