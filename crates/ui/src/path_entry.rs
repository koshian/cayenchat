// SPDX-License-Identifier: GPL-3.0-only
//! Typing a path where the system's file chooser could not be opened (#1339):
//! Linux and FreeBSD without a D-Bus session bus or XDG Desktop Portal. Only
//! `file_dialog` opens it, as a dialog window of its own, so it covers no
//! question of the window that asked.

use std::{
    io,
    path::{Path, PathBuf},
};

use cayenchat_model::display;
use futures_channel::oneshot;
use gpui::{prelude::*, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    collapsible::Collapsible,
    input::{Escape, IndentInline, Input, InputEvent, InputState, OutdentInline, Position},
};

use crate::{
    FocusNextField, FocusPreviousField, button_order, decorations,
    localization::{Key, Localizer},
    os_text::WindowOsText,
    settings_theme,
};

/// The longest part of the library's error that is shown.
const REASON_LIMIT: usize = 500;

/// What the chooser that did not open was asked for.
#[derive(Clone)]
pub(crate) enum Request {
    /// Existing files or folders; one is entered.
    Open(PathPromptOptions),
    /// Where to save. `extension` is added to a name typed without one.
    Save {
        directory: PathBuf,
        name: Option<String>,
        extension: Option<&'static str>,
        saving: Saving,
    },
}

/// What saving does to a file already at the path, so the question about it
/// says what happens (#1351).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Saving {
    /// Writes over its contents; through a link, the file the link leads to.
    WritesOver,
    /// Adds to its end; through a link, the file the link leads to.
    Appends,
    /// Puts a new file in its place; a link is replaced, not what it leads to.
    ReplacesPath,
}

/// Adds `extension` to a path that has none, as both the chooser's and the
/// typed answer get it.
pub(crate) fn add_extension(path: &mut PathBuf, extension: Option<&str>) {
    if let Some(extension) = extension
        && path.extension().is_none()
    {
        path.set_extension(extension);
    }
}

/// Why a typed path cannot be used.
#[derive(Debug, PartialEq)]
enum Problem {
    Empty,
    Relative,
    Missing,
    NotFile,
    NotFolder,
    Extension,
    NoParent,
    IsFolder,
    Unreadable(String),
}

impl Problem {
    fn text(&self, i18n: &Localizer) -> String {
        i18n.text(match self {
            Self::Empty => Key::PathEntryEmpty,
            Self::Relative => Key::PathEntryRelative,
            Self::Missing => Key::PathEntryMissing,
            Self::NotFile => Key::PathEntryNotFile,
            Self::NotFolder => Key::PathEntryNotFolder,
            Self::Extension => Key::PathEntryExtension,
            Self::NoParent => Key::PathEntryNoParent,
            Self::IsFolder => Key::PathEntryIsFolder,
            Self::Unreadable(error) => return i18n.path_entry_unreadable(error),
        })
    }
}

/// A path that can be used.
#[derive(Debug, PartialEq)]
struct Checked {
    path: PathBuf,
    /// Saving would replace what is there, so it is asked first.
    replaces: bool,
    /// Where `path` leads, when it is a link. `path` is still what is
    /// answered: what saving does through it is the caller's, and the
    /// question tells it.
    link: Option<Link>,
}

/// Where a typed link leads.
#[derive(Debug, PartialEq)]
enum Link {
    /// A regular file, by its resolved path.
    File(PathBuf),
    /// Nothing. Saving through the link may create a new file.
    Nothing,
}

impl Saving {
    /// Whether saving goes through a link to what it leads to, so a link to
    /// nothing gets a new file there.
    fn follows_links(self) -> bool {
        match self {
            Self::WritesOver | Self::Appends => true,
            Self::ReplacesPath => false,
        }
    }
}

/// Checks `typed` against what was asked for. A leading `~` is `home`. This
/// reads the disk, which may be a slow share, so not on the UI thread.
fn check(request: &Request, typed: &str, home: Option<&Path>) -> Result<Checked, Problem> {
    if typed.is_empty() {
        return Err(Problem::Empty);
    }
    let mut path = match (typed.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_owned(),
        (Some(rest), Some(home)) if rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(typed),
    };
    // A relative path would depend on where the app was started from, and
    // some of the chosen paths are kept in the settings.
    if !path.is_absolute() {
        return Err(Problem::Relative);
    }
    let unreadable = |error: io::Error| Problem::Unreadable(error.to_string());
    match request {
        Request::Open(options) => {
            let metadata = match std::fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Err(Problem::Missing);
                }
                Err(error) => return Err(unreadable(error)),
            };
            if options.directories && metadata.is_dir() {
                // A folder has no extension to match.
            } else if !options.files {
                return Err(Problem::NotFolder);
            } else if !metadata.is_file() {
                return Err(Problem::NotFile);
            } else if let Some(filter) = &options.filter
                && !path.extension().is_some_and(|extension| {
                    filter
                        .extensions
                        .iter()
                        .any(|accepted| extension.eq_ignore_ascii_case(accepted.as_str()))
                })
            {
                return Err(Problem::Extension);
            }
            Ok(Checked {
                path,
                replaces: false,
                link: None,
            })
        }
        Request::Save { extension, .. } => {
            if typed.ends_with('/') || path.file_name().is_none() || path.is_dir() {
                return Err(Problem::IsFolder);
            }
            if extension.is_some() && path.extension().is_none() {
                add_extension(&mut path, *extension);
                if path.is_dir() {
                    return Err(Problem::IsFolder);
                }
            }
            if !path.parent().is_some_and(Path::is_dir) {
                return Err(Problem::NoParent);
            }
            let (replaces, link) = found(&path)?;
            Ok(Checked {
                path,
                replaces,
                link,
            })
        }
    }
}

/// What is already at a save destination: whether saving replaces it, and
/// where it leads when it is a link. Only a regular file is written over:
/// opening a FIFO for writing blocks until someone reads it. Links are
/// followed. This is early feedback only; the writer's
/// `file_dialog::open_regular` is what guarantees it (#1350).
fn found(path: &Path) -> Result<(bool, Option<Link>), Problem> {
    let unreadable = |error: io::Error| Problem::Unreadable(error.to_string());
    Ok(match std::fs::metadata(path) {
        // The question names the file the link leads to, whose contents may
        // be what is lost.
        Ok(metadata) if metadata.is_file() => match path.is_symlink() {
            true => (
                true,
                Some(Link::File(std::fs::canonicalize(path).map_err(unreadable)?)),
            ),
            false => (true, None),
        },
        Ok(_) => return Err(Problem::NotFile),
        // A link to nothing is still asked about: saving through it may
        // create a new file. Do not resolve or display its target; following
        // a chain correctly would need our own link walker.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if path.is_symlink() {
                (true, Some(Link::Nothing))
            } else {
                (false, None)
            }
        }
        Err(error) => return Err(unreadable(error)),
    })
}

/// What the system's chooser was not asked about: `path` is its answer with
/// the extension added afterwards, a name the chooser did not check (#1404).
/// `None` when saving replaces nothing there; a destination that cannot be
/// written over is left to the writer, which refuses it. This reads the
/// disk, so not on the UI thread.
pub(crate) fn unasked_replacement(path: PathBuf) -> Option<Replacement> {
    match found(&path) {
        Ok((true, link)) => Some(Replacement(Checked {
            path,
            replaces: true,
            link,
        })),
        _ => None,
    }
}

/// Something at a chosen save destination that saving replaces.
pub(crate) struct Replacement(Checked);

impl Replacement {
    /// The question asked about it, the same as the path entry's: its title,
    /// the lines under it and the button that answers yes.
    pub(crate) fn question(&self, saving: Saving, i18n: &Localizer) -> (String, String, String) {
        let (question, confirm) = replace_question(saving, &self.0);
        (
            i18n.text(question),
            replace_details(saving, &self.0, i18n).join("\n"),
            i18n.text(confirm),
        )
    }

    pub(crate) fn into_path(self) -> PathBuf {
        self.0.path
    }
}

impl Request {
    /// What saving does to a file already there; opening asks nothing.
    fn saving(&self) -> Saving {
        match self {
            Self::Open(_) => Saving::WritesOver,
            Self::Save { saving, .. } => *saving,
        }
    }
}

/// The question about something already there and the button that answers
/// yes. Through a link to nothing, saving that follows it creates a file.
fn replace_question(saving: Saving, checked: &Checked) -> (Key, Key) {
    if saving.follows_links() && matches!(checked.link, Some(Link::Nothing)) {
        return (Key::PathEntryCreateQuestion, Key::PathEntryCreate);
    }
    match saving {
        Saving::Appends => (Key::PathEntryAppendQuestion, Key::PathEntryAppend),
        Saving::WritesOver | Saving::ReplacesPath => {
            (Key::PathEntryReplaceQuestion, Key::PathEntryReplace)
        }
    }
}

/// The lines under that question: the typed path and, for links to existing
/// files, the resolved file path or, for a replaced dangling link, what is
/// replaced.
fn replace_details(saving: Saving, checked: &Checked, i18n: &Localizer) -> Vec<String> {
    let shown = |path: &Path| display::shown_line(&path.display().to_string(), None);
    let mut lines = vec![shown(&checked.path)];
    match &checked.link {
        Some(Link::File(target)) => {
            let target = shown(target);
            lines.push(match saving {
                Saving::WritesOver => i18n.path_entry_link_written_over(&target),
                Saving::Appends => i18n.path_entry_link_appended(&target),
                Saving::ReplacesPath => i18n.path_entry_link_replaced(&target),
            });
        }
        Some(Link::Nothing) if saving == Saving::ReplacesPath => {
            lines.push(i18n.text(Key::PathEntryDanglingLinkReplaced));
        }
        // A dangling link's eventual target is intentionally not shown.
        Some(Link::Nothing) | None => {}
    }
    lines
}

/// Opens the dialog. The receiver gets the entered path, or `None` on Cancel;
/// closing the window drops it, which is a cancel too. `None` when no window
/// could be opened. `reason` is the library's error, shown as a detail.
pub(crate) fn open(
    request: Request,
    i18n: Localizer,
    reason: &str,
    cx: &mut App,
) -> Option<oneshot::Receiver<Option<PathBuf>>> {
    let (sender, receiver) = oneshot::channel();
    let title = i18n.text(match &request {
        Request::Open(options) if !options.files => Key::PathEntryFolderTitle,
        Request::Open(_) => Key::PathEntryOpenTitle,
        Request::Save { .. } => Key::PathEntrySaveTitle,
    });
    let reason = display::shown_line(reason, Some(REASON_LIMIT));
    settings_theme::ensure_kit(cx);
    // Tall enough for a bus error to be read once the details are open.
    let size_wanted = size(px(520.), px(380.));
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(crate::APP_ID.into()),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size_wanted,
                cx,
            ))),
            window_min_size: Some(size(px(360.), px(260.))),
            kind: WindowKind::Dialog,
            is_minimizable: false,
            titlebar: Some(TitlebarOptions {
                title: Some(title.clone().into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            window.os_set_title(&title);
            cx.new(|cx| PathEntry::new(request, i18n, title, reason, sender, window, cx))
        },
    );
    match opened {
        Ok(_) => Some(receiver),
        Err(error) => {
            log::warn!("Could not open the path entry window: {error}");
            None
        }
    }
}

struct PathEntry {
    request: Request,
    i18n: Localizer,
    title: SharedString,
    reason: SharedString,
    input: Entity<InputState>,
    show_reason: bool,
    problem: Option<String>,
    /// The path asked about before it is replaced. The question is part of
    /// this window: GPUI's own prompt on Linux takes no keys but Escape.
    replacing: Option<Checked>,
    /// Cancel of that question, which has the focus when it is asked.
    keep_focus: FocusHandle,
    /// The Kit's Escape ended a composition; its key is not for the window.
    escape_ended_composition: bool,
    answer: Option<oneshot::Sender<Option<PathBuf>>>,
    checking: Option<Task<()>>,
    _input_events: Subscription,
}

impl PathEntry {
    fn new(
        request: Request,
        i18n: Localizer,
        title: String,
        reason: String,
        answer: oneshot::Sender<Option<PathBuf>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let start = match &request {
            Request::Open(_) => String::new(),
            // With no name the folder is shown ending in `/`, ready for one.
            Request::Save {
                directory, name, ..
            } => directory
                .join(name.as_deref().unwrap_or_default())
                .to_string_lossy()
                .into_owned(),
        };
        let end = start.encode_utf16().count() as u32;
        let input = cx.new(|cx| InputState::new(window, cx).default_value(start));
        input.update(cx, |input, cx| input.focus(window, cx));
        // A long path starts scrolled to its beginning, hiding the file name.
        // The caret can bring the end into view only once the field is laid out.
        let field = input.clone();
        window.on_next_frame(move |window, cx| {
            field.update(cx, |input, cx| {
                input.set_cursor_position(Position::new(0, end), window, cx)
            });
        });
        let input_events =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.accept(window, cx),
                InputEvent::Change => {
                    this.problem = None;
                    cx.notify();
                }
                _ => {}
            });
        Self {
            request,
            i18n,
            title: title.into(),
            reason: reason.into(),
            input,
            show_reason: false,
            problem: None,
            replacing: None,
            keep_focus: cx.focus_handle(),
            escape_ended_composition: false,
            answer: Some(answer),
            checking: None,
            _input_events: input_events,
        }
    }

    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // One check at a time: a slow share holds a worker for each.
        if self.checking.is_some() {
            return;
        }
        let typed = self.input.read(cx).value().to_string();
        let request = self.request.clone();
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from);
        let checked = typed.clone();
        let checking =
            cx.background_spawn(async move { check(&request, &checked, home.as_deref()) });
        self.checking = Some(cx.spawn_in(window, async move |this, cx| {
            let result = checking.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.checking = None;
                // Edited meanwhile: this is not about what is there now.
                if this.input.read(cx).value() != typed.as_str() {
                    return;
                }
                match result {
                    Err(problem) => this.problem = Some(problem.text(&this.i18n)),
                    Ok(Checked {
                        path,
                        replaces: false,
                        ..
                    }) => this.finish(Some(path), window),
                    Ok(checked) => {
                        this.replacing = Some(checked);
                        this.keep_focus.focus(window, cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Leaves the question about replacing; the typed path is still there.
    fn keep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.replacing = None;
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn escape_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ended_composition = std::mem::take(&mut self.escape_ended_composition);
        let keystroke = &event.keystroke;
        if keystroke.key != "escape"
            || keystroke.modifiers.modified()
            || keystroke.is_ime_in_progress()
            || ended_composition
            || window.focused_input_is_composing(cx)
        {
            return;
        }
        cx.stop_propagation();
        if self.replacing.is_some() {
            self.keep(window, cx);
        } else {
            self.finish(None, window);
        }
    }

    fn finish(&mut self, chosen: Option<PathBuf>, window: &mut Window) {
        if let Some(answer) = self.answer.take() {
            let _ = answer.send(chosen);
        }
        window.remove_window();
    }

    fn content(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = settings_theme::palette(cx);
        let extensions = match &self.request {
            Request::Open(options) => options.filter.as_ref().map(|filter| {
                let list: Vec<&str> = filter.extensions.iter().map(|e| e.as_str()).collect();
                self.i18n.path_entry_extensions(&list.join(", "))
            }),
            Request::Save { .. } => None,
        };
        let accept = self.i18n.text(match &self.request {
            Request::Open(options) if !options.files => Key::PathEntrySelect,
            Request::Open(_) => Key::PathEntryOpen,
            Request::Save { .. } => Key::PathEntrySave,
        });
        let frame = div()
            .id("path-entry")
            .key_context("PathEntry")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .text_color(theme.text)
            .text_size(px(13.))
            .when_some(settings_theme::current(cx), |d, native| {
                d.font_family(native.defaults.font.family.clone())
                    .text_size(px(native.defaults.font.size))
            })
            // The Kit's field takes Tab for indenting; here it moves on.
            .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|_, _: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|_, _: &FocusNextField, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPreviousField, window, cx| window.focus_prev(cx)))
            // Seen before the Kit's field handles it and ends the composition.
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.escape_ended_composition = window.focused_input_is_composing(cx);
            }))
            .on_key_down(
                cx.listener(|this, event, window, cx| this.escape_key_down(event, window, cx)),
            );
        let body = div()
            .id("path-entry-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_2();
        let buttons = button_order::row(div().flex().justify_end().gap_2().p_4());
        if let Some(checked) = &self.replacing {
            let saving = self.request.saving();
            let (question, confirm) = replace_question(saving, checked);
            return frame
                .child(
                    body.child(
                        div()
                            .debug_selector(|| "path-entry-question".into())
                            .child(self.i18n.text(question)),
                    )
                    .children(replace_details(saving, checked, &self.i18n)),
                )
                .child(
                    buttons
                        .child(
                            Button::new("path-entry-replace")
                                .primary()
                                .label(self.i18n.text(confirm))
                                .on_click(cx.listener(|this, _, window, _| {
                                    let path = this.replacing.take().map(|checked| checked.path);
                                    this.finish(path, window);
                                })),
                        )
                        .child(
                            Button::new("path-entry-keep")
                                .track_focus(&self.keep_focus)
                                .label(self.i18n.text(Key::Cancel))
                                .on_click(cx.listener(|this, _, window, cx| this.keep(window, cx))),
                        ),
                );
        }
        frame
            .child(
                body.child(self.i18n.text(Key::PathEntryMessage))
                    .child(Input::new(&self.input).aria_label(self.title.clone()))
                    .children(extensions)
                    .children(self.problem.clone().map(|problem| {
                        div()
                            .debug_selector(|| "path-entry-problem".into())
                            .text_color(theme.warning)
                            .child(problem)
                    }))
                    .child(self.i18n.text(Key::PathEntryRequirement))
                    .child(
                        div().flex().child(
                            Button::new("path-entry-details")
                                .outline()
                                .label(self.i18n.text(Key::PathEntryDetails))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_reason = !this.show_reason;
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        Collapsible::new()
                            .open(self.show_reason)
                            .content(div().child(self.reason.clone())),
                    ),
            )
            .child(
                buttons
                    .child(
                        Button::new("path-entry-accept")
                            .primary()
                            .label(accept)
                            .on_click(cx.listener(|this, _, window, cx| this.accept(window, cx))),
                    )
                    .child(
                        Button::new("path-entry-cancel")
                            .label(self.i18n.text(Key::Cancel))
                            .on_click(cx.listener(|this, _, window, _| this.finish(None, window))),
                    ),
            )
    }
}

impl Render for PathEntry {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        settings_theme::sync_kit(cx);
        let content = self.content(cx).into_any_element();
        decorations::window_frame(window, cx, self.title.clone(), content)
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` would take the place of `#[test]`.
    use super::{
        Checked, Link, Problem, Request, Saving, check, replace_details, replace_question,
    };
    use crate::localization::{Key, Localizer};
    use cayenchat_model::display;
    use cayenchat_storage::Language;
    use gpui::{PathPromptFilter, PathPromptOptions, SharedString};
    use std::path::PathBuf;

    fn open_request(directories: bool, extensions: &[&'static str]) -> Request {
        Request::Open(PathPromptOptions {
            files: !directories,
            directories,
            multiple: false,
            prompt: None,
            filter: (!extensions.is_empty()).then(|| PathPromptFilter {
                name: "Images".into(),
                extensions: extensions.iter().map(|e| SharedString::from(*e)).collect(),
            }),
        })
    }

    fn save_request(extension: Option<&'static str>) -> Request {
        Request::Save {
            directory: PathBuf::from("/"),
            name: None,
            extension,
            saving: Saving::WritesOver,
        }
    }

    /// A folder holding `picture.PNG`, `note.txt` and the folder `sub`.
    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "cayenchat-path-entry-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("picture.PNG"), b"x").unwrap();
        std::fs::write(root.join("note.txt"), b"x").unwrap();
        root
    }

    fn checked(path: PathBuf, replaces: bool) -> Result<Checked, Problem> {
        Ok(Checked {
            path,
            replaces,
            link: None,
        })
    }

    #[test]
    fn opening_needs_an_existing_item_of_the_asked_kind_and_extension() {
        let root = folder("open");
        let at = |name: &str| root.join(name).to_str().unwrap().to_owned();
        let images = open_request(false, &["png"]);
        let check_in = |request: &Request, typed: &str| check(request, typed, None);

        assert_eq!(
            check_in(&images, &at("picture.PNG")),
            checked(root.join("picture.PNG"), false)
        );
        assert_eq!(check_in(&images, ""), Err(Problem::Empty));
        assert_eq!(check_in(&images, "picture.PNG"), Err(Problem::Relative));
        assert_eq!(check_in(&images, &at("gone.png")), Err(Problem::Missing));
        assert_eq!(check_in(&images, &at("sub")), Err(Problem::NotFile));
        assert_eq!(check_in(&images, &at("note.txt")), Err(Problem::Extension));
        assert_eq!(
            check_in(&open_request(false, &[]), &at("note.txt")),
            checked(root.join("note.txt"), false)
        );

        let folders = open_request(true, &[]);
        assert_eq!(
            check_in(&folders, &at("sub")),
            checked(root.join("sub"), false)
        );
        assert_eq!(check_in(&folders, &at("note.txt")), Err(Problem::NotFolder));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn saving_needs_a_parent_folder_and_tells_what_it_replaces() {
        let root = folder("save");
        let at = |name: &str| root.join(name).to_str().unwrap().to_owned();
        let plain = save_request(None);
        let check_in = |request: &Request, typed: &str| check(request, typed, None);

        assert_eq!(
            check_in(&plain, &at("new.json")),
            checked(root.join("new.json"), false)
        );
        assert_eq!(
            check_in(&plain, &at("note.txt")),
            checked(root.join("note.txt"), true)
        );
        assert_eq!(check_in(&plain, &at("no/new.json")), Err(Problem::NoParent));
        assert_eq!(
            check_in(&plain, &at("note.txt/new")),
            Err(Problem::NoParent)
        );
        assert_eq!(check_in(&plain, &at("sub")), Err(Problem::IsFolder));
        assert_eq!(check_in(&plain, &at("new/")), Err(Problem::IsFolder));

        // The name that will really be written is the one asked about.
        std::fs::write(root.join("night.cayentheme"), b"x").unwrap();
        assert_eq!(
            check_in(&save_request(Some("cayentheme")), &at("night")),
            checked(root.join("night.cayentheme"), true)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn saving_writes_over_nothing_but_a_regular_file() {
        use std::os::unix::{fs::symlink, net::UnixListener};

        let root = folder("special");
        let at = |name: &str| root.join(name).to_str().unwrap().to_owned();
        let plain = save_request(None);
        let check_in = |typed: &str| check(&plain, typed, None);

        assert!(
            std::process::Command::new("mkfifo")
                .arg(root.join("fifo"))
                .status()
                .unwrap()
                .success()
        );
        symlink(root.join("fifo"), root.join("to-fifo")).unwrap();
        // A socket's path has a short limit, which the temporary folder is
        // within on Linux; elsewhere the FIFO stands for both.
        let socket = UnixListener::bind(root.join("socket")).ok();
        assert_eq!(check_in(&at("fifo")), Err(Problem::NotFile));
        assert_eq!(check_in(&at("to-fifo")), Err(Problem::NotFile));
        if socket.is_some() {
            assert_eq!(check_in(&at("socket")), Err(Problem::NotFile));
        }

        // The name with the added extension is the one looked at.
        symlink(root.join("fifo"), root.join("night.cayentheme")).unwrap();
        assert_eq!(
            check(&save_request(Some("cayentheme")), &at("night"), None),
            Err(Problem::NotFile)
        );

        // A link to a file is answered as typed, naming the file it leads to.
        let note = std::fs::canonicalize(root.join("note.txt")).unwrap();
        let through_link = |link: &str| {
            Ok(Checked {
                path: root.join(link),
                replaces: true,
                link: Some(Link::File(note.clone())),
            })
        };
        symlink(root.join("note.txt"), root.join("to-file")).unwrap();
        assert_eq!(check_in(&at("to-file")), through_link("to-file"));
        symlink("note.txt", root.join("relative")).unwrap();
        assert_eq!(check_in(&at("relative")), through_link("relative"));
        symlink(root.join("to-file"), root.join("to-link")).unwrap();
        assert_eq!(check_in(&at("to-link")), through_link("to-link"));
        // A link to nothing is asked about without resolving its target.
        let to_nothing = |link: &str| {
            Ok(Checked {
                path: root.join(link),
                replaces: true,
                link: Some(Link::Nothing),
            })
        };
        symlink(root.join("gone"), root.join("dangling")).unwrap();
        assert_eq!(check_in(&at("dangling")), to_nothing("dangling"));
        symlink("gone", root.join("relative-dangling")).unwrap();
        assert_eq!(
            check_in(&at("relative-dangling")),
            to_nothing("relative-dangling")
        );

        // Do not report an intermediate link as the creation target. The
        // confirmed input path still follows the whole chain when written.
        symlink(root.join("final"), root.join("inner")).unwrap();
        symlink(root.join("inner"), root.join("outer")).unwrap();
        let checked = check_in(&at("outer")).unwrap();
        assert_eq!(checked.link, Some(Link::Nothing));
        let i18n = Localizer::new(Language::English);
        assert_eq!(
            replace_details(Saving::Appends, &checked, &i18n),
            vec![display::shown_line(&at("outer"), None)]
        );
        std::fs::write(&checked.path, b"created through both links").unwrap();
        assert_eq!(
            std::fs::read(root.join("final")).unwrap(),
            b"created through both links"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The path asked about is the one the caller gets and saves to, even when
    /// it is a link to a name without the extension next to one with it.
    #[cfg(unix)]
    #[test]
    fn the_path_asked_about_is_the_path_saved_to() {
        let root = folder("link-extension");
        std::fs::write(root.join("theme-target"), b"target").unwrap();
        std::fs::write(root.join("theme-target.cayentheme"), b"other").unwrap();
        let link = root.join("theme-link.cayentheme");
        std::os::unix::fs::symlink(root.join("theme-target"), &link).unwrap();
        let typed = root.join("theme-link");
        let answer = check(
            &save_request(Some("cayentheme")),
            typed.to_str().unwrap(),
            None,
        )
        .unwrap();
        let target = std::fs::canonicalize(root.join("theme-target")).unwrap();
        assert_eq!(answer.path, link);
        assert_eq!(answer.link, Some(Link::File(target.clone())));
        // `file_dialog` adds the extension to what it gets; this has it.
        let mut saved = answer.path.clone();
        super::add_extension(&mut saved, Some("cayentheme"));
        assert_eq!(saved, link);
        // Written in place as the theme export does, the shown file changes
        // and the other one is left alone.
        std::fs::write(&saved, b"theme").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"theme");
        assert_eq!(
            std::fs::read(root.join("theme-target.cayentheme")).unwrap(),
            b"other"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_question_says_what_saving_does_to_the_file() {
        let i18n = Localizer::new(Language::English);
        let raw_target = "/home/a/real\u{202e}\nlog";
        let at = |link: Option<Link>| Checked {
            path: PathBuf::from("/home/a/to\u{202e}file"),
            replaces: true,
            link,
        };
        let plain = at(None);
        let linked = at(Some(Link::File(PathBuf::from(raw_target))));
        let to_nothing = at(Some(Link::Nothing));
        let replace = (Key::PathEntryReplaceQuestion, Key::PathEntryReplace);
        let append = (Key::PathEntryAppendQuestion, Key::PathEntryAppend);
        let create = (Key::PathEntryCreateQuestion, Key::PathEntryCreate);
        for checked in [&plain, &linked] {
            assert_eq!(replace_question(Saving::WritesOver, checked), replace);
            assert_eq!(replace_question(Saving::Appends, checked), append);
            assert_eq!(replace_question(Saving::ReplacesPath, checked), replace);
        }
        // Through a link to nothing, saving creates a file; replacing the
        // link itself keeps the ordinary replace question.
        assert_eq!(replace_question(Saving::WritesOver, &to_nothing), create);
        assert_eq!(replace_question(Saving::Appends, &to_nothing), create);
        assert_eq!(replace_question(Saving::ReplacesPath, &to_nothing), replace);

        // A file that is not a link: only the path.
        let shown = display::shown_line("/home/a/to\u{202e}file", None);
        assert!(!shown.contains('\u{202e}'));
        for saving in [Saving::WritesOver, Saving::Appends, Saving::ReplacesPath] {
            assert_eq!(replace_details(saving, &plain, &i18n), vec![shown.clone()]);
        }

        // A link to nothing shows creation through the link, or its
        // replacement for settings export.
        for saving in [Saving::WritesOver, Saving::Appends] {
            assert_eq!(
                replace_details(saving, &to_nothing, &i18n),
                vec![shown.clone()]
            );
        }
        assert_eq!(
            replace_details(Saving::ReplacesPath, &to_nothing, &i18n),
            vec![shown.clone(), i18n.text(Key::PathEntryDanglingLinkReplaced)]
        );
        let japanese = Localizer::new(Language::Japanese);
        assert_eq!(
            replace_details(Saving::ReplacesPath, &to_nothing, &japanese),
            vec![
                shown.clone(),
                japanese.text(Key::PathEntryDanglingLinkReplaced)
            ]
        );

        // A link: the file it leads to, as safely shown, and what happens.
        let target = display::shown_line(raw_target, None);
        let said = [
            (
                Saving::WritesOver,
                i18n.path_entry_link_written_over(&target),
            ),
            (Saving::Appends, i18n.path_entry_link_appended(&target)),
            (Saving::ReplacesPath, i18n.path_entry_link_replaced(&target)),
        ];
        for (saving, line) in said {
            assert_eq!(
                replace_details(saving, &linked, &i18n),
                vec![shown.clone(), line]
            );
        }
        assert!(!target.contains(['\u{202e}', '\n']));
    }

    #[test]
    fn a_leading_tilde_is_the_home_folder() {
        let root = folder("home");
        let any = open_request(false, &[]);
        assert_eq!(
            check(&any, "~/note.txt", Some(&root)),
            checked(root.join("note.txt"), false)
        );
        assert_eq!(
            check(&open_request(true, &[]), "~", Some(&root)),
            checked(root.clone(), false)
        );
        // Another user's home is not looked up, and without a home folder
        // nothing is expanded.
        assert_eq!(
            check(&any, "~other/note.txt", Some(&root)),
            Err(Problem::Relative)
        );
        assert_eq!(check(&any, "~/note.txt", None), Err(Problem::Relative));
        std::fs::remove_dir_all(root).unwrap();
    }
}
