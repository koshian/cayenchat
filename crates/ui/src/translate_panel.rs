// SPDX-License-Identifier: GPL-3.0-only
//! CayenChat's translation-window lifecycle and host services. The panel's
//! state, controls and rendering live in `cayenchat-translate-ui`.

use std::ops::Deref;
use std::sync::Arc;

use cayenchat_translate::{ModelId, Request, Translator};
use cayenchat_translate_ui::{PanelHost, TextKey, panel::Panel};
use cayenchat_ui_common::theme::UiTheme;
use gpui::{prelude::*, *};

use crate::input::TextInput;
use crate::localization::{Key, Localizer};
use crate::os_text::WindowOsText;
use crate::translation::Use;
use crate::{ChatWindow, theme};

pub(crate) type TranslatePanel = Panel<ChatWindow>;

impl ChatWindow {
    /// The model a text from outside that names none is translated with: the
    /// selection of the window it goes into, else the settings'.
    pub(crate) fn translate_panel_model(&self, cx: &App) -> ModelId {
        self.translate_panel
            .and_then(|handle| handle.read(cx).ok())
            .filter(|panel| !panel.holds_user_work(cx))
            .map_or_else(
                || self.translation.model_for(Use::Panel),
                |panel| panel.pair.model,
            )
    }

    pub(crate) fn open_translate_panel(&mut self, cx: &mut Context<Self>) {
        self.open_translate_panel_with(None, cx);
    }

    pub(crate) fn open_translate_panel_with(
        &mut self,
        text: Option<Request>,
        cx: &mut Context<Self>,
    ) {
        if !self.translation.enabled() {
            return;
        }
        crate::settings_theme::ensure_kit(cx);
        if text.is_none()
            && let Some(handle) = self.translate_panel
            && raise(handle, &text, cx)
        {
            return;
        }
        let chat = cx.weak_entity();
        let i18n = self.i18n.clone();
        cx.defer(move |cx| open_window(chat, i18n, text, cx));
    }
}

impl PanelHost for ChatWindow {
    fn translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>> {
        self.shared_translator(cx)
    }
    fn animation_ms(&self) -> u32 {
        self.translation.animation_ms()
    }
    fn highlight_color(&self, cx: &App) -> Hsla {
        crate::settings_theme::accent(cx).unwrap_or_else(|| theme::current(cx).selected.into())
    }
    fn model_usable(&self, model: ModelId) -> bool {
        self.translation.usable(model)
    }
    fn server_active(&self) -> bool {
        self.translation.server().is_some()
    }
    fn model_installed(&self, model: ModelId) -> bool {
        self.translation.is_installed(model)
    }
    fn initial_model(&self) -> ModelId {
        self.translation.model_for(Use::Panel)
    }
    fn engine_available() -> bool {
        crate::translate_daemon::available()
    }
    fn text(&self, key: TextKey) -> String {
        self.i18n.text_named(key.0)
    }
    fn text_catalog(&self) -> Box<dyn cayenchat_translate_ui::TextCatalog> {
        Box::new(self.i18n.clone())
    }
    fn time_color(&self, cx: &App) -> Hsla {
        theme::current(cx).time.into()
    }
    fn ui_theme(&self, cx: &App) -> UiTheme {
        *theme::current(cx).deref()
    }
    fn decorate(
        &self,
        content: AnyElement,
        title: String,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        crate::decorations::window_frame(window, cx, title, content)
    }
    fn initial_language() -> cayenchat_translate::Language {
        #[cfg(test)]
        {
            cayenchat_translate::Language::English
        }
        #[cfg(not(test))]
        {
            cayenchat_translate_ui::pair::system_language()
        }
    }
}

fn raise(handle: WindowHandle<TranslatePanel>, text: &Option<Request>, cx: &mut App) -> bool {
    handle
        .update(cx, |panel, window, cx| {
            if text.is_some() && panel.holds_user_work(cx) {
                return false;
            }
            cx.activate(true);
            window.activate_window();
            if let Some(request) = text {
                panel.load(request, cx);
            }
            true
        })
        .unwrap_or(false)
}

fn open_window(chat: WeakEntity<ChatWindow>, i18n: Localizer, text: Option<Request>, cx: &mut App) {
    if let Some(handle) = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .ok()
        .flatten()
        && raise(handle, &text, cx)
    {
        return;
    }
    let owner = chat.clone();
    let bounds = Bounds::centered(None, crate::about::frame_size(size(px(560.), px(580.))), cx);
    let title = i18n.text(Key::TranslatePanelTitle);
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(crate::APP_ID.into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(400.), px(560.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.clone().into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            window.os_set_title(&title);
            cx.new(|cx| {
                let source = cx.new(|cx| TextInput::new_multiline("", 3, cx).fill_height());
                let translated = cx.new(|cx| TextInput::new_multiline("", 3, cx).fill_height());
                let focus = source.focus_handle(cx);
                window.focus(&focus, cx);
                let mut panel = Panel::new(chat, source, translated, cx);
                if let Some(request) = &text {
                    panel.load(request, cx);
                }
                panel
            })
        },
    );
    match opened {
        Ok(handle) => {
            cx.activate(true);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            let _ = owner.update(cx, |chat, cx| {
                if let Some(kept) = chat.translate_panel.replace(handle) {
                    chat.translate_panels_aside
                        .retain(|aside| aside.update(cx, |_, _, _| ()).is_ok());
                    if kept.update(cx, |_, _, _| ()).is_ok() {
                        chat.translate_panels_aside.push(kept);
                    }
                }
            });
        }
        Err(error) => log::warn!("Could not open the translation window: {error}"),
    }
}

impl ChatWindow {
    pub(crate) fn close_translate_panel(&mut self, cx: &mut Context<Self>) {
        let handles = self
            .translate_panel
            .take()
            .into_iter()
            .chain(self.translate_panels_aside.drain(..));
        for handle in handles {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(crate) fn stop_translate_panel(&mut self, lost: &[ModelId], cx: &mut Context<Self>) {
        for handle in self
            .translate_panel
            .into_iter()
            .chain(self.translate_panels_aside.clone())
        {
            let _ = handle.update(cx, |panel, _, cx| panel.stop(lost, cx));
        }
    }

    pub(crate) fn localize_translate_panel(&mut self, cx: &mut Context<Self>) {
        for handle in self
            .translate_panel
            .into_iter()
            .chain(self.translate_panels_aside.clone())
        {
            let title = self.i18n.text(Key::TranslatePanelTitle);
            let _ = handle.update(cx, |_, window, _| window.os_set_title(&title));
        }
    }
}
