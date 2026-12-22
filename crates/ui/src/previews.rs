// SPDX-License-Identifier: GPL-3.0-only
//! Inline image previews in the channel log.
//!
//! `cayenchat-media` decides which links are previewed, loads and decodes
//! them and keeps the bounded cache; this module draws the thumbnails and the
//! loading and failure states, and runs the loads on GPUI's background
//! executor. Rows ask for their preview while they are drawn, so only rows on
//! screen (and the log list's overdraw) cause requests. When previews are off
//! nothing is looked up, loaded or decoded, and the fetcher with its idle
//! connections is dropped.
//!
//! A turning spinner redraws its view every frame, so rows only mark where
//! one belongs and [`SpinnerOverlay`], a view of its own over the log, draws
//! them: the cached log pane is not drawn again for the animation.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use cayenchat_app::Selection;
use cayenchat_media::{
    Fetcher, HttpFetcher, Limits, LoadError, Thumbnail,
    cache::{CacheLimits, Confirmation, Job, Lookup, PreviewCache},
    decode, policy,
};
use futures_util::StreamExt;
use gpui::{prelude::*, *};
use gpui_component::{Sizable, Size as ComponentSize};
use native_theme_gpui::widgets::Spinner;

use crate::{
    ChatWindow,
    localization::{Key, Localizer},
    log_view::{ChannelLog, ChannelLogEvent},
    theme::Theme,
};

/// Largest preview in logical pixels. Thumbnails are made at up to twice
/// this size in pixels (`Limits::thumbnail_*`) so they stay sharp on 2×
/// displays. A pending preview reserves the full height.
pub const BOX_WIDTH: u32 = 200;
pub const BOX_HEIGHT: u32 = 100;

/// A load shorter than this shows no spinner, so fast ones do not flicker.
const SPINNER_DELAY: Duration = Duration::from_millis(200);
const SPINNER_SIZE: f32 = 14.;

/// Where the drawn channel log wants spinners, by message: the slot and the
/// clip around it. Emptied when the log pane draws and filled by its rows.
pub type SpinnerSlots = Rc<RefCell<BTreeMap<u64, (Bounds<Pixels>, Bounds<Pixels>)>>>;

/// A log row that showed a pending preview: its log and message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowRef {
    pub selection: Selection,
    pub sequence: u64,
}

/// A decoded preview and its size on screen in logical pixels.
#[derive(Clone)]
pub struct Preview {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
}

/// What a message row shows below its text.
pub enum Shown {
    Image(Preview),
    /// Loading an image; the box keeps its place so the row does not jump.
    Pending {
        slow: bool,
    },
    /// A slow load or a retry not yet known to be an image: one line, no box
    /// (D081). Its spinner appears once the load is slow.
    Waiting {
        slow: bool,
    },
    Failed(LoadError),
}

/// Shared with the log. Drawing a row may register demand, but the log
/// has no fetcher and cannot start a load.
pub(crate) struct PreviewRows {
    cache: RefCell<PreviewCache<Preview, RowRef>>,
    pub spinners: SpinnerSlots,
}

pub struct Previews {
    pub rows: Rc<PreviewRows>,
    limits: Limits,
    /// Present only while previews are on.
    fetcher: Option<Arc<dyn Fetcher>>,
    /// Replaces the HTTP fetcher; tests use a local fake.
    #[cfg(test)]
    fetcher_override: Option<Arc<dyn Fetcher>>,
}

impl Previews {
    pub fn new(enabled: bool) -> Self {
        let mut previews = Self {
            rows: Rc::new(PreviewRows {
                cache: RefCell::new(PreviewCache::new(CacheLimits {
                    // No box until the fetcher knows the link is an image, so a
                    // link that fails (login page, 403) never flickers one.
                    pending_after_confirmation: true,
                    ..CacheLimits::default()
                })),
                spinners: SpinnerSlots::default(),
            }),
            limits: Limits {
                thumbnail_width: BOX_WIDTH * 2,
                thumbnail_height: BOX_HEIGHT * 2,
                ..Limits::default()
            },
            fetcher: None,
            #[cfg(test)]
            fetcher_override: None,
        };
        previews.set_enabled(enabled);
        previews
    }

    pub fn in_flight(&self) -> usize {
        self.rows.cache.borrow().in_flight()
    }

    /// Turning previews off cancels loads, forgets every record and queues
    /// the decoded images for release on the next draw.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.rows.cache.borrow_mut().set_enabled(enabled);
        if !enabled {
            self.fetcher = None;
        } else if self.fetcher.is_none() {
            #[cfg(test)]
            if let Some(fetcher) = &self.fetcher_override {
                self.fetcher = Some(fetcher.clone());
                return;
            }
            #[cfg(feature = "preview-fixture")]
            if let Some(fetcher) = fixture::DirectoryFetcher::from_env() {
                self.fetcher = Some(Arc::new(fetcher));
                return;
            }
            self.fetcher = Some(Arc::new(HttpFetcher::new(&self.limits)));
        }
    }

    /// Forgets rows of conversations that no longer exist.
    pub fn retain_rows(&mut self, keep: impl FnMut(&RowRef) -> bool) {
        self.rows.cache.borrow_mut().retain_waiters(keep);
    }

    #[cfg(test)]
    pub fn use_fetcher(&mut self, fetcher: Arc<dyn Fetcher>) {
        if self.fetcher.is_some() {
            self.fetcher = Some(fetcher.clone());
        }
        self.fetcher_override = Some(fetcher);
    }

    #[cfg(test)]
    pub fn cache(&self) -> std::cell::Ref<'_, PreviewCache<Preview, RowRef>> {
        self.rows.cache.borrow()
    }
}

impl PreviewRows {
    /// A nonempty queue already has a wakeup or is waiting for a free slot.
    pub fn queued(&self) -> bool {
        self.cache.borrow().queued() != 0
    }

    /// Only on a fresh draw. A cached pane may still replay these sprites.
    pub fn begin_draw(&self, window: &mut Window) {
        for (_, preview) in self.cache.borrow_mut().take_released() {
            let _ = window.drop_image(preview.image);
        }
        self.spinners.borrow_mut().clear();
    }

    /// The preview for the first previewable link among `urls` (a message's
    /// `links`), with that link. Requests it if needed.
    pub fn lookup(&self, urls: &[(Range<usize>, String)], row: RowRef) -> Option<(String, Shown)> {
        if !self.cache.borrow().enabled() {
            return None;
        }
        let (link, source) = urls
            .iter()
            .find_map(|(_, link)| Some((link, policy::image_link(link)?)))?;
        let shown = match self
            .cache
            .borrow_mut()
            .request(&source, row, Instant::now())
        {
            Lookup::Ready(preview) => Shown::Image(preview.clone()),
            Lookup::Pending { slow } => Shown::Pending { slow },
            Lookup::Waiting { slow } => Shown::Waiting { slow },
            // A cancelled load is never recorded as a current failure.
            Lookup::Failed(LoadError::Cancelled) | Lookup::None => return None,
            Lookup::Failed(error) => Shown::Failed(error),
        };
        Some((link.clone(), shown))
    }
}

/// Wraps a thumbnail for GPUI with its display size.
fn to_preview(thumbnail: Thumbnail) -> (Preview, usize) {
    let (width, height) = decode::fit(
        thumbnail.source_width,
        thumbnail.source_height,
        BOX_WIDTH,
        BOX_HEIGHT,
    );
    let (image, bytes) = crate::render_image::from_thumbnail(thumbnail);
    (
        Preview {
            image,
            width: width as f32,
            height: height as f32,
        },
        bytes,
    )
}

/// Why there is no image: a failed fetch, or a link that cannot be previewed.
fn failure_text(error: &LoadError, i18n: &Localizer) -> String {
    let key = match error {
        LoadError::Status(status) => return i18n.preview_failed_status(&status.to_string()),
        LoadError::Network | LoadError::Cancelled => Key::PreviewFailedNetwork,
        LoadError::TooManyRedirects => Key::PreviewFailedRedirects,
        LoadError::Blocked => Key::PreviewUnavailableBlocked,
        LoadError::NotImage => Key::PreviewUnavailableNotImage,
        LoadError::Unsupported => Key::PreviewUnavailableFormat,
        LoadError::TooLarge => Key::PreviewUnavailableTooLarge,
        LoadError::Malformed => Key::PreviewUnavailableMalformed,
    };
    i18n.text(key)
}

/// Marks where [`SpinnerOverlay`] draws the spinner of one message's row.
fn spinner_slot(slots: SpinnerSlots, sequence: u64) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let clip = window.content_mask().bounds;
            slots.borrow_mut().insert(sequence, (bounds, clip));
        },
        |_, _, _, _| {},
    )
    .size(px(SPINNER_SIZE))
    .flex_shrink_0()
}

/// The spinners of the channel log, drawn over it (see the module docs).
/// Draws nothing, and so asks for no frames, without a visible slot.
pub struct SpinnerOverlay {
    pub slots: SpinnerSlots,
}

impl Render for SpinnerOverlay {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let slots = self.slots.clone();
        canvas(
            // The log pane comes before this view, so its rows have marked
            // their slots by now.
            move |_, window, cx| {
                slots
                    .borrow()
                    .iter()
                    .filter(|(_, (slot, clip))| slot.intersects(clip))
                    .map(|(&sequence, &(slot, clip))| {
                        let mut spinner = div()
                            .id(("preview-spinner", sequence))
                            .debug_selector(move || format!("preview-spinner-{sequence}"))
                            .child(
                                Spinner::new("spinner")
                                    .with_size(ComponentSize::Size(px(SPINNER_SIZE))),
                            )
                            .into_any_element();
                        let size = spinner.layout_as_root(AvailableSpace::min_size(), window, cx);
                        let origin = slot.center() - point(size.width / 2., size.height / 2.);
                        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                            spinner.prepaint_at(origin, window, cx);
                        });
                        (spinner, clip)
                    })
                    .collect::<Vec<_>>()
            },
            |_, spinners, window, cx| {
                for (mut spinner, clip) in spinners {
                    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                        spinner.paint(window, cx);
                    });
                }
            },
        )
        .absolute()
    }
}

/// Local images for measurements and GUI checks (`preview-fixture`
/// feature): `https://images.cayenchat.test/<name>` is read from
/// `$CAYENCHAT_PREVIEW_FIXTURE_DIR/<name>`, after an optional
/// `$CAYENCHAT_PREVIEW_FIXTURE_DELAY_MS` standing in for the network. Every
/// other link fails without any request. Candidate recognition and decoding
/// are the production code.
#[cfg(feature = "preview-fixture")]
pub(crate) mod fixture {
    use std::{path::PathBuf, time::Duration};

    use cayenchat_media::{CancelFlag, Fetcher, Limits, LoadError, MediaRef};

    pub struct DirectoryFetcher {
        directory: PathBuf,
        delay: Duration,
    }

    impl DirectoryFetcher {
        pub fn from_env() -> Option<Self> {
            let directory = PathBuf::from(std::env::var_os("CAYENCHAT_PREVIEW_FIXTURE_DIR")?);
            let delay = std::env::var("CAYENCHAT_PREVIEW_FIXTURE_DELAY_MS")
                .ok()
                .and_then(|value| value.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or_default();
            log::warn!(
                "image previews read local fixtures from {}",
                directory.display()
            );
            Some(Self { directory, delay })
        }
    }

    impl Fetcher for DirectoryFetcher {
        fn fetch(
            &self,
            source: &MediaRef,
            limits: &Limits,
            cancel: &CancelFlag,
        ) -> Result<Vec<u8>, LoadError> {
            let url = match source {
                MediaRef::Link(url) if url.host_str() == Some("images.cayenchat.test") => url,
                _ => return Err(LoadError::Blocked),
            };
            let name = url
                .path_segments()
                .and_then(|mut segments| segments.next_back())
                .filter(|name| !name.is_empty() && !name.starts_with('.'))
                .ok_or(LoadError::Status(404))?;
            std::thread::sleep(self.delay);
            if cancel.is_cancelled() {
                return Err(LoadError::Cancelled);
            }
            let path = self.directory.join(name);
            let length = std::fs::metadata(&path)
                .map_err(|_| LoadError::Status(404))?
                .len();
            if length > limits.max_response_bytes as u64 {
                return Err(LoadError::TooLarge);
            }
            std::fs::read(path).map_err(|_| LoadError::Status(404))
        }

        /// Confirms once the file is found and within the limit, as a
        /// server answering 200 with an image type would.
        fn fetch_confirmed(
            &self,
            source: &MediaRef,
            limits: &Limits,
            cancel: &CancelFlag,
            confirmed: &dyn Fn(),
        ) -> Result<Vec<u8>, LoadError> {
            let body = self.fetch(source, limits, cancel)?;
            confirmed();
            Ok(body)
        }
    }
}

impl PreviewRows {
    /// A preview below a message: the thumbnail, a box of the full height
    /// while it loads, or one line saying that it loads or why there is no
    /// image. A double-click on the thumbnail opens the link, like on the
    /// text.
    pub(crate) fn element(
        &self,
        (link, shown): (String, Shown),
        index: usize,
        row: RowRef,
        theme: &Theme,
        i18n: &Localizer,
        log: &WeakEntity<ChannelLog>,
    ) -> AnyElement {
        let frame = div()
            .id(("message-preview", index))
            .mt(px(2.))
            .mb(px(1.))
            .flex_shrink_0();
        let line = |frame: Stateful<Div>| {
            frame
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1()
                .text_xs()
                .text_color(theme.time)
        };
        let slot = || spinner_slot(self.spinners.clone(), row.sequence);
        match shown {
            Shown::Image(preview) => frame
                .w(px(preview.width))
                .h(px(preview.height))
                .cursor_pointer()
                .child(img(preview.image).size_full())
                .on_click(move |event, _, cx| {
                    if event.click_count() == 2 {
                        cx.open_url(&link);
                    }
                })
                .into_any_element(),
            Shown::Pending { slow } => frame
                .w(px(BOX_HEIGHT as f32 * 4. / 3.))
                .h(px(BOX_HEIGHT as f32))
                .border_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_center()
                .when(slow, |d| d.child(slot()))
                .into_any_element(),
            Shown::Waiting { slow } => line(frame)
                .debug_selector(move || format!("preview-waiting-{index}"))
                // The spinner's room is kept so the text does not move.
                .map(|d| match slow {
                    true => d.child(slot()),
                    false => d.child(div().size(px(SPINNER_SIZE)).flex_shrink_0()),
                })
                .child(i18n.text(Key::PreviewLoading))
                .into_any_element(),
            Shown::Failed(error) => {
                // A failed fetch may work later; the rest is a fact about
                // the link, so it is only noted.
                let retry = error.is_transient().then(|| {
                    div()
                        .id(("preview-retry", index))
                        .debug_selector(move || format!("preview-retry-{index}"))
                        .px_1()
                        .cursor_pointer()
                        .text_color(theme.panes.log_link)
                        .hover(|style| style.bg(theme.hover_strong))
                        .child(i18n.text(Key::PreviewRetry))
                        .on_click(ChannelLog::on_action(
                            log.clone(),
                            ChannelLogEvent::RetryPreview(row, link),
                        ))
                });
                line(frame)
                    .when(retry.is_some(), |d| d.text_color(theme.warning))
                    .child(failure_text(&error, i18n))
                    .children(retry)
                    .into_any_element()
            }
        }
    }
}

impl ChatWindow {
    pub(crate) fn retry_preview(&mut self, link: &str, row: RowRef, cx: &mut Context<Self>) {
        let Some(source) = policy::image_link(link) else {
            return;
        };
        let queued = self.previews.rows.cache.borrow_mut().retry(&source, row);
        if queued {
            self.remeasure_preview_rows(vec![row], cx);
            self.pump_previews(cx);
        }
    }

    /// Rows whose preview changed height get their own measurement replaced.
    fn remeasure_preview_rows(&mut self, rows: Vec<RowRef>, cx: &mut Context<Self>) {
        if rows.is_empty() {
            return;
        }
        self.channel_log.update(cx, |log, cx| {
            for row in rows {
                if let Some(list) = log.lists.get_mut(&row.selection) {
                    list.invalidate(row.sequence);
                }
            }
            // Only the channel log shows previews.
            cx.notify();
        });
    }

    /// Starts queued loads while slots are free.
    pub(crate) fn pump_previews(&self, cx: &mut Context<Self>) {
        let Some(fetcher) = self.previews.fetcher.clone() else {
            return;
        };
        let limits = self.previews.limits;
        // Fetches in flight are shared with avatars.
        while self.media_loads() < crate::avatars::MAX_MEDIA_LOADS {
            let Some(job) = self.previews.rows.cache.borrow_mut().next_job() else {
                break;
            };
            let (source, cancel, fetcher) =
                (job.source.clone(), job.cancel.clone(), fetcher.clone());
            // The fetcher reports from its thread; the cache is updated here.
            let (confirmed_tx, mut confirmed_rx) = futures_channel::mpsc::unbounded();
            let confirmation = job.confirmation();
            let work = cx.background_executor().spawn(async move {
                cayenchat_media::load_thumbnail_confirmed(
                    &source,
                    fetcher.as_ref(),
                    &limits,
                    &cancel,
                    &|| {
                        let _ = confirmed_tx.unbounded_send(());
                    },
                )
                .map(to_preview)
            });
            self.time_preview_load(job.confirmation(), cx);
            cx.spawn(async move |this, cx| {
                // Ends when the load returns and drops its sender.
                while confirmed_rx.next().await.is_some() {
                    if this
                        .update(cx, |chat, cx| chat.preview_confirmed(&confirmation, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            cx.spawn(async move |this, cx| {
                let result = work.await;
                this.update(cx, |chat, cx| chat.preview_finished(job, result, cx))
                    .ok();
            })
            .detach();
        }
    }

    /// Shows `load` as going on if it still runs after [`SPINNER_DELAY`].
    fn time_preview_load(&self, load: Confirmation, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SPINNER_DELAY).await;
            this.update(cx, |chat, cx| {
                let waiters = chat.previews.rows.cache.borrow_mut().mark_slow(&load);
                chat.remeasure_preview_rows(waiters, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The link is an image: its rows now reserve the placeholder, so rows
    /// that were drawn as plain text (and measured so) are remeasured.
    fn preview_confirmed(&mut self, confirmation: &Confirmation, cx: &mut Context<Self>) {
        let waiters = self.previews.rows.cache.borrow_mut().confirm(confirmation);
        self.remeasure_preview_rows(waiters, cx);
    }

    fn preview_finished(
        &mut self,
        job: Job,
        result: Result<(Preview, usize), LoadError>,
        cx: &mut Context<Self>,
    ) {
        let height = result.as_ref().ok().map(|(preview, _)| preview.height);
        let finished = self
            .previews
            .rows
            .cache
            .borrow_mut()
            .finish(job, result, Instant::now());
        if finished.applied {
            // Rows that showed the full-height placeholder change height.
            // Rows off screen keep a measured height in their list; replace
            // it so scrolling back does not jump.
            // Rows never confirmed were measured as text or a status line.
            if finished.measured_as_text || height != Some(BOX_HEIGHT as f32) {
                self.remeasure_preview_rows(finished.waiters, cx);
            }
            // The channel log is a cached view.
            self.channel_log.update(cx, |_, cx| cx.notify());
        }
        self.pump_previews(cx);
        self.pump_avatars(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        io::Cursor,
        sync::{Arc, Mutex},
    };

    use cayenchat_app::Selection;
    use cayenchat_irc_core::Event;
    use cayenchat_media::{CancelFlag, Fetcher, Limits, LoadError, MediaRef};
    use cayenchat_model::NetworkId;
    use gpui::{Entity, Focusable, TestAppContext, VisualTestContext};

    use crate::{ChatWindow, Worker};

    const A: &str = "https://images.example.com/a.png";
    const B: &str = "https://images.example.com/b.png";
    const WIDE: &str = "https://images.example.com/wide.png";
    const PAGE: &str = "https://images.example.com/page.png";

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(width, height, image::Rgba([0, 128, 255, 255]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    /// Serves fixed bodies and records every request; never touches the
    /// network.
    #[derive(Default)]
    struct FakeFetcher {
        bodies: HashMap<String, Vec<u8>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeFetcher {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Fetcher for FakeFetcher {
        fn fetch(
            &self,
            source: &MediaRef,
            _: &Limits,
            cancel: &CancelFlag,
        ) -> Result<Vec<u8>, LoadError> {
            let url = match source {
                MediaRef::Link(url) => url.to_string(),
                _ => return Err(LoadError::Unsupported),
            };
            self.calls.lock().unwrap().push(url.clone());
            if cancel.is_cancelled() {
                return Err(LoadError::Cancelled);
            }
            self.bodies.get(&url).cloned().ok_or(LoadError::Status(404))
        }
    }

    fn fetcher() -> Arc<FakeFetcher> {
        Arc::new(FakeFetcher {
            bodies: HashMap::from([
                (A.to_string(), png(800, 400)),
                (B.to_string(), png(40, 30)),
                (WIDE.to_string(), png(1000, 100)),
                (
                    PAGE.to_string(),
                    b"<!doctype html><title>no</title>".to_vec(),
                ),
            ]),
            calls: Mutex::default(),
        })
    }

    fn open<'a>(
        cx: &'a mut TestAppContext,
        channels: &str,
        previews: bool,
        fetcher: &Arc<FakeFetcher>,
    ) -> (Entity<ChatWindow>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
            crate::secrets::install_memory(cx);
            cx.set_global(crate::theme::Theme::new(
                cayenchat_storage::ThemeMode::Light,
                gpui::WindowAppearance::Light,
                &cayenchat_storage::Appearance::default(),
            ));
        });
        let mut settings = crate::settings_with_channels(channels);
        settings.appearance.image_previews = previews;
        let fetcher: Arc<dyn Fetcher> = fetcher.clone();
        let (chat, cx) = cx.add_window_view(|window, cx| {
            let mut chat = ChatWindow::with_settings(settings, None, window, cx);
            chat.previews.use_fetcher(fetcher);
            chat
        });
        chat.update(cx, |chat, cx| {
            chat.handle_events(
                NetworkId(1),
                vec![Event::Connection(
                    cayenchat_irc_core::ConnectionEvent::Registered {
                        nickname: "me".into(),
                    },
                )],
                Worker::Running,
                cx,
            );
            let channel = chat.state.read(cx).conversations()[0].id;
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectChannel(channel));
            cx.notify();
        });
        cx.run_until_parked();
        (chat, cx)
    }

    fn say(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext, sender: &str, text: &str) {
        chat.update(cx, |chat, cx| {
            let name = chat.state.read(cx).selected_channel().unwrap().name.clone();
            chat.handle_events(
                NetworkId(1),
                vec![Event::Message(
                    cayenchat_irc_core::MessageEvent::ChannelMessage {
                        channel: name,
                        sender: sender.into(),
                        text: text.into(),
                        notice: false,
                        server_time: None,
                        msgid: None,
                        account: None,
                        replayed: false,
                    },
                )],
                Worker::Running,
                cx,
            );
        });
        cx.run_until_parked();
    }

    fn set_previews(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext, on: bool) {
        chat.update(cx, |chat, cx| {
            let mut appearance = chat.appearance.clone();
            appearance.image_previews = on;
            let mode = chat.theme_mode;
            chat.apply_appearance(appearance, mode, cx);
        });
        cx.run_until_parked();
    }

    #[test]
    fn drawing_rows_only_registers_demand_and_disabling_drops_it() {
        let mut previews = super::Previews::new(true);
        let rows = previews.rows.clone();
        let links = cayenchat_app::links::find(A);
        for sequence in 1..=2 {
            let row = super::RowRef {
                selection: Selection::Channel(cayenchat_model::ConversationId(1)),
                sequence,
            };
            assert!(rows.lookup(&links, row).is_none());
        }
        assert_eq!(previews.cache().queued(), 1);
        assert_eq!(previews.in_flight(), 0);
        previews.set_enabled(false);
        assert!(!rows.queued());
        assert_eq!(previews.cache().records(), 0);
    }

    #[gpui::test]
    fn previews_load_once_per_link_only_while_enabled(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", false, &fetcher);
        let log = chat.read_with(cx, |chat, _| chat.channel_log.clone());
        let mut events = cx.events(&log);
        for n in 0..20 {
            say(&chat, cx, "bob", &format!("{n} {A} and {B}"));
        }
        say(&chat, cx, "bob", &format!("* {PAGE}"));
        assert!(fetcher.calls().is_empty(), "nothing is fetched while off");
        chat.read_with(cx, |chat, _| {
            assert!(chat.previews.fetcher.is_none());
            assert!(!chat.previews.cache().enabled());
            assert_eq!(chat.previews.cache().records(), 0);
        });

        // One wakeup for all visible rows, including repeated links.
        assert!(events.try_recv().is_err());
        set_previews(&chat, cx, true);
        assert!(matches!(
            events.try_recv(),
            Ok(super::ChannelLogEvent::PreviewsQueued)
        ));
        assert!(events.try_recv().is_err());
        // Only the first image link of a message is previewed.
        let mut calls = fetcher.calls();
        calls.sort();
        assert_eq!(calls, [A, PAGE]);
        chat.read_with(cx, |chat, _| {
            let cache = chat.previews.cache();
            assert_eq!(cache.stats().ready, 1);
            assert_eq!(cache.stats().failed, 1, "a page is not an image");
            assert_eq!(cache.ready_bytes(), 400 * 200 * 4 * 2);
            assert_eq!(cache.in_flight(), 0);
        });

        // A local echo of our own link is previewed like any message.
        say(&chat, cx, "me", &format!("mine: {B}"));
        assert!(matches!(
            events.try_recv(),
            Ok(super::ChannelLogEvent::PreviewsQueued)
        ));
        assert_eq!(fetcher.calls().iter().filter(|url| *url == B).count(), 1);

        // Redraws, repeated links and failures cause no further requests.
        for _ in 0..3 {
            say(&chat, cx, "bob", &format!("again {A} {PAGE}"));
        }
        say(&chat, cx, "bob", PAGE);
        assert_eq!(fetcher.calls().len(), 3);
        assert!(events.try_recv().is_err());

        // Turned off: records and images are dropped and nothing is fetched.
        set_previews(&chat, cx, false);
        chat.read_with(cx, |chat, _| {
            let cache = chat.previews.cache();
            assert_eq!(
                (cache.records(), cache.ready_bytes(), cache.queued()),
                (0, 0, 0)
            );
        });
        chat.update(cx, |chat, _| {
            assert!(
                chat.previews
                    .rows
                    .cache
                    .borrow_mut()
                    .take_released()
                    .is_empty(),
                "released images were dropped from the GPU atlas on the next draw"
            );
        });
        say(&chat, cx, "bob", WIDE);
        assert_eq!(fetcher.calls().len(), 3);
    }

    #[gpui::test]
    fn a_box_is_reserved_only_after_the_link_is_known_to_be_an_image(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", true, &fetcher);
        chat.update(cx, |chat, cx| {
            let row = super::RowRef {
                selection: chat.state.read(cx).selection(),
                sequence: 1,
            };
            let urls = cayenchat_app::links::find(A);
            // Queued, then loading: plain text link, but the load goes on.
            assert!(chat.previews.rows.lookup(&urls, row).is_none());
            let job = chat.previews.rows.cache.borrow_mut().next_job().unwrap();
            assert!(chat.previews.rows.lookup(&urls, row).is_none());
            assert_eq!(chat.previews.cache().in_flight(), 1);
            // Confirmed: the box appears; ready: the image.
            let waiters = chat
                .previews
                .rows
                .cache
                .borrow_mut()
                .confirm(&job.confirmation());
            assert_eq!(waiters, [row]);
            assert!(matches!(
                chat.previews.rows.lookup(&urls, row),
                Some((_, super::Shown::Pending { slow: false }))
            ));
            let image = cayenchat_media::load_thumbnail(
                &cayenchat_media::policy::image_link(A).unwrap(),
                fetcher.as_ref(),
                &cayenchat_media::Limits::default(),
                &CancelFlag::default(),
            )
            .map(super::to_preview);
            chat.previews
                .rows
                .cache
                .borrow_mut()
                .finish(job, image, std::time::Instant::now());
            assert!(matches!(
                chat.previews.rows.lookup(&urls, row),
                Some((_, super::Shown::Image(_)))
            ));
        });
    }

    #[gpui::test]
    fn confirmation_from_the_fetcher_reaches_the_cache_on_the_ui_thread(cx: &mut TestAppContext) {
        /// Confirms, then fails like a body that cannot be read.
        struct ConfirmsThenFails;
        impl Fetcher for ConfirmsThenFails {
            fn fetch(
                &self,
                _: &MediaRef,
                _: &Limits,
                _: &CancelFlag,
            ) -> Result<Vec<u8>, LoadError> {
                Err(LoadError::Network)
            }
            fn fetch_confirmed(
                &self,
                _: &MediaRef,
                _: &Limits,
                _: &CancelFlag,
                confirmed: &dyn Fn(),
            ) -> Result<Vec<u8>, LoadError> {
                confirmed();
                Err(LoadError::TooLarge)
            }
        }
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", true, &fetcher);
        chat.update(cx, |chat, _| {
            chat.previews.use_fetcher(Arc::new(ConfirmsThenFails))
        });
        say(&chat, cx, "bob", A);
        chat.read_with(cx, |chat, cx| {
            let stats = chat.previews.cache().stats();
            assert_eq!((stats.failed, stats.ready), (1, 0));
            // The failure is recorded; no box remains, only its reason.
            let row = super::RowRef {
                selection: chat.state.read(cx).selection(),
                sequence: 1,
            };
            assert!(matches!(
                chat.previews
                    .rows
                    .lookup(&cayenchat_app::links::find(A), row),
                Some((_, super::Shown::Failed(LoadError::TooLarge)))
            ));
        });
    }

    /// The row of the newest message of the shown channel.
    fn last_row(state: &cayenchat_app::AppState) -> super::RowRef {
        let message = state.selected_channel().unwrap().messages.last();
        super::RowRef {
            selection: state.selection(),
            sequence: message.unwrap().sequence,
        }
    }

    #[gpui::test]
    fn a_spinner_turns_without_drawing_the_log_again(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", false, &fetcher);
        say(&chat, cx, "bob", A);
        // A load held open: taken from the queue and never run.
        let job = chat.update(cx, |chat, cx| {
            chat.previews.set_enabled(true);
            let row = last_row(chat.state.read(cx));
            chat.previews
                .rows
                .lookup(&cayenchat_app::links::find(A), row);
            let job = chat.previews.rows.cache.borrow_mut().next_job().unwrap();
            cx.notify();
            job
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("preview-waiting-0").is_none(), "not yet");

        chat.update(cx, |chat, cx| {
            let rows = chat
                .previews
                .rows
                .cache
                .borrow_mut()
                .mark_slow(&job.confirmation());
            chat.remeasure_preview_rows(rows, cx);
        });
        cx.run_until_parked();
        let line = cx.debug_bounds("preview-waiting-0").unwrap();
        let (sequence, slots) = chat.read_with(cx, |chat, cx| {
            let slots = chat.previews.rows.spinners.borrow().clone();
            (last_row(chat.state.read(cx)).sequence, slots)
        });
        let (slot, clip) = slots[&sequence];
        assert!(
            line.contains(&slot.center()) && clip.contains(&slot.center()),
            "{line:?} {slot:?} {clip:?}"
        );

        // The first frame also runs one-off work scheduled while drawing.
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        let rendered = chat.read_with(cx, crate::ChatWindow::pane_renders);
        for _ in 0..3 {
            let frames = cx.update(|window, cx| window.simulate_next_frame(cx));
            assert!(frames > 0, "the spinner turns");
            cx.run_until_parked();
        }
        assert_eq!(
            chat.read_with(cx, crate::ChatWindow::pane_renders),
            rendered
        );

        // Done: the spinner goes and frames stop.
        chat.update(cx, |chat, cx| {
            let result = Err(LoadError::TooLarge);
            chat.preview_finished(job, result, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert!(chat.read_with(cx, |chat, _| {
            chat.previews.rows.spinners.borrow().is_empty()
        }));
        assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);
        assert!(cx.debug_bounds("preview-retry-0").is_none(), "final");
    }

    #[gpui::test]
    fn a_load_is_marked_slow_after_the_delay(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", false, &fetcher);
        say(&chat, cx, "bob", A);
        chat.update(cx, |chat, cx| {
            chat.previews.set_enabled(true);
            let row = last_row(chat.state.read(cx));
            chat.previews
                .rows
                .lookup(&cayenchat_app::links::find(A), row);
            chat.pump_previews(cx);
        });
        // A load that returns first is never marked.
        cx.run_until_parked();
        cx.executor().advance_clock(super::SPINNER_DELAY);
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            let row = last_row(chat.state.read(cx));
            assert!(matches!(
                chat.previews
                    .rows
                    .lookup(&cayenchat_app::links::find(A), row),
                Some((_, super::Shown::Image(_)))
            ));
        });
    }

    #[gpui::test]
    fn a_retry_shows_its_spinner_only_after_the_delay(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", false, &fetcher);
        say(&chat, cx, "bob", A);
        let source = cayenchat_media::policy::image_link(A).unwrap();
        // Loads taken from the queue and finished by hand.
        let retried = |chat: &mut ChatWindow, cx: &mut gpui::Context<ChatWindow>| {
            let row = last_row(chat.state.read(cx));
            assert!(chat.previews.rows.cache.borrow_mut().retry(&source, row));
            let job = chat.previews.rows.cache.borrow_mut().next_job().unwrap();
            chat.time_preview_load(job.confirmation(), cx);
            chat.remeasure_preview_rows(vec![row], cx);
            job
        };
        let spinners = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            chat.read_with(cx, |chat, _| chat.previews.rows.spinners.borrow().len())
        };
        let job = chat.update(cx, |chat, cx| {
            chat.previews.set_enabled(true);
            let row = last_row(chat.state.read(cx));
            chat.previews
                .rows
                .lookup(&cayenchat_app::links::find(A), row);
            chat.previews.rows.cache.borrow_mut().next_job().unwrap()
        });
        chat.update(cx, |chat, cx| {
            chat.preview_finished(job, Err(LoadError::Network), cx)
        });
        let short = super::SPINNER_DELAY - std::time::Duration::from_millis(1);

        // Over before the delay: the line without a spinner, never one.
        let job = chat.update(cx, retried);
        assert_eq!(spinners(cx), 0);
        assert!(cx.debug_bounds("preview-waiting-0").is_some());
        cx.executor().advance_clock(short);
        assert_eq!(spinners(cx), 0);
        chat.update(cx, |chat, cx| {
            chat.preview_finished(job, Err(LoadError::Network), cx)
        });
        cx.executor().advance_clock(super::SPINNER_DELAY);
        assert_eq!(spinners(cx), 0);

        // Still running after the delay: the spinner joins the line.
        let _job = chat.update(cx, retried);
        cx.executor().advance_clock(short);
        assert_eq!(spinners(cx), 0);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1));
        assert_eq!(spinners(cx), 1);
        assert!(cx.debug_bounds("preview-waiting-0").is_some());
    }

    #[gpui::test]
    fn a_failed_fetch_is_retried_when_asked(cx: &mut TestAppContext) {
        /// Fails once, then serves the image.
        struct Flaky(Mutex<u32>);
        impl Fetcher for Flaky {
            fn fetch(
                &self,
                _: &MediaRef,
                _: &Limits,
                _: &CancelFlag,
            ) -> Result<Vec<u8>, LoadError> {
                let mut calls = self.0.lock().unwrap();
                *calls += 1;
                if *calls == 1 {
                    Err(LoadError::Network)
                } else {
                    Ok(png(40, 30))
                }
            }
        }
        let flaky = Arc::new(Flaky(Mutex::new(0)));
        let (chat, cx) = open(cx, "#a", true, &fetcher());
        chat.update(cx, |chat, _| chat.previews.use_fetcher(flaky.clone()));
        say(&chat, cx, "bob", A);
        let retry = cx.debug_bounds("preview-retry-0").unwrap();
        assert_eq!(*flaky.0.lock().unwrap(), 1, "redraws do not retry");

        cx.simulate_click(retry.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(*flaky.0.lock().unwrap(), 2);
        assert!(cx.debug_bounds("preview-retry-0").is_none());
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.previews.cache().stats().ready, 1);
        });
    }

    #[gpui::test]
    fn typing_reuses_panes_while_previews_are_shown(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", true, &fetcher);
        say(&chat, cx, "bob", A);
        let input = chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.previews.cache().stats().ready, 1);
            chat.draft_for(chat.state.read(cx).selection(), cx)
        });
        cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
        cx.run_until_parked();
        // The first character of a draft redraws the panes once (#1081);
        // every later one must reuse them.
        cx.simulate_input("t");
        cx.run_until_parked();
        let rendered = chat.read_with(cx, crate::ChatWindow::pane_renders);
        cx.simulate_input("yping");
        cx.run_until_parked();
        assert_eq!(
            chat.read_with(cx, crate::ChatWindow::pane_renders),
            rendered
        );
    }

    #[gpui::test]
    fn disabling_during_a_load_ignores_its_result(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", false, &fetcher);
        say(&chat, cx, "bob", A);
        chat.update(cx, |chat, cx| {
            chat.previews.set_enabled(true);
            let row = super::RowRef {
                selection: chat.state.read(cx).selection(),
                sequence: 1,
            };
            let urls = cayenchat_app::links::find(A);
            // Not known to be an image yet: no box.
            assert!(chat.previews.rows.lookup(&urls, row).is_none());
            chat.pump_previews(cx);
            assert_eq!(chat.previews.cache().in_flight(), 1);
            // Off and on again before the load returns.
            chat.previews.set_enabled(false);
            chat.previews.set_enabled(true);
        });
        cx.run_until_parked();
        chat.read_with(cx, |chat, _| {
            let cache = chat.previews.cache();
            assert_eq!(cache.stats().stale, 1);
            assert_eq!(cache.in_flight(), 0);
        });
        // The row is visible again after the next draw and loads anew.
        chat.update(cx, |chat, cx| chat.redraw_channel_log(cx));
        cx.run_until_parked();
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.previews.cache().stats().ready, 1);
        });
    }

    #[gpui::test]
    fn removed_conversations_and_other_servers_do_not_receive_previews(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a,#b", true, &fetcher);
        say(&chat, cx, "bob", WIDE);
        let (a, b) = chat.read_with(cx, |chat, cx| {
            let conversations = chat.state.read(cx).conversations();
            (conversations[0].id, conversations[1].id)
        });
        // A message in an unselected channel is not drawn, so not fetched.
        chat.update(cx, |chat, cx| {
            chat.handle_events(
                NetworkId(1),
                vec![Event::Message(
                    cayenchat_irc_core::MessageEvent::ChannelMessage {
                        channel: "#b".into(),
                        sender: "bob".into(),
                        text: B.into(),
                        notice: false,
                        server_time: None,
                        msgid: None,
                        account: None,
                        replayed: false,
                    },
                )],
                Worker::Running,
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(fetcher.calls(), [WIDE]);

        // A wide image is shorter than the placeholder: its row was
        // remeasured without resetting the list.
        chat.read_with(cx, |chat, cx| {
            let list = &chat.channel_log.read(cx).lists[&Selection::Channel(a)];
            assert_eq!(list.state.item_count(), 1);
        });

        // Rows of removed conversations are forgotten, even while queued.
        chat.update(cx, |chat, cx| {
            let row = super::RowRef {
                selection: Selection::Channel(b),
                sequence: 99,
            };
            chat.previews
                .rows
                .lookup(&cayenchat_app::links::find(B), row);
            assert_eq!(chat.previews.cache().queued(), 1);
            chat.forget_conversations(&[b], cx);
            assert_eq!(chat.previews.cache().queued(), 0);
        });
        cx.run_until_parked();
        assert_eq!(fetcher.calls(), [WIDE]);
    }

    #[gpui::test]
    fn a_removed_server_loses_its_rows_while_another_keeps_its_preview(cx: &mut TestAppContext) {
        let fetcher = fetcher();
        let (chat, cx) = open(cx, "#a", true, &fetcher);
        let (first, settings) = chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.add_server("irc.example.org").channels = "#a".into();
            chat.apply_servers(settings.clone(), cx);
            (chat.state.read(cx).selection(), settings)
        });
        let second = NetworkId(2);
        // The second server's channel is selected and drawn: its load starts.
        chat.update(cx, |chat, cx| {
            chat.handle_events(
                second,
                vec![Event::Connection(
                    cayenchat_irc_core::ConnectionEvent::Registered {
                        nickname: "me".into(),
                    },
                )],
                Worker::Running,
                cx,
            );
            chat.handle_events(
                second,
                vec![Event::Message(
                    cayenchat_irc_core::MessageEvent::ChannelMessage {
                        channel: "#a".into(),
                        sender: "carol".into(),
                        text: A.into(),
                        notice: false,
                        server_time: None,
                        msgid: None,
                        account: None,
                        replayed: false,
                    },
                )],
                Worker::Running,
                cx,
            );
            let channel = chat
                .state
                .read(cx)
                .conversations()
                .iter()
                .find(|c| c.network == second)
                .unwrap()
                .id;
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectChannel(channel));
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(fetcher.calls(), [A]);

        // Remove the second server; the first shows the same link from the
        // shared cache without fetching it again.
        chat.update(cx, |chat, cx| {
            let mut next = settings.clone();
            next.selected_server = next.servers[1].id.clone();
            next.remove_selected_server();
            chat.apply_servers(next, cx);
            assert!(!chat.channel_log.read(cx).lists.keys().any(|s| matches!(s, Selection::Channel(id) if chat.state.read(cx).conversations().iter().all(|c| c.id != *id))));
            if let Selection::Channel(id) = first {
                chat.state.as_mut(cx).dispatch(cayenchat_app::Command::SelectChannel(id));
            }
            cx.notify();
        });
        say(&chat, cx, "bob", A);
        assert_eq!(fetcher.calls(), [A]);
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.state.read(cx).networks().len(), 1);
            assert_eq!(chat.previews.cache().stats().ready, 1);
        });
    }
}
