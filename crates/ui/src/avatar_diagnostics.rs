// SPDX-License-Identifier: GPL-3.0-only
//! Why a user shows the default avatar, for their WHOIS window (#1740): how
//! asking the server or the user went, and how loading the image went.
//!
//! Asking is recorded per network, name and route as things happen, forgotten
//! when the user leaves and moved when they rename, so it is about whoever
//! holds the name now. An image is theirs only if they gave its URL: a picture
//! a name kept from before (D058) is shown, but its loads are not reported.
//! The image's current state is read from the image cache for the size the
//! window draws. The cache is shared by URL; the last attempt and failure are
//! kept only for users who requested a pending load, so
//! opening the window never loses them and a load made for one user or
//! network is not another's history. Everything is bounded and memory
//! only. Neither a URL nor anything a server or library said is shown or
//! copied: only the kinds below.

use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use cayenchat_irc_core::{AvatarLookupStep as Step, AvatarRoute as Route};
use cayenchat_media::{LoadError, MediaRef, policy};
use cayenchat_model::{NetworkId, display};
use gpui::{App, Context};

use crate::{
    ChatWindow, avatars,
    localization::{Key, Localizer},
};

/// Users remembered per network; the least recently heard of go first.
const MAX_USERS: usize = 2048;

/// Where asking about a user's avatar stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asking {
    Queued,
    Waiting,
    TimedOut,
    NoAvatar,
    NoMark,
    Refused,
    RateLimited,
    Dropped,
    Url,
}

impl Asking {
    fn key(self) -> Key {
        match self {
            Self::Queued => Key::AvatarIrcQueued,
            Self::Waiting => Key::AvatarIrcWaiting,
            Self::TimedOut => Key::AvatarIrcTimedOut,
            Self::NoAvatar => Key::AvatarIrcNoAvatar,
            Self::NoMark => Key::AvatarIrcNoMark,
            Self::Refused => Key::AvatarIrcRefused,
            Self::RateLimited => Key::AvatarIrcRateLimited,
            Self::Dropped => Key::AvatarIrcDropped,
            Self::Url => Key::AvatarIrcUrl,
        }
    }
}

/// How asking over one route went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lookup {
    pub state: Asking,
    pub asked: Option<SystemTime>,
    pub failure: Option<(Asking, SystemTime)>,
    /// When it will be asked again.
    pub next: Option<SystemTime>,
    /// The URL last given over this route.
    url: Option<Arc<str>>,
    heard: u64,
}

#[derive(Clone, Debug, Default)]
pub struct UserRecord {
    metadata: Option<Lookup>,
    ctcp: Option<Lookup>,
    image: OnceCell<ImageLog>,
}

type ImageLog = Rc<RefCell<Option<ImageHistory>>>;

/// A cache waiter belongs to this specific user record. A rename moves it;
/// if they leave, a late load cannot reach the next holder of the nickname.
pub(crate) struct ImageRequest {
    log: ImageLog,
    requested: SystemTime,
}

impl PartialEq for ImageRequest {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.log, &other.log)
    }
}

impl ImageRequest {
    pub fn loaded(
        self,
        source: &MediaRef,
        started: SystemTime,
        failure: Option<(LoadError, SystemTime)>,
    ) {
        // Joining a load in progress is an attempt only from that point on.
        let at = started.max(self.requested);
        let mut log = self.log.borrow_mut();
        let image = match &mut *log {
            Some(image) if image.source == *source => image,
            Some(image) if image.attempted > at => return,
            other => other.insert(ImageHistory {
                source: source.clone(),
                attempted: at,
                failure: None,
            }),
        };
        image.attempted = image.attempted.max(at);
        if failure.is_some() {
            image.failure = failure;
        }
    }
}

/// The loads of one user's picture, as far as they were shown to them.
#[derive(Clone, Debug)]
struct ImageHistory {
    source: MediaRef,
    attempted: SystemTime,
    failure: Option<(LoadError, SystemTime)>,
}

impl UserRecord {
    fn slot(&mut self, route: Route) -> &mut Option<Lookup> {
        match route {
            Route::Metadata => &mut self.metadata,
            Route::Ctcp => &mut self.ctcp,
        }
    }

    /// The routes asked, the most recently heard of last.
    fn lookups(&self) -> Vec<(Route, Lookup)> {
        let mut lookups: Vec<_> = [(Route::Metadata, &self.metadata), (Route::Ctcp, &self.ctcp)]
            .into_iter()
            .filter_map(|(route, lookup)| Some((route, lookup.clone()?)))
            .collect();
        lookups.sort_by_key(|(_, lookup)| lookup.heard);
        lookups
    }

    /// Which route gave `avatar` to this user. Metadata comes first, as in
    /// the avatar directory.
    fn gave(&self, avatar: &str) -> Option<Route> {
        [(Route::Metadata, &self.metadata), (Route::Ctcp, &self.ctcp)]
            .into_iter()
            .find_map(|(route, lookup)| {
                let url = lookup.as_ref()?.url.as_deref()?;
                (url == avatar).then_some(route)
            })
    }

    fn heard(&self) -> u64 {
        [&self.metadata, &self.ctcp]
            .into_iter()
            .flatten()
            .map(|lookup| lookup.heard)
            .max()
            .unwrap_or(0)
    }
}

/// How asking went, per network and folded name.
#[derive(Default)]
pub struct UserLog {
    users: HashMap<NetworkId, HashMap<String, UserRecord>>,
    // Our own saved icon has no peer lookup and follows the connection.
    own: RefCell<HashMap<NetworkId, ImageLog>>,
    /// Networks whose server pushes avatar metadata.
    metadata: HashSet<NetworkId>,
    clock: u64,
}

impl UserLog {
    fn record(&mut self, network: NetworkId, key: &str) -> &mut UserRecord {
        let users = self.users.entry(network).or_default();
        if users.len() >= MAX_USERS && !users.contains_key(key) {
            // A quarter at once, so a full table is not rescanned each time.
            let mut heard: Vec<u64> = users.values().map(UserRecord::heard).collect();
            heard.sort_unstable();
            let cutoff = heard[MAX_USERS / 4];
            users.retain(|_, record| record.heard() > cutoff);
        }
        users.entry(key.to_owned()).or_default()
    }

    fn lookup(&mut self, network: NetworkId, key: &str, route: Route) -> &mut Lookup {
        self.clock += 1;
        let clock = self.clock;
        let record = self.record(network, key);
        let lookup = record.slot(route).get_or_insert(Lookup {
            state: Asking::Queued,
            asked: None,
            failure: None,
            next: None,
            url: None,
            heard: 0,
        });
        lookup.heard = clock;
        lookup
    }

    pub(crate) fn avatar_request(
        &self,
        network: NetworkId,
        nickname: &str,
        avatar: &str,
        state: &cayenchat_app::AppState,
    ) -> Option<ImageRequest> {
        let key = cayenchat_irc_core::text::nickname_key(state.name_rule(network), nickname);
        let own = state.is_own_nickname(network, nickname);
        let log = self.image_log(network, &key, avatar, own)?;
        Some(ImageRequest {
            log,
            requested: SystemTime::now(),
        })
    }

    fn image_log(
        &self,
        network: NetworkId,
        key: &str,
        avatar: &str,
        own: bool,
    ) -> Option<ImageLog> {
        if own {
            return Some(self.own.borrow_mut().entry(network).or_default().clone());
        }
        let user = self.get(network, key)?;
        user.gave(avatar)?;
        Some(user.image.get_or_init(Default::default).clone())
    }

    /// Records one step; returns whether anything may show differently.
    pub fn step(
        &mut self,
        network: NetworkId,
        key: &str,
        route: Route,
        step: Step,
        now: SystemTime,
    ) -> bool {
        let state = match step {
            Step::Gone => {
                return self
                    .users
                    .get_mut(&network)
                    .is_some_and(|users| users.remove(key).is_some());
            }
            Step::Queued => Asking::Queued,
            Step::Sent => Asking::Waiting,
            Step::TimedOut => Asking::TimedOut,
            Step::NoAvatar => Asking::NoAvatar,
            Step::NoMark => Asking::NoMark,
            Step::Dropped => Asking::Dropped,
            Step::Refused => Asking::Refused,
            // Waiting to ask again, or given up.
            Step::RateLimited {
                retry_after: Some(_),
            } => Asking::Queued,
            Step::RateLimited { retry_after: None } => Asking::RateLimited,
        };
        // A realname without the mark says nothing against a URL we have.
        if state == Asking::NoMark
            && self
                .get(network, key)
                .and_then(|record| record.ctcp.as_ref())
                .is_some_and(|lookup| lookup.url.is_some())
        {
            return false;
        }
        let lookup = self.lookup(network, key, route);
        lookup.state = state;
        lookup.next = None;
        match state {
            Asking::Waiting => lookup.asked = Some(now),
            Asking::TimedOut | Asking::Refused => lookup.failure = Some((state, now)),
            _ => {}
        }
        if let Step::RateLimited { retry_after } = step {
            lookup.failure = Some((Asking::RateLimited, now));
            lookup.next = retry_after.map(|delay| now + delay);
        }
        true
    }

    /// The server or the user said what their avatar is.
    pub fn answered(&mut self, network: NetworkId, key: &str, route: Route, url: Option<&str>) {
        let Some(url) = url else {
            // "None" is news only about a user we have a record of: a
            // departure is reported this way too, and must not make one.
            let lookup = self
                .users
                .get_mut(&network)
                .and_then(|users| users.get_mut(key))
                .and_then(|record| record.slot(route).as_mut());
            if let Some(lookup) = lookup {
                lookup.url = None;
                lookup.next = None;
                if lookup.state != Asking::NoMark {
                    lookup.state = Asking::NoAvatar;
                }
            }
            return;
        };
        let lookup = self.lookup(network, key, route);
        lookup.state = Asking::Url;
        lookup.next = None;
        if lookup.url.as_deref() != Some(url) {
            lookup.url = Some(url.into());
        }
    }

    /// The user `from` is now `to`; returns whether anything may show
    /// differently. What was known of `to` was about someone else.
    pub fn renamed(&mut self, network: NetworkId, from: &str, to: &str) -> bool {
        let Some(users) = self.users.get_mut(&network) else {
            return false;
        };
        let record = users.remove(from);
        let replaced = users.remove(to).is_some();
        match record {
            Some(record) => {
                users.insert(to.to_owned(), record);
                true
            }
            None => replaced,
        }
    }

    pub fn get(&self, network: NetworkId, key: &str) -> Option<&UserRecord> {
        self.users.get(&network)?.get(key)
    }

    pub fn set_metadata(&mut self, network: NetworkId, on: bool) {
        if on {
            self.metadata.insert(network);
        } else if self.metadata.remove(&network)
            && let Some(users) = self.users.get_mut(&network)
        {
            users.retain(|_, record| {
                record.metadata = None;
                record.ctcp.is_some()
            });
        }
    }

    pub fn metadata(&self, network: NetworkId) -> bool {
        self.metadata.contains(&network)
    }

    /// A new connection, or a removed server.
    pub fn clear(&mut self, network: NetworkId) {
        self.users.remove(&network);
        self.own.get_mut().remove(&network);
        self.metadata.remove(&network);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Image {
    /// No URL to load.
    #[default]
    NoUrl,
    /// The picture shown was kept by the name; this user gave no URL for it.
    Earlier,
    /// Avatars are not shown for this server.
    Off,
    /// The URL policy refuses it.
    Rejected,
    NotTried,
    Loading,
    Ready {
        cached: bool,
    },
    Failed(LoadError),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageReport {
    pub state: Image,
    pub attempted: Option<SystemTime>,
    pub failure: Option<(LoadError, SystemTime)>,
    pub next_retry: Option<SystemTime>,
}

/// Everything the WHOIS window says about one user's avatar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diagnosis {
    /// Our own avatar, from our settings rather than an answer.
    pub own: bool,
    /// Whether this server asks about avatars at all.
    pub enabled: bool,
    /// Whether this user gave the URL of the avatar shown.
    pub has_url: bool,
    /// Which route gave it.
    pub route: Option<Route>,
    /// How asking went over each route, the most recent last.
    pub lookups: Vec<(Route, Lookup)>,
    pub image: ImageReport,
}

fn time_text(time: SystemTime) -> Option<String> {
    let seconds = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    crate::whois::time_text(i64::try_from(seconds).ok()?)
}

fn load_error_text(error: &LoadError, i18n: &Localizer) -> String {
    let key = match error {
        LoadError::Blocked => Key::AvatarImageRejected,
        LoadError::Network => Key::AvatarImageNetwork,
        LoadError::Status(status) => {
            return i18n.format(Key::AvatarImageHttp, &[("status", &status.to_string())]);
        }
        LoadError::TooManyRedirects => Key::AvatarImageRedirects,
        LoadError::NotImage => Key::AvatarImageNotImage,
        LoadError::Unsupported => Key::AvatarImageUnsupported,
        LoadError::TooLarge => Key::AvatarImageTooLarge,
        LoadError::Malformed => Key::AvatarImageMalformed,
        LoadError::Cancelled => Key::AvatarImageCancelled,
    };
    i18n.text(key)
}

fn route_key(route: Route) -> Key {
    match route {
        Route::Metadata => Key::AvatarRouteMetadata,
        Route::Ctcp => Key::AvatarRouteCtcp,
    }
}

impl Diagnosis {
    /// What is said when nothing was asked.
    fn unasked_text(&self, i18n: &Localizer) -> String {
        i18n.text(if self.own {
            Key::AvatarRouteOwn
        } else if !self.enabled {
            Key::AvatarIrcDisabled
        } else {
            Key::AvatarIrcNotAsked
        })
    }

    fn image_text(&self, i18n: &Localizer) -> String {
        i18n.text(match &self.image.state {
            Image::Failed(error) => return load_error_text(error, i18n),
            Image::NoUrl => Key::AvatarImageNoUrl,
            Image::Earlier => Key::AvatarImageEarlier,
            Image::Off => Key::AvatarImageOff,
            Image::Rejected => Key::AvatarImageRejected,
            Image::NotTried => Key::AvatarImageNotTried,
            Image::Loading => Key::AvatarImageLoading,
            Image::Ready { cached: false } => Key::AvatarImageReady,
            Image::Ready { cached: true } => Key::AvatarImageCached,
        })
    }

    /// The one line under the avatar: the image once there is a URL, else
    /// how asking for one stands.
    pub fn summary(&self, i18n: &Localizer) -> String {
        match self.lookups.last() {
            _ if self.has_url => self.image_text(i18n),
            Some((_, lookup)) => i18n.text(lookup.state.key()),
            None if self.image.state == Image::Earlier => self.image_text(i18n),
            None => self.unasked_text(i18n),
        }
    }

    /// The details, label and value. Past failures carry their time and are
    /// listed apart from the current state.
    pub fn rows(&self, i18n: &Localizer) -> Vec<(String, String)> {
        let none = || i18n.text(Key::AvatarNone);
        let at = |time: Option<SystemTime>| time.and_then(time_text).unwrap_or_else(none);
        let failure = |reason: String, time: SystemTime| match time_text(time) {
            Some(time) => format!("{reason} ({time})"),
            None => reason,
        };
        let after = |key, time: Option<SystemTime>| {
            time.and_then(time_text)
                .map_or_else(none, |time| i18n.format(key, &[("time", &time)]))
        };
        let route = i18n.text(match self.route {
            _ if self.own => Key::AvatarRouteOwn,
            Some(route) => route_key(route),
            None if self.image.state == Image::Earlier => Key::AvatarRouteEarlier,
            None => Key::AvatarRouteUnknown,
        });
        let mut rows = vec![(Key::AvatarDiagRoute, route)];
        if self.lookups.is_empty() {
            rows.push((Key::AvatarDiagAsking, self.unasked_text(i18n)));
        }
        for (route, lookup) in &self.lookups {
            let failed = lookup
                .failure
                .map_or_else(none, |(state, time)| failure(i18n.text(state.key()), time));
            rows.extend([
                (Key::AvatarDiagMethod, i18n.text(route_key(*route))),
                (Key::AvatarDiagAsking, i18n.text(lookup.state.key())),
                (Key::AvatarDiagAsked, at(lookup.asked)),
                (Key::AvatarDiagAskingFailure, failed),
                (
                    Key::AvatarDiagNextAsk,
                    after(Key::AvatarAskAfter, lookup.next),
                ),
            ]);
        }
        let url = i18n.text(if self.has_url {
            Key::AvatarUrlPresent
        } else {
            Key::AvatarNone
        });
        let image_failure = self
            .image
            .failure
            .as_ref()
            .map_or_else(none, |(error, time)| {
                failure(load_error_text(error, i18n), *time)
            });
        rows.extend([
            (Key::AvatarDiagUrl, url),
            (Key::AvatarDiagImage, self.image_text(i18n)),
            (Key::AvatarDiagImageTried, at(self.image.attempted)),
            (Key::AvatarDiagImageFailure, image_failure),
            (
                Key::AvatarDiagNextRetry,
                after(Key::AvatarRetryWhenShown, self.image.next_retry),
            ),
        ]);
        rows.into_iter()
            .map(|(label, value)| (i18n.text(label), value))
            .collect()
    }

    /// The text of "Copy details", for a bug report.
    pub fn report(&self, nickname: &str, i18n: &Localizer) -> String {
        let mut text = format!(
            "{}: {}\n",
            i18n.text(Key::WhoisNickname),
            display::neutralize_bidi(nickname)
        );
        for (label, value) in self.rows(i18n) {
            text.push_str(&format!("{label}: {value}\n"));
        }
        text
    }
}

impl ChatWindow {
    fn avatar_key(&self, network: NetworkId, nickname: &str, cx: &App) -> String {
        cayenchat_irc_core::text::nickname_key(self.state.read(cx).name_rule(network), nickname)
    }

    /// Redraws the diagnosis if a WHOIS window of `nickname` is open.
    fn refresh_diagnosis(&mut self, network: NetworkId, nickname: &str, cx: &mut Context<Self>) {
        let key = (
            network,
            self.state.read(cx).name_rule(network).fold(nickname),
        );
        if self.whois_windows.contains_key(&key) {
            self.refresh_whois_avatars(cx);
        }
    }

    pub(crate) fn note_avatar_step(
        &mut self,
        network: NetworkId,
        nickname: &str,
        route: Route,
        step: Step,
        cx: &mut Context<Self>,
    ) {
        let key = self.avatar_key(network, nickname, cx);
        if self.avatar_lookups.update(cx, |lookups, _| {
            lookups.step(network, &key, route, step, SystemTime::now())
        }) {
            self.refresh_diagnosis(network, nickname, cx);
        }
    }

    pub(crate) fn note_avatar_answer(
        &mut self,
        network: NetworkId,
        nickname: &str,
        route: Route,
        url: Option<&str>,
        cx: &mut App,
    ) {
        let key = self.avatar_key(network, nickname, cx);
        self.avatar_lookups
            .update(cx, |lookups, _| lookups.answered(network, &key, route, url));
    }

    pub(crate) fn note_avatar_rename(
        &mut self,
        network: NetworkId,
        from: &str,
        to: &str,
        cx: &mut Context<Self>,
    ) {
        let (old, new) = (
            self.avatar_key(network, from, cx),
            self.avatar_key(network, to, cx),
        );
        if self
            .avatar_lookups
            .update(cx, |lookups, _| lookups.renamed(network, &old, &new))
        {
            self.refresh_diagnosis(network, from, cx);
            self.refresh_diagnosis(network, to, cx);
        }
    }

    /// The avatar reference a WHOIS window of `nickname` draws, and whether
    /// it is our own.
    pub(crate) fn whois_avatar(
        &self,
        network: NetworkId,
        nickname: &str,
        cx: &App,
    ) -> (Option<Arc<str>>, bool) {
        let state = self.state.read(cx);
        // Ourselves first, as in the log: the confirmed or shared avatar,
        // never a CTCP query to ourselves.
        if let Some(own) = self.own_avatar_for(network, nickname, state) {
            return (own, true);
        }
        let avatar = state
            .avatars()
            .for_message(network, &self.avatar_key(network, nickname, cx), u64::MAX)
            .cloned();
        (avatar, false)
    }

    /// `pixels` is the size the WHOIS window draws the avatar at.
    pub(crate) fn diagnose_avatar(
        &self,
        network: NetworkId,
        nickname: &str,
        pixels: u32,
        cx: &App,
    ) -> Diagnosis {
        let (avatar, own) = self.whois_avatar(network, nickname, cx);
        let key = self.avatar_key(network, nickname, cx);
        let lookups = self.avatar_lookups.read(cx);
        let record = lookups.get(network, &key).filter(|_| !own);
        let route = record
            .zip(avatar.as_deref())
            .and_then(|(record, avatar)| record.gave(avatar));
        let has_url = avatar.is_some() && (own || route.is_some());
        let image = if has_url {
            let mut report =
                self.avatars
                    .image_report(avatar.as_deref(), self.avatars_shown(network), pixels);
            if let Some(avatar) = avatar.as_deref()
                && let Some(log) = lookups.image_log(network, &key, avatar, own)
                && let Some(image) = log.borrow().as_ref()
                && policy::avatar_url(avatar, avatars::ORIGINAL_PIXELS).as_ref()
                    == Some(&image.source)
            {
                report.attempted = Some(image.attempted);
                report.failure = image.failure.clone();
            }
            report
        } else {
            ImageReport {
                state: if avatar.is_some() {
                    Image::Earlier
                } else {
                    Image::NoUrl
                },
                ..ImageReport::default()
            }
        };
        Diagnosis {
            own,
            enabled: lookups.metadata(network) || self.peer_avatars_on(network),
            has_url,
            route,
            lookups: record.map(UserRecord::lookups).unwrap_or_default(),
            image,
        }
    }

    /// The WHOIS window's "Fetch again": loads the image anew (the URL policy
    /// and the load limits still apply) and, when `ask`, asks the user over
    /// CTCP AVATAR. Says what was done.
    pub(crate) fn refetch_avatar(
        &mut self,
        network: NetworkId,
        nickname: &str,
        ask: bool,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let avatar = self.whois_avatar(network, nickname, cx).0;
        let reload = avatar.filter(|avatar| {
            self.avatars_shown(network)
                && policy::avatar_url(avatar, avatars::ORIGINAL_PIXELS).is_some()
        });
        if let Some(avatar) = &reload {
            self.avatars.refresh(avatar);
            self.avatars.rows.queue_released(None, cx);
            self.redraw_channel_log(cx);
            gpui::App::notify(cx, self.member_list.entity_id());
            // The asking window is being updated now; it is told afterwards.
            let chat = cx.entity();
            cx.defer(move |cx| chat.update(cx, |chat, cx| chat.refresh_whois_avatars(cx)));
        }
        if ask {
            self.request_peer_avatar(network, nickname, cx)?;
        }
        Ok(self.i18n.text(match (reload.is_some(), ask) {
            (true, true) => Key::WhoisAvatarRefetchBoth,
            (true, false) => Key::WhoisAvatarReloading,
            (false, _) => Key::WhoisAvatarAsked,
        }))
    }
}

/// The system time of a cache instant, past or to come.
pub(crate) fn system_time(instant: Instant) -> SystemTime {
    let (now, wall) = (Instant::now(), SystemTime::now());
    let time = match instant.checked_duration_since(now) {
        Some(ahead) => wall + ahead,
        None => wall - now.duration_since(instant),
    };
    // Whole seconds, so the same instant reads the same at each redraw and
    // does not by itself make the window draw again.
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    UNIX_EPOCH + Duration::from_secs((since + Duration::from_millis(500)).as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_storage::Language;
    use std::time::Duration;

    const A: NetworkId = NetworkId(1);
    const B: NetworkId = NetworkId(2);
    const URL: &str = "https://example.com/a.png?token=secret";

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn ctcp(log: &UserLog, network: NetworkId, key: &str) -> Lookup {
        log.get(network, key).unwrap().ctcp.clone().unwrap()
    }

    #[test]
    fn asking_keeps_the_last_failure_apart_from_the_current_state() {
        let mut log = UserLog::default();
        let step = |log: &mut UserLog, step, time| log.step(A, "bob", Route::Ctcp, step, at(time));
        step(&mut log, Step::Queued, 1);
        assert_eq!(ctcp(&log, A, "bob").state, Asking::Queued);
        step(&mut log, Step::Sent, 2);
        step(&mut log, Step::TimedOut, 32);
        step(&mut log, Step::Queued, 40);
        step(&mut log, Step::Sent, 41);
        let lookup = ctcp(&log, A, "bob");
        assert_eq!(lookup.state, Asking::Waiting);
        assert_eq!(lookup.asked, Some(at(41)));
        assert_eq!(lookup.failure, Some((Asking::TimedOut, at(32))));
        log.answered(A, "bob", Route::Ctcp, Some(URL));
        let lookup = ctcp(&log, A, "bob");
        assert_eq!(lookup.state, Asking::Url);
        assert_eq!(lookup.failure, Some((Asking::TimedOut, at(32))));
        // A realname without the mark does not take the URL away.
        assert!(!step(&mut log, Step::NoMark, 50));
        log.answered(A, "bob", Route::Ctcp, None);
        assert_eq!(ctcp(&log, A, "bob").state, Asking::NoAvatar);

        let limited = Step::RateLimited {
            retry_after: Some(Duration::from_secs(60)),
        };
        step(&mut log, limited, 100);
        let lookup = ctcp(&log, A, "bob");
        assert_eq!(lookup.state, Asking::Queued);
        assert_eq!(lookup.failure, Some((Asking::RateLimited, at(100))));
        assert_eq!(lookup.next, Some(at(160)));
        step(&mut log, Step::Sent, 160);
        assert_eq!(ctcp(&log, A, "bob").next, None);
        step(&mut log, Step::RateLimited { retry_after: None }, 161);
        assert_eq!(ctcp(&log, A, "bob").state, Asking::RateLimited);
    }

    #[test]
    fn the_routes_are_recorded_apart() {
        let mut log = UserLog::default();
        log.answered(A, "bob", Route::Metadata, Some(URL));
        log.step(A, "bob", Route::Ctcp, Step::Sent, at(2));
        for answer in [None, Some("https://example.com/other")] {
            log.answered(A, "bob", Route::Ctcp, answer);
            let record = log.get(A, "bob").unwrap();
            assert_eq!(record.gave(URL), Some(Route::Metadata));
            let metadata = record.metadata.as_ref().unwrap();
            assert_eq!(metadata.state, Asking::Url);
        }
        log.step(A, "bob", Route::Ctcp, Step::TimedOut, at(4));
        let record = log.get(A, "bob").unwrap();
        assert_eq!(record.gave(URL), Some(Route::Metadata));
        assert_eq!(record.lookups().last().unwrap().0, Route::Ctcp);
    }

    #[test]
    fn records_follow_the_user_and_do_not_cross_networks() {
        let mut log = UserLog::default();
        log.answered(A, "bob", Route::Ctcp, Some(URL));
        assert!(log.get(B, "bob").is_none());
        assert!(log.step(A, "bob", Route::Ctcp, Step::Gone, at(2)));
        // The departure's "no avatar" does not bring the record back.
        log.answered(A, "bob", Route::Ctcp, None);
        assert!(log.get(A, "bob").is_none());
        assert!(!log.step(A, "bob", Route::Ctcp, Step::Gone, at(3)));

        log.answered(A, "bob", Route::Ctcp, Some(URL));
        log.answered(A, "rob", Route::Ctcp, Some("https://example.com/r"));
        assert!(log.renamed(A, "bob", "rob"));
        assert!(log.get(A, "bob").is_none());
        assert_eq!(log.get(A, "rob").unwrap().gave(URL), Some(Route::Ctcp));
        // Someone unknown taking a name ends what was known of it.
        assert!(log.renamed(A, "new", "rob"));
        assert!(log.get(A, "rob").is_none());

        log.set_metadata(A, true);
        log.answered(A, "m", Route::Metadata, Some(URL));
        log.answered(A, "c", Route::Ctcp, Some(URL));
        log.set_metadata(A, false);
        assert!(log.get(A, "m").is_none() && log.get(A, "c").is_some());
        log.clear(A);
        assert!(log.get(A, "c").is_none());
        for n in 0..MAX_USERS * 2 {
            log.answered(A, &n.to_string(), Route::Ctcp, Some(URL));
        }
        assert!(log.users[&A].len() <= MAX_USERS);
        assert!(log.get(A, &(MAX_USERS * 2 - 1).to_string()).is_some());
    }

    #[test]
    fn image_history_is_kept_per_user_and_follows_them() {
        let mut log = UserLog::default();
        let source = policy::avatar_url(URL, avatars::ORIGINAL_PIXELS).unwrap();
        log.answered(A, "bob", Route::Ctcp, Some(URL));
        log.answered(B, "bob", Route::Ctcp, Some(URL));
        let request = |log: &UserLog| ImageRequest {
            log: log.image_log(A, "bob", URL, false).unwrap(),
            requested: at(2),
        };
        let first = request(&log);
        let second = request(&log);
        let late = request(&log);
        log.renamed(A, "bob", "rob");
        first.loaded(&source, at(1), Some((LoadError::Status(503), at(3))));
        let history = log.image_log(A, "rob", URL, false).unwrap();
        assert_eq!(history.borrow().as_ref().unwrap().attempted, at(2));
        second.loaded(&source, at(4), None);
        assert_eq!(history.borrow().as_ref().unwrap().attempted, at(4));
        assert_eq!(
            history.borrow().as_ref().unwrap().failure,
            Some((LoadError::Status(503), at(3)))
        );
        assert!(
            log.image_log(B, "bob", URL, false)
                .unwrap()
                .borrow()
                .is_none()
        );
        log.step(A, "rob", Route::Ctcp, Step::Gone, at(5));
        log.answered(A, "rob", Route::Ctcp, Some(URL));
        late.loaded(&source, at(4), Some((LoadError::Network, at(6))));
        assert!(
            log.image_log(A, "rob", URL, false)
                .unwrap()
                .borrow()
                .is_none()
        );
    }

    #[test]
    fn copied_details_are_localized_and_carry_no_url() {
        let diagnosis = Diagnosis {
            enabled: true,
            has_url: true,
            route: Some(Route::Ctcp),
            lookups: vec![(
                Route::Ctcp,
                Lookup {
                    state: Asking::Url,
                    asked: None,
                    failure: Some((Asking::TimedOut, at(1))),
                    next: None,
                    url: Some(URL.into()),
                    heard: 1,
                },
            )],
            image: ImageReport {
                state: Image::Failed(LoadError::Status(403)),
                attempted: Some(at(2)),
                failure: Some((LoadError::Status(403), at(2))),
                next_retry: None,
            },
            ..Diagnosis::default()
        };
        for (language, state, http) in [
            (Language::English, "URL received", "HTTP error (403)"),
            (Language::Japanese, "URL 取得済み", "HTTP エラー（403）"),
        ] {
            let i18n = Localizer::new(language);
            let text = diagnosis.report("bo\u{202E}b", &i18n);
            assert!(text.contains(state) && text.contains(http), "{text}");
            assert!(text.contains("CTCP AVATAR"), "{text}");
            assert!(!text.contains("example") && !text.contains('\u{202E}'));
            assert_eq!(diagnosis.summary(&i18n), http);
        }
        let i18n = Localizer::new(Language::English);
        let mut silent = Diagnosis::default();
        assert_eq!(silent.summary(&i18n), "Turned off for this server");
        silent.enabled = true;
        assert_eq!(silent.summary(&i18n), "Not asked yet");
    }
}
