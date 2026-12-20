// SPDX-License-Identifier: GPL-3.0-only
//! Why a user shows the default avatar, for their WHOIS window (#1740): how
//! asking the server or the user went, and how loading the image went.
//!
//! Both records are kept as things happen, apart from the image cache, so
//! opening a WHOIS window (which looks the image up and may retry it) never
//! loses the last failure. Asking is recorded per network and name, and
//! forgotten when the user leaves or gives up the name; images are recorded
//! per URL. Both are bounded and memory only. Neither the URL nor anything a
//! server or library said is shown or copied: only the kinds below.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cayenchat_irc_core::{AvatarLookupStep as Step, AvatarRoute as Route};
use cayenchat_media::{LoadError, MediaRef, policy};
use cayenchat_model::{NetworkId, display};
use gpui::Context;

use crate::{
    ChatWindow, avatars,
    localization::{Key, Localizer},
};

/// Users remembered per network; the least recently heard of go first.
const MAX_USERS: usize = 2048;
/// Image URLs remembered; the least recently tried go first.
const MAX_IMAGES: usize = 256;

/// Where asking about a user's avatar stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asking {
    Queued,
    Waiting,
    TimedOut,
    NoAvatar,
    NoMark,
    Refused,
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
            Self::Url => Key::AvatarIrcUrl,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct UserRecord {
    pub route: Route,
    pub state: Asking,
    pub attempted: Option<SystemTime>,
    pub failure: Option<(Asking, SystemTime)>,
    heard: u64,
}

/// How asking went, per network and folded name.
#[derive(Default)]
pub struct UserLog {
    users: HashMap<NetworkId, HashMap<String, UserRecord>>,
    /// Networks whose server pushes avatar metadata.
    metadata: HashSet<NetworkId>,
    clock: u64,
}

impl UserLog {
    fn record(&mut self, network: NetworkId, key: &str, route: Route) -> &mut UserRecord {
        self.clock += 1;
        let users = self.users.entry(network).or_default();
        if users.len() >= MAX_USERS && !users.contains_key(key) {
            // A quarter at once, so a full table is not rescanned each time.
            let mut heard: Vec<u64> = users.values().map(|record| record.heard).collect();
            heard.sort_unstable();
            let cutoff = heard[MAX_USERS / 4];
            users.retain(|_, record| record.heard > cutoff);
        }
        let record = users.entry(key.to_owned()).or_insert(UserRecord {
            route,
            state: Asking::Queued,
            attempted: None,
            failure: None,
            heard: 0,
        });
        record.heard = self.clock;
        record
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
            Step::Refused => Asking::Refused,
        };
        // A realname without the mark says nothing against a URL we have.
        if state == Asking::NoMark
            && self
                .get(network, key)
                .is_some_and(|record| record.state == Asking::Url)
        {
            return false;
        }
        let record = self.record(network, key, route);
        record.route = route;
        record.state = state;
        match state {
            Asking::Waiting => record.attempted = Some(now),
            Asking::TimedOut | Asking::Refused => record.failure = Some((state, now)),
            _ => {}
        }
        true
    }

    /// The server or the user said what their avatar is.
    pub fn answered(&mut self, network: NetworkId, key: &str, route: Route, url: bool) {
        let record = self.record(network, key, route);
        record.route = route;
        record.state = if url { Asking::Url } else { Asking::NoAvatar };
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
            users.retain(|_, record| record.route != Route::Metadata);
        }
    }

    pub fn metadata(&self, network: NetworkId) -> bool {
        self.metadata.contains(&network)
    }

    /// A new connection, or a removed server.
    pub fn clear(&mut self, network: NetworkId) {
        self.users.remove(&network);
        self.metadata.remove(&network);
    }
}

#[derive(Clone, Debug, Default)]
struct ImageRecord {
    attempted: Option<SystemTime>,
    /// The last finished load; `Ok` holds whether no download was needed.
    outcome: Option<Result<bool, LoadError>>,
    failure: Option<(LoadError, SystemTime)>,
    loading: usize,
}

/// How loading each avatar URL went.
#[derive(Default)]
pub struct ImageLog {
    entries: HashMap<MediaRef, ImageRecord>,
}

impl ImageLog {
    pub fn started(&mut self, source: &MediaRef, now: SystemTime) {
        if self.entries.len() >= MAX_IMAGES
            && !self.entries.contains_key(source)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, record)| record.attempted)
                .map(|(source, _)| source.clone())
        {
            self.entries.remove(&oldest);
        }
        let record = self.entries.entry(source.clone()).or_default();
        record.attempted = Some(now);
        record.loading += 1;
    }

    /// `result` is `None` when the load was dropped (cancelled, or its
    /// record was forgotten meanwhile).
    pub fn finished(
        &mut self,
        source: &MediaRef,
        result: Option<Result<bool, LoadError>>,
        now: SystemTime,
    ) {
        let Some(record) = self.entries.get_mut(source) else {
            return;
        };
        record.loading = record.loading.saturating_sub(1);
        let Some(result) = result else {
            return;
        };
        if let Err(error) = &result {
            record.failure = Some((error.clone(), now));
        }
        record.outcome = Some(result);
    }

    /// What is known of the image of the avatar reference `template`.
    pub fn report(
        &self,
        template: Option<&str>,
        shown: bool,
        retry_after: Duration,
    ) -> ImageReport {
        let mut report = ImageReport::default();
        let Some(template) = template else {
            return report;
        };
        let source = policy::avatar_url(template, avatars::ORIGINAL_PIXELS);
        report.state = match &source {
            _ if !shown => Image::Off,
            None => Image::Rejected,
            Some(_) => Image::NotTried,
        };
        let Some(record) = source.and_then(|source| self.entries.get(&source)) else {
            return report;
        };
        report.attempted = record.attempted;
        report.failure = record.failure.clone();
        if !shown {
            return report;
        }
        if record.loading > 0 {
            report.state = Image::Loading;
            return report;
        }
        match &record.outcome {
            Some(Ok(cached)) => report.state = Image::Ready { cached: *cached },
            Some(Err(error)) => {
                report.state = Image::Failed(error.clone());
                if error.is_transient() {
                    report.next_retry = record.failure.as_ref().map(|(_, at)| *at + retry_after);
                }
            }
            None => {}
        }
        report
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Image {
    /// No URL to load.
    #[default]
    NoUrl,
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
    pub has_url: bool,
    pub route: Option<Route>,
    pub asking: Option<Asking>,
    pub asked: Option<SystemTime>,
    pub asking_failure: Option<(Asking, SystemTime)>,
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

impl Diagnosis {
    fn asking_text(&self, i18n: &Localizer) -> String {
        i18n.text(match self.asking {
            _ if self.own => Key::AvatarRouteOwn,
            Some(state) => state.key(),
            None if self.has_url => Key::AvatarIrcUrl,
            None if !self.enabled => Key::AvatarIrcDisabled,
            None => Key::AvatarIrcNotAsked,
        })
    }

    fn image_text(&self, i18n: &Localizer) -> String {
        i18n.text(match &self.image.state {
            Image::Failed(error) => return load_error_text(error, i18n),
            Image::NoUrl => Key::AvatarImageNoUrl,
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
        if self.has_url {
            self.image_text(i18n)
        } else {
            self.asking_text(i18n)
        }
    }

    /// The details, label and value. Past failures carry their time and are
    /// listed apart from the current state.
    pub fn rows(&self, i18n: &Localizer) -> Vec<(String, String)> {
        let at = |time: Option<SystemTime>| {
            time.and_then(time_text)
                .unwrap_or_else(|| i18n.text(Key::AvatarNone))
        };
        let failure = |reason: String, time: SystemTime| match time_text(time) {
            Some(time) => format!("{reason} ({time})"),
            None => reason,
        };
        let route = i18n.text(match self.route {
            _ if self.own => Key::AvatarRouteOwn,
            Some(Route::Metadata) => Key::AvatarRouteMetadata,
            Some(Route::Ctcp) => Key::AvatarRouteCtcp,
            None => Key::AvatarRouteUnknown,
        });
        let asking_failure = self.asking_failure.map_or_else(
            || i18n.text(Key::AvatarNone),
            |(state, time)| failure(i18n.text(state.key()), time),
        );
        let image_failure = self.image.failure.as_ref().map_or_else(
            || i18n.text(Key::AvatarNone),
            |(error, time)| failure(load_error_text(error, i18n), *time),
        );
        let next_retry = self.image.next_retry.and_then(time_text).map_or_else(
            || i18n.text(Key::AvatarNone),
            |time| i18n.format(Key::AvatarRetryWhenShown, &[("time", &time)]),
        );
        let url = i18n.text(if self.has_url {
            Key::AvatarUrlPresent
        } else {
            Key::AvatarNone
        });
        [
            (Key::AvatarDiagRoute, route),
            (Key::AvatarDiagAsking, self.asking_text(i18n)),
            (Key::AvatarDiagUrl, url),
            (Key::AvatarDiagAsked, at(self.asked)),
            (Key::AvatarDiagAskingFailure, asking_failure),
            (Key::AvatarDiagImage, self.image_text(i18n)),
            (Key::AvatarDiagImageTried, at(self.image.attempted)),
            (Key::AvatarDiagImageFailure, image_failure),
            (Key::AvatarDiagNextRetry, next_retry),
        ]
        .map(|(label, value)| (i18n.text(label), value))
        .into()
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
    fn avatar_key(&self, network: NetworkId, nickname: &str) -> String {
        cayenchat_irc_core::text::nickname_key(self.state.name_rule(network), nickname)
    }

    pub(crate) fn note_avatar_step(
        &mut self,
        network: NetworkId,
        nickname: &str,
        route: Route,
        step: Step,
        cx: &mut Context<Self>,
    ) {
        let key = self.avatar_key(network, nickname);
        if self
            .avatar_lookups
            .step(network, &key, route, step, SystemTime::now())
        {
            self.refresh_whois_avatars(cx);
        }
    }

    pub(crate) fn note_avatar_answer(
        &mut self,
        network: NetworkId,
        nickname: &str,
        route: Route,
        url: bool,
    ) {
        let key = self.avatar_key(network, nickname);
        self.avatar_lookups.answered(network, &key, route, url);
    }

    /// The avatar reference a WHOIS window of `nickname` draws, and whether
    /// it is our own.
    pub(crate) fn whois_avatar(
        &self,
        network: NetworkId,
        nickname: &str,
    ) -> (Option<std::sync::Arc<str>>, bool) {
        // Ourselves first, as in the log: the confirmed or shared avatar,
        // never a CTCP query to ourselves.
        if let Some(own) = self.own_avatar_for(network, nickname) {
            return (own, true);
        }
        let avatar = self
            .state
            .avatars()
            .for_message(network, &self.avatar_key(network, nickname), u64::MAX)
            .cloned();
        (avatar, false)
    }

    pub(crate) fn diagnose_avatar(&self, network: NetworkId, nickname: &str) -> Diagnosis {
        let (avatar, own) = self.whois_avatar(network, nickname);
        let record = self
            .avatar_lookups
            .get(network, &self.avatar_key(network, nickname))
            .filter(|_| !own);
        Diagnosis {
            own,
            enabled: self.avatar_lookups.metadata(network) || self.peer_avatars_on(network),
            has_url: avatar.is_some(),
            route: record.map(|record| record.route),
            asking: record.map(|record| record.state),
            asked: record.and_then(|record| record.attempted),
            asking_failure: record.and_then(|record| record.failure),
            image: self
                .avatars
                .image_report(avatar.as_deref(), self.avatars_shown(network)),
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
        let avatar = self.whois_avatar(network, nickname).0;
        let reload = avatar.filter(|avatar| {
            self.avatars_shown(network)
                && policy::avatar_url(avatar, avatars::ORIGINAL_PIXELS).is_some()
        });
        if let Some(avatar) = &reload {
            self.avatars.refresh(avatar);
            self.avatars.queue_released(
                self.channel_log.entity_id(),
                self.member_list.entity_id(),
                None,
                cx,
            );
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

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_storage::Language;

    const A: NetworkId = NetworkId(1);
    const B: NetworkId = NetworkId(2);
    const URL: &str = "https://example.com/a.png?token=secret";

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn asking_keeps_the_last_failure_apart_from_the_current_state() {
        let mut log = UserLog::default();
        let step = |log: &mut UserLog, step, time| log.step(A, "bob", Route::Ctcp, step, at(time));
        step(&mut log, Step::Queued, 1);
        assert_eq!(log.get(A, "bob").unwrap().state, Asking::Queued);
        step(&mut log, Step::Sent, 2);
        step(&mut log, Step::TimedOut, 32);
        step(&mut log, Step::Queued, 40);
        step(&mut log, Step::Sent, 41);
        let record = *log.get(A, "bob").unwrap();
        assert_eq!(record.state, Asking::Waiting);
        assert_eq!(record.attempted, Some(at(41)));
        assert_eq!(record.failure, Some((Asking::TimedOut, at(32))));
        log.answered(A, "bob", Route::Ctcp, true);
        let record = log.get(A, "bob").unwrap();
        assert_eq!(record.state, Asking::Url);
        assert_eq!(record.failure, Some((Asking::TimedOut, at(32))));
        // A realname without the mark does not take the URL away.
        assert!(!step(&mut log, Step::NoMark, 50));
        log.answered(A, "bob", Route::Ctcp, false);
        assert_eq!(log.get(A, "bob").unwrap().state, Asking::NoAvatar);
    }

    #[test]
    fn records_do_not_cross_networks_or_outlive_the_name() {
        let mut log = UserLog::default();
        log.step(A, "bob", Route::Ctcp, Step::Sent, at(1));
        assert!(log.get(B, "bob").is_none());
        assert!(log.step(A, "bob", Route::Ctcp, Step::Gone, at(2)));
        assert!(log.get(A, "bob").is_none());
        assert!(!log.step(A, "bob", Route::Ctcp, Step::Gone, at(3)));
        log.set_metadata(A, true);
        log.answered(A, "m", Route::Metadata, true);
        log.answered(A, "c", Route::Ctcp, true);
        log.set_metadata(A, false);
        assert!(log.get(A, "m").is_none() && log.get(A, "c").is_some());
        log.clear(A);
        assert!(log.get(A, "c").is_none());
        for n in 0..MAX_USERS * 2 {
            log.answered(A, &n.to_string(), Route::Ctcp, true);
        }
        assert!(log.users[&A].len() <= MAX_USERS);
        assert!(log.get(A, &(MAX_USERS * 2 - 1).to_string()).is_some());
    }

    #[test]
    fn image_loads_report_the_current_result_and_the_last_failure() {
        let mut log = ImageLog::default();
        let source = policy::avatar_url(URL, avatars::ORIGINAL_PIXELS).unwrap();
        let retry = Duration::from_secs(300);
        let report = |log: &ImageLog| log.report(Some(URL), true, retry);
        assert_eq!(report(&log).state, Image::NotTried);
        assert_eq!(log.report(None, true, retry).state, Image::NoUrl);
        assert_eq!(log.report(Some(URL), false, retry).state, Image::Off);
        let local = log.report(Some("http://127.0.0.1/a"), true, retry);
        assert_eq!(local.state, Image::Rejected);

        log.started(&source, at(1));
        assert_eq!(report(&log).state, Image::Loading);
        log.finished(&source, Some(Err(LoadError::Status(503))), at(2));
        let failed = report(&log);
        assert_eq!(failed.state, Image::Failed(LoadError::Status(503)));
        assert_eq!(failed.next_retry, Some(at(302)));

        // A retry under way keeps the failure; success clears the current
        // state only.
        log.started(&source, at(302));
        assert_eq!(report(&log).failure, Some((LoadError::Status(503), at(2))));
        log.finished(&source, Some(Ok(false)), at(303));
        let done = report(&log);
        assert_eq!(done.state, Image::Ready { cached: false });
        assert_eq!(done.failure, Some((LoadError::Status(503), at(2))));
        assert_eq!(done.next_retry, None);
        // A dropped load changes nothing.
        log.started(&source, at(400));
        log.finished(&source, None, at(401));
        assert_eq!(report(&log).state, Image::Ready { cached: false });
        // Final errors are not retried.
        log.started(&source, at(500));
        log.finished(&source, Some(Err(LoadError::Malformed)), at(501));
        assert_eq!(report(&log).next_retry, None);
        for n in 0..MAX_IMAGES * 2 {
            let url = format!("https://example.com/{n}");
            log.started(
                &policy::avatar_url(&url, avatars::ORIGINAL_PIXELS).unwrap(),
                at(n as u64),
            );
        }
        assert_eq!(log.entries.len(), MAX_IMAGES);
    }

    #[test]
    fn copied_details_are_localized_and_carry_no_url() {
        let diagnosis = Diagnosis {
            enabled: true,
            has_url: true,
            route: Some(Route::Ctcp),
            asking: Some(Asking::Url),
            asking_failure: Some((Asking::TimedOut, at(1))),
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
        silent.asking = Some(Asking::TimedOut);
        assert_eq!(silent.summary(&i18n), "No reply (timed out)");
    }
}
