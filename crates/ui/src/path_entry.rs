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
    },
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
    /// The typed path, when it is a link and `path` the file it leads to.
    link: Option<PathBuf>,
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
            if let Some(extension) = extension
                && path.extension().is_none()
            {
                path.set_extension(extension);
                if path.is_dir() {
                    return Err(Problem::IsFolder);
                }
            }
            if !path.parent().is_some_and(Path::is_dir) {
                return Err(Problem::NoParent);
            }
            // Only a regular file is written over: opening a FIFO for writing
            // blocks until someone reads it. Links are followed.
            match std::fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => {}
                Ok(_) => return Err(Problem::NotFile),
                // A link to nothing is still something that is there; it is
                // asked about by its own path, as nothing is lost.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let replaces = path.is_symlink();
                    return Ok(Checked {
                        path,
                        replaces,
                        link: None,
                    });
                }
                Err(error) => return Err(unreadable(error)),
            }
            // A link to a file: the file is what is asked about and answered,
            // so every caller writes over it the same way, whether it writes
            // in place or renames over the path it gets (D112).
            if !path.is_symlink() {
                return Ok(Checked {
                    path,
                    replaces: true,
                    link: None,
                });
            }
            let target = std::fs::canonicalize(&path).map_err(unreadable)?;
            Ok(Checked {
                path: target,
                replaces: true,
                link: Some(path),
            })
        }
    }
}

/// The lines under the question about replacing: the file written over and,
/// when a link was typed, that it leads there.
fn replace_details(checked: &Checked, i18n: &Localizer) -> Vec<String> {
    let shown = |path: &Path| display::shown_line(&path.display().to_string(), None);
    let mut lines = vec![shown(&checked.path)];
    lines.extend(
        checked
            .link
            .as_deref()
            .map(|link| i18n.path_entry_replace_link(&shown(link))),
    );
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
            return frame
                .child(
                    body.child(
                        div()
                            .debug_selector(|| "path-entry-question".into())
                            .child(self.i18n.text(Key::PathEntryReplaceQuestion)),
                    )
                    .children(replace_details(checked, &self.i18n)),
                )
                .child(
                    buttons
                        .child(
                            Button::new("path-entry-replace")
                                .primary()
                                .label(self.i18n.text(Key::PathEntryReplace))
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
    use super::{Checked, Problem, Request, check, replace_details};
    use crate::localization::Localizer;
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
    fn the_question_shows_the_file_replaced_and_the_link_typed() {
        let i18n = Localizer::new(Language::English);
        let plain = Checked {
            path: PathBuf::from("/home/a/note.txt"),
            replaces: true,
            link: None,
        };
        assert_eq!(replace_details(&plain, &i18n), vec!["/home/a/note.txt"]);
        let linked = Checked {
            link: Some(PathBuf::from("/home/a/to\u{202e}file")),
            ..plain
        };
        let lines = replace_details(&linked, &i18n);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "/home/a/note.txt");
        // The link is shown as safely as the file is.
        let link = display::shown_line("/home/a/to\u{202e}file", None);
        assert_eq!(lines[1], i18n.path_entry_replace_link(&link));
        assert!(!lines[1].contains('\u{202e}'));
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

        // A link to a file answers with the file, and tells the link.
        let note = std::fs::canonicalize(root.join("note.txt")).unwrap();
        let through_link = |link: &str| {
            Ok(Checked {
                path: note.clone(),
                replaces: true,
                link: Some(root.join(link)),
            })
        };
        symlink(root.join("note.txt"), root.join("to-file")).unwrap();
        assert_eq!(check_in(&at("to-file")), through_link("to-file"));
        symlink("note.txt", root.join("relative")).unwrap();
        assert_eq!(check_in(&at("relative")), through_link("relative"));
        symlink(root.join("to-file"), root.join("to-link")).unwrap();
        assert_eq!(check_in(&at("to-link")), through_link("to-link"));
        symlink(root.join("note.txt"), root.join("linked.cayentheme")).unwrap();
        assert_eq!(
            check(&save_request(Some("cayentheme")), &at("linked"), None),
            through_link("linked.cayentheme")
        );
        // A link to nothing is asked about as it is.
        symlink(root.join("gone"), root.join("dangling")).unwrap();
        assert_eq!(
            check_in(&at("dangling")),
            checked(root.join("dangling"), true)
        );
        std::fs::remove_dir_all(root).unwrap();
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
