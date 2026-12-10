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
    sync::Arc,
};

use futures_channel::oneshot;
use gpui::{AnyWindowHandle, Context, PathPromptOptions, PromptButton, PromptLevel, Window};

use crate::{
    ChatWindow, SettingsWindow,
    localization::{Key, Localizer},
    os_text::WindowOsText,
    path_entry::{self, Request},
};

/// Whether a path is typed where the chooser does not open.
const PATH_ENTRY: bool = cfg!(unix_desktop);

/// The path entry that stands in for a chooser, and how its path answers.
type Fallback<T> = Option<(Request, fn(Target) -> T)>;

/// A chosen path, with what was there when writing to it was agreed to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Target {
    pub(crate) path: PathBuf,
    pub(crate) agreed: Agreed,
}

/// What a save destination held when it was chosen, which `replace_file`
/// holds it to (#1350).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Agreed {
    /// The system's chooser asks about replacing on its own, and nothing ties
    /// its question to a file; a path to open has nothing to agree to.
    Unrecorded,
    /// Nothing was there, so nothing may be written over.
    New,
    /// This regular file was there, and replacing it was agreed to.
    File(AgreedFile),
}

/// The regular file a question to replace was about, held open from the
/// check until the target is dropped (written, cancelled or closed). While
/// it is open its inode is not freed, so no file made after the question,
/// such as one created where it was deleted, can have its identity.
#[derive(Clone, Debug)]
pub(crate) struct AgreedFile {
    id: FileId,
    _held: Option<Arc<File>>,
}

impl AgreedFile {
    /// Holds the regular file at `path`, needing no more permission on it
    /// than writing over it does. Linux holds it with `O_PATH`, which reads
    /// nothing and never waits on a FIFO. Elsewhere it is opened for reading
    /// as `open_regular` does, and a file that may not be read is recorded
    /// without being held.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(target_os = "linux")]
        let held = {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_PATH);
            Some(options.open(path)?)
        };
        #[cfg(not(target_os = "linux"))]
        let held = match open_regular(options, path) {
            Ok(file) => Some(file),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => None,
            Err(error) => return Err(error),
        };
        let metadata = match &held {
            Some(file) => file.metadata()?,
            None => std::fs::metadata(path)?,
        };
        if !metadata.is_file() {
            return Err(io::Error::other("Not a regular file"));
        }
        Ok(Self {
            id: FileId::of(&metadata),
            _held: held.map(Arc::new),
        })
    }
}

impl PartialEq for AgreedFile {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

/// Which file a regular file is. Only the path entry records one, and it
/// runs on Linux and FreeBSD; elsewhere every `FileId` is the same.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FileId {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl FileId {
    fn of(metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = metadata;
            Self {}
        }
    }
}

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
    let fallback: Fallback<Vec<PathBuf>> = PATH_ENTRY.then(|| {
        (
            Request::Open(options.clone()),
            (|chosen: Target| vec![chosen.path]) as _,
        )
    });
    #[allow(clippy::disallowed_methods)] // the gate
    let answer = cx.prompt_for_paths(options);
    deliver(window, answer, fallback, cx, done);
}

/// Asks where to save, starting in `directory`. A path chosen without
/// `extension` gets it. `done` gets `None` when nothing was chosen.
pub(crate) fn choose_new_path<V: FileDialogHost>(
    window: AnyWindowHandle,
    directory: &Path,
    suggested_name: Option<&str>,
    extension: Option<&'static str>,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<Target>, &mut Window, &mut Context<V>) + 'static,
) {
    let fallback: Fallback<Target> = PATH_ENTRY.then(|| {
        let request = Request::Save {
            directory: directory.to_owned(),
            name: suggested_name.map(str::to_owned),
            extension,
        };
        (request, std::convert::identity as _)
    });
    #[allow(clippy::disallowed_methods)] // the gate
    let answer = cx.prompt_for_new_path(directory, suggested_name);
    let answer = async move {
        answer.await.map(|answer| {
            answer.map(|path| {
                path.map(|path| Target {
                    path,
                    agreed: Agreed::Unrecorded,
                })
            })
        })
    };
    deliver(
        window,
        answer,
        fallback,
        cx,
        move |this, target, window, cx| {
            // The path entry has added it before asking about replacing.
            let target = target.map(|mut target| {
                if let Some(extension) = extension
                    && target.path.extension().is_none()
                {
                    target.path.set_extension(extension);
                }
                target
            });
            done(this, target, window, cx)
        },
    );
}

/// Opens a save destination with `options` (which must not truncate; see
/// `replace_file`). The guarantee that only a regular file is written is
/// here, judged from the opened handle, not in the chooser or the path
/// entry's check: those may be passed by or outdated by the time of writing
/// (#1350). Links are followed. Unix opens with `O_NONBLOCK`, so a FIFO
/// without a reader fails instead of waiting for one; it has no effect on
/// writes to a regular file.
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
        return Err(io::Error::other("Not a regular file"));
    }
    Ok(file)
}

/// Writes `contents` as the whole of the save destination, through
/// `open_regular`, holding it to what was agreed to (#1350): a new file is
/// created only where nothing is there, a link included, and an agreed file
/// is written over only if the opened handle is that file (still held open,
/// see `AgreedFile`), so what was swapped in after the question, such as a
/// link to another file or a file made where it was deleted, is left alone.
/// It is emptied only once it is known to be the file to replace.
pub(crate) fn replace_file(target: &Target, contents: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).truncate(false);
    match target.agreed {
        Agreed::Unrecorded => options.create(true),
        Agreed::New => options.create_new(true),
        Agreed::File(_) => &mut options,
    };
    let mut file = open_regular(options, &target.path)?;
    if let Agreed::File(agreed) = &target.agreed
        && FileId::of(&file.metadata()?) != agreed.id
    {
        return Err(io::Error::other(
            "The file was replaced after it was chosen",
        ));
    }
    file.set_len(0)?;
    file.write_all(contents)
}

/// Waits for the chooser's answer, or for the path entry's when the chooser
/// does not open and there is a `fallback`. `done` runs first, so what it
/// closes or focuses cannot take the keyboard from the report of a failure.
fn deliver<V: FileDialogHost, T: 'static, E: Display + 'static>(
    window: AnyWindowHandle,
    answer: impl Future<Output = Result<Result<Option<T>, E>, oneshot::Canceled>> + 'static,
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

    fn target(path: &Path, agreed: Agreed) -> Target {
        Target {
            path: path.to_owned(),
            agreed,
        }
    }

    /// What the path entry records for the regular file at `path`.
    fn agreed_file(path: &Path) -> Agreed {
        Agreed::File(AgreedFile::open(path).unwrap())
    }

    #[test]
    fn replacing_writes_a_new_or_regular_file_whole() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("night.cayentheme");
        // As the system's chooser answers.
        replace_file(&target(&path, Agreed::Unrecorded), b"first, longer").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first, longer");
        replace_file(&target(&path, Agreed::Unrecorded), b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        // As the path entry answers.
        let new = directory.path().join("new.cayentheme");
        replace_file(&target(&new, Agreed::New), b"new").unwrap();
        assert_eq!(std::fs::read(&new).unwrap(), b"new");
        replace_file(&target(&path, agreed_file(&path)), b"third").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"third");
        // A link is followed to the regular file it names, as the path entry
        // allows.
        #[cfg(unix)]
        {
            let link = directory.path().join("link.cayentheme");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            replace_file(&target(&link, Agreed::Unrecorded), b"fourth").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"fourth");
            replace_file(&target(&link, agreed_file(&link)), b"fifth").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"fifth");
        }
    }

    #[test]
    fn what_was_swapped_in_after_the_question_is_left_alone() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("night.cayentheme");
        let other = directory.path().join("other.txt");
        std::fs::write(&other, b"other").unwrap();

        // Nothing was there, and now a file is.
        let new = target(&path, Agreed::New);
        std::fs::write(&path, b"kept").unwrap();
        assert!(replace_file(&new, b"theme").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");

        // The file agreed to is gone.
        let agreed = target(&path, agreed_file(&path));
        std::fs::remove_file(&path).unwrap();
        assert!(replace_file(&agreed, b"theme").is_err());
        assert!(!path.exists());

        // Only Unix records which file it was (`FileId`).
        #[cfg(unix)]
        {
            // Another file was moved into its place.
            std::fs::write(&path, b"agreed").unwrap();
            let agreed = target(&path, agreed_file(&path));
            std::fs::rename(&other, &path).unwrap();
            let error = replace_file(&agreed, b"theme").unwrap_err();
            assert_eq!(
                error.to_string(),
                "The file was replaced after it was chosen"
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"other");

            // It was deleted and another file made under its name. The file
            // agreed to is still held, so the new one cannot reuse its inode
            // (#1350's second review).
            std::fs::write(&path, b"agreed").unwrap();
            let agreed = target(&path, agreed_file(&path));
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, b"remade").unwrap();
            let error = replace_file(&agreed, b"theme").unwrap_err();
            assert_eq!(
                error.to_string(),
                "The file was replaced after it was chosen"
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"remade");

            // A link to another regular file (#1350's review).
            std::fs::write(&path, b"agreed").unwrap();
            std::fs::write(&other, b"other").unwrap();
            let link = directory.path().join("link");
            std::os::unix::fs::symlink(&other, &link).unwrap();
            let agreed = target(&path, agreed_file(&path));
            std::fs::rename(&link, &path).unwrap();
            let error = replace_file(&agreed, b"theme").unwrap_err();
            assert_eq!(
                error.to_string(),
                "The file was replaced after it was chosen"
            );
            assert_eq!(std::fs::read(&other).unwrap(), b"other");

            let link = directory.path().join("link");
            std::os::unix::fs::symlink(&other, &link).unwrap();
            assert!(replace_file(&target(&link, Agreed::New), b"theme").is_err());
            assert_eq!(std::fs::read(&other).unwrap(), b"other");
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
        let regular = directory.path().join("regular");
        std::fs::write(&regular, b"x").unwrap();
        let was_regular = agreed_file(&regular);
        // A write that waits fails the test instead of hanging it.
        let within_a_while = |target: Target| {
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || sender.send(replace_file(&target, b"x")));
            receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("writing waited for a reader")
        };
        for path in [&fifo, &link] {
            for agreed in [Agreed::Unrecorded, was_regular.clone()] {
                // Without a reader the open fails instead of waiting for one.
                assert!(within_a_while(target(path, agreed.clone())).is_err());
                let _reader = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&fifo)
                    .unwrap();
                // With one it opens, and the kind is refused before any write.
                let error = within_a_while(target(path, agreed)).unwrap_err();
                assert_eq!(error.to_string(), "Not a regular file");
            }
        }
        assert!(replace_file(&target(directory.path(), Agreed::Unrecorded), b"x").is_err());
    }

    /// Asking about a file needs no permission writing over it does not
    /// (#1350's third review): one that may be written but not read is held
    /// and replaced, and one that may not even be written is still held, so
    /// a writer that renames over it (settings export) can go on.
    #[cfg(unix)]
    #[test]
    fn a_file_that_may_not_be_read_is_still_agreed_to() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let write_only = directory.path().join("write-only.cayentheme");
        std::fs::write(&write_only, b"old").unwrap();
        std::fs::set_permissions(&write_only, std::fs::Permissions::from_mode(0o200)).unwrap();
        replace_file(&target(&write_only, agreed_file(&write_only)), b"new").unwrap();
        std::fs::set_permissions(&write_only, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&write_only).unwrap(), b"new");
        std::fs::set_permissions(&write_only, std::fs::Permissions::from_mode(0o200)).unwrap();
        let closed = directory.path().join("closed.json");
        std::fs::write(&closed, b"old").unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert!(AgreedFile::open(&closed).is_ok());

        // What was held is still told from a file made where it was deleted.
        // Elsewhere a file that may not be read is not held.
        #[cfg(target_os = "linux")]
        {
            let agreed = target(&write_only, agreed_file(&write_only));
            std::fs::remove_file(&write_only).unwrap();
            std::fs::write(&write_only, b"remade").unwrap();
            assert!(replace_file(&agreed, b"theme").is_err());
            assert_eq!(std::fs::read(&write_only).unwrap(), b"remade");
        }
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
