// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    input,
    localization::{Key, Localizer},
    os_text::WindowOsText,
};
use gpui::{prelude::*, *};
use gpui_base::{SelectableText, TextSelection, TextSelectionHandle, TextSelectionLayer};

const REPOSITORY_URL: &str = "https://github.com/koshian/cayenchat";

/// Version, commit and build kind of the running binary, all fixed when it was
/// built. `commit` is absent when the build had no repository to ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildInfo {
    pub version: &'static str,
    pub commit: Option<&'static str>,
    pub kind: BuildKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildKind {
    Release,
    Debug,
    Test,
}

impl BuildInfo {
    pub fn current() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION"),
            commit: option_env!("CAYENCHAT_COMMIT"),
            kind: if cfg!(feature = "test-build") {
                BuildKind::Test
            } else if cfg!(debug_assertions) {
                BuildKind::Debug
            } else {
                BuildKind::Release
            },
        }
    }
}

impl BuildKind {
    fn locale_key(self) -> Key {
        match self {
            Self::Release => Key::AboutBuildRelease,
            Self::Debug => Key::AboutBuildDebug,
            Self::Test => Key::AboutBuildTest,
        }
    }
}

/// The labelled rows of the window, in order; the commit row is left out when
/// the build has none instead of showing a made-up value.
pub fn rows(info: &BuildInfo, i18n: &Localizer) -> Vec<(String, String)> {
    let mut rows = vec![(i18n.text(Key::AboutVersion), info.version.to_owned())];
    if let Some(commit) = info.commit {
        rows.push((i18n.text(Key::AboutCommit), commit.to_owned()));
    }
    rows.push((
        i18n.text(Key::AboutBuild),
        i18n.text(info.kind.locale_key()),
    ));
    rows.push((
        i18n.text(Key::AboutLicense),
        i18n.text(Key::AboutLicenseValue),
    ));
    rows
}

/// The text shown for each row; what is copied into a bug report keeps its
/// labels.
fn details_lines(rows: &[(String, String)]) -> Vec<String> {
    rows.iter()
        .map(|(label, value)| format!("{label}: {value}"))
        .collect()
}

/// Height of the macOS title bar. GPUI's macOS backend takes the opening
/// bounds as the frame, title bar included (`vendor/gpui-pre-macos/PATCHES.md`, #801),
/// so a window sized for its content adds this to keep that content (#809).
const MACOS_TITLEBAR_HEIGHT: f32 = 28.;

/// `content` grown by the title bar on macOS; unchanged elsewhere.
pub(crate) fn frame_size(content: Size<Pixels>) -> Size<Pixels> {
    if cfg!(target_os = "macos") {
        size(content.width, content.height + px(MACOS_TITLEBAR_HEIGHT))
    } else {
        content
    }
}

/// The window currently open, so a second request raises it.
#[derive(Default)]
struct OpenAbout(Option<WindowHandle<AboutWindow>>);

impl Global for OpenAbout {}

/// Opens the About window, or raises the one already open.
pub fn open(i18n: &Localizer, cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenAbout>().and_then(|open| open.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let i18n = i18n.clone();
    let bounds = Bounds::centered(None, frame_size(size(px(420.), px(360.))), cx);
    let title = i18n.text(Key::AboutTitle);
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(crate::APP_ID.into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(360.), px(280.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.clone().into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            // Gives X11 the UTF-8 title too (issue #143).
            window.os_set_title(&title);
            cx.new(|cx| AboutWindow::new(BuildInfo::current(), i18n, window, cx))
        },
    );
    match opened {
        Ok(handle) => cx.set_global(OpenAbout(Some(handle))),
        Err(error) => log::warn!("Could not open the About window: {error}"),
    }
}

/// Re-reads the language of an open About window.
pub fn set_localizer(i18n: &Localizer, cx: &mut App) {
    let Some(handle) = cx.try_global::<OpenAbout>().and_then(|open| open.0) else {
        return;
    };
    let _ = handle.update(cx, |view, window, cx| {
        window.os_set_title(&i18n.text(Key::AboutTitle));
        view.i18n = i18n.clone();
        cx.notify();
    });
}

pub struct AboutWindow {
    info: BuildInfo,
    i18n: Localizer,
    focus: FocusHandle,
    /// One selection participant for each row, with its redraw subscription.
    selections: Vec<(TextSelectionHandle, Subscription)>,
}

impl AboutWindow {
    fn new(info: BuildInfo, i18n: Localizer, window: &mut Window, cx: &mut App) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Moving the mouse alone redraws nothing, so the window asks for it to
        // show the highlight during a drag. The empty fallback text means a
        // selection not painted yet copies nothing.
        let selections = rows(&info, &i18n)
            .iter()
            .map(|_| {
                let selection = TextSelectionHandle::new("", cx);
                let redraw = selection.refresh_window_on_change(window, cx);
                (selection, redraw)
            })
            .collect();
        Self {
            info,
            i18n,
            focus,
            selections,
        }
    }

    fn escape_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            window.remove_window();
            cx.stop_propagation();
        }
    }

    /// The copy key and the macOS Edit menu's Copy.
    fn copy(&mut self, _: &input::Copy, window: &mut Window, cx: &mut Context<Self>) {
        let text = TextSelection::selected_text(window, cx);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}

impl Render for AboutWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = crate::theme::current(cx);
        // One element for each row: `SelectableText` paints a selection that
        // spans lines of one element out to its edges, over the blank space.
        let lines = details_lines(&rows(&self.info, &self.i18n));
        let details =
            div()
                .cursor_text()
                .children(lines.into_iter().zip(&self.selections).enumerate().map(
                    |(index, (line, (selection, _)))| {
                        SelectableText::with_handle(("about-line", index), selection.clone(), line)
                            .document_order(index as u64)
                            .selection_color(theme.text_selection.into())
                    },
                ));
        #[cfg(test)]
        let details = details.debug_selector(|| "about-details".into());
        let content = div()
            .id("about-screen")
            .key_context("AboutWindow")
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|this, event, window, cx| this.escape_key_down(event, window, cx)),
            )
            .on_action(cx.listener(Self::copy))
            // Enables mouse selection of `SelectableText` in this window.
            .child(TextSelectionLayer)
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(theme.window)
            .text_color(theme.text)
            // The content scrolls when the window is small, so the close
            // button below stays reachable.
            .child(
                div()
                    .id("about-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div().flex().flex_col().items_center().child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .child("CayenChat"),
                        ),
                    )
                    .child(
                        div()
                            .p_3()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface)
                            .child(details),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.text_secondary)
                            .child(self.i18n.text(Key::AboutCopyright)),
                    )
                    .child(
                        div()
                            .id("about-repository")
                            .text_color(theme.link)
                            .cursor_pointer()
                            .child(REPOSITORY_URL)
                            .on_click(|_, _, cx| cx.open_url(REPOSITORY_URL)),
                    ),
            )
            .child(
                div().flex().justify_end().child(
                    div()
                        .id("about-close")
                        .px_3()
                        .py_1()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface)
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.hover_strong))
                        .child(self.i18n.text(Key::AboutClose))
                        .on_click(|_, window, _| window.remove_window()),
                ),
            );
        crate::decorations::window_frame(window, cx, self.i18n.text(Key::AboutTitle), content)
    }
}

#[cfg(test)]
mod tests {
    // Named imports: `super::*` would bring in `gpui::test`, which shadows
    // the `#[test]` attribute.
    use super::{AboutWindow, BuildInfo, BuildKind, rows};
    use crate::localization::{Key, Localizer};
    use cayenchat_storage::Language;
    use gpui::{Modifiers, MouseButton, point, px};
    use gpui_base::TextSelection;

    fn info(commit: Option<&'static str>, kind: BuildKind) -> BuildInfo {
        BuildInfo {
            version: "1.2.3",
            commit,
            kind,
        }
    }

    #[test]
    fn rows_show_the_version_and_commit_in_both_languages() {
        for language in [Language::English, Language::Japanese] {
            let i18n = Localizer::new(language);
            let rows = rows(&info(Some("abc123def456"), BuildKind::Release), &i18n);
            assert_eq!(rows[0], (i18n.text(Key::AboutVersion), "1.2.3".to_owned()));
            assert_eq!(
                rows[1],
                (i18n.text(Key::AboutCommit), "abc123def456".to_owned())
            );
            assert_eq!(rows[2].1, i18n.text(Key::AboutBuildRelease));
            assert!(rows.iter().all(|(label, value)| {
                !label.starts_with("about_") && !value.starts_with("about_")
            }));
        }
    }

    #[test]
    fn a_build_without_a_commit_shows_no_commit_row() {
        let i18n = Localizer::new(Language::English);
        let rows = rows(&info(None, BuildKind::Debug), &i18n);
        assert!(
            rows.iter()
                .all(|(label, _)| *label != i18n.text(Key::AboutCommit))
        );
        assert_eq!(rows[1].1, i18n.text(Key::AboutBuildDebug));
    }

    #[gpui::test]
    fn dragging_over_the_build_information_copies_every_line(cx: &mut gpui::TestAppContext) {
        let i18n = Localizer::new(Language::Japanese);
        // Written out rather than built from the code under test, so a change
        // of row order, label, separator or line break fails here.
        let expected = "バージョン: 1.2.3\n\
                        コミット: abc123def456\n\
                        ビルド: リリース\n\
                        ライセンス: GPL-3.0-only（LICENSE を参照）";
        cx.update(|cx| {
            crate::theme::apply(
                cayenchat_storage::ThemeMode::Light,
                &cayenchat_storage::Appearance::default(),
                cx,
            );
            crate::rebind_shortcuts(cx);
        });
        let build = info(Some("abc123def456"), BuildKind::Release);
        let (_, cx) = cx.add_window_view(|window, cx| AboutWindow::new(build, i18n, window, cx));
        cx.run_until_parked();
        let bounds = cx.debug_bounds("about-details").unwrap();
        let start = bounds.origin + point(px(0.), px(1.));
        let end = bounds.bottom_right() - point(px(1.), px(1.));
        let none = Modifiers::default();
        cx.simulate_mouse_down(start, MouseButton::Left, none);
        cx.run_until_parked();
        // The highlight follows the pointer while the button is held: the
        // selected text is only known once the new selection has been painted.
        let first_line = expected.lines().next().unwrap();
        let middle = start + point(px(40.), px(0.));
        cx.simulate_mouse_move(middle, Some(MouseButton::Left), none);
        cx.run_until_parked();
        let held = cx.update(TextSelection::selected_text);
        assert!(
            !held.is_empty() && held.len() < first_line.len() && first_line.starts_with(&held),
            "{held:?}"
        );
        cx.simulate_mouse_move(end, Some(MouseButton::Left), none);
        cx.simulate_mouse_up(end, MouseButton::Left, none);
        cx.run_until_parked();
        cx.simulate_keystrokes(secondary!("c"));
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(expected));
        // Dragging past the end of a row selects no blank space or line break.
        let past_end = point(end.x, start.y);
        cx.simulate_mouse_down(start, MouseButton::Left, none);
        cx.simulate_mouse_move(past_end, Some(MouseButton::Left), none);
        cx.simulate_mouse_up(past_end, MouseButton::Left, none);
        cx.run_until_parked();
        cx.simulate_keystrokes(secondary!("c"));
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), expected.lines().next());
    }

    #[test]
    fn the_running_build_reports_the_crate_version() {
        assert_eq!(BuildInfo::current().version, env!("CARGO_PKG_VERSION"));
    }
}
