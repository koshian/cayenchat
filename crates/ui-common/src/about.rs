// SPDX-License-Identifier: GPL-3.0-only
//! The About window of both products: the build's information, and "Copy
//! Info" for a bug report. A product gives the texts, the rows and the few
//! things its windows do their own way ([`AboutHost`]).

use std::rc::Rc;
use std::time::Duration;

use gpui::{prelude::*, *};
use gpui_base::{SelectableText, TextSelection, TextSelectionHandle, TextSelectionLayer};
use gpui_component::button::Button;

use crate::{input, theme};

mod system_info;
pub use system_info::os_version;

const REPOSITORY_URL: &str = "https://github.com/koshian/cayenchat";

/// How long "Copy Info" reads "Copied" after a press.
pub const COPIED_FOR: Duration = Duration::from_secs(2);

/// The width of the label column unless a product needs another.
pub const LABEL_WIDTH: Pixels = px(90.);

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

impl BuildKind {
    /// The kind of this build; `test_build` is the product's feature of that
    /// name.
    pub fn of(test_build: bool) -> Self {
        if test_build {
            Self::Test
        } else if cfg!(debug_assertions) {
            Self::Debug
        } else {
            Self::Release
        }
    }
}

impl BuildInfo {
    /// The first rows of the window, in order; the commit row is left out when
    /// the build has none instead of showing a made-up value.
    pub fn rows(&self, labels: &Labels) -> Vec<(String, String)> {
        let mut rows = vec![(labels.version.clone(), self.version.to_owned())];
        if let Some(commit) = self.commit {
            rows.push((labels.commit.clone(), commit.to_owned()));
        }
        let kind = match self.kind {
            BuildKind::Release => &labels.build_release,
            BuildKind::Debug => &labels.build_debug,
            BuildKind::Test => &labels.build_test,
        };
        rows.push((labels.build.clone(), kind.clone()));
        rows.push((labels.license.clone(), labels.license_value.clone()));
        rows
    }
}

/// The window's words, in the product's language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Labels {
    pub version: String,
    pub commit: String,
    pub build: String,
    pub build_release: String,
    pub build_debug: String,
    pub build_test: String,
    pub license: String,
    pub license_value: String,
    pub os: String,
    pub architecture: String,
    pub display: String,
    pub copy_info: String,
    pub copied: String,
    pub copy_info_tooltip: String,
    pub copyright: String,
    pub close: String,
}

/// What one product's window says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AboutContent {
    pub title: String,
    /// The product's name, as the heading.
    pub name: String,
    pub labels: Labels,
    /// Shown, and copied by "Copy Info", as they are: a product puts in only
    /// what may leave the computer in a bug report.
    pub rows: Vec<(String, String)>,
}

/// What a product's windows do their own way.
pub trait AboutHost {
    /// Makes the Kit's theme follow the product's, before drawing.
    fn sync_kit(&self, cx: &mut App);
    /// Sets the title through the product's gate for text the system draws.
    fn set_title(&self, window: &mut Window, title: &str);
    fn tooltip(&self, text: SharedString, cx: &mut App) -> AnyView;
    /// The window's frame around `content`, and the product's own actions
    /// (Tab, the close key).
    fn decorate(
        &self,
        content: AnyElement,
        title: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement;

    fn label_width(&self) -> Pixels {
        LABEL_WIDTH
    }
}

/// What "Copy Info" adds to the rows shown: nothing that names the user, the
/// machine or a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemDetails {
    /// The operating system and its version ([`os_version`]).
    pub os: String,
    /// The CPU type the binary runs as, such as `x86_64` or `aarch64`.
    pub architecture: &'static str,
    /// `Wayland` or `X11` on Linux and FreeBSD; absent elsewhere.
    pub display: Option<&'static str>,
}

/// The display server GPUI connected to. Only the Linux and FreeBSD backends
/// name one; the others give an empty name.
fn display_server(cx: &App) -> Option<&'static str> {
    Some(cx.compositor_name()).filter(|name| matches!(*name, "Wayland" | "X11"))
}

/// The text "Copy Info" puts on the clipboard for a bug report: the rows as
/// `label: value` lines, then the system details.
pub fn report(rows: &[(String, String)], system: &SystemDetails, labels: &Labels) -> String {
    let mut lines: Vec<String> = rows
        .iter()
        .map(|(label, value)| format!("{label}: {value}"))
        .collect();
    lines.push(format!("{}: {}", labels.os, system.os));
    lines.push(format!("{}: {}", labels.architecture, system.architecture));
    if let Some(display) = system.display {
        lines.push(format!("{}: {display}", labels.display));
    }
    lines.join("\n")
}

/// Height of the macOS title bar. GPUI's macOS backend takes the opening
/// bounds as the frame, title bar included (`vendor/gpui-pre-macos/PATCHES.md`, #801),
/// so a window sized for its content adds this to keep that content (#809).
const MACOS_TITLEBAR_HEIGHT: f32 = 28.;

/// `content` grown by the title bar on macOS; unchanged elsewhere.
pub fn frame_size(content: Size<Pixels>) -> Size<Pixels> {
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

/// The About window, while one is open.
pub fn current(cx: &App) -> Option<WindowHandle<AboutWindow>> {
    cx.try_global::<OpenAbout>().and_then(|open| open.0)
}

/// Opens the About window with `build`, or raises the one already open.
pub fn open(
    options: WindowOptions,
    build: impl FnOnce(&mut Window, &mut Context<AboutWindow>) -> AboutWindow + 'static,
    cx: &mut App,
) {
    if let Some(handle) = current(cx)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    match cx.open_window(options, move |window, cx| cx.new(|cx| build(window, cx))) {
        Ok(handle) => cx.set_global(OpenAbout(Some(handle))),
        Err(error) => log::warn!("Could not open the About window: {error}"),
    }
}

/// The options of an About window whose content is `content` large.
pub fn window_options(title: &str, app_id: &str, content: Size<Pixels>, cx: &App) -> WindowOptions {
    WindowOptions {
        app_id: Some(app_id.into()),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            frame_size(content),
            cx,
        ))),
        // On Linux this marks About as a transient of the focused window,
        // allowing the window manager to place it with its owner.
        kind: if cfg!(target_os = "linux") {
            WindowKind::Floating
        } else {
            WindowKind::Normal
        },
        window_min_size: Some(size(px(360.), px(280.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.to_owned().into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub struct AboutWindow {
    content: AboutContent,
    host: Rc<dyn AboutHost>,
    /// The OS information shown in the details box and used by "Copy Info".
    system_os: Option<String>,
    focus: FocusHandle,
    /// One selection participant for each row's value, with its redraw
    /// subscription.
    selections: Vec<(TextSelectionHandle, Subscription)>,
    /// The press of "Copy Info" being handled: reading the system, then the
    /// "Copied" time. A new press drops (cancels) the one before.
    copying: Option<Task<()>>,
    /// Loads the OS information shown in the details box off the UI thread.
    loading_os: Option<Task<()>>,
    /// Whether the button reads "Copied".
    copied: bool,
}

impl AboutWindow {
    pub fn new(
        content: AboutContent,
        host: Rc<dyn AboutHost>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Gives X11 the UTF-8 title too (issue #143).
        host.set_title(window, &content.title);
        let mut this = Self {
            content: AboutContent::default(),
            host,
            system_os: None,
            focus,
            selections: Vec::new(),
            copying: None,
            loading_os: None,
            copied: false,
        };
        this.set_content(content, window, cx);
        let os = cx.background_spawn(async { os_version() });
        this.loading_os = Some(cx.spawn(async move |this, cx| {
            let os = os.await;
            let _ = this.update(cx, |this, cx| {
                this.system_os = Some(os);
                this.loading_os = None;
                cx.notify();
            });
        }));
        this
    }

    /// Replaces what the window says: another language, or rows that were
    /// still being asked for.
    pub fn set_content(
        &mut self,
        content: AboutContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if content.title != self.content.title {
            self.host.set_title(window, &content.title);
        }
        // Moving the mouse alone redraws nothing, so the window asks for it to
        // show the highlight during a drag. The empty fallback text means a
        // selection not painted yet copies nothing.
        self.selections.truncate(content.rows.len());
        while self.selections.len() < content.rows.len() {
            let selection = TextSelectionHandle::new("", cx);
            let redraw = selection.refresh_window_on_change(window, cx);
            self.selections.push((selection, redraw));
        }
        self.content = content;
        cx.notify();
    }

    pub fn content(&self) -> &AboutContent {
        &self.content
    }

    /// Where the keys of the window go when no control has them.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Whether the button reads "Copied".
    pub fn is_copied(&self) -> bool {
        self.copied
    }

    /// Shows `os` as the system's, for a test of the layout.
    #[doc(hidden)]
    pub fn set_system_os(&mut self, os: String, cx: &mut Context<Self>) {
        self.system_os = Some(os);
        self.loading_os = None;
        cx.notify();
    }

    /// "Copy Info": the rows and the system details on the clipboard, then
    /// "Copied" on the button for a moment. The system is the one read for
    /// the window; before that is there, it is read off the UI thread.
    fn copy_info(&mut self, cx: &mut Context<Self>) {
        let display = display_server(cx);
        let os = match &self.system_os {
            Some(os) => Task::ready(os.clone()),
            None => cx.background_spawn(async { os_version() }),
        };
        self.copied = false;
        self.copying = Some(cx.spawn(async move |this, cx| {
            let os = os.await;
            let copied = this.update(cx, |this, cx| {
                let system = SystemDetails {
                    os: os.clone(),
                    architecture: std::env::consts::ARCH,
                    display,
                };
                let text = report(&this.content.rows, &system, &this.content.labels);
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                this.system_os = Some(os);
                this.loading_os = None;
                this.copied = true;
                cx.notify();
            });
            if copied.is_err() {
                return;
            }
            cx.background_executor().timer(COPIED_FOR).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = false;
                cx.notify();
            });
        }));
        cx.notify();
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
        self.host.sync_kit(cx);
        let theme = theme::current(cx);
        let label_width = self.host.label_width();
        let labels = &self.content.labels;
        let label = |text: String| {
            div()
                .w(label_width)
                .flex_shrink_0()
                .text_color(theme.text_secondary)
                .child(text)
        };
        // A plain label and a selectable value in two columns, like "About
        // This Mac". Each value is its own `SelectableText`, as wide as its
        // text, so the highlight stays on the text and a double click selects
        // a word of it. The selection is the window's one, so a drag can
        // still go on into the next value.
        let rows = self.content.rows.iter().zip(&self.selections);
        let mut details = div()
            .flex()
            .flex_col()
            .gap_1()
            .children(
                rows.enumerate()
                    .map(|(index, ((name, value), (selection, _)))| {
                        // `min_w_0` lets a value too long for a narrow window
                        // wrap instead of running past the box.
                        let value = div()
                            .min_w_0()
                            .cursor_text()
                            .child(
                                SelectableText::with_handle(
                                    ("about-value", index),
                                    selection.clone(),
                                    value.clone(),
                                )
                                .document_order(index as u64)
                                .selection_color(theme.text_selection.into()),
                            )
                            .debug_selector(move || format!("about-value-{index}"));
                        div()
                            .flex()
                            .gap_3()
                            .child(label(name.clone()))
                            .child(div().flex_1().min_w_0().flex().child(value))
                    }),
            );
        if let Some(os) = &self.system_os {
            details = details.child(
                div()
                    .flex()
                    .gap_3()
                    .child(label(labels.os.clone()))
                    .child(div().flex_1().min_w_0().child(os.clone()))
                    .debug_selector(|| "about-os-version".into()),
            );
        }
        let copy_label = if self.copied {
            labels.copied.clone()
        } else {
            labels.copy_info.clone()
        };
        let copy_tooltip: SharedString = labels.copy_info_tooltip.clone().into();
        let host = self.host.clone();
        // The Kit's own tooltip needs its `Root`, which these windows do not
        // have; the product's tooltip is on the button's box instead.
        let copy_info = div()
            .id("about-copy-info-tip")
            .flex()
            // As wide as the button, so the tooltip is the button's alone.
            .self_start()
            .tooltip(move |_, cx| host.tooltip(copy_tooltip.clone(), cx))
            .child(
                Button::new("about-copy-info")
                    .label(copy_label)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_info(cx))),
            )
            .debug_selector(|| "about-copy-info".into());
        let copyright = div()
            .text_sm()
            .text_color(theme.text_secondary)
            .child(labels.copyright.clone())
            .debug_selector(|| "about-copyright".into());
        let repository = div()
            .id("about-repository")
            .text_color(theme.link)
            .cursor_pointer()
            .child(REPOSITORY_URL)
            .on_click(|_, _, cx| cx.open_url(REPOSITORY_URL))
            .debug_selector(|| "about-repository".into());
        let body = div()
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
                        .child(self.content.name.clone()),
                ),
            )
            .child(
                div()
                    .p_3()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface)
                    .child(details.debug_selector(|| "about-details".into())),
            )
            .child(copy_info)
            .child(copyright)
            .child(repository)
            .debug_selector(|| "about-body".into());
        let close = div()
            .id("about-close")
            .px_3()
            .py_1()
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .cursor_pointer()
            .hover(|d| d.bg(theme.hover_strong))
            .child(labels.close.clone())
            .on_click(|_, window, _| window.remove_window())
            .debug_selector(|| "about-close".into());
        let footer = div()
            .flex()
            .flex_shrink_0()
            .justify_end()
            // Paint an opaque footer after the scrolling body so its content
            // cannot visually cover the fixed Close button.
            .bg(theme.window)
            .child(close);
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
            // Only the body scrolls when the window is small; the footer
            // remains visible and fixed below it.
            .child(body)
            .child(footer)
            .into_any_element();
        let host = self.host.clone();
        host.decorate(content, &self.content.title.clone(), window, cx)
    }
}
