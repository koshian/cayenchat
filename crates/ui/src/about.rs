// SPDX-License-Identifier: GPL-3.0-only
use std::time::Duration;

use crate::{
    FocusNextField, FocusPreviousField, input,
    localization::{Key, Localizer},
    os_text::WindowOsText,
    settings_theme, system_info,
    tooltip::TextTooltip,
};
use gpui::{prelude::*, *};
use gpui_base::{SelectableText, TextSelection, TextSelectionHandle, TextSelectionLayer};
use gpui_component::button::Button;

const REPOSITORY_URL: &str = "https://github.com/koshian/cayenchat";

/// How long "Copy Info" reads "Copied" after a press.
const COPIED_FOR: Duration = Duration::from_secs(2);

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

/// What "Copy Info" adds to the rows shown: nothing that names the user, the
/// machine or a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SystemDetails {
    /// The operating system and its version (`system_info::os_version`).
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
pub(crate) fn report(
    rows: &[(String, String)],
    system: &SystemDetails,
    i18n: &Localizer,
) -> String {
    let mut lines: Vec<String> = rows
        .iter()
        .map(|(label, value)| format!("{label}: {value}"))
        .collect();
    lines.push(format!("{}: {}", i18n.text(Key::AboutOs), system.os));
    lines.push(format!(
        "{}: {}",
        i18n.text(Key::AboutArchitecture),
        system.architecture
    ));
    if let Some(display) = system.display {
        lines.push(format!("{}: {display}", i18n.text(Key::AboutDisplay)));
    }
    lines.join("\n")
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
pub fn open(i18n: &Localizer, owner: Option<&Window>, cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenAbout>().and_then(|open| open.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let i18n = i18n.clone();
    settings_theme::ensure_kit(cx);
    let window_size = frame_size(size(px(420.), px(480.)));
    let owner_bounds = owner.and_then(|owner| owner_bounds(owner, cx));
    let bounds = if cfg!(target_os = "linux")
        && cx.compositor_name() == "X11"
        && let Some(owner_bounds) = owner_bounds
    {
        centered_on(owner_bounds, window_size)
    } else {
        Bounds::centered(None, window_size, cx)
    };
    let position_x11 =
        cfg!(target_os = "linux") && cx.compositor_name() == "X11" && owner_bounds.is_some();
    let title = i18n.text(Key::AboutTitle);
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(crate::APP_ID.into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // On Linux this marks About as a transient of the focused chat
            // window, allowing the window manager to place it with its owner.
            kind: if cfg!(target_os = "linux") {
                WindowKind::Floating
            } else {
                WindowKind::Normal
            },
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
            cx.new(|cx| {
                AboutWindow::new(BuildInfo::current(), i18n, position_x11, bounds, window, cx)
            })
        },
    );
    match opened {
        Ok(handle) => cx.set_global(OpenAbout(Some(handle))),
        Err(error) => log::warn!("Could not open the About window: {error}"),
    }
}

/// Reads the owner's live X11 client origin only when About is being created.
/// GPUI's cached bounds can lag a Mutter move or resize notification.
fn owner_bounds(owner: &gpui::Window, _cx: &App) -> Option<Bounds<Pixels>> {
    let bounds = owner.window_bounds().get_bounds();
    #[cfg(not(target_os = "linux"))]
    return Some(bounds);

    #[cfg(target_os = "linux")]
    {
        if _cx.compositor_name() != "X11" {
            return Some(bounds);
        }

        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;

        let live_origin = (|| {
            let handle = HasWindowHandle::window_handle(owner).ok()?;
            let RawWindowHandle::Xcb(handle) = handle.as_raw() else {
                return None;
            };
            let (connection, screen_num) = x11rb::connect(None).ok()?;
            let root = connection.setup().roots.get(screen_num)?.root;
            let position = connection
                .translate_coordinates(handle.window.get(), root, 0, 0)
                .ok()?
                .reply()
                .ok()?;
            let scale = owner.scale_factor();
            Some(point(
                px(position.dst_x as f32 / scale),
                px(position.dst_y as f32 / scale),
            ))
        })();
        Some(Bounds::new(
            live_origin.unwrap_or(bounds.origin),
            bounds.size,
        ))
    }
}

/// Places the About window at the center of its owner. X11 window managers may
/// choose their own position for transients, so provide the owner-relative
/// coordinates as the window's initial bounds too.
fn centered_on(owner: Bounds<Pixels>, size: Size<Pixels>) -> Bounds<Pixels> {
    Bounds::centered_at(
        point(
            owner.origin.x + owner.size.width / 2.,
            owner.origin.y + owner.size.height / 2.,
        ),
        size,
    )
}

/// Requests the owner-relative position after GPUI receives the X11 map
/// notification. Static gravity keeps EWMH coordinates at the client origin;
/// NorthWest gravity would add the window manager's top frame extent.
#[cfg(target_os = "linux")]
fn place_x11(window: &gpui::Window, bounds: Bounds<Pixels>, cx: &mut App) -> Task<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        ClientMessageData, ClientMessageEvent, ConnectionExt, EventMask, Gravity,
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return Task::ready(());
    };
    let RawWindowHandle::Xcb(handle) = handle.as_raw() else {
        return Task::ready(());
    };
    let window_id = handle.window.get();
    let scale = window.scale_factor();
    let x = (f32::from(bounds.origin.x) * scale)
        .round()
        .clamp(i16::MIN as f32, i16::MAX as f32) as i32;
    let y = (f32::from(bounds.origin.y) * scale)
        .round()
        .clamp(i16::MIN as f32, i16::MAX as f32) as i32;

    cx.background_spawn(async move {
        let Ok((connection, screen_num)) = x11rb::connect(None) else {
            return;
        };
        let Ok(atom) = connection.intern_atom(false, b"_NET_MOVERESIZE_WINDOW") else {
            return;
        };
        let Ok(atom) = atom.reply() else {
            return;
        };
        let Some(root) = connection
            .setup()
            .roots
            .get(screen_num)
            .map(|screen| screen.root)
        else {
            return;
        };
        let event = ClientMessageEvent::new(
            32,
            window_id,
            atom.atom,
            ClientMessageData::from([
                u32::from(Gravity::STATIC) | (1 << 8) | (1 << 9),
                x as u32,
                y as u32,
                0,
                0,
            ]),
        );
        match connection.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        ) {
            Ok(cookie) => {
                if let Err(error) = cookie.check() {
                    log::warn!("Could not position the About window on X11: {error}");
                }
            }
            Err(error) => log::warn!("Could not position the About window on X11: {error}"),
        }
    })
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
    /// One-shot X11 placement task, started on the map notification.
    _positioning: Option<Task<()>>,
    /// Keeps the map notification observer alive until placement is requested.
    _positioning_observer: Option<Subscription>,
}

impl AboutWindow {
    fn new(
        info: BuildInfo,
        i18n: Localizer,
        position_x11: bool,
        position_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = position_bounds;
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
        let mut this = Self {
            info,
            i18n,
            system_os: None,
            focus,
            selections,
            copying: None,
            loading_os: None,
            copied: false,
            _positioning: None,
            _positioning_observer: None,
        };
        if position_x11 {
            this._positioning_observer = Some(cx.observe_window_visibility(
                window,
                move |this, visibility, window, cx| {
                    if visibility.is_visible() && this._positioning.is_none() {
                        #[cfg(target_os = "linux")]
                        {
                            this._positioning = Some(place_x11(window, position_bounds, cx));
                        }
                    }
                },
            ));
        }
        let os = cx.background_spawn(async { system_info::os_version() });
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

    /// "Copy Info": the rows and the system details on the clipboard, then
    /// "Copied" on the button for a moment. The system is read off the UI
    /// thread.
    fn copy_info(&mut self, cx: &mut Context<Self>) {
        let display = display_server(cx);
        let os = cx.background_spawn(async { system_info::os_version() });
        self.copied = false;
        self.copying = Some(cx.spawn(async move |this, cx| {
            let os = os.await;
            let copied = this.update(cx, |this, cx| {
                let system = SystemDetails {
                    os: os.clone(),
                    architecture: std::env::consts::ARCH,
                    display,
                };
                let text = report(&rows(&this.info, &this.i18n), &system, &this.i18n);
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
        settings_theme::sync_kit(cx);
        let theme = crate::theme::current(cx);
        // A plain label and a selectable value in two columns, like "About
        // This Mac". Each value is its own `SelectableText`, as wide as its
        // text, so the highlight stays on the text and a double click selects
        // a word of it. The selection is the window's one, so a drag can
        // still go on into the next value.
        let rows = rows(&self.info, &self.i18n);
        let mut details = div().flex().flex_col().gap_1().children(
            rows.into_iter().zip(&self.selections).enumerate().map(
                |(index, ((label, value), (selection, _)))| {
                    // `min_w_0` lets a value too long for a narrow window
                    // wrap instead of running past the box.
                    let value = div().min_w_0().cursor_text().child(
                        SelectableText::with_handle(
                            ("about-value", index),
                            selection.clone(),
                            value,
                        )
                        .document_order(index as u64)
                        .selection_color(theme.text_selection.into()),
                    );
                    #[cfg(test)]
                    let value = value.debug_selector(move || format!("about-value-{index}"));
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .w(px(90.))
                                .flex_shrink_0()
                                .text_color(theme.text_secondary)
                                .child(label),
                        )
                        .child(div().flex_1().min_w_0().flex().child(value))
                },
            ),
        );
        if let Some(os) = &self.system_os {
            let os_row = div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .w(px(90.))
                        .flex_shrink_0()
                        .text_color(theme.text_secondary)
                        .child(self.i18n.text(Key::AboutOs)),
                )
                .child(div().flex_1().min_w_0().child(os.clone()));
            #[cfg(test)]
            let os_row = os_row.debug_selector(|| "about-os-version".into());
            details = details.child(os_row);
        }
        let copy_label = self.i18n.text(if self.copied {
            Key::AboutCopied
        } else {
            Key::AboutCopyInfo
        });
        let copy_tooltip: SharedString = self.i18n.text(Key::AboutCopyInfoTooltip).into();
        // The Kit's own tooltip needs its `Root`, which these windows do not
        // have; the app's tooltip is on the button's box instead.
        let copy_info = div()
            .id("about-copy-info-tip")
            .flex()
            // As wide as the button, so the tooltip is the button's alone.
            .self_start()
            .tooltip(move |_, cx| cx.new(|_| TextTooltip(copy_tooltip.clone())).into())
            .child(
                Button::new("about-copy-info")
                    .label(copy_label)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_info(cx))),
            );
        #[cfg(test)]
        let copy_info = copy_info.debug_selector(|| "about-copy-info".into());
        #[cfg(test)]
        let details = details.debug_selector(|| "about-details".into());
        let copyright = div()
            .text_sm()
            .text_color(theme.text_secondary)
            .child(self.i18n.text(Key::AboutCopyright));
        #[cfg(test)]
        let copyright = copyright.debug_selector(|| "about-copyright".into());
        let repository = div()
            .id("about-repository")
            .text_color(theme.link)
            .cursor_pointer()
            .child(REPOSITORY_URL)
            .on_click(|_, _, cx| cx.open_url(REPOSITORY_URL));
        #[cfg(test)]
        let repository = repository.debug_selector(|| "about-repository".into());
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
            .child(copy_info)
            .child(copyright)
            .child(repository);
        #[cfg(test)]
        let body = body.debug_selector(|| "about-body".into());
        let close = div()
            .id("about-close")
            .px_3()
            .py_1()
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .cursor_pointer()
            .hover(|d| d.bg(theme.hover_strong))
            .child(self.i18n.text(Key::AboutClose))
            .on_click(|_, window, _| window.remove_window());
        #[cfg(test)]
        let close = close.debug_selector(|| "about-close".into());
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
            // Tab reaches "Copy Info", which Enter or Space then presses.
            .on_action(cx.listener(|_, _: &FocusNextField, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPreviousField, window, cx| window.focus_prev(cx)))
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
            .child(footer);
        crate::decorations::window_frame(window, cx, self.i18n.text(Key::AboutTitle), content)
    }
}

#[cfg(test)]
mod tests {
    // Named imports: `super::*` would bring in `gpui::test`, which shadows
    // the `#[test]` attribute.
    use super::{
        AboutWindow, BuildInfo, BuildKind, COPIED_FOR, SystemDetails, centered_on, report, rows,
    };
    use crate::localization::{Key, Localizer};
    use cayenchat_storage::Language;
    use gpui::{
        Bounds, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
        MouseUpEvent, Pixels, Point, point, px, size,
    };
    use gpui_base::TextSelection;

    fn info(commit: Option<&'static str>, kind: BuildKind) -> BuildInfo {
        BuildInfo {
            version: "1.2.3",
            commit,
            kind,
        }
    }

    #[test]
    fn about_bounds_are_centered_on_the_owner() {
        let owner = Bounds::new(point(px(80.), px(70.)), size(px(620.), px(550.)));
        let about = centered_on(owner, size(px(420.), px(480.)));

        assert_eq!(about.origin, point(px(180.), px(105.)));
        assert_eq!(about.size, size(px(420.), px(480.)));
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

    #[gpui::test]
    fn the_os_version_is_shown_in_the_details(cx: &mut gpui::TestAppContext) {
        let (_, cx) = open_window(info(None, BuildKind::Release), cx);
        assert!(cx.debug_bounds("about-os-version").is_some());
        assert!(!crate::system_info::os_version().is_empty());
    }

    #[gpui::test]
    fn the_default_window_keeps_the_wrapped_os_details_visible(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_window(info(None, BuildKind::Release), cx);
        view.update(cx, |view, cx| {
            view.system_os = Some("Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64".into());
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(420.), px(480.)));
        cx.run_until_parked();

        let body = cx.debug_bounds("about-body").unwrap();
        let os = cx.debug_bounds("about-os-version").unwrap();
        assert!(os.size.height > px(20.), "OS row did not wrap: {os:?}");
        for id in [
            "about-os-version",
            "about-copy-info",
            "about-copyright",
            "about-repository",
        ] {
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("{id} is outside the initial viewport"));
            assert!(
                bounds.origin.y >= body.origin.y && bounds.bottom() <= body.bottom(),
                "{id} is outside the initial viewport: {bounds:?}, {body:?}"
            );
        }
    }

    #[gpui::test]
    fn the_minimum_window_keeps_close_fixed_and_can_scroll_to_the_repository(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = open_window(info(None, BuildKind::Release), cx);
        view.update(cx, |view, cx| {
            view.system_os = Some("Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64".into());
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(360.), px(280.)));
        cx.run_until_parked();

        let close = cx.debug_bounds("about-close").unwrap();
        let body = cx.debug_bounds("about-body").unwrap();
        assert!(close.origin.y >= body.bottom(), "{close:?} {body:?}");
        let repository = cx.debug_bounds("about-repository").unwrap();
        assert!(
            repository.bottom() > body.bottom(),
            "{repository:?} {body:?}"
        );

        cx.simulate_event(gpui::ScrollEvent {
            position: body.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1000.))),
            modifiers: Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("about-repository").unwrap().bottom() <= body.bottom());
        assert_eq!(cx.debug_bounds("about-close").unwrap(), close);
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

    /// The About window of `build` in Japanese, drawn once.
    fn open_window(
        build: BuildInfo,
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<AboutWindow>, &mut gpui::VisualTestContext) {
        cx.update(|cx| {
            crate::theme::apply(
                cayenchat_storage::ThemeMode::Light,
                &cayenchat_storage::Appearance::default(),
                cx,
            );
            crate::rebind_shortcuts(cx);
        });
        let i18n = Localizer::new(Language::Japanese);
        let (view, cx) = cx.add_window_view(|window, cx| {
            AboutWindow::new(build, i18n, false, Bounds::default(), window, cx)
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn copy_selection(cx: &mut gpui::VisualTestContext) -> Option<String> {
        cx.simulate_keystrokes(secondary!("c"));
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut gpui::VisualTestContext) {
        let none = Modifiers::default();
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        cx.run_until_parked();
        cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
        cx.run_until_parked();
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn selecting_part_of_a_value_copies_only_that_part(cx: &mut gpui::TestAppContext) {
        let (_, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        let commit = cx.debug_bounds("about-value-1").unwrap();
        let license = cx.debug_bounds("about-value-3").unwrap();
        // Each value is as wide as its text, so a highlight cannot reach the
        // blank space after it.
        assert!(
            commit.size.width < license.size.width,
            "{commit:?} {license:?}"
        );
        let start = commit.origin + point(px(0.), commit.size.height / 2.);
        let middle = start + point(commit.size.width / 2., px(0.));
        drag(start, middle, cx);
        let held = cx.update(TextSelection::selected_text);
        assert!(
            !held.is_empty()
                && held.len() < "abc123def456".len()
                && "abc123def456".starts_with(&held),
            "{held:?}"
        );
        assert_eq!(copy_selection(cx), Some(held));
        // Dragging past the end of the value takes no blank space or line
        // break, and no label.
        let past_end = point(commit.right() + px(200.), start.y);
        drag(start, past_end, cx);
        assert_eq!(copy_selection(cx).as_deref(), Some("abc123def456"));
    }

    #[gpui::test]
    fn a_double_click_selects_the_commit(cx: &mut gpui::TestAppContext) {
        let (_, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        let commit = cx.debug_bounds("about-value-1").unwrap();
        let position = commit.center();
        let modifiers = Modifiers::default();
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count,
            });
        }
        cx.run_until_parked();
        assert_eq!(copy_selection(cx).as_deref(), Some("abc123def456"));
    }

    #[test]
    fn the_report_lists_the_rows_and_the_system() {
        let i18n = Localizer::new(Language::Japanese);
        let system = SystemDetails {
            os: "Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64".to_owned(),
            architecture: "x86_64",
            display: Some("Wayland"),
        };
        let build = info(Some("abc123def456"), BuildKind::Release);
        // Written out rather than built from the code under test, so a change
        // of row order, label, separator or line break fails here.
        assert_eq!(
            report(&rows(&build, &i18n), &system, &i18n),
            "バージョン: 1.2.3\n\
             コミット: abc123def456\n\
             ビルド: リリース\n\
             ライセンス: GPL-3.0-only（LICENSE を参照）\n\
             OS: Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64\n\
             CPU: x86_64\n\
             ディスプレイ: Wayland"
        );
        let i18n = Localizer::new(Language::English);
        let system = SystemDetails {
            os: "macOS 15.1".to_owned(),
            architecture: "aarch64",
            display: None,
        };
        let build = info(None, BuildKind::Debug);
        assert_eq!(
            report(&rows(&build, &i18n), &system, &i18n),
            "Version: 1.2.3\n\
             Build: Development (debug)\n\
             License: GPL-3.0-only (see LICENSE)\n\
             OS: macOS 15.1\n\
             CPU: aarch64"
        );
    }

    /// This machine's host name, which the report must not hold.
    #[cfg(unix)]
    fn host_name() -> String {
        let mut buffer = [0u8; 256];
        // SAFETY: the buffer and its length describe the same memory.
        let code = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        assert_eq!(code, 0);
        let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
        String::from_utf8_lossy(&buffer[..end]).into_owned()
    }

    #[cfg(not(unix))]
    fn host_name() -> String {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }

    #[gpui::test]
    fn copy_info_copies_the_report_and_says_so(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        let button = cx.debug_bounds("about-copy-info").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        let lines: Vec<&str> = copied.lines().collect();
        assert_eq!(
            lines[..4],
            [
                "バージョン: 1.2.3",
                "コミット: abc123def456",
                "ビルド: リリース",
                "ライセンス: GPL-3.0-only（LICENSE を参照）",
            ]
        );
        let os = lines[4].strip_prefix("OS: ").unwrap();
        assert!(!os.trim().is_empty(), "{copied}");
        // The OS line is the public name `os_version` reads, which never asks
        // for the host name (see its tests).
        assert_eq!(os, crate::system_info::os_version());
        assert_eq!(lines[5], format!("CPU: {}", std::env::consts::ARCH));
        // The test platform names no display server.
        assert_eq!(lines.len(), 6, "{copied}");
        // Nothing else names the user or the machine. The OS line is left
        // out: a user named after the OS (`USER=Linux`) would match its
        // public name. Short names could match a label by chance, so only
        // longer ones are looked for.
        let rest = copied.replace(os, "");
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        let home = std::env::home_dir().unwrap_or_default();
        for name in [user, host_name(), home.display().to_string()] {
            if name.len() >= 4 {
                assert!(!rest.contains(&name), "{name:?} in {copied:?}");
            }
        }
        assert!(view.read_with(cx, |view, _| view.copied));
        cx.executor().advance_clock(COPIED_FOR);
        cx.run_until_parked();
        assert!(!view.read_with(cx, |view, _| view.copied));
    }

    #[gpui::test]
    fn tab_and_enter_or_space_copy_the_report(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        let window_focus = view.read_with(cx, |view, _| view.focus.clone());
        for key in ["enter", "space"] {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("marker".into()));
            // From the window's own focus, Tab reaches the only stop: the
            // button. Shift+Tab comes back to it too.
            cx.simulate_keystrokes("tab");
            cx.update(|window, _| assert!(!window_focus.is_focused(window)));
            cx.simulate_keystrokes("shift-tab");
            cx.update(|window, _| assert!(!window_focus.is_focused(window)));
            // The Kit's button is pressed when the key comes up.
            let keystroke = Keystroke::parse(key).unwrap();
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(KeyUpEvent { keystroke });
            cx.run_until_parked();
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            let copied = copied.unwrap_or_default();
            assert!(
                copied.starts_with(
                    "バージョン: 1.2.3\n\
                     コミット: abc123def456\n\
                     ビルド: リリース\n\
                     ライセンス: GPL-3.0-only（LICENSE を参照）\n\
                     OS: "
                ),
                "{key}: {copied:?}"
            );
            assert!(view.read_with(cx, |view, _| view.copied));
            // Back to the window's focus for the next key.
            cx.update(|window, cx| window_focus.focus(window, cx));
        }
    }

    #[gpui::test]
    fn the_narrowest_window_shows_and_selects_whole_values(cx: &mut gpui::TestAppContext) {
        let (_, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        cx.simulate_resize(gpui::size(px(360.), px(400.)));
        cx.run_until_parked();
        let box_right = cx.debug_bounds("about-details").unwrap().right();
        let license = cx.debug_bounds("about-value-3").unwrap();
        // The longest value wraps inside the box instead of running past it.
        assert!(license.right() <= box_right, "{license:?} {box_right:?}");
        let top = cx.debug_bounds("about-value-2").unwrap();
        assert!(license.size.height > top.size.height, "{license:?}");
        let start = license.origin + point(px(1.), px(2.));
        let end = license.bottom_right() - point(px(1.), px(2.));
        drag(start, end, cx);
        assert_eq!(
            copy_selection(cx).as_deref(),
            Some("GPL-3.0-only（LICENSE を参照）")
        );
    }

    #[test]
    fn the_running_build_reports_the_crate_version() {
        assert_eq!(BuildInfo::current().version, env!("CARGO_PKG_VERSION"));
    }
}
