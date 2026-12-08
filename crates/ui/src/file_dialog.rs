// SPDX-License-Identifier: GPL-3.0-only
//! The one way to the file choosers (#1338): choosing files or folders and
//! choosing where to save. A chooser that could not be opened is reported
//! here with a message of ours, never the library's, so callers only learn
//! whether something was chosen. `clippy.toml` disallows GPUI's own calls
//! everywhere else.

use std::{
    fmt::Display,
    path::{Path, PathBuf},
};

use futures_channel::oneshot;
use gpui::{AnyWindowHandle, Context, PathPromptOptions, PromptButton, PromptLevel, Window};

use crate::{
    ChatWindow, SettingsWindow,
    localization::{Key, Localizer},
    os_text::WindowOsText,
};

/// How one request for a path ended.
#[derive(Debug, PartialEq)]
enum Choice<T> {
    Chosen(T),
    Cancelled,
    /// The chooser could not be opened; the text is for the diagnostic log.
    Failed(String),
}

/// Sorts what GPUI's choosers answer: every error, a dropped channel
/// included, is a chooser that did not open.
fn classify<T, E: Display, C: Display>(answer: Result<Result<Option<T>, E>, C>) -> Choice<T> {
    match answer {
        Ok(Ok(Some(chosen))) => Choice::Chosen(chosen),
        Ok(Ok(None)) => Choice::Cancelled,
        Ok(Err(error)) => Choice::Failed(error.to_string()),
        Err(error) => Choice::Failed(error.to_string()),
    }
}

/// A view that asks for paths.
pub(crate) trait FileDialogHost: Sized + 'static {
    fn localizer(&self) -> &Localizer;

    /// Tells the user that the chooser could not be opened.
    fn report_chooser_failure(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The only button closes the dialog; the answer is not needed.
        drop(window.os_prompt(
            PromptLevel::Warning,
            &self.localizer().text(Key::NoticeTitle),
            Some(&self.localizer().text(Key::FileChooserFailed)),
            &[PromptButton::cancel(
                self.localizer().text(Key::UploadFailedClose),
            )],
            cx,
        ));
    }

    /// A chooser opened after all, so an earlier report of a failure that is
    /// still on screen is out of date.
    fn chooser_opened(&mut self, _: &mut Context<Self>) {}
}

impl FileDialogHost for SettingsWindow {
    fn localizer(&self) -> &Localizer {
        &self.i18n
    }

    /// The answer can come while a confirmation of this window waits for
    /// one, which a dialog would replace, so this is a line above the page.
    fn report_chooser_failure(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.chooser_failed = true;
        cx.notify();
    }

    fn chooser_opened(&mut self, cx: &mut Context<Self>) {
        self.chooser_failed = false;
        cx.notify();
    }
}

impl FileDialogHost for ChatWindow {
    fn localizer(&self) -> &Localizer {
        &self.i18n
    }

    /// The chat window has one dialog at a time, so this one queues.
    fn report_chooser_failure(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let message = self.i18n.text(Key::FileChooserFailed);
        self.report(Some(message), cx);
    }
}

/// Asks for files or folders. `done` gets `None` when nothing was chosen.
pub(crate) fn choose_paths<V: FileDialogHost>(
    window: AnyWindowHandle,
    options: PathPromptOptions,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<Vec<PathBuf>>, &mut Window, &mut Context<V>) + 'static,
) {
    #[allow(clippy::disallowed_methods)] // the gate
    let answer = cx.prompt_for_paths(options);
    deliver(window, answer, cx, done);
}

/// Asks where to save, starting in `directory`. `done` gets `None` when
/// nothing was chosen.
pub(crate) fn choose_new_path<V: FileDialogHost>(
    window: AnyWindowHandle,
    directory: &Path,
    suggested_name: Option<&str>,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<PathBuf>, &mut Window, &mut Context<V>) + 'static,
) {
    #[allow(clippy::disallowed_methods)] // the gate
    let answer = cx.prompt_for_new_path(directory, suggested_name);
    deliver(window, answer, cx, done);
}

/// Waits for the chooser's answer. `done` runs first, so what it closes or
/// focuses cannot take the keyboard from the report of a failure.
fn deliver<V: FileDialogHost, T: 'static, E: Display + 'static>(
    window: AnyWindowHandle,
    answer: oneshot::Receiver<Result<Option<T>, E>>,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<T>, &mut Window, &mut Context<V>) + 'static,
) {
    cx.spawn(async move |this, cx| {
        let choice = classify(answer.await);
        let _ = window.update(cx, |_, window, cx| {
            this.update(cx, |this, cx| match choice {
                Choice::Chosen(chosen) => {
                    this.chooser_opened(cx);
                    done(this, Some(chosen), window, cx)
                }
                Choice::Cancelled => {
                    this.chooser_opened(cx);
                    done(this, None, window, cx)
                }
                Choice::Failed(error) => {
                    log::warn!("Could not open the file chooser: {error}");
                    done(this, None, window, cx);
                    this.report_chooser_failure(window, cx);
                }
            })
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_storage::Language;
    use gpui::{IntoElement, Render, TestAppContext, VisualContext as _, div};

    type Answer = Result<Result<Option<u8>, String>, String>;

    #[test]
    fn each_answer_of_the_chooser_has_its_kind() {
        let kinds = [
            (Ok(Ok(Some(1))), Choice::Chosen(1)),
            (Ok(Ok(None)), Choice::Cancelled),
            (
                Ok(Err("no portal".into())),
                Choice::Failed("no portal".into()),
            ),
            (Err("closed".into()), Choice::Failed("closed".into())),
        ];
        for (answer, kind) in kinds {
            let answer: Answer = answer;
            assert_eq!(classify(answer), kind);
        }
    }

    struct Host {
        i18n: Localizer,
        done: Vec<Option<u8>>,
    }

    impl FileDialogHost for Host {
        fn localizer(&self) -> &Localizer {
            &self.i18n
        }
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// What `done` got and the dialog left open after `answer` (`None`: the
    /// channel closed without one).
    fn delivered(
        answer: Option<Result<Option<u8>, String>>,
        cx: &mut TestAppContext,
    ) -> (Vec<Option<u8>>, Option<(String, String)>) {
        let (host, cx) = cx.add_window_view(|_, _| Host {
            i18n: Localizer::new(Language::English),
            done: Vec::new(),
        });
        let (sender, receiver) = oneshot::channel();
        match answer {
            Some(answer) => sender.send(answer).unwrap(),
            None => drop(sender),
        }
        let window = cx.window_handle();
        host.update(cx, |_, cx| {
            deliver(window, receiver, cx, |host: &mut Host, chosen, _, _| {
                host.done.push(chosen)
            });
        });
        cx.run_until_parked();
        let done = host.read_with(cx, |host, _| host.done.clone());
        (done, cx.pending_prompt())
    }

    #[gpui::test]
    fn a_choice_or_a_cancel_shows_nothing(cx: &mut TestAppContext) {
        assert_eq!(delivered(Some(Ok(Some(1))), cx), (vec![Some(1)], None));
        assert_eq!(delivered(Some(Ok(None)), cx), (vec![None], None));
    }

    #[gpui::test]
    fn a_chooser_that_does_not_open_is_reported_in_our_words(cx: &mut TestAppContext) {
        let i18n = Localizer::new(Language::English);
        let report = (
            i18n.text(Key::NoticeTitle),
            i18n.text(Key::FileChooserFailed),
        );
        for answer in [Some(Err("ZBus Error: no bus".to_owned())), None] {
            let (done, prompt) = delivered(answer, cx);
            assert_eq!(done, vec![None]);
            assert_eq!(prompt.as_ref(), Some(&report));
            cx.simulate_prompt_answer("Close");
        }
    }

    #[gpui::test]
    fn a_late_failure_leaves_the_settings_confirmation_open(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let owner = cx
            .add_window(|window, cx| ChatWindow::with_settings(settings.clone(), None, window, cx));
        let (form, cx) = cx
            .add_window_view(|window, cx| SettingsWindow::new(owner, settings.clone(), window, cx));
        let window = cx.window_handle();
        let (sender, receiver) = oneshot::channel::<Result<Option<u8>, String>>();
        form.update_in(cx, |form, window_, cx| {
            deliver(window, receiver, cx, |_, _, _, _| {});
            form.request_reset(crate::SettingsTab::Notifications, window_, cx);
        });
        let confirmation = cx.pending_prompt();
        sender.send(Err("no portal".into())).unwrap();
        cx.run_until_parked();

        // The test platform queues dialogs where the app replaces them, so
        // look for any second one.
        assert_eq!(cx.pending_prompt(), confirmation);
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert!(form.read_with(cx, |form, _| form.chooser_failed));
        assert!(cx.debug_bounds("file-chooser-failed").is_some());

        // A chooser that opens takes the line away.
        let (sender, receiver) = oneshot::channel::<Result<Option<u8>, String>>();
        sender.send(Ok(None)).unwrap();
        form.update(cx, |_, cx| deliver(window, receiver, cx, |_, _, _, _| {}));
        cx.run_until_parked();
        assert!(!form.read_with(cx, |form, _| form.chooser_failed));
    }
}
