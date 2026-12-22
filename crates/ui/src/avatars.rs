// SPDX-License-Identifier: GPL-3.0-only
//! User avatars beside channel-log messages and in the member list.
//!
//! Which avatar a user or message has comes from `app::avatars` (protocol
//! independent; IRC fills it from `draft/metadata-2`). This module turns the
//! avatar reference into a small image with `cayenchat-media`, in its own
//! cache: a separate, small budget, so avatars and image previews never
//! evict each other, and fetches share one concurrency limit with previews.
//! Rows ask for their avatar while they are drawn, so only visible rows (and
//! the log list's overdraw) cause requests; a large roster fetches nothing
//! until its rows are on screen.
//!
//! The avatar slot has a fixed size smaller than a text line, so an arriving
//! image never changes a row's height. A user without an avatar, or whose
//! image failed, gets the client-drawn default avatar of their nickname
//! (`default_avatar`, at most 512 distinct SVGs kept here); a loading one
//! stays blank. With the setting off, rows have no slot at all, nothing is
//! looked up, fetched, decoded or drawn, and the fetcher with its idle
//! connections is dropped.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime},
};

use cayenchat_media::{
    CancelFlag, Fetcher, HttpFetcher, Limits, LoadError, MediaRef, Original,
    cache::{CacheLimits, Job, Lookup, PreviewCache},
    policy,
};
use gpui::{
    App, Context, Div, EntityId, EventEmitter, ImageId, RenderImage, Window, div, img, prelude::*,
    px,
};

use crate::{
    ChatWindow,
    avatar_diagnostics::{Image, ImageReport, ImageRequest, system_time},
    default_avatar,
};

/// Inputs shared by the member list and channel log for one draw. Fetches
/// and lookups still run lazily for the rows GPUI asks for.
pub(crate) struct AvatarDraw {
    pub(crate) lookups: gpui::Entity<crate::avatar_diagnostics::UserLog>,
    own: Option<Arc<str>>,
}

impl AvatarDraw {
    pub(crate) fn selected(chat: &ChatWindow, state: &crate::AppState) -> Option<Self> {
        let network = state.selected_channel()?.network;
        if !chat.avatars_shown(network) {
            return None;
        }
        let own = state
            .own_nickname(network)
            .and_then(|nickname| chat.own_avatar_for(network, nickname, state))
            .flatten();
        Some(Self {
            lookups: chat.avatar_lookups.clone(),
            own,
        })
    }

    /// Members show the current avatar. A message may belong to an earlier
    /// occupant of the same nickname.
    pub(crate) fn url(
        &self,
        state: &crate::AppState,
        network: cayenchat_model::NetworkId,
        nickname: &str,
        sequence: Option<u64>,
    ) -> Option<Arc<str>> {
        if state.is_own_nickname(network, nickname) {
            return self.own.clone();
        }
        let key = cayenchat_irc_core::text::nickname_key(state.name_rule(network), nickname);
        match sequence {
            Some(sequence) => state.avatars().for_message(network, &key, sequence),
            None => state.avatars().current(network, &key),
        }
        .cloned()
    }
}

/// Slot size in logical pixels, below the 20 px log and member line height.
pub const SLOT: f32 = 16.;
/// Pixels a side of the thumbnail for a slot of `slot` logical pixels on a
/// window with `scale_factor` device pixels per logical pixel: rounded up so
/// the texture is never smaller than the slot's device pixels, and never
/// below 1×.
pub fn pixels_for(slot: f32, scale_factor: f32) -> u32 {
    (slot * scale_factor.max(1.)).ceil() as u32
}
/// Pixels a side of the one size an avatar URL is fetched at (the registry's
/// `{size}` placeholder); every displayed size is made from that download.
pub const ORIGINAL_PIXELS: u32 = 128;
/// Largest default avatar `default_sized` rasterizes and largest thumbnail
/// `lookup` makes.
const MAX_DEFAULT_PIXELS: u32 = 512;
/// Avatar originals kept for resizing: at most this many, and this many
/// bytes together. The oldest go first; they are fetched again when needed.
const MAX_ORIGINALS: usize = 256;
const MAX_ORIGINAL_BYTES: usize = 8 * 1024 * 1024;

/// A ready image is cached per avatar URL and size.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    source: MediaRef,
    pixels: u32,
}

impl Key {
    fn sized(source: MediaRef, pixels: u32) -> Self {
        Self {
            source,
            pixels: pixels.clamp(1, MAX_DEFAULT_PIXELS),
        }
    }
}

/// The fetched bytes of avatar URLs, bounded in count and total size, least
/// recently used first out. Memory only.
struct Originals {
    entries: HashMap<MediaRef, OriginalEntry>,
    bytes: usize,
    clock: u64,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for Originals {
    fn default() -> Self {
        Self::new(MAX_ORIGINALS, MAX_ORIGINAL_BYTES)
    }
}

struct OriginalEntry {
    original: Original,
    bytes: usize,
    last_used: u64,
}

impl Originals {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
            clock: 0,
            max_entries,
            max_bytes,
        }
    }

    /// The slot loads of `source` share, made if needed.
    fn slot(&mut self, source: &MediaRef) -> Original {
        self.clock += 1;
        let entry = self
            .entries
            .entry(source.clone())
            .or_insert_with(|| OriginalEntry {
                original: Original::default(),
                bytes: 0,
                last_used: 0,
            });
        entry.last_used = self.clock;
        entry.original.clone()
    }

    /// Counts what a finished load left in the slot and enforces the limits.
    fn settle(&mut self, source: &MediaRef) {
        if let Some(entry) = self.entries.get_mut(source) {
            let held = entry.original.len();
            self.bytes = self.bytes - entry.bytes + held;
            entry.bytes = held;
        }
        while self.entries.len() > self.max_entries || self.bytes > self.max_bytes {
            let victim = self
                .entries
                .iter()
                .filter(|(other, _)| *other != source)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(other, _)| other.clone());
            let Some(victim) = victim else { break };
            if let Some(entry) = self.entries.remove(&victim) {
                self.bytes -= entry.bytes;
            }
        }
    }

    fn forget(&mut self, source: &MediaRef) {
        if let Some(entry) = self.entries.remove(source) {
            self.bytes -= entry.bytes;
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}
/// Notes whether a load downloaded anything.
struct Counted<'a> {
    inner: &'a dyn Fetcher,
    used: AtomicBool,
}

impl Fetcher for Counted<'_> {
    fn fetch(
        &self,
        source: &MediaRef,
        limits: &Limits,
        cancel: &CancelFlag,
    ) -> Result<Vec<u8>, LoadError> {
        self.used.store(true, Ordering::Relaxed);
        self.inner.fetch(source, limits, cancel)
    }
}

/// Image fetches in flight across avatars and previews together, so turning
/// both on does not double the peak of network and memory use. Decoding is
/// already one at a time in the whole process (`media::decode`).
pub const MAX_MEDIA_LOADS: usize = 3;

fn cache_limits() -> CacheLimits {
    CacheLimits {
        max_in_flight: 2,
        // About two screens of distinct senders and members.
        max_queued: 32,
        max_records: 256,
        // 32×32 BGRA is 4 KiB, charged twice (CPU copy and GPU atlas):
        // 256 avatars fit, so the record limit is what normally binds.
        budget_bytes: 2 * 1024 * 1024,
        // Only the most recent distinct requesters need diagnostics.
        max_waiters: 32,
        // A transient failure shows the default avatar and is retried every
        // `retry_after` while the row is drawn, however often it failed.
        max_attempts: None,
        ..CacheLimits::default()
    }
}

/// The two cached panes that draw avatars.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    ChannelLog,
    MemberList,
}

/// What a row's avatar slot shows.
pub enum Shown {
    Image(Arc<RenderImage>),
    /// Loading: the slot stays empty.
    Pending,
    /// No usable avatar or image; the slot stays empty.
    None,
}

/// An image that left the cache, awaiting redraws of panes that showed it.
struct Released {
    image: Arc<RenderImage>,
    channel_log_pending: bool,
    member_list_pending: bool,
    frame_requested: bool,
}

pub(crate) struct Thumbnail {
    image: Arc<RenderImage>,
    reused: bool,
}

type AvatarCache = PreviewCache<Thumbnail, Option<ImageRequest>, Key>;

/// The window starts loads and owns the original downloads and retry timer.
pub struct Avatars {
    pub rows: Rc<AvatarRows>,
    originals: RefCell<Originals>,
    limits: Limits,
    /// A settings window shows our registered icon (#1139).
    icon_on: bool,
    /// Present only while the cache is live (`chat_on || icon_on`).
    fetcher: Option<Arc<dyn Fetcher>>,
    /// The one timer that redraws the avatar panes when a transient failure
    /// becomes retryable, so visible rows retry without a redraw of their
    /// own. At most one exists, and none while nothing waits to be retried.
    retry_wake: Option<gpui::Task<()>>,
    #[cfg(test)]
    fetcher_override: Option<Arc<dyn Fetcher>>,
}

/// The two panes share one thumbnail cache. Entity IDs let eviction wake
/// just the panes that drew an image without borrowing either pane.
pub struct AvatarRows {
    log: EntityId,
    members: EntityId,
    chat_on: Cell<bool>,
    cache: RefCell<AvatarCache>,
    channel_log_sources: RefCell<HashSet<Key>>,
    member_list_sources: RefCell<HashSet<Key>>,
    channel_log_nicknames: RefCell<HashSet<String>>,
    member_list_nicknames: RefCell<HashSet<String>>,
    channel_log_images: RefCell<HashMap<ImageId, Key>>,
    member_list_images: RefCell<HashMap<ImageId, Key>>,
    channel_log_atlas: RefCell<HashMap<ImageId, Key>>,
    member_list_atlas: RefCell<HashMap<ImageId, Key>>,
    released: RefCell<Vec<Released>>,
    /// Default avatars by look and pixel size; bounded by the 512
    /// combinations times the few sizes in use.
    defaults: RefCell<HashMap<(default_avatar::Params, u32), Arc<gpui::Image>>>,
    #[cfg(test)]
    pub lookups: Cell<usize>,
}

pub struct Queued;

impl Avatars {
    pub fn new(enabled: bool, log: EntityId, members: EntityId) -> Self {
        let mut avatars = Self {
            rows: Rc::new(AvatarRows {
                log,
                members,
                chat_on: Cell::new(enabled),
                cache: RefCell::new(PreviewCache::new(cache_limits())),
                channel_log_sources: RefCell::default(),
                member_list_sources: RefCell::default(),
                channel_log_nicknames: RefCell::default(),
                member_list_nicknames: RefCell::default(),
                channel_log_images: RefCell::default(),
                member_list_images: RefCell::default(),
                channel_log_atlas: RefCell::default(),
                member_list_atlas: RefCell::default(),
                released: RefCell::default(),
                defaults: RefCell::default(),
                #[cfg(test)]
                lookups: Cell::new(0),
            }),
            originals: RefCell::default(),
            limits: Limits::avatar(ORIGINAL_PIXELS),
            icon_on: false,
            fetcher: None,
            retry_wake: None,
            #[cfg(test)]
            fetcher_override: None,
        };
        avatars.sync_live();
        avatars
    }

    /// Whether the chat shows avatars (some server has them on).
    pub fn enabled(&self) -> bool {
        self.rows.chat_on.get()
    }

    /// Off cancels loads, forgets every record and queues images for the
    /// panes that may still replay them.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.rows.chat_on.set(enabled);
        self.sync_live();
    }

    /// A settings window is open and shows our registered icon, which needs
    /// the cache and fetcher even while every server has avatars off. Chat
    /// rows still ask only while `enabled`.
    pub fn set_icon_wanted(&mut self, wanted: bool) {
        if self.icon_on != wanted {
            self.icon_on = wanted;
            self.sync_live();
        }
    }

    pub fn icon_wanted(&self) -> bool {
        self.icon_on
    }

    fn sync_live(&mut self) {
        let enabled = self.enabled() || self.icon_on;
        self.rows.cache.borrow_mut().set_enabled(enabled);
        if !enabled {
            self.fetcher = None;
            self.retry_wake = None;
            self.rows.defaults.borrow_mut().clear();
            self.originals.get_mut().clear();
        } else if self.fetcher.is_none() {
            #[cfg(test)]
            if let Some(fetcher) = &self.fetcher_override {
                self.fetcher = Some(fetcher.clone());
                return;
            }
            #[cfg(feature = "preview-fixture")]
            if let Some(fetcher) = crate::previews::fixture::DirectoryFetcher::from_env() {
                self.fetcher = Some(Arc::new(fetcher));
                return;
            }
            self.fetcher = Some(Arc::new(HttpFetcher::new(&self.limits)));
        }
    }

    /// Forgets the fetched image of `avatar` at every size, so the next
    /// lookup downloads it again. For our own saved icon, whose image may
    /// have changed behind the same URL (#612); not for ordinary redraws.
    pub fn refresh(&mut self, avatar: &str) {
        let Some(source) = policy::avatar_url(avatar, ORIGINAL_PIXELS) else {
            return;
        };
        self.rows
            .cache
            .borrow_mut()
            .forget(|key| key.source == source);
        self.originals.get_mut().forget(&source);
    }

    /// How the image of `avatar` at `pixels` is doing; `shown` says whether
    /// this server shows avatars at all. Looks nothing up and starts nothing.
    pub fn image_report(&self, avatar: Option<&str>, shown: bool, pixels: u32) -> ImageReport {
        let mut report = ImageReport::default();
        let Some(avatar) = avatar else {
            return report;
        };
        let source = policy::avatar_url(avatar, ORIGINAL_PIXELS);
        if !shown {
            report.state = Image::Off;
            return report;
        }
        let Some(source) = source else {
            report.state = Image::Rejected;
            return report;
        };
        let key = Key::sized(source, pixels);
        let cache = self.rows.cache.borrow();
        report.state = match cache.peek(&key) {
            Lookup::Ready(thumbnail) => Image::Ready {
                cached: thumbnail.reused,
            },
            Lookup::Pending { .. } | Lookup::Waiting { .. } => Image::Loading,
            Lookup::Failed(error) => {
                report.next_retry = cache.retry_due(&key).map(system_time);
                Image::Failed(error)
            }
            Lookup::None => Image::NotTried,
        };
        report
    }

    pub fn in_flight(&self) -> usize {
        self.rows.cache.borrow().in_flight()
    }

    #[cfg(test)]
    pub fn use_fetcher(&mut self, fetcher: Arc<dyn Fetcher>) {
        if self.fetcher.is_some() {
            self.fetcher = Some(fetcher.clone());
        }
        self.fetcher_override = Some(fetcher);
    }

    /// Shortens the retry interval (tests); drops the records.
    #[cfg(test)]
    pub fn use_retry_after(&mut self, retry_after: std::time::Duration) {
        let mut cache = self.rows.cache.borrow_mut();
        let enabled = cache.enabled();
        *cache = PreviewCache::new(CacheLimits {
            retry_after,
            ..cache_limits()
        });
        cache.set_enabled(enabled);
    }

    #[cfg(test)]
    pub fn cache(&self) -> std::cell::Ref<'_, AvatarCache> {
        self.rows.cache.borrow()
    }

    /// Originals kept and their bytes (tests).
    #[cfg(test)]
    pub fn originals(&self) -> (usize, usize) {
        let originals = self.originals.borrow();
        (originals.entries.len(), originals.bytes)
    }

    #[cfg(test)]
    pub fn waiting_release(&self) -> usize {
        self.rows.released.borrow().len()
    }
}

impl AvatarRows {
    /// The default avatar of `nickname` rasterized at `pixels` × `pixels`
    /// (GPUI draws an SVG at its own size, so a slot asks for its size in
    /// device pixels instead of enlarging a smaller image).
    pub fn default_sized(&self, nickname: &str, pixels: u32) -> Arc<gpui::Image> {
        // Bounds the cache even if a caller passes a wild size.
        let pixels = pixels.clamp(1, MAX_DEFAULT_PIXELS);
        let params = default_avatar::params(nickname);
        self.defaults
            .borrow_mut()
            .entry((params, pixels))
            .or_insert_with(|| {
                Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Svg,
                    default_avatar::svg(params, pixels).into_bytes(),
                ))
            })
            .clone()
    }

    /// Default avatars made so far (tests, measurements).
    #[cfg(test)]
    pub fn defaults_made(&self) -> usize {
        self.defaults.borrow().len()
    }

    #[cfg(test)]
    pub fn lookup(&self, avatar: &str, pixels: u32) -> Shown {
        self.lookup_for(None, avatar, pixels, None)
    }

    /// Rows and WHOIS register their own diagnostics only for pending loads.
    pub fn lookup_for(
        &self,
        pane: Option<Pane>,
        avatar: &str,
        pixels: u32,
        requester: Option<ImageRequest>,
    ) -> Shown {
        if !self.chat_on.get() {
            return Shown::None;
        }
        self.lookup_live(pane, avatar, pixels, requester)
    }

    /// The settings icon needs only the live cache,
    /// not the chat's avatar setting.
    pub fn lookup_icon(&self, avatar: &str, pixels: u32) -> Shown {
        self.lookup_live(None, avatar, pixels, None)
    }

    fn lookup_live(
        &self,
        pane: Option<Pane>,
        avatar: &str,
        pixels: u32,
        requester: Option<ImageRequest>,
    ) -> Shown {
        if !self.cache.borrow().enabled() {
            return Shown::None;
        }
        #[cfg(test)]
        self.lookups.set(self.lookups.get() + 1);
        let Some(source) = policy::avatar_url(avatar, ORIGINAL_PIXELS) else {
            return Shown::None;
        };
        let key = Key {
            source,
            pixels: pixels.clamp(1, MAX_DEFAULT_PIXELS),
        };
        if let Some(pane) = pane {
            match pane {
                Pane::ChannelLog => self.channel_log_sources.borrow_mut().insert(key.clone()),
                Pane::MemberList => self.member_list_sources.borrow_mut().insert(key.clone()),
            };
        }
        match self
            .cache
            .borrow_mut()
            .request(&key, requester, Instant::now())
        {
            Lookup::Ready(thumbnail) => Shown::Image(thumbnail.image.clone()),
            // Avatars show no loading or failure states.
            Lookup::Pending { .. } | Lookup::Waiting { .. } => Shown::Pending,
            Lookup::Failed(_) | Lookup::None => Shown::None,
        }
    }

    /// The fixed avatar slot of a message or member row: the image when it
    /// is ready, blank while it loads, and the nickname's default avatar
    /// when there is none or it failed. It never changes the row's height.
    #[allow(clippy::too_many_arguments)] // The row, its pane and its window.
    pub fn slot(
        &self,
        request: Option<ImageRequest>,
        avatar: Option<&str>,
        nickname: &str,
        pane: Pane,
        size: f32,
        scale_factor: f32,
        track_input: bool,
    ) -> Div {
        let slot = div()
            .w(px(size))
            .h(px(size))
            .mt(px(2.))
            .flex_shrink_0()
            .overflow_hidden();
        let pixels = pixels_for(size, scale_factor);
        let shown = match (avatar, track_input) {
            (Some(avatar), true) => self.lookup_for(Some(pane), avatar, pixels, request),
            (Some(_), false) => Shown::Pending,
            (None, _) => Shown::None,
        };
        if let (Some(avatar), Shown::Image(image)) = (avatar, &shown)
            && track_input
        {
            self.record_image(pane, avatar, pixels, image);
        }
        match shown {
            Shown::Image(image) => slot.child(img(image).size_full()),
            Shown::Pending => slot,
            Shown::None => slot.child(img(self.default_sized(nickname, pixels)).size_full()),
        }
    }

    pub fn queued(&self) -> bool {
        self.cache.borrow().queued() != 0
    }

    /// Run after the row has finished borrowing its data. A completion
    /// keeps draining a nonempty queue when the media slots are busy.
    pub fn finish_rows<T: EventEmitter<Queued> + 'static>(
        &self,
        was_queued: bool,
        window: &mut Window,
        cx: &mut Context<T>,
    ) {
        if self.cache.borrow().has_released() {
            self.queue_released(Some(window), cx);
            window.request_animation_frame();
        }
        if !was_queued && self.queued() {
            cx.emit(Queued);
        }
    }

    fn begin_pane_render(&self, pane: Pane) {
        match pane {
            Pane::ChannelLog => {
                self.channel_log_sources.borrow_mut().clear();
                self.channel_log_nicknames.borrow_mut().clear();
                self.channel_log_images.borrow_mut().clear();
            }
            Pane::MemberList => {
                self.member_list_sources.borrow_mut().clear();
                self.member_list_nicknames.borrow_mut().clear();
                self.member_list_images.borrow_mut().clear();
            }
        }
    }

    pub fn record_nickname(
        &self,
        pane: Pane,
        mapping: cayenchat_model::names::NameRule,
        nick: &str,
    ) {
        let key = cayenchat_irc_core::text::nickname_key(mapping, nick);
        match pane {
            Pane::ChannelLog => self.channel_log_nicknames.borrow_mut().insert(key),
            Pane::MemberList => self.member_list_nicknames.borrow_mut().insert(key),
        };
    }

    pub fn pane_shows_nickname(
        &self,
        pane: Pane,
        mapping: cayenchat_model::names::NameRule,
        nick: &str,
    ) -> bool {
        let key = cayenchat_irc_core::text::nickname_key(mapping, nick);
        match pane {
            Pane::ChannelLog => self.channel_log_nicknames.borrow().contains(&key),
            Pane::MemberList => self.member_list_nicknames.borrow().contains(&key),
        }
    }

    pub fn pane_has_avatar_sources(&self, pane: Pane) -> bool {
        match pane {
            Pane::ChannelLog => !self.channel_log_sources.borrow().is_empty(),
            Pane::MemberList => !self.member_list_sources.borrow().is_empty(),
        }
    }

    fn record_image(&self, pane: Pane, avatar: &str, pixels: u32, image: &RenderImage) {
        let Some(source) = policy::avatar_url(avatar, ORIGINAL_PIXELS) else {
            return;
        };
        let key = Key {
            source,
            pixels: pixels.clamp(1, MAX_DEFAULT_PIXELS),
        };
        match pane {
            Pane::ChannelLog => {
                self.channel_log_atlas
                    .borrow_mut()
                    .insert(image.id, key.clone());
                self.channel_log_images.borrow_mut().insert(image.id, key);
            }
            Pane::MemberList => {
                self.member_list_atlas
                    .borrow_mut()
                    .insert(image.id, key.clone());
                self.member_list_images.borrow_mut().insert(image.id, key);
            }
        }
    }

    fn pane_shows_key(&self, pane: Pane, key: &Key) -> bool {
        match pane {
            Pane::ChannelLog => self.channel_log_sources.borrow().contains(key),
            Pane::MemberList => self.member_list_sources.borrow().contains(key),
        }
    }

    /// Frees GPU textures after each pane that displayed the image redraws.
    /// Call once per pane render, never while that pane may reuse its cache.
    pub fn begin_draw<T: 'static>(&self, pane: Pane, window: &mut Window, cx: &mut Context<T>) {
        self.queue_released(Some(window), cx);
        self.acknowledge_redraw(pane, window);
        self.request_release_frame(window, &mut self.released.borrow_mut());
    }

    fn acknowledge_redraw(&self, pane: Pane, window: &mut Window) {
        for entry in self.released.borrow_mut().iter_mut() {
            match pane {
                Pane::ChannelLog => entry.channel_log_pending = false,
                Pane::MemberList => entry.member_list_pending = false,
            }
        }
        self.begin_pane_render(pane);
        self.release_unreferenced(window);
    }

    fn request_release_frame(&self, window: &mut Window, released: &mut [Released]) {
        if released.iter_mut().any(|entry| {
            if entry.frame_requested || (!entry.channel_log_pending && !entry.member_list_pending) {
                false
            } else {
                entry.frame_requested = true;
                true
            }
        }) {
            window.request_animation_frame();
        }
    }

    pub fn queue_released<T: 'static>(&self, mut window: Option<&mut Window>, cx: &mut Context<T>) {
        let mut released = self.released.borrow_mut();
        for (_, thumbnail) in self.cache.borrow_mut().take_released() {
            let image = thumbnail.image;
            // Atlas ownership outlives the row's visibility. Drop the texture
            // even when its row has since scrolled out of the viewport.
            let used_by_chat = self.channel_log_atlas.borrow().contains_key(&image.id)
                || self.member_list_atlas.borrow().contains_key(&image.id);
            let channel_log_pending = self.channel_log_images.borrow().contains_key(&image.id);
            let member_list_pending = self.member_list_images.borrow().contains_key(&image.id);
            if !used_by_chat {
                continue;
            }
            if !channel_log_pending && !member_list_pending {
                if let Some(window) = window.as_deref_mut() {
                    self.drop_image(window, &image);
                    continue;
                }
                // A background completion has no window. The host will
                // release this image on its next draw.
                cx.notify();
            }
            if channel_log_pending {
                App::notify(cx, self.log);
            }
            if member_list_pending {
                App::notify(cx, self.members);
            }
            released.push(Released {
                image,
                channel_log_pending,
                member_list_pending,
                frame_requested: false,
            });
        }
    }

    fn drop_image(&self, window: &mut Window, image: &Arc<RenderImage>) {
        let _ = window.drop_image(image.clone());
        self.channel_log_atlas.borrow_mut().remove(&image.id);
        self.member_list_atlas.borrow_mut().remove(&image.id);
    }

    pub fn release_unreferenced(&self, window: &mut Window) {
        let mut released = self.released.borrow_mut();
        released.retain(|entry| {
            let done = !entry.channel_log_pending && !entry.member_list_pending;
            if done {
                self.drop_image(window, &entry.image);
            }
            !done
        });
    }

    /// Whether the cache no longer knows an image the pane's last draw asked
    /// for: the full queue dropped the request (or the record was evicted).
    fn pane_lost_request(&self, pane: Pane) -> bool {
        let cache = self.cache.borrow();
        let sources = match pane {
            Pane::ChannelLog => &self.channel_log_sources,
            Pane::MemberList => &self.member_list_sources,
        };
        sources
            .borrow()
            .iter()
            .any(|key| matches!(cache.peek(key), Lookup::None))
    }

    fn pane_needs_release(&self, pane: Pane, key: &Key) -> bool {
        self.pane_shows_key(pane, key)
            || match pane {
                Pane::ChannelLog => self
                    .channel_log_images
                    .borrow()
                    .values()
                    .any(|shown| shown == key),
                Pane::MemberList => self
                    .member_list_images
                    .borrow()
                    .values()
                    .any(|shown| shown == key),
            }
    }
}

impl ChatWindow {
    /// Media loads in flight (avatars and previews).
    pub(crate) fn media_loads(&self) -> usize {
        self.avatars.in_flight() + self.previews.in_flight()
    }

    /// Starts queued avatar loads while slots are free.
    pub(crate) fn pump_avatars(&self, cx: &mut Context<Self>) {
        let Some(fetcher) = self.avatars.fetcher.clone() else {
            return;
        };
        let limits = self.avatars.limits;
        while self.media_loads() < MAX_MEDIA_LOADS {
            let Some(job) = self.avatars.rows.cache.borrow_mut().next_job() else {
                break;
            };
            let (key, cancel, fetcher) = (job.source.clone(), job.cancel.clone(), fetcher.clone());
            let original = self.avatars.originals.borrow_mut().slot(&key.source);
            let started = SystemTime::now();
            let limits = Limits {
                thumbnail_width: key.pixels,
                thumbnail_height: key.pixels,
                ..limits
            };
            let work = cx.background_executor().spawn(async move {
                // Another size's load may have fetched the bytes, or may
                // be doing so now: only this load knows whether it did.
                let fetcher = Counted {
                    inner: fetcher.as_ref(),
                    used: AtomicBool::new(false),
                };
                let result = cayenchat_media::load_avatar_thumbnail(
                    &key.source,
                    &fetcher,
                    &limits,
                    &cancel,
                    &original,
                )
                .map(crate::render_image::from_thumbnail);
                let reused = !fetcher.used.into_inner();
                result.map(|(image, bytes)| (Thumbnail { image, reused }, bytes))
            });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                this.update(cx, |chat, cx| {
                    chat.avatar_finished(job, started, result, cx)
                })
                .ok();
            })
            .detach();
        }
    }

    fn avatar_finished(
        &mut self,
        job: Job<Key>,
        started: SystemTime,
        result: Result<(Thumbnail, usize), LoadError>,
        cx: &mut Context<Self>,
    ) {
        let key = job.source.clone();
        let member_avatar = self.avatars.rows.pane_shows_key(Pane::MemberList, &key);
        let log_avatar = self.avatars.rows.pane_shows_key(Pane::ChannelLog, &key);
        self.avatars.originals.get_mut().settle(&key.source);
        let failure = result
            .as_ref()
            .err()
            .map(|error| (error.clone(), SystemTime::now()));
        let finished = self
            .avatars
            .rows
            .cache
            .borrow_mut()
            .finish(job, result, Instant::now());
        if finished.applied && !matches!(failure, Some((LoadError::Cancelled, _))) {
            for requester in finished.waiters.into_iter().flatten() {
                requester.loaded(&key.source, started, failure.clone());
            }
        }
        self.avatars.rows.queue_released(None, cx);
        if finished.applied {
            // A cached avatar is shown in the channel log and, when one of
            // the selected roster's entries uses it, in that member pane.
            self.refresh_whois_avatars(cx);
            // The settings icon draws from this cache too.
            self.refresh_settings(cx);
            if member_avatar {
                App::notify(cx, self.member_list.entity_id());
            }
            if log_avatar {
                self.redraw_channel_log(cx);
            }
            let log_avatar_evicted = finished
                .evicted
                .iter()
                .any(|key| self.avatars.rows.pane_needs_release(Pane::ChannelLog, key));
            if log_avatar_evicted {
                self.redraw_channel_log(cx);
            }
            let member_avatar_evicted = finished
                .evicted
                .iter()
                .any(|key| self.avatars.rows.pane_needs_release(Pane::MemberList, key));
            if member_avatar_evicted {
                App::notify(cx, self.member_list.entity_id());
            }
        }
        self.schedule_avatar_retry(cx);
        self.pump_avatars(cx);
        self.pump_previews(cx);
        // Nothing else redraws a pane for a request that never became a
        // job, so once the queue has drained it asks again. Waiting for an
        // empty queue keeps the panes from pushing each other out in turn.
        if !self.avatars.rows.queued() {
            if self.avatars.rows.pane_lost_request(Pane::ChannelLog) {
                self.redraw_channel_log(cx);
            }
            if self.avatars.rows.pane_lost_request(Pane::MemberList) {
                App::notify(cx, self.member_list.entity_id());
            }
        }
    }

    /// Arms the single retry timer for the earliest transient failure still
    /// waiting. When it fires, the panes are redrawn: rows on screen ask
    /// again and the cache starts those loads; rows off screen do not ask,
    /// so they cause no request. Failures already due arm nothing.
    fn schedule_avatar_retry(&mut self, cx: &mut Context<Self>) {
        if self.avatars.retry_wake.is_some() {
            return;
        }
        let now = Instant::now();
        let Some(due) = self.avatars.rows.cache.borrow_mut().next_retry(now) else {
            return;
        };
        let delay = due.saturating_duration_since(now);
        self.avatars.retry_wake = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |chat, cx| {
                chat.avatars.retry_wake = None;
                let due_sources = chat
                    .avatars
                    .rows
                    .cache
                    .borrow()
                    .retryable_sources(Instant::now());
                let log_uses = due_sources
                    .iter()
                    .any(|key| chat.avatars.rows.pane_shows_key(Pane::ChannelLog, key));
                if log_uses {
                    App::notify(cx, chat.channel_log.entity_id());
                }
                let should_retry_members = due_sources
                    .iter()
                    .any(|key| chat.avatars.rows.pane_shows_key(Pane::MemberList, key));
                if should_retry_members {
                    App::notify(cx, chat.member_list.entity_id());
                }
                chat.schedule_avatar_retry(cx);
            })
            .ok();
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::Cursor,
        sync::{Arc, Mutex},
    };

    use cayenchat_irc_core::Event;
    use cayenchat_media::{CancelFlag, Fetcher, Limits, LoadError, MediaRef};
    use cayenchat_model::NetworkId;
    use gpui::{Entity, Focusable, Pixels, TestAppContext, VisualTestContext};

    use super::{SLOT, pixels_for};
    use crate::{ChatWindow, Worker};

    const BOB: &str = "https://avatars.example.com/u/bob?s={size}";
    const BOB_URL: &str = "https://avatars.example.com/u/bob?s=128";
    const CAROL: &str = "https://avatars.example.com/carol";

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(width, height, image::Rgba([200, 20, 20, 255]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    /// Serves every URL with a small PNG unless it names `missing`, and
    /// records the requests. Never touches the network.
    #[derive(Default)]
    struct FakeFetcher {
        calls: Mutex<Vec<String>>,
        /// URLs naming `flaky` fail with a network error while this is set.
        down: std::sync::atomic::AtomicBool,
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
            if url.contains("missing") {
                return Err(LoadError::Status(404));
            }
            if url.contains("flaky") && self.down.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(LoadError::Network);
            }
            Ok(if url.contains("huge") {
                png(600, 600)
            } else if url.contains("big") {
                png(300, 300)
            } else {
                png(96, 64)
            })
        }
    }

    fn open<'a>(
        cx: &'a mut TestAppContext,
        avatars: bool,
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
        let mut settings = crate::settings_with_channels("#a");
        for server in &mut settings.servers {
            server.user_avatars = avatars;
        }
        settings.appearance.image_previews = previews;
        let fetcher: Arc<dyn Fetcher> = fetcher.clone();
        let (chat, cx) = cx.add_window_view(|window, cx| {
            let mut chat = ChatWindow::with_settings(settings, None, window, cx);
            chat.avatars.use_fetcher(fetcher.clone());
            chat.previews.use_fetcher(fetcher);
            chat
        });
        events(
            &chat,
            cx,
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
            ],
        );
        chat.update(cx, |chat, cx| {
            let channel = chat.state.read(cx).conversations()[0].id;
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectChannel(channel));
            cx.notify();
        });
        cx.run_until_parked();
        (chat, cx)
    }

    fn events(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext, batch: Vec<Event>) {
        chat.update(cx, |chat, cx| {
            chat.handle_events(NetworkId(1), batch, Worker::Running, cx);
        });
        cx.run_until_parked();
    }

    fn avatar(nickname: &str, url: Option<&str>) -> Event {
        Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar {
            nickname: nickname.into(),
            url: url.map(Into::into),
        })
    }

    fn say(sender: &str, text: &str) -> Event {
        Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
            channel: "#a".into(),
            sender: sender.into(),
            text: text.into(),
            notice: false,
            server_time: None,
            msgid: None,
            account: None,
            replayed: false,
        })
    }

    fn set_avatars(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext, on: bool) {
        chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            for server in &mut settings.servers {
                server.user_avatars = on;
            }
            chat.apply_servers(settings, cx);
        });
        cx.run_until_parked();
    }

    /// Heights of the rows laid out on screen, by row index.
    fn row_heights(chat: &Entity<ChatWindow>, cx: &VisualTestContext) -> Vec<(usize, Pixels)> {
        chat.read_with(cx, |chat, cx| {
            let list = &chat.channel_log.read(cx).lists[&chat.state.read(cx).selection()].state;
            (0..list.item_count())
                .filter_map(|index| Some((index, list.bounds_for_item(index)?.size.height)))
                .collect()
        })
    }

    fn roster(count: usize) -> Vec<Event> {
        let mut users: Vec<String> = (0..count).map(|n| format!("user{n:03}")).collect();
        users.extend(["me".into(), "bob".into(), "carol".into()]);
        let mut batch = vec![Event::Roster(cayenchat_irc_core::RosterEvent::Names {
            channel: "#a".into(),
            users: users
                .into_iter()
                .map(cayenchat_model::Member::plain)
                .collect(),
        })];
        batch.extend((0..count).map(|n| {
            let url = format!("https://avatars.example.com/member/{n}");
            avatar(&format!("user{n:03}"), Some(&url))
        }));
        batch
    }

    #[gpui::test]
    fn nothing_is_looked_up_or_fetched_while_avatars_are_off(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, false, false, &fetcher);
        let mut batch = roster(200);
        batch.extend([
            avatar("bob", Some(BOB)),
            say("bob", "hello"),
            say("me", "hi"),
        ]);
        events(&chat, cx, batch);
        chat.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        chat.read_with(cx, |chat, cx| {
            assert!(!chat.avatars.enabled());
            assert_eq!(chat.avatars.rows.lookups.get(), 0, "no slot, no lookup");
            assert_eq!(chat.avatars.cache().records(), 0);
            // Metadata is still recorded, ready for when display is on.
            assert!(
                chat.state
                    .read(cx)
                    .avatars()
                    .current(NetworkId(1), "bob")
                    .is_some()
            );
        });
        assert!(fetcher.calls().is_empty());
    }

    #[gpui::test]
    fn avatars_follow_each_servers_own_setting(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, false, false, &fetcher);
        let ids = chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.add_server("b.example");
            chat.apply_servers(settings, cx);
            let ids: Vec<_> = chat
                .saved
                .servers
                .iter()
                .map(|server| chat.network_of_profile(&server.id).unwrap())
                .collect();
            assert!(!chat.avatars.enabled());
            assert!(ids.iter().all(|id| !chat.avatars_shown(*id)));
            ids
        });
        for (first, second) in [(true, false), (false, true), (false, false)] {
            chat.update(cx, |chat, cx| {
                let mut settings = chat.saved.clone();
                settings.servers[0].user_avatars = first;
                settings.servers[1].user_avatars = second;
                chat.apply_servers(settings, cx);
                assert_eq!(chat.avatars_shown(ids[0]), first);
                assert_eq!(chat.avatars_shown(ids[1]), second);
                // The shared resources live while any server shows avatars.
                assert_eq!(chat.avatars.enabled(), first || second);
            });
        }
    }

    #[gpui::test]
    fn visible_rows_load_each_avatar_once_when_turned_on_live(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, false, false, &fetcher);
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(900.)));
        let mut batch = roster(300);
        batch.extend([
            avatar("bob", Some(BOB)),
            avatar("carol", Some(CAROL)),
            // Same image for two users: fetched once.
            avatar("dave", Some(CAROL)),
            avatar("erin", Some("https://avatars.example.com/missing")),
            // Not fetchable at all.
            avatar("mallory", Some("http://127.0.0.1/avatar")),
        ]);
        for n in 0..5 {
            for sender in ["bob", "carol", "dave", "erin", "mallory", "me"] {
                batch.push(say(sender, &format!("line {n}")));
            }
        }
        events(&chat, cx, batch);
        events(
            &chat,
            cx,
            (0..300)
                .map(|index| say("me", &format!("tail filler {index}")))
                .collect(),
        );
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            chat.channel_log.read(cx).lists[&chat.state.read(cx).selection()]
                .state
                .scroll_to(gpui::ListOffset {
                    item_ix: 4,
                    offset_in_item: gpui::px(0.),
                });
            cx.notify();
        });
        cx.run_until_parked();
        set_avatars(&chat, cx, true);
        chat.update(cx, |chat, cx| {
            chat.channel_log.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        let before = row_heights(&chat, cx);
        assert!(before.len() >= 3, "rows were laid out: {before:?}");
        let calls = fetcher.calls();
        assert!(calls.contains(&BOB_URL.to_owned()), "{calls:?}");
        assert_eq!(calls.iter().filter(|url| *url == CAROL).count(), 1);
        assert!(!calls.iter().any(|url| url.contains("127.0.0.1")));
        let members: Vec<_> = calls
            .iter()
            .filter(|url| url.contains("/member/"))
            .collect();
        assert!(
            !members.is_empty() && members.len() < 100,
            "only visible members: {}",
            members.len()
        );
        chat.read_with(cx, |chat, _| {
            let cache = chat.avatars.cache();
            assert_eq!(cache.in_flight(), 0);
            assert!(cache.stats().ready >= 2);
            assert!(cache.stats().failed >= 1, "missing image");
            assert!(cache.ready_bytes() <= 2 * 1024 * 1024);
        });
        // Arrived images did not change any row's height: rows are exactly
        // as tall as without avatars.
        assert_eq!(row_heights(&chat, cx), before);
        // Redraws and repeated lines fetch nothing new.
        let count = fetcher.calls().len();
        events(&chat, cx, vec![say("bob", "again"), say("carol", "again")]);
        assert_eq!(fetcher.calls().len(), count);

        // Off: records and images go, and nothing is fetched afterwards.
        set_avatars(&chat, cx, false);
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx.run_until_parked();
        chat.read_with(cx, |chat, _| {
            let cache = chat.avatars.cache();
            assert_eq!((cache.records(), cache.ready_bytes()), (0, 0));
            assert_eq!(chat.avatars.waiting_release(), 0, "cached images released");
        });
        events(
            &chat,
            cx,
            vec![
                avatar("frank", Some("https://x.example/f")),
                say("frank", "hi"),
            ],
        );
        assert_eq!(fetcher.calls().len(), count);
    }

    /// Looks `url` up at each size, lets the loads finish and returns the
    /// pixel width of each image that arrived.
    fn widths(
        chat: &Entity<ChatWindow>,
        cx: &mut VisualTestContext,
        url: &str,
        sizes: &[u32],
    ) -> Vec<Option<i32>> {
        chat.update(cx, |chat, cx| {
            for &pixels in sizes {
                chat.avatars.rows.lookup(url, pixels);
            }
            chat.pump_avatars(cx);
        });
        cx.run_until_parked();
        chat.update(cx, |chat, _| {
            sizes
                .iter()
                .map(|&pixels| match chat.avatars.rows.lookup(url, pixels) {
                    super::Shown::Image(image) => Some(image.size(0).width.0),
                    _ => None,
                })
                .collect()
        })
    }

    #[gpui::test]
    fn every_size_comes_from_one_download_and_is_never_enlarged(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        let url = "https://avatars.example.com/big/{size}";
        // The log slot at 1×, 1.25×, 1.5×, 2× and 3× scaling.
        let sizes = [16, 20, 24, 32, 48];
        assert_eq!(
            sizes,
            [
                super::pixels_for(super::SLOT, 1.),
                super::pixels_for(super::SLOT, 1.25),
                super::pixels_for(super::SLOT, 1.5),
                super::pixels_for(super::SLOT, 2.),
                super::pixels_for(super::SLOT, 3.),
            ]
        );
        let shown = widths(&chat, cx, url, &sizes);
        assert_eq!(shown, sizes.map(|pixels| Some(pixels as i32)));
        assert_eq!(
            fetcher.calls(),
            ["https://avatars.example.com/big/128".to_owned()],
            "one fetch, at the original size"
        );
        chat.read_with(cx, |chat, _| {
            let (entries, bytes) = chat.avatars.originals();
            assert_eq!(entries, 1);
            assert!(bytes > 0 && bytes <= cayenchat_media::ORIGINAL_MAX_BYTES);
            assert!(chat.avatars.cache().ready_bytes() <= 2 * 1024 * 1024);
        });
    }

    #[gpui::test]
    fn images_too_large_to_keep_are_fetched_again_for_each_size(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        let url = "https://avatars.example.com/huge";
        assert_eq!(widths(&chat, cx, url, &[32]), [Some(32)]);
        assert_eq!(widths(&chat, cx, url, &[96]), [Some(96)]);
        assert_eq!(fetcher.calls().len(), 2);
        chat.read_with(cx, |chat, _| assert_eq!(chat.avatars.originals().1, 0));
    }

    #[test]
    fn thumbnail_pixels_follow_the_scale_factor_rounded_up() {
        assert_eq!(pixels_for(SLOT, 1.), 16);
        assert_eq!(pixels_for(SLOT, 1.25), 20);
        assert_eq!(pixels_for(SLOT, 1.5), 24);
        assert_eq!(pixels_for(SLOT, 2.), 32);
        assert_eq!(pixels_for(SLOT, 3.), 48);
        assert_eq!(pixels_for(SLOT, 1.01), 17);
        assert_eq!(pixels_for(SLOT * 2., 1.5), 48);
        // Never below 1×.
        assert_eq!(pixels_for(SLOT, 0.5), 16);
    }

    #[test]
    fn kept_originals_stay_within_their_count_and_byte_limits() {
        use cayenchat_media::{CancelFlag, Limits, load_avatar_thumbnail};

        let fetcher = FakeFetcher::default();
        let png_len = png(96, 64).len();
        let mut originals = super::Originals::new(5, 3 * png_len);
        let limits = Limits::avatar(32);
        let source = |n: usize| {
            cayenchat_media::policy::avatar_url(&format!("https://a.example/{n}"), 128).unwrap()
        };
        let load = |originals: &mut super::Originals, n: usize| {
            let source = source(n);
            let slot = originals.slot(&source);
            load_avatar_thumbnail(&source, &fetcher, &limits, &CancelFlag::default(), &slot)
                .unwrap();
            originals.settle(&source);
        };
        for n in 0..10 {
            load(&mut originals, n);
            assert!(originals.entries.len() <= 5 && originals.bytes <= 3 * png_len);
        }
        assert_eq!((originals.entries.len(), originals.bytes), (3, 3 * png_len));
        // The newest survive; an evicted one is fetched again, a kept one not.
        let calls = fetcher.calls().len();
        load(&mut originals, 9);
        assert_eq!(fetcher.calls().len(), calls);
        load(&mut originals, 0);
        assert_eq!(fetcher.calls().len(), calls + 1);
        originals.clear();
        assert_eq!((originals.entries.len(), originals.bytes), (0, 0));
    }

    #[gpui::test]
    fn a_new_occupant_of_a_nickname_does_not_get_the_old_avatar(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(
            &chat,
            cx,
            vec![avatar("bob", Some(BOB)), say("bob", "first bob")],
        );
        events(
            &chat,
            cx,
            vec![avatar("bob", None), say("bob", "someone else")],
        );
        chat.read_with(cx, |chat, cx| {
            let messages = &chat.state.read(cx).selected_channel().unwrap().messages;
            let shown = |index: usize| {
                chat.state
                    .read(cx)
                    .avatars()
                    .for_message(NetworkId(1), "bob", messages[index].sequence)
                    .map(|url| url.to_string())
            };
            assert_eq!(shown(messages.len() - 2).as_deref(), Some(BOB));
            assert_eq!(shown(messages.len() - 1), None);
        });
        // A reconnect ends every occupancy; old rows keep theirs.
        events(
            &chat,
            cx,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                },
            )],
        );
        chat.read_with(cx, |chat, cx| {
            assert!(
                chat.state
                    .read(cx)
                    .avatars()
                    .current(NetworkId(1), "bob")
                    .is_none()
            );
        });
    }

    #[gpui::test]
    fn a_ctcp_avatar_answer_also_shows_on_the_line_that_caused_the_lookup(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        let peer = |url: Option<&str>| {
            Event::Metadata(cayenchat_irc_core::MetadataEvent::PeerAvatar {
                nickname: "Bob".into(),
                url: url.map(Into::into),
            })
        };
        // bob's first line comes before his answer.
        events(&chat, cx, vec![say("bob", "first line")]);
        chat.read_with(cx, |chat, cx| {
            assert!(chat.state.read(cx).avatars().is_empty());
        });
        events(&chat, cx, vec![peer(Some(BOB)), say("bob", "second line")]);
        // Leaving and a reconnect do not take it away, and metadata that
        // ends later does not either.
        events(
            &chat,
            cx,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                },
            )],
        );
        chat.read_with(cx, |chat, cx| {
            let messages = &chat.state.read(cx).selected_channel().unwrap().messages;
            for message in messages.iter().filter(|m| m.sender == "bob") {
                let shown = chat
                    .state
                    .read(cx)
                    .avatars()
                    .for_message(NetworkId(1), "bob", message.sequence)
                    .map(|url| url.to_string());
                assert_eq!(shown.as_deref(), Some(BOB), "{}", message.text);
            }
            assert!(
                chat.state
                    .read(cx)
                    .avatars()
                    .current(NetworkId(1), "bob")
                    .is_some()
            );
        });
        // Someone else with a mask without a picture: the name loses it.
        events(&chat, cx, vec![peer(None)]);
        chat.read_with(cx, |chat, cx| {
            assert!(
                chat.state
                    .read(cx)
                    .avatars()
                    .current(NetworkId(1), "bob")
                    .is_none()
            );
        });
    }

    #[gpui::test]
    fn resetting_avatars_redraws_a_log_holding_the_old_image(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(
            &chat,
            cx,
            vec![avatar("bob", Some(BOB)), say("bob", "with avatar")],
        );
        assert!(chat.read_with(cx, |chat, _| {
            !chat.avatars.rows.channel_log_images.borrow().is_empty()
        }));
        let before = chat.read_with(cx, |chat, cx| {
            (
                chat.channel_log.read(cx).renders,
                chat.combined_log.read(cx).renders,
            )
        });
        events(
            &chat,
            cx,
            vec![Event::Metadata(
                cayenchat_irc_core::MetadataEvent::AvatarsReset,
            )],
        );
        let after = chat.read_with(cx, |chat, cx| {
            (
                chat.channel_log.read(cx).renders,
                chat.combined_log.read(cx).renders,
            )
        });
        assert!(after.0 > before.0, "the selected log drops the old avatar");
        assert_eq!(after.1, before.1, "the combined log has no such message");
    }

    #[gpui::test]
    fn resetting_avatars_redraws_a_log_with_a_not_ready_avatar(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        fetcher
            .down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(
            &chat,
            cx,
            vec![
                avatar("bob", Some("https://avatars.example.com/flaky")),
                say("bob", "loading avatar"),
            ],
        );
        assert!(chat.read_with(cx, |chat, _| {
            chat.avatars.rows.channel_log_images.borrow().is_empty()
                && chat
                    .avatars
                    .rows
                    .pane_has_avatar_sources(super::Pane::ChannelLog)
        }));
        let renders = chat.read_with(cx, |chat, cx| chat.channel_log.read(cx).renders);
        events(
            &chat,
            cx,
            vec![cayenchat_irc_core::Event::Metadata(
                cayenchat_irc_core::MetadataEvent::AvatarsReset,
            )],
        );
        assert!(
            chat.read_with(cx, |chat, cx| chat.channel_log.read(cx).renders) > renders,
            "capability loss redraws a row while its image is not ready"
        );
    }

    #[gpui::test]
    fn avatar_notifications_keep_same_url_sizes_separate(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        chat.update(cx, |chat, _| chat.appearance.reiwa_mode = true);
        events(
            &chat,
            cx,
            vec![
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: "#a".into(),
                    users: crate::support::members(&["me", "bob"]),
                }),
                avatar("bob", Some("https://avatars.example.com/same")),
                say("bob", "hello"),
            ],
        );
        let source = cayenchat_media::policy::avatar_url(
            "https://avatars.example.com/same",
            super::ORIGINAL_PIXELS,
        )
        .unwrap();
        let log_key = super::Key {
            source: source.clone(),
            pixels: 32,
        };
        let member_key = super::Key { source, pixels: 16 };
        chat.update(cx, |chat, _| {
            chat.avatars.rows.begin_pane_render(super::Pane::ChannelLog);
            chat.avatars.rows.begin_pane_render(super::Pane::MemberList);
            let _ = chat.avatars.rows.lookup_for(
                Some(super::Pane::ChannelLog),
                "https://avatars.example.com/same",
                32,
                None,
            );
            let _ = chat.avatars.rows.lookup_for(
                Some(super::Pane::MemberList),
                "https://avatars.example.com/same",
                16,
                None,
            );
            assert!(
                chat.avatars
                    .rows
                    .pane_shows_key(super::Pane::ChannelLog, &log_key)
            );
            assert!(
                chat.avatars
                    .rows
                    .pane_shows_key(super::Pane::MemberList, &member_key)
            );
            assert!(
                !chat
                    .avatars
                    .rows
                    .pane_shows_key(super::Pane::MemberList, &log_key)
            );
        });
    }

    #[gpui::test]
    fn resetting_avatars_redraws_a_historical_image_after_nickname_reuse(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(
            &chat,
            cx,
            vec![
                avatar("bob", Some("https://avatars.example.com/first")),
                say("bob", "first occupant"),
            ],
        );
        cx.run_until_parked();
        events(
            &chat,
            cx,
            vec![cayenchat_irc_core::Event::Channel(
                cayenchat_irc_core::ChannelEvent::Parted {
                    channel: "#a".into(),
                },
            )],
        );
        events(
            &chat,
            cx,
            vec![
                avatar("bob", Some("https://avatars.example.com/second")),
                say("bob", "second occupant"),
            ],
        );
        cx.run_until_parked();
        assert!(chat.read_with(cx, |chat, _| {
            chat.avatars.rows
                .channel_log_atlas
                .borrow()
                .values()
                .any(|key| matches!(&key.source, cayenchat_media::MediaRef::Link(url) if url.as_str().contains("/first")))
        }));
        let renders = chat.read_with(cx, |chat, cx| chat.channel_log.read(cx).renders);
        events(
            &chat,
            cx,
            vec![cayenchat_irc_core::Event::Metadata(
                cayenchat_irc_core::MetadataEvent::AvatarsReset,
            )],
        );
        assert!(
            chat.read_with(cx, |chat, cx| chat.channel_log.read(cx).renders) > renders,
            "capability loss refreshes log rows that used the historical avatar"
        );
    }

    #[gpui::test]
    fn avatar_metadata_for_an_offscreen_member_keeps_the_list_cached(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(&chat, cx, roster(300));
        chat.update(cx, |chat, cx| {
            let handle = chat.member_list.read(cx).scroll.0.borrow();
            let mut offset = handle.base_handle.offset();
            offset.y = gpui::px(-200. * 22.);
            handle.base_handle.set_offset(offset);
            drop(handle);
            chat.member_list.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        let visible = chat.read_with(cx, |chat, cx| {
            chat.avatars.rows.pane_shows_nickname(
                super::Pane::MemberList,
                chat.state.read(cx).name_rule(NetworkId(1)),
                "user000",
            )
        });
        assert!(!visible, "the measured first row is outside the viewport");
        let renders = chat.read_with(cx, crate::ChatWindow::pane_renders);
        events(
            &chat,
            cx,
            vec![avatar(
                "user000",
                Some("https://avatars.example.com/changed"),
            )],
        );
        assert_eq!(
            chat.read_with(cx, crate::ChatWindow::pane_renders),
            renders,
            "offscreen metadata does not notify the member list"
        );
    }

    #[gpui::test]
    fn avatars_and_previews_share_the_fetch_limit(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, true, &fetcher);
        chat.update(cx, |chat, cx| {
            for n in 0..10 {
                chat.avatars
                    .rows
                    .lookup(&format!("https://avatars.example.com/n/{n}"), 32);
                let url = format!("https://images.example.com/{n}.png");
                chat.previews.rows.lookup(
                    &cayenchat_app::links::find(&url),
                    crate::previews::RowRef {
                        selection: chat.state.read(cx).selection(),
                        sequence: n,
                    },
                );
            }
            chat.pump_previews(cx);
            chat.pump_avatars(cx);
            assert_eq!(chat.media_loads(), super::MAX_MEDIA_LOADS);
            assert_eq!(chat.previews.in_flight(), 2);
            assert_eq!(chat.avatars.in_flight(), 1);
        });
        cx.run_until_parked();
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.media_loads(), 0);
            assert_eq!(chat.avatars.cache().stats().ready, 10);
            assert_eq!(chat.previews.cache().stats().ready, 10);
        });
    }

    #[gpui::test]
    fn typing_reuses_panes_while_avatars_are_shown(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(
            &chat,
            cx,
            vec![avatar("bob", Some(BOB)), say("bob", "hello")],
        );
        let input = chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.avatars.cache().stats().ready, 1);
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
    fn metadata_about_joiners_and_ourselves_is_not_chat_and_loads_nothing_while_off(
        cx: &mut TestAppContext,
    ) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, false, false, &fetcher);
        let counts = |chat: &Entity<ChatWindow>, cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, cx| {
                (
                    chat.state.read(cx).server_messages(NetworkId(1)).len(),
                    chat.state.read(cx).conversations()[0].messages.len(),
                )
            })
        };
        let before = counts(&chat, cx);
        // A later joiner's looked-up avatar and our own confirmed one.
        events(
            &chat,
            cx,
            vec![
                Event::Metadata(cayenchat_irc_core::MetadataEvent::MetadataReady),
                Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar {
                    url: Some(BOB.into()),
                    request: None,
                }),
                avatar("me", Some(BOB)),
                avatar("dave", Some(CAROL)),
                Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatarFailed {
                    request: 99,
                    failure: cayenchat_irc_core::AvatarRequestFailure::NoReply,
                }),
            ],
        );
        chat.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(counts(&chat, cx), before, "no chat rows or server lines");
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.avatars.rows.lookups.get(), 0);
            assert_eq!(chat.avatars.cache().records(), 0);
            assert!(
                chat.state
                    .read(cx)
                    .avatars()
                    .current(NetworkId(1), "dave")
                    .is_some()
            );
            // A stale failure for a request never made changes nothing.
            assert_eq!(chat.sessions[&NetworkId(1)].own_avatar.outcome(), None);
        });
        assert!(fetcher.calls().is_empty(), "nothing downloaded while off");
    }

    #[gpui::test]
    fn our_own_messages_use_the_saved_icon_without_a_lookup(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        chat.read_with(cx, |chat, cx| {
            assert_eq!(
                chat.own_avatar_for(NetworkId(1), "me", chat.state.read(cx)),
                Some(None)
            );
            assert_eq!(
                chat.own_avatar_for(NetworkId(1), "bob", chat.state.read(cx)),
                None
            );
        });
        // What the server confirms is not what we show (#612).
        events(
            &chat,
            cx,
            vec![
                Event::Metadata(cayenchat_irc_core::MetadataEvent::MetadataReady),
                Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar {
                    url: Some(CAROL.into()),
                    request: None,
                }),
                say("me", "hello"),
            ],
        );
        chat.read_with(cx, |chat, cx| {
            assert_eq!(
                chat.own_avatar_for(NetworkId(1), "me", chat.state.read(cx)),
                Some(None)
            );
        });
        // Saving the settings shows the icon at once, with nothing sent.
        chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.servers[0].avatar_url = BOB.into();
            chat.apply_servers(settings, cx);
        });
        cx.run_until_parked();
        chat.read_with(cx, |chat, cx| {
            let bob = Some(Some(Arc::<str>::from(BOB)));
            assert_eq!(
                chat.own_avatar_for(NetworkId(1), "me", chat.state.read(cx)),
                bob
            );
            assert_eq!(
                chat.own_avatar_for(NetworkId(1), "ME", chat.state.read(cx)),
                bob
            );
            assert_eq!(
                chat.own_avatar_for(NetworkId(1), "bob", chat.state.read(cx)),
                None
            );
            assert!(
                chat.state
                    .read(cx)
                    .avatars()
                    .current(NetworkId(1), "me")
                    .is_none()
            );
        });
        assert!(
            fetcher.calls().iter().any(|url| url.contains("bob")),
            "{:?}",
            fetcher.calls()
        );
        // Removing it shows the placeholder at once.
        chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.servers[0].avatar_url.clear();
            chat.apply_servers(settings, cx);
        });
        chat.read_with(cx, |chat, cx| {
            assert_eq!(
                chat.own_avatar_for(NetworkId(1), "me", chat.state.read(cx)),
                Some(None)
            );
        });
    }

    #[gpui::test]
    fn users_without_an_avatar_get_the_default_one_only_while_shown(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, false, false, &fetcher);
        let mut batch = roster(20);
        batch.extend([
            say("bob", "no avatar"),
            say("carol", "no avatar either"),
            avatar("dave", Some("https://avatars.example.com/missing")),
            say("dave", "failed image"),
        ]);
        events(&chat, cx, batch);
        chat.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.avatars.rows.defaults_made(), 0, "off: none")
        });

        set_avatars(&chat, cx, true);
        chat.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let made = chat.read_with(cx, |chat, _| chat.avatars.rows.defaults_made());
        // Bob, carol, "me" and dave (failed) at least; one per look.
        assert!((1..=512).contains(&made), "{made}");
        chat.read_with(cx, |chat, _| {
            let bob = chat.avatars.rows.default_sized("bob", 32);
            assert!(
                Arc::ptr_eq(&bob, &chat.avatars.rows.default_sized("bob", 32)),
                "shared"
            );
        });
        chat.read_with(cx, |chat, _| {
            let large = chat.avatars.rows.default_sized("bob", 96);
            let svg = String::from_utf8(large.bytes().to_vec()).unwrap();
            assert!(svg.contains(r#"width="96" height="96""#), "own size");
            assert!(Arc::ptr_eq(
                &large,
                &chat.avatars.rows.default_sized("bob", 96)
            ));
        });
        // No image is fetched for them.
        assert!(fetcher.calls().iter().all(|url| !url.contains("bob")));

        set_avatars(&chat, cx, false);
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.avatars.rows.defaults_made(), 0, "released")
        });
    }

    #[gpui::test]
    fn transient_failures_show_the_default_and_retry_while_shown_without_a_limit(
        cx: &mut TestAppContext,
    ) {
        use std::{sync::atomic::Ordering, time::Duration};
        const FLAKY: &str = "https://avatars.example.com/flaky";
        let fetcher = Arc::new(FakeFetcher::default());
        fetcher.down.store(true, Ordering::SeqCst);
        let (chat, cx) = open(cx, true, false, &fetcher);
        chat.update(cx, |chat, _| {
            chat.avatars.use_retry_after(Duration::from_millis(40));
        });
        events(
            &chat,
            cx,
            vec![
                avatar("bob", Some(FLAKY)),
                avatar("dave", Some("https://avatars.example.com/missing")),
                avatar("carol", Some("https://avatars.example.com/flaky2")),
                say("bob", "hello"),
                say("dave", "hello"),
            ],
        );
        let count = |url: &str| fetcher.calls().iter().filter(|c| *c == url).count();
        // The retry interval is real time (40ms) and a loaded machine can
        // pass it before the assertion runs, so only "fetched at least
        // once" is checked here; the timer rounds below check retrying.
        assert!(count(FLAKY) >= 1, "fetched on first sight");
        chat.read_with(cx, |chat, _| {
            // Inspect without requesting the avatar: after 40ms, `lookup`
            // would queue a retry and remove this failure from the timer's
            // retry set. The request has failed, and no image is ready.
            let stats = chat.avatars.cache().stats();
            assert!(stats.failed >= 1, "the first request failed");
            assert_eq!(stats.ready, 0, "no image has been fetched yet");
        });
        // Failures with no redraw or input in between: the timer alone
        // brings the shown row back, with no attempt limit. (The test
        // executor fires timers as soon as it is idle, so one round may
        // retry more than once; only the direction is asserted.)
        for _ in 0..5 {
            let before = count(FLAKY);
            let pane_renders = chat.read_with(cx, crate::ChatWindow::pane_renders);
            let log_renders = chat.read_with(cx, |chat, cx| {
                (
                    chat.channel_log.read(cx).renders,
                    chat.combined_log.read(cx).renders,
                )
            });
            std::thread::sleep(Duration::from_millis(60));
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            assert!(count(FLAKY) > before, "the timer retried");
            let after_logs = chat.read_with(cx, |chat, cx| {
                (
                    chat.channel_log.read(cx).renders,
                    chat.combined_log.read(cx).renders,
                )
            });
            assert_eq!(after_logs.1, log_renders.1, "the combined log stays cached");
            assert_eq!(
                chat.read_with(cx, crate::ChatWindow::pane_renders) - pane_renders,
                after_logs.0 - log_renders.0,
                "a log-only retry does not redraw the member list"
            );
        }
        assert!(count(FLAKY) >= 6, "no attempt limit");
        // Permanent errors are not retried, and an avatar that is not on
        // screen (carol never spoke) is not fetched by the timer.
        assert_eq!(count("https://avatars.example.com/missing"), 1);
        assert_eq!(count("https://avatars.example.com/flaky2"), 0);
        // Back online: the next retry shows the real image.
        fetcher.down.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(60));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let fetched = count(FLAKY);
        chat.read_with(cx, |chat, _| {
            assert!(matches!(
                chat.avatars.rows.lookup(FLAKY, 32),
                super::Shown::Image(_)
            ));
        });
        // Nothing is left to retry, so no further requests follow.
        std::thread::sleep(Duration::from_millis(60));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(count(FLAKY), fetched);
        assert_eq!(count("https://avatars.example.com/missing"), 1);
    }

    #[gpui::test]
    fn a_member_only_avatar_retries_when_the_timer_redraws_its_list(cx: &mut TestAppContext) {
        use std::{sync::atomic::Ordering, time::Duration};

        const FLAKY: &str = "https://avatars.example.com/flaky-member";
        let fetcher = Arc::new(FakeFetcher::default());
        fetcher.down.store(true, Ordering::SeqCst);
        let (chat, cx) = open(cx, true, false, &fetcher);
        chat.update(cx, |chat, _| {
            chat.avatars.use_retry_after(Duration::from_millis(40));
        });
        events(
            &chat,
            cx,
            vec![
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: "#a".into(),
                    users: crate::support::members(&["me", "bob"]),
                }),
                avatar("bob", Some(FLAKY)),
            ],
        );

        let count = || fetcher.calls().iter().filter(|call| *call == FLAKY).count();
        assert!(count() >= 1, "the member list starts the first fetch");
        chat.read_with(cx, |chat, _| {
            assert!(
                chat.avatars.rows.defaults_made() > 0,
                "failure draws the default avatar"
            );
        });

        let rendered = chat.read_with(cx, crate::ChatWindow::pane_renders);
        let log_renders = chat.read_with(cx, |chat, cx| {
            (
                chat.channel_log.read(cx).renders,
                chat.combined_log.read(cx).renders,
            )
        });
        let attempts = count();
        std::thread::sleep(Duration::from_millis(60));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(
            count() > attempts,
            "the timer redraws the member row and retries"
        );
        assert!(
            chat.read_with(cx, crate::ChatWindow::pane_renders) > rendered,
            "the member list is redrawn even though the avatar is absent from the logs"
        );
        assert_eq!(
            chat.read_with(cx, |chat, cx| (
                chat.channel_log.read(cx).renders,
                chat.combined_log.read(cx).renders,
            )),
            log_renders,
            "a member-only avatar retry leaves both logs cached"
        );
    }

    /// The log asks first, then the members fill the queue in the same draw
    /// and push the log's request out. It is asked for again once the queue
    /// drains, with no new message or input.
    #[gpui::test]
    fn a_log_avatar_pushed_out_of_the_queue_by_members_still_loads(cx: &mut TestAppContext) {
        const ZED: &str = "https://avatars.example.com/zed";
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, false, false, &fetcher);
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(1980.)));
        let mut batch = roster(60);
        // zed is not in the roster: only the log asks for this image.
        batch.extend([avatar("zed", Some(ZED)), say("zed", "hello")]);
        events(&chat, cx, batch);
        set_avatars(&chat, cx, true);

        let calls = fetcher.calls();
        assert!(calls.contains(&ZED.to_owned()), "{calls:?}");
        assert!(calls.len() <= 61, "each image once: {}", calls.len());
        let rendered = chat.read_with(cx, |chat, cx| {
            let cache = chat.avatars.cache();
            assert!(cache.stats().dropped_from_queue > 0, "the queue overflowed");
            assert_eq!((cache.in_flight(), cache.queued()), (0, 0));
            chat.pane_renders(cx)
        });
        cx.run_until_parked();
        assert_eq!(
            chat.read_with(cx, crate::ChatWindow::pane_renders),
            rendered
        );
    }

    #[gpui::test]
    fn a_shared_image_stays_in_the_atlas_until_both_panes_redraw(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(
            &chat,
            cx,
            vec![
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: "#a".into(),
                    users: crate::support::members(&["me", "bob"]),
                }),
                avatar("bob", Some(BOB)),
                say("bob", "hello"),
            ],
        );
        let (log, rows) = chat.read_with(cx, |chat, _| {
            (chat.channel_log.clone(), chat.avatars.rows.clone())
        });
        // Run both acknowledgements in one update so no automatic redraw
        // can release the texture between the assertions.
        log.update_in(cx, |_, window, cx| {
            let super::Shown::Image(image) =
                rows.lookup(BOB, pixels_for(SLOT, window.scale_factor()))
            else {
                panic!("bob's image was not loaded");
            };
            assert!(rows.channel_log_images.borrow().contains_key(&image.id));
            assert!(rows.member_list_images.borrow().contains_key(&image.id));
            rows.cache.borrow_mut().forget(|_| true);
            rows.queue_released(Some(window), cx);
            rows.acknowledge_redraw(super::Pane::ChannelLog, window);
            assert!(window.has_image_atlas_entry(&image));
            rows.acknowledge_redraw(super::Pane::MemberList, window);
            assert!(!window.has_image_atlas_entry(&image));
            assert!(rows.released.borrow().is_empty());
        });
    }

    #[gpui::test]
    fn evicting_a_log_only_avatar_releases_without_waking_the_member_list(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(
            &chat,
            cx,
            vec![
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: "#a".into(),
                    users: crate::support::members(&["me"]),
                }),
                avatar("alice", Some("https://avatars.example.com/alice")),
                say("alice", "first"),
            ],
        );
        assert_eq!(
            chat.read_with(cx, |chat, _| chat.avatars.cache().stats().ready),
            1
        );
        let image = chat.read_with(cx, |chat, _| {
            match chat
                .avatars
                .rows
                .lookup("https://avatars.example.com/alice", 32)
            {
                super::Shown::Image(image) => image,
                _ => panic!("the visible avatar is ready"),
            }
        });
        assert!(cx.cx.update(|app| {
            app.with_window(chat.entity_id(), |window, _| {
                window.has_image_atlas_entry(&image)
            })
            .unwrap()
        }));
        let source = cayenchat_media::policy::avatar_url(
            "https://avatars.example.com/alice",
            super::ORIGINAL_PIXELS,
        )
        .unwrap();
        assert!(chat.read_with(cx, |chat, _| {
            chat.avatars
                .rows
                .channel_log_sources
                .borrow()
                .iter()
                .any(|key| key.source == source)
        }));
        // The pane still holds its last image, but the state no longer asks
        // for it. Release routing must use the pane's drawn source set.
        chat.update(cx, |chat, cx| {
            chat.state
                .as_mut(cx)
                .set_avatar(NetworkId(1), "alice", None);
            chat.avatars
                .rows
                .cache
                .borrow_mut()
                .forget(|key| key.source == source);
        });
        let log_renders = chat.read_with(cx, |chat, cx| chat.channel_log.read(cx).renders);
        let combined_renders = chat.read_with(cx, |chat, cx| chat.combined_log.read(cx).renders);
        let rendered = chat.read_with(cx, crate::ChatWindow::pane_renders);
        chat.update(cx, |chat, cx| chat.redraw_channel_log(cx));
        cx.run_until_parked();
        let next_log_renders = chat.read_with(cx, |chat, cx| chat.channel_log.read(cx).renders);
        assert!(
            next_log_renders > log_renders,
            "the selected log releases its cached image"
        );
        assert_eq!(
            chat.read_with(cx, |chat, cx| chat.combined_log.read(cx).renders),
            combined_renders,
            "avatar release does not wake the combined log"
        );
        assert_eq!(
            chat.read_with(cx, crate::ChatWindow::pane_renders) - rendered,
            next_log_renders - log_renders,
            "the member list is not woken for a log-only image"
        );
        assert_eq!(
            chat.read_with(cx, |chat, _| chat.avatars.waiting_release()),
            0
        );
        assert!(!cx.cx.update(|app| {
            app.with_window(chat.entity_id(), |window, _| {
                window.has_image_atlas_entry(&image)
            })
            .unwrap()
        }));
        let stable = chat.read_with(cx, crate::ChatWindow::pane_renders);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(chat.read_with(cx, crate::ChatWindow::pane_renders), stable);
    }

    #[gpui::test]
    fn evicting_an_avatar_after_its_row_leaves_the_viewport_drops_the_atlas_image(
        cx: &mut TestAppContext,
    ) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(
            &chat,
            cx,
            vec![
                avatar("alice", Some("https://avatars.example.com/alice")),
                say("alice", "first"),
            ],
        );
        cx.run_until_parked();
        let image = chat.read_with(cx, |chat, _| {
            match chat
                .avatars
                .rows
                .lookup("https://avatars.example.com/alice", 32)
            {
                super::Shown::Image(image) => image,
                _ => panic!("the visible avatar is ready"),
            }
        });
        events(
            &chat,
            cx,
            (0..300)
                .map(|index| say("me", &format!("filler {index}")))
                .collect(),
        );
        let selection = chat.read_with(cx, |chat, cx| chat.state.read(cx).selection());
        let (logical_top, item_count, still_drawn) = chat.read_with(cx, |chat, cx| {
            (
                chat.channel_log.read(cx).lists[&selection]
                    .state
                    .logical_scroll_top()
                    .item_ix,
                chat.channel_log.read(cx).lists[&selection]
                    .state
                    .item_count(),
                chat.avatars
                    .rows
                    .channel_log_images
                    .borrow()
                    .contains_key(&image.id),
            )
        });
        assert!(
            logical_top > 20 && !still_drawn,
            "{logical_top}, {item_count}, {still_drawn}"
        );
        let source = cayenchat_media::policy::avatar_url(
            "https://avatars.example.com/alice",
            super::ORIGINAL_PIXELS,
        )
        .unwrap();
        let log_renders = chat.read_with(cx, |chat, cx| {
            (
                chat.channel_log.read(cx).renders,
                chat.combined_log.read(cx).renders,
            )
        });
        chat.update_in(cx, |chat, window, cx| {
            chat.avatars
                .rows
                .cache
                .borrow_mut()
                .forget(|key| key.source == source);
            chat.avatars.rows.queue_released(Some(window), cx);
        });
        assert!(
            !cx.cx.update(|app| {
                app.with_window(chat.entity_id(), |window, _| {
                    window.has_image_atlas_entry(&image)
                })
                .unwrap()
            }),
            "a texture leaves the atlas even after its row scrolls away"
        );
        assert_eq!(
            chat.read_with(cx, |chat, cx| (
                chat.channel_log.read(cx).renders,
                chat.combined_log.read(cx).renders,
            )),
            log_renders,
            "releasing an offscreen image does not redraw either log"
        );
        assert_eq!(
            chat.read_with(cx, |chat, _| chat.avatars.waiting_release()),
            0
        );
    }

    #[gpui::test]
    fn registering_the_same_icon_url_again_fetches_it_once_and_only_ours(cx: &mut TestAppContext) {
        const ICON: &str = "https://avatars.example.com/bob.png";
        let fetcher = Arc::new(FakeFetcher::default());
        let mut settings = crate::settings_with_channels("#a");
        settings.servers[0].user_avatars = true;
        let file = crate::settings_file::TestFile::with(&settings);
        crate::support::install_test_globals(cx);
        let owner = cx.add_window({
            let (settings, fetcher) = (settings.clone(), fetcher.clone());
            move |window, cx| {
                let mut chat = ChatWindow::with_settings(settings, None, window, cx);
                chat.avatars.use_fetcher(fetcher);
                chat
            }
        });
        let (form, cx) = cx.add_window_view(|window, cx| {
            crate::SettingsWindow::new(owner, settings.clone(), window, cx)
        });
        let profile = settings.selected_server.clone();
        let fetches = |name: &str| fetcher.calls().iter().filter(|u| u.contains(name)).count();
        let draw = |cx: &mut VisualTestContext| {
            owner
                .update(cx, |chat, _, cx| {
                    // Redraws repeat the lookups; only a missing image loads.
                    for _ in 0..3 {
                        chat.avatars.rows.lookup(ICON, 32);
                        chat.avatars.rows.lookup(CAROL, 32);
                    }
                    chat.pump_avatars(cx);
                })
                .unwrap();
            cx.run_until_parked();
        };
        let register = |cx: &mut VisualTestContext| {
            form.update(cx, |form, cx| {
                form.register_avatar(&profile, ICON, cx);
                form.save_servers(cx);
            });
        };
        register(cx);
        draw(cx);
        draw(cx);
        assert_eq!(fetches("bob"), 1, "{:?}", fetcher.calls());
        let carol = fetches("carol");

        // The image may have changed behind the same URL. Registering it
        // again saves nothing new, yet fetches it once more; redraws
        // afterwards do not, and other avatars stay cached.
        register(cx);
        draw(cx);
        draw(cx);
        assert_eq!(fetches("bob"), 2, "{:?}", fetcher.calls());
        assert_eq!(fetches("carol"), carol);

        // A save that fails keeps the image and fetches nothing; the fetch
        // follows the save that works.
        form.update(cx, |form, cx| {
            form.register_avatar(&profile, ICON, cx);
            let layout = &mut form.settings.values.restore_window_layout;
            *layout = !*layout;
        });
        crate::settings_file::fail_saves(true);
        form.update(cx, |form, cx| form.save_servers(cx));
        draw(cx);
        assert_eq!(fetches("bob"), 2, "{:?}", fetcher.calls());
        crate::settings_file::fail_saves(false);
        form.update(cx, |form, cx| form.save_servers(cx));
        draw(cx);
        draw(cx);
        assert_eq!(fetches("bob"), 3, "{:?}", fetcher.calls());
        assert_eq!(fetches("carol"), carol);
        owner
            .read_with(cx, |chat, _| {
                assert_eq!(chat.avatars.cache().records(), 2);
            })
            .unwrap();
        drop(file);
    }

    #[gpui::test]
    fn an_open_whois_of_ours_fetches_the_icon_again_on_refresh(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.servers[0].avatar_url = BOB.into();
            chat.apply_servers(settings, cx);
            let info = cayenchat_irc_core::WhoisInfo {
                nickname: "me".into(),
                username: Some("u".into()),
                ..Default::default()
            };
            chat.show_whois(NetworkId(1), info, true, cx);
        });
        cx.run_until_parked();
        let bob = || fetcher.calls().iter().filter(|u| u.contains("bob")).count();
        assert_eq!(bob(), 1, "{:?}", fetcher.calls());
        chat.read_with(cx, |chat, _| assert_eq!(chat.whois_windows.len(), 1));
        // Nothing but the WHOIS shows us: no log row or member list entry.
        let profile = chat.read_with(cx, |chat, _| chat.saved.servers[0].id.clone());
        chat.update(cx, |chat, cx| chat.refresh_own_avatar(&profile, cx));
        cx.run_until_parked();
        assert_eq!(bob(), 2, "{:?}", fetcher.calls());
    }

    #[gpui::test]
    fn each_network_shows_its_own_saved_icon(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.servers[0].avatar_url = BOB.into();
            settings.add_server("b.example");
            chat.apply_servers(settings, cx);
        });
        chat.update(cx, |chat, cx| {
            chat.handle_events(
                NetworkId(2),
                vec![Event::Connection(
                    cayenchat_irc_core::ConnectionEvent::Registered {
                        nickname: "me".into(),
                    },
                )],
                Worker::Running,
                cx,
            );
        });
        cx.run_until_parked();
        chat.read_with(cx, |chat, cx| {
            assert_eq!(
                chat.own_avatar_for(NetworkId(1), "me", chat.state.read(cx)),
                Some(Some(Arc::<str>::from(BOB)))
            );
            assert_eq!(
                chat.own_avatar_for(NetworkId(2), "me", chat.state.read(cx)),
                Some(None)
            );
        });
    }

    #[gpui::test]
    fn removing_a_server_forgets_its_avatars(cx: &mut TestAppContext) {
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        events(&chat, cx, vec![avatar("bob", Some(BOB))]);
        chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.remove_selected_server();
            chat.apply_servers(settings, cx);
            assert!(chat.state.read(cx).avatars().is_empty());
        });
    }

    #[gpui::test]
    fn whois_diagnosis_keeps_the_failure_and_fetches_again(cx: &mut TestAppContext) {
        use crate::avatar_diagnostics::{Asking, Image};
        use cayenchat_irc_core::{AvatarLookupStep, AvatarRoute, MetadataEvent};

        let fetcher = Arc::new(FakeFetcher::default());
        fetcher
            .down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let (chat, cx) = open(cx, true, false, &fetcher);
        let step = |step| {
            Event::Metadata(MetadataEvent::AvatarLookup {
                nickname: "bob".into(),
                route: AvatarRoute::Ctcp,
                step,
            })
        };
        // The WHOIS window draws at its own scale.
        let pixels = chat.update_in(cx, |_, window, _| {
            crate::whois::avatar_pixels(window.scale_factor())
        });
        let diagnose = |chat: &Entity<ChatWindow>, cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, cx| {
                chat.diagnose_avatar(NetworkId(1), "Bob", pixels, cx)
            })
        };
        let state = |diagnosis: &crate::avatar_diagnostics::Diagnosis| {
            diagnosis.lookups.last().map(|(_, lookup)| lookup.state)
        };
        const FLAKY: &str = "https://avatars.example.com/flaky";
        let peer = |nickname: &str, url: Option<&str>| {
            Event::Metadata(MetadataEvent::PeerAvatar {
                nickname: nickname.into(),
                url: url.map(Into::into),
            })
        };
        events(&chat, cx, vec![step(AvatarLookupStep::Sent)]);
        assert_eq!(state(&diagnose(&chat, cx)), Some(Asking::Waiting));
        events(&chat, cx, vec![peer("bob", Some(FLAKY))]);
        // The same name elsewhere is someone else, and gives the same URL.
        chat.update(cx, |chat, cx| {
            chat.state
                .as_mut(cx)
                .set_peer_avatar(NetworkId(2), "bob", Some(FLAKY));
            chat.note_avatar_answer(NetworkId(2), "bob", AvatarRoute::Ctcp, Some(FLAKY), cx);
        });
        // A row on screen asks for the picture: the failure is theirs before
        // any WHOIS window.
        events(&chat, cx, vec![say("bob", "hi")]);
        assert!(diagnose(&chat, cx).image.failure.is_some());
        let info = cayenchat_irc_core::WhoisInfo {
            nickname: "bob".into(),
            username: Some("u".into()),
            ..Default::default()
        };
        chat.update(cx, |chat, cx| chat.show_whois(NetworkId(1), info, true, cx));
        cx.run_until_parked();
        let failed = diagnose(&chat, cx);
        assert_eq!(state(&failed), Some(Asking::Url));
        assert_eq!(failed.image.state, Image::Failed(LoadError::Network));
        assert!(failed.image.failure.is_some() && failed.image.next_retry.is_some());
        // Nobody showed their picture over there, so it was never tried.
        chat.read_with(cx, |chat, cx| {
            let other = chat.diagnose_avatar(NetworkId(2), "bob", pixels, cx);
            assert!(other.has_url);
            assert_eq!((other.image.attempted, other.image.failure), (None, None));
        });
        fetcher
            .down
            .store(false, std::sync::atomic::Ordering::SeqCst);
        chat.update(cx, |chat, cx| {
            chat.refetch_avatar(NetworkId(1), "bob", false, cx).unwrap();
        });
        cx.run_until_parked();
        let done = diagnose(&chat, cx);
        // The row and the window load at once: either may fetch the bytes.
        assert!(matches!(done.image.state, Image::Ready { .. }));
        assert_eq!(done.image.failure.unwrap().0, LoadError::Network);

        // A rename takes the record along.
        events(
            &chat,
            cx,
            vec![
                Event::Metadata(MetadataEvent::AvatarLookupRenamed {
                    from: "bob".into(),
                    to: "rob".into(),
                }),
                peer("rob", Some(FLAKY)),
            ],
        );
        chat.read_with(cx, |chat, cx| {
            let renamed = chat.diagnose_avatar(NetworkId(1), "rob", pixels, cx);
            assert!(renamed.has_url && renamed.image.failure.is_some());
        });
        events(
            &chat,
            cx,
            vec![Event::Metadata(MetadataEvent::AvatarLookupRenamed {
                from: "rob".into(),
                to: "bob".into(),
            })],
        );

        // The next holder of the name sees the picture kept for it (D058),
        // and nothing about the one before. A departure's "no avatar" does
        // not count as an answer.
        events(
            &chat,
            cx,
            vec![step(AvatarLookupStep::Gone), avatar("bob", None)],
        );
        let newcomer = diagnose(&chat, cx);
        assert_eq!(newcomer.image.state, Image::Earlier);
        assert_eq!((newcomer.has_url, newcomer.lookups.len()), (false, 0));
        assert_eq!(
            (newcomer.image.attempted, newcomer.image.failure),
            (None, None)
        );
        events(&chat, cx, vec![step(AvatarLookupStep::Sent)]);
        let asked = diagnose(&chat, cx);
        assert_eq!((asked.has_url, asked.image.failure), (false, None));
        events(&chat, cx, vec![peer("bob", Some(FLAKY))]);
        let same_url = diagnose(&chat, cx);
        assert!(same_url.has_url);
        assert_eq!(same_url.image.failure, None);

        // A metadata picture stays metadata's whatever CTCP answers.
        events(&chat, cx, vec![avatar("bob", Some(BOB)), peer("bob", None)]);
        let both = diagnose(&chat, cx);
        assert_eq!(both.route, Some(AvatarRoute::Metadata));
        assert!(both.has_url);
    }

    #[gpui::test]
    fn opening_whois_does_not_adopt_another_networks_failed_load(cx: &mut TestAppContext) {
        use crate::avatar_diagnostics::Image;
        use cayenchat_irc_core::AvatarRoute;

        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        let url = "https://avatars.example.com/missing";
        let info = cayenchat_irc_core::WhoisInfo {
            nickname: "bob".into(),
            username: Some("u".into()),
            ..Default::default()
        };
        let pixels = chat.update_in(cx, |_, window, _| {
            crate::whois::avatar_pixels(window.scale_factor())
        });
        chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.add_server("b.example");
            settings.servers[1].user_avatars = true;
            chat.apply_servers(settings, cx);
        });
        for network in [NetworkId(1), NetworkId(2)] {
            chat.update(cx, |chat, cx| {
                assert!(chat.avatars_shown(network));
                chat.state
                    .as_mut(cx)
                    .set_peer_avatar(network, "bob", Some(url));
                chat.note_avatar_answer(network, "bob", AvatarRoute::Ctcp, Some(url), cx);
                chat.show_whois(network, info.clone(), true, cx);
            });
            cx.run_until_parked();
            chat.read_with(cx, |chat, cx| {
                let image = chat.diagnose_avatar(network, "bob", pixels, cx).image;
                assert_eq!(image.state, Image::Failed(LoadError::Status(404)));
                assert_eq!(image.attempted.is_some(), network == NetworkId(1));
                assert_eq!(image.failure.is_some(), network == NetworkId(1));
            });
        }
        assert_eq!(fetcher.calls().len(), 1);
    }

    #[gpui::test]
    fn whois_diagnosis_reports_the_size_it_draws(cx: &mut TestAppContext) {
        use crate::avatar_diagnostics::Image;

        const FLAKY: &str = "https://avatars.example.com/flaky";
        let fetcher = Arc::new(FakeFetcher::default());
        let (chat, cx) = open(cx, true, false, &fetcher);
        let load = |pixels, down, cx: &mut VisualTestContext| {
            fetcher
                .down
                .store(down, std::sync::atomic::Ordering::SeqCst);
            chat.update(cx, |chat, cx| {
                chat.avatars.rows.lookup(FLAKY, pixels);
                chat.pump_avatars(cx);
            });
            cx.run_until_parked();
        };
        let report = |pixels, cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| {
                chat.avatars.image_report(Some(FLAKY), true, pixels).state
            })
        };
        load(16, true, cx);
        load(48, false, cx);
        assert_eq!(report(48, cx), Image::Ready { cached: false });
        assert_eq!(report(16, cx), Image::Failed(LoadError::Network));
        assert_eq!(report(32, cx), Image::NotTried);
        load(32, true, cx);
        // Made from the bytes the other size fetched.
        assert_eq!(report(32, cx), Image::Ready { cached: true });
    }
}
