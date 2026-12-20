// SPDX-License-Identifier: GPL-3.0-only
//! Editing state for the chat draft inputs.

use super::*;
use std::ops::Range;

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
    /// Register the draft as the pane's input method, so the first key still
    /// goes through the platform IME even when a log selection has focus.
    pub(crate) fn forward_from(
        drafts: &Entity<Self>,
        pane: &FocusHandle,
    ) -> impl IntoElement + use<> {
        let drafts = drafts.clone();
        let pane = pane.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                if pane.is_focused(window)
                    && let Some(handler) = PaneInput::new(&drafts, &pane, bounds, cx)
                {
                    window.handle_input(&pane, handler, cx);
                }
            },
        )
        .absolute()
        .size_full()
    }

    pub(crate) fn new(
        selection: Selection,
        keys: impl IntoIterator<Item = Selection>,
        placeholder: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut draft = Self {
            selection,
            inputs: HashMap::new(),
            history: Default::default(),
        };
        draft.ensure_inputs(keys, placeholder, cx);
        draft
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

    /// End the host state read before creating any GPUI entities.
    pub(crate) fn missing_inputs(&self, keys: impl Iterator<Item = Selection>) -> Vec<Selection> {
        keys.filter(|key| !self.inputs.contains_key(key)).collect()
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

/// A pane can outlive the conversation it was displaying. Bind its input
/// handler to the actual editor at paint time, without keeping a closed draft alive.
#[derive(Clone)]
pub(crate) struct PaneInput {
    drafts: WeakEntity<DraftInput>,
    selection: Selection,
    editor_id: EntityId,
    pane: WeakFocusHandle,
    bounds: Bounds<Pixels>,
}

impl PaneInput {
    pub(crate) fn new(
        drafts: &Entity<DraftInput>,
        pane: &FocusHandle,
        bounds: Bounds<Pixels>,
        cx: &App,
    ) -> Option<Self> {
        let draft = drafts.read(cx);
        Some(Self {
            drafts: drafts.downgrade(),
            selection: draft.selection,
            editor_id: draft.inputs.get(&draft.selection)?.entity_id(),
            pane: pane.downgrade(),
            bounds,
        })
    }

    fn editor(
        &self,
        cx: &mut App,
        focus_on_edit: Option<&mut Window>,
    ) -> Option<ElementInputHandler<TextInput>> {
        let drafts = self.drafts.upgrade()?;
        let draft = drafts.read(cx);
        let input = draft.input(self.selection)?;
        // A replaced editor can still be alive in the previous frame.
        if input.entity_id() != self.editor_id {
            return None;
        }
        // A late commit still belongs to its original draft, but must not
        // move focus back from another field or a different conversation.
        if let Some(window) = focus_on_edit
            && draft.selection == self.selection
            && self
                .pane
                .upgrade()
                .is_some_and(|pane| pane.is_focused(window))
        {
            window.focus(&input.focus_handle(cx), cx);
        }
        Some(ElementInputHandler::new(self.bounds, input))
    }
}

impl InputHandler for PaneInput {
    fn input_target(&mut self, window: &mut Window, cx: &mut App) -> Option<gpui::InputTarget> {
        let target = self.editor(cx, None)?.input_target(window, cx)?;
        let pane = self.clone();
        Some(target.guarded(move |window, cx| pane.editor(cx, window).is_some()))
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.editor(cx, None)?
            .selected_text_range(ignore_disabled, window, cx)
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.editor(cx, None)?.marked_text_range(window, cx)
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.editor(cx, None)?
            .text_for_range(range, actual, window, cx)
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(mut editor) = self.editor(cx, None) {
            editor.unmark_text(window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(mut editor) = self.editor(cx, Some(window)) {
            editor.replace_text_in_range(range, text, window, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(mut editor) = self.editor(cx, Some(window)) {
            editor.replace_and_mark_text_in_range(range, text, selected, window, cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.editor(cx, None)?.bounds_for_range(range, window, cx)
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        self.editor(cx, None)?
            .character_index_for_point(point, window, cx)
    }

    fn element_bounds(&mut self, _window: &mut Window, _cx: &mut App) -> Option<Bounds<Pixels>> {
        Some(self.bounds)
    }

    fn prefers_ime_for_printable_keys(&mut self, _window: &mut Window, _cx: &mut App) -> bool {
        true
    }
}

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
