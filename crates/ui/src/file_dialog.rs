// SPDX-License-Identifier: GPL-3.0-only
//! The one way to the file choosers (#1338): choosing files or folders and
//! choosing where to save. A chooser that could not be opened is handled
//! here, so callers only learn whether something was chosen: on Linux and
//! FreeBSD the path is typed instead (`path_entry`, #1339), elsewhere it is
//! reported with a message of ours, never the library's. `clippy.toml`
//! disallows GPUI's own calls everywhere else.

use std::{
    fmt::Display,
    fs::{File, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use futures_channel::oneshot;
use gpui::{
    AnyWindowHandle, AppContext as _, Context, PathPromptOptions, PromptButton, PromptLevel, Window,
};

use crate::{
    ChatWindow, SettingsWindow,
    localization::{Key, Localizer},
    os_text::WindowOsText,
    path_entry::{self, Request, Saving},
};

/// Whether a path is typed where the chooser does not open.
const PATH_ENTRY: bool = cfg!(unix_desktop);

/// The path entry that stands in for a chooser, and how its path answers.
type Fallback<T> = Option<(Request, fn(PathBuf) -> T)>;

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
    let fallback: Fallback<Vec<PathBuf>> =
        PATH_ENTRY.then(|| (Request::Open(options.clone()), (|path| vec![path]) as _));
    #[allow(clippy::disallowed_methods)] // the gate
    let answer = cx.prompt_for_paths(options);
    deliver(window, answer, fallback, cx, done);
}

/// Asks where to save, starting in `directory`. A path chosen without
/// `extension` gets it. `saving` is what the caller does to a file already
/// there, for the typed path's question about it. `done` gets `None` when
/// nothing was chosen.
pub(crate) fn choose_new_path<V: FileDialogHost>(
    window: AnyWindowHandle,
    directory: &Path,
    suggested_name: Option<&str>,
    extension: Option<&'static str>,
    saving: Saving,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<PathBuf>, &mut Window, &mut Context<V>) + 'static,
) {
    let fallback: Fallback<PathBuf> = PATH_ENTRY.then(|| {
        let request = Request::Save {
            directory: directory.to_owned(),
            name: suggested_name.map(str::to_owned),
            extension,
            saving,
        };
        (request, std::convert::identity as _)
    });
    #[allow(clippy::disallowed_methods)] // the gate
    let answer = cx.prompt_for_new_path(directory, suggested_name);
    deliver(
        window,
        answer,
        fallback,
        cx,
        move |this, path, window, cx| {
            let Some(chosen) = path else {
                return done(this, None, window, cx);
            };
            let mut path = chosen.clone();
            path_entry::add_extension(&mut path, extension);
            // A typed path has it already, so it is the path asked about.
            if path == chosen {
                return done(this, Some(path), window, cx);
            }
            // The chooser asked about the name without it (#1404).
            confirm_unasked(path, saving, window, cx, done);
        },
    );
}

/// Asks about what saving to `path` replaces, which the chooser did not ask
/// about, before `done` gets it; Cancel answers `None`. Nothing there to
/// replace answers `path` at once.
fn confirm_unasked<V: FileDialogHost>(
    path: PathBuf,
    saving: Saving,
    window: &mut Window,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<PathBuf>, &mut Window, &mut Context<V>) + 'static,
) {
    let found = cx.background_spawn({
        let path = path.clone();
        async move { path_entry::unasked_replacement(path) }
    });
    cx.spawn_in(window, async move |this, cx| {
        let Some(replacement) = found.await else {
            let _ = this.update_in(cx, |this, window, cx| done(this, Some(path), window, cx));
            return;
        };
        let answer = this.update_in(cx, |this, window, cx| {
            let (question, details, confirm) = replacement.question(saving, this.localizer());
            let cancel = this.localizer().text(Key::Cancel);
            window.os_prompt(
                PromptLevel::Warning,
                &question,
                Some(&details),
                &[PromptButton::new(confirm), PromptButton::cancel(cancel)],
                cx,
            )
        });
        let Ok(answer) = answer else {
            return;
        };
        // A dialog replaced by another one is a cancel.
        let chosen = (answer.await == Ok(0)).then(|| replacement.into_path());
        let _ = this.update_in(cx, |this, window, cx| done(this, chosen, window, cx));
    })
    .detach();
}

/// Opens a save destination with `options` (which must not truncate; see
/// `replace_file`). The guarantee that only a regular file is written is
/// here, judged from the opened handle, not in the chooser or the path
/// entry's check: those may be passed by or outdated by the time of writing
/// (#1350). Links are followed. Unix opens with `O_NONBLOCK`, so a FIFO
/// without a reader fails instead of waiting for one, and one opened to read
/// is refused instead of waiting for a writer (#1450); it has no effect on
/// a regular file. Readers such as image attachments open through it too.
pub(crate) fn open_regular(options: OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    let options = {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = options;
        options.custom_flags(libc::O_NONBLOCK);
        options
    };
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Not a regular file",
        ));
    }
    Ok(file)
}

/// Writes `contents` as the whole of the save destination at `path`, through
/// `open_regular`. It is emptied only once it is known to be a regular file.
pub(crate) fn replace_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(false);
    let mut file = open_regular(options, path)?;
    file.set_len(0)?;
    file.write_all(contents)
}

/// Waits for the chooser's answer, or for the path entry's when the chooser
/// does not open and there is a `fallback`. `done` runs first, so what it
/// closes or focuses cannot take the keyboard from the report of a failure.
fn deliver<V: FileDialogHost, T: 'static, E: Display + 'static>(
    window: AnyWindowHandle,
    answer: oneshot::Receiver<Result<Option<T>, E>>,
    fallback: Fallback<T>,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<T>, &mut Window, &mut Context<V>) + 'static,
) {
    cx.spawn(async move |this, cx| {
        let mut choice = classify(answer.await);
        if let Choice::Failed(error) = &choice {
            log::warn!("Could not open the file chooser: {error}");
            if let Some((request, answer_with)) = fallback {
                let entry = window.update(cx, |_, _, cx| {
                    let i18n = this.read_with(cx, |this, _| this.localizer().clone());
                    i18n.ok()
                        .and_then(|i18n| path_entry::open(request, i18n, error, cx))
                });
                if let Ok(Some(entry)) = entry {
                    // A window closed without an answer is a cancel.
                    choice = match entry.await.ok().flatten() {
                        Some(path) => Choice::Chosen(answer_with(path)),
                        None => Choice::Cancelled,
                    };
                }
            }
        }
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
                Choice::Failed(_) => {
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
    fn replacing_writes_a_new_or_regular_file_whole() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("night.cayentheme");
        replace_file(&path, b"first, longer contents").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first, longer contents");
        replace_file(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        // A link is followed to the regular file it names, as the path entry
        // allows.
        #[cfg(unix)]
        {
            let link = directory.path().join("link.cayentheme");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            replace_file(&link, b"third").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"third");
            // Writing over a file asks for no permission but writing.
            use std::os::unix::fs::PermissionsExt;
            let write_only = directory.path().join("write-only.cayentheme");
            std::fs::write(&write_only, b"old, longer contents").unwrap();
            std::fs::set_permissions(&write_only, std::fs::Permissions::from_mode(0o200)).unwrap();
            replace_file(&write_only, b"new").unwrap();
            std::fs::set_permissions(&write_only, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(std::fs::read(&write_only).unwrap(), b"new");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_a_regular_file_is_written_and_a_fifo_never_waits() {
        use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("fifo");
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is a NUL-terminated string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        // What a check made before writing saw as a regular file, or nothing,
        // has become a FIFO, or a link to one, by the time it is written.
        let link = directory.path().join("link");
        std::os::unix::fs::symlink(&fifo, &link).unwrap();
        // A write that waits fails the test instead of hanging it.
        let within_a_while = |path: &Path| {
            let path = path.to_owned();
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || sender.send(replace_file(&path, b"x")));
            receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("writing waited for a reader")
        };
        for path in [&fifo, &link] {
            // Without a reader the open fails instead of waiting for one.
            assert!(within_a_while(path).is_err());
            let _reader = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&fifo)
                .unwrap();
            // With one it opens, and the kind is refused before any write.
            let error = within_a_while(path).unwrap_err();
            assert_eq!(error.to_string(), "Not a regular file");
        }
        assert!(replace_file(directory.path(), b"x").is_err());
    }

    /// A file to read, such as an image attachment, swapped for a FIFO
    /// without a writer after the reader's own check (#1450).
    #[cfg(unix)]
    #[test]
    fn opening_a_fifo_to_read_never_waits_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("fifo");
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is a NUL-terminated string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut options = OpenOptions::new();
            options.read(true);
            let _ = sender.send(open_regular(options, &fifo).map(drop));
        });
        let error = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("opening waited for a writer")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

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
            deliver(
                window,
                receiver,
                None,
                cx,
                |host: &mut Host, chosen, _, _| host.done.push(chosen),
            );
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
            deliver(window, receiver, None, cx, |_, _, _, _| {});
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
        form.update(cx, |_, cx| {
            deliver(window, receiver, None, cx, |_, _, _, _| {})
        });
        cx.run_until_parked();
        assert!(!form.read_with(cx, |form, _| form.chooser_failed));
    }

    /// Answers a failing chooser that has a path entry for `request` and
    /// returns its host and that window.
    fn entry_for(
        request: Request,
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<Host>, gpui::VisualTestContext) {
        crate::support::install_test_globals(cx);
        cx.update(|cx| {
            crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        });
        let (host, cx) = cx.add_window_view(|_, _| Host {
            i18n: Localizer::new(Language::English),
            done: Vec::new(),
        });
        let window = cx.window_handle();
        let (sender, receiver) = oneshot::channel::<Result<Option<u8>, String>>();
        sender.send(Err("no portal".into())).unwrap();
        host.update(cx, |_, cx| {
            let fallback: Fallback<u8> = Some((request, |_| 7));
            deliver(
                window,
                receiver,
                fallback,
                cx,
                |host: &mut Host, chosen, _, _| host.done.push(chosen),
            );
        });
        cx.run_until_parked();
        // The entry stands in for the report, and nothing is decided yet.
        assert!(!cx.has_pending_prompt());
        assert!(host.read_with(cx, |host, _| host.done.is_empty()));
        let entry = cx
            .windows()
            .into_iter()
            .find(|other| *other != window)
            .expect("the path entry window");
        let field = gpui::VisualTestContext::from_window(entry, cx);
        field.run_until_parked();
        (host, field)
    }

    /// Presses `keys` in a folder's path entry after replacing its text with
    /// `typed`, and returns what `done` got.
    fn entered(typed: &str, keys: &str, cx: &mut TestAppContext) -> Vec<Option<u8>> {
        let request = Request::Open(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
            filter: None,
        });
        let (host, mut field) = entry_for(request, cx);
        field.simulate_keystrokes("ctrl-a");
        field.simulate_input(typed);
        field.simulate_keystrokes(keys);
        field.run_until_parked();
        host.read_with(cx, |host, _| host.done.clone())
    }

    /// A key pressed and released, which is what clicks a focused button.
    fn press(key: &'static str, field: &mut gpui::VisualTestContext) {
        field.simulate_keystrokes(key);
        field.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        field.run_until_parked();
    }

    #[gpui::test]
    fn replacing_is_decided_with_the_keyboard(cx: &mut TestAppContext) {
        // This crate's manifest is a file that is surely there; nothing here
        // writes to it.
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let request = Request::Save {
            directory,
            name: Some("Cargo.toml".into()),
            extension: None,
            saving: Saving::WritesOver,
        };
        let (host, mut field) = entry_for(request, cx);
        let done = |cx: &mut TestAppContext| host.read_with(cx, |host, _| host.done.clone());
        let asked = |field: &mut gpui::VisualTestContext| {
            field.debug_bounds("path-entry-question").is_some()
        };
        press("enter", &mut field);
        assert!(asked(&mut field));
        // Cancel has the focus, so Enter again goes back, not over the file.
        press("enter", &mut field);
        assert!(!asked(&mut field));
        // Back in the field with the path still there; Escape leaves only
        // the question.
        press("enter", &mut field);
        assert!(asked(&mut field));
        field.simulate_keystrokes("escape");
        field.run_until_parked();
        assert!(!asked(&mut field));
        assert_eq!(done(cx), vec![]);
        press("enter", &mut field);
        field.simulate_keystrokes("shift-tab");
        press("enter", &mut field);
        assert_eq!(done(cx), vec![Some(7)]);
    }

    #[gpui::test]
    fn escape_during_composition_keeps_the_path_entry(cx: &mut TestAppContext) {
        let request = Request::Save {
            directory: PathBuf::from("/"),
            name: None,
            extension: None,
            saving: Saving::WritesOver,
        };
        let (host, mut field) = entry_for(request, cx);
        field.update(|window, cx| window.mark_focused_input_text("あ", cx));
        field.run_until_parked();
        assert!(field.update(|window, cx| window.focused_input_is_composing(cx)));
        field.simulate_keystrokes("escape");
        field.run_until_parked();
        assert!(!field.update(|window, cx| window.focused_input_is_composing(cx)));
        assert!(host.read_with(cx, |host, _| host.done.is_empty()));
        field.simulate_keystrokes("escape");
        field.run_until_parked();
        assert_eq!(host.read_with(cx, |host, _| host.done.clone()), vec![None]);
    }

    struct Saver {
        i18n: Localizer,
        saved: Vec<Option<PathBuf>>,
    }

    impl FileDialogHost for Saver {
        fn localizer(&self) -> &Localizer {
            &self.i18n
        }
    }

    impl Render for Saver {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn a_name_given_the_extension_afterwards_is_asked_about(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let existing = directory.path().join("sample.cayentheme");
        std::fs::write(&existing, b"keep").unwrap();
        let i18n = Localizer::new(Language::English);
        let question = (
            i18n.text(Key::PathEntryReplaceQuestion),
            existing.display().to_string(),
        );
        let (saver, cx) = cx.add_window_view(|_, _| Saver {
            i18n: i18n.clone(),
            saved: Vec::new(),
        });
        let window = cx.window_handle();
        // The chooser answers `answered`, having asked about that name only.
        let mut save = |answered: &str, answer: Option<&str>| {
            saver.update(cx, |_, cx| {
                choose_new_path(
                    window,
                    directory.path(),
                    Some("sample.cayentheme"),
                    Some("cayentheme"),
                    Saving::WritesOver,
                    cx,
                    |saver: &mut Saver, path, _, _| saver.saved.push(path),
                );
            });
            let answered = directory.path().join(answered);
            cx.simulate_new_path_selection(|_| Some(answered));
            cx.run_until_parked();
            let asked = cx.pending_prompt();
            if let Some(answer) = answer {
                cx.simulate_prompt_answer(answer);
                cx.run_until_parked();
            }
            let saved = saver.update(cx, |saver, _| std::mem::take(&mut saver.saved));
            (asked, saved)
        };

        // `sample` is not there, so the chooser did not ask; saving to
        // `sample.cayentheme` would write over it.
        assert_eq!(
            save("sample", Some("Cancel")),
            (Some(question.clone()), vec![None])
        );
        assert_eq!(
            save("sample", Some("Replace")),
            (Some(question), vec![Some(existing.clone())])
        );
        // The chooser asked about the name saved to, or nothing is there.
        assert_eq!(
            save("sample.cayentheme", None),
            (None, vec![Some(existing.clone())])
        );
        let new = directory.path().join("new.cayentheme");
        assert_eq!(save("new", None), (None, vec![Some(new)]));
        assert_eq!(std::fs::read(&existing).unwrap(), b"keep");
    }

    #[gpui::test]
    fn fallback_confirmation_is_keyboard_operable(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_prompt_builder(gpui::fallback_prompt_renderer));
        let (host, cx) = cx.add_window_view(|_, _| Saver {
            i18n: Localizer::new(Language::English),
            saved: Vec::new(),
        });
        let window = cx.window_handle();

        let prompt = host.update(cx, |_, cx| {
            window.update(cx, |_, window, cx| {
                window.os_prompt(
                    PromptLevel::Warning,
                    "Replace?",
                    None,
                    &[PromptButton::new("Replace"), PromptButton::cancel("Cancel")],
                    cx,
                )
            })
        });
        let mut visual = gpui::VisualTestContext::from_window(window, cx);
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        assert_eq!(prompt.unwrap().try_recv(), Ok(Some(1)));

        let prompt = host.update(cx, |_, cx| {
            window.update(cx, |_, window, cx| {
                window.os_prompt(
                    PromptLevel::Warning,
                    "Replace?",
                    None,
                    &[PromptButton::new("Replace"), PromptButton::cancel("Cancel")],
                    cx,
                )
            })
        });
        visual.run_until_parked();
        // Cancel has the initial focus; Shift+Tab selects Replace.
        visual.simulate_keystrokes("shift-tab space");
        visual.run_until_parked();
        assert_eq!(prompt.unwrap().try_recv(), Ok(Some(0)));

        let prompt = host.update(cx, |_, cx| {
            window.update(cx, |_, window, cx| {
                window.os_prompt(
                    PromptLevel::Warning,
                    "Replace?",
                    None,
                    &[PromptButton::new("Replace"), PromptButton::cancel("Cancel")],
                    cx,
                )
            })
        });
        visual.simulate_keystrokes("tab enter");
        visual.run_until_parked();
        assert_eq!(prompt.unwrap().try_recv(), Ok(Some(0)));

        let prompt = host.update(cx, |_, cx| {
            window.update(cx, |_, window, cx| {
                window.os_prompt(
                    PromptLevel::Warning,
                    "Replace?",
                    None,
                    &[PromptButton::new("Replace"), PromptButton::cancel("Cancel")],
                    cx,
                )
            })
        });
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        assert_eq!(prompt.unwrap().try_recv(), Ok(Some(1)));

        let prompt = host.update(cx, |_, cx| {
            window.update(cx, |_, window, cx| {
                window.os_prompt(
                    PromptLevel::Warning,
                    "Replace?",
                    None,
                    &[PromptButton::new("Replace"), PromptButton::cancel("Cancel")],
                    cx,
                )
            })
        });
        visual.run_until_parked();
        visual.simulate_keystrokes("tab");
        let cancel = visual.debug_bounds("fallback-prompt-cancel").unwrap();
        visual.simulate_mouse_down(
            cancel.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        visual.simulate_mouse_move(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        visual.simulate_mouse_up(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        assert_eq!(prompt.unwrap().try_recv(), Ok(Some(1)));
    }

    #[gpui::test]
    fn an_entered_path_answers_in_place_of_the_chooser(cx: &mut TestAppContext) {
        let here = std::env::current_dir().unwrap();
        assert_eq!(entered(here.to_str().unwrap(), "enter", cx), vec![Some(7)]);
    }

    #[gpui::test]
    fn leaving_the_path_entry_is_a_cancel(cx: &mut TestAppContext) {
        assert_eq!(entered("", "escape", cx), vec![None]);
    }

    #[gpui::test]
    fn a_path_that_cannot_be_used_keeps_the_entry_open(cx: &mut TestAppContext) {
        assert_eq!(entered("/no/such/folder", "enter", cx), vec![]);
        assert_eq!(cx.update(|cx| cx.windows().len()), 2);
    }
}
