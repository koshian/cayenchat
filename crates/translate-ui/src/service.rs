// SPDX-License-Identifier: GPL-3.0-only
//! The engine settings both products show and `cayenslated` keeps (D131): the
//! default model and the device. The daemon is the one place that holds them;
//! a settings window only shows the answer of its last request, and sends a
//! change as the one item it names, so that an item changed in the other
//! product is never put back by an older view.

use std::sync::Arc;

use cayenchat_model::display::shown_line;
use cayenchat_storage::CredentialBackendKind;
use cayenchat_translate::daemon::{Client, DeviceChoice, KeyStatus, ServerState, Settings, Update};
use cayenchat_translate::{Device, Error, ModelId, openai};
use gpui::{App, AppContext as _, Context, SharedString};
use gpui_component::setting::SettingItem;

use crate::Failure;
use crate::kit;
use crate::settings::ServerKeyStatus;

/// Where the local model runs, for the settings (#1468): the choice and the
/// device the loaded model actually uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceStatus {
    /// No model is loaded: nothing has run yet, or it was released.
    NotLoaded,
    Cpu,
    Gpu,
    /// A GPU was asked for, was tried and could not be used: the CPU runs.
    FellBack,
    /// The GPU was chosen while the CPU runs: the next translation tries it.
    GpuNext,
}

impl DeviceStatus {
    /// `gpu_chosen`: the choice is "GPU"; with "auto", running on the CPU is
    /// ordinary and never a fallback. `in_use` is
    /// [`cayenchat_translate::Translator::device_in_use`].
    pub fn of(gpu_chosen: bool, in_use: Option<(Device, bool)>) -> Self {
        match in_use {
            None => Self::NotLoaded,
            Some((Device::Gpu, _)) => Self::Gpu,
            Some((Device::Cpu, _)) if !gpu_chosen => Self::Cpu,
            Some((Device::Cpu, true)) => Self::FellBack,
            Some((Device::Cpu, false)) => Self::GpuNext,
        }
    }
}

/// Runs one server operation away from the UI thread and applies its answer
/// to the window that requested it.
pub fn server_request<V: 'static>(
    client: Arc<Client>,
    request: impl FnOnce(&Client) -> Result<ServerState, Error> + Send + 'static,
    done: impl FnOnce(&mut V, Result<ServerState, Error>, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) {
    let weak = cx.entity().downgrade();
    let result = cx.background_spawn(async move { request(&client) });
    cx.spawn(async move |_, cx| {
        let result = result.await;
        let _ = weak.update(cx, |this, cx| done(this, result, cx));
    })
    .detach();
}

/// A change of the key's store that a settings window is to ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreMove {
    pub to: CredentialBackendKind,
    /// The key revision the window showed when the store was picked, so
    /// that an out of date choice changes nothing.
    pub revision: u64,
    /// The saved key cannot be read: it is left, to be typed again.
    pub leave: bool,
}

/// The choice of the key's store as one settings window asks for it. The
/// plain file is moved to, and a key that cannot be read is left behind, only
/// once the user has said so.
#[derive(Debug, Default)]
pub struct StoreChoice {
    asked: Option<StoreMove>,
}

impl StoreChoice {
    /// Takes in the store picked on a window that shows `state`; returns the
    /// move when it needs no question.
    pub fn choose(
        &mut self,
        state: Option<&ServerState>,
        to: CredentialBackendKind,
    ) -> Option<StoreMove> {
        self.asked = None;
        let state = state.filter(|state| state.store.is_some_and(|store| store != to))?;
        let chosen = StoreMove {
            to,
            revision: state.server.key_revision,
            leave: state.key == KeyStatus::Unavailable,
        };
        if chosen.leave || to == CredentialBackendKind::LocalFile {
            self.asked = Some(chosen);
            return None;
        }
        Some(chosen)
    }

    /// Takes in the answer to the question; returns the move on a yes.
    pub fn answer(&mut self, yes: bool) -> Option<StoreMove> {
        self.asked.take().filter(|_| yes)
    }

    /// The move being asked about.
    pub fn asking(&self) -> Option<StoreMove> {
        self.asked
    }
}

/// The service's address and model as a sentence shows them; `None` when no
/// server is set. The other product wrote them, so a bidirectional control in
/// one must not turn the sentence around. Requests use the values themselves.
pub fn shown_server(state: &ServerState) -> Option<[String; 2]> {
    let server = &state.server;
    (!server.url.is_empty())
        .then(|| [&server.url, &server.model].map(|value| shown_line(value, None)))
}

/// What is still to be done before a product that allows `allowed` sends to
/// the service's server, as the key of its text: set the shared server up, or
/// allow it in this product (#2016). `None` while the service has not
/// answered, which the window says by itself.
pub fn server_unready(view: &ServerView, allowed: &str) -> Option<&'static str> {
    let server = &view.state()?.server;
    if server.url.is_empty() || server.model.is_empty() {
        return Some("translation_server_shared_not_set");
    }
    let destination = |url| openai::destination(url).ok();
    let is_allowed =
        destination(allowed).is_some() && destination(allowed) == destination(&server.url);
    (!is_allowed).then_some("translation_server_not_allowed")
}

/// What a window knows of the service's external server: an answer not read
/// yet, or that could not be read, is not a server that is not set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ServerView {
    #[default]
    Reading,
    /// No answer has been read; why the last request failed.
    Failed(Error),
    /// The daemon does not take the request: it is of another version, which
    /// one that still answers for its settings can be.
    Incompatible,
    Read(ServerState),
}

impl ServerView {
    pub fn state(&self) -> Option<&ServerState> {
        match self {
            ServerView::Read(state) => Some(state),
            ServerView::Reading | ServerView::Failed(_) | ServerView::Incompatible => None,
        }
    }

    /// The revision a typed key is saved with. While the window cannot say
    /// where the key is kept no key is sent, and `Err` is what it says of
    /// `operation` instead ([`server_failure`]): a daemon of an earlier
    /// version has a revision too, and a newer one may take its place before
    /// the save.
    pub fn key_save_revision(
        &self,
        text: impl Fn(&'static str) -> String,
        operation: &'static str,
    ) -> Result<u64, String> {
        let why = match self {
            ServerView::Reading => "translation_server_failure_reading",
            ServerView::Failed(error) => return Err(server_failure(text, operation, error)),
            ServerView::Incompatible => {
                return Err(server_failure(text, operation, &Error::Incompatible));
            }
            ServerView::Read(state) if state.store.is_none() => {
                "translation_server_key_store_old_service"
            }
            ServerView::Read(state) => return Ok(state.server.key_revision),
        };
        Err(format!("{}\n{}", text(operation), text(why)))
    }

    /// Takes in an answer; a failed request keeps what an earlier one said.
    pub fn answered(&mut self, result: Result<ServerState, Error>) {
        match result {
            Ok(state) => *self = ServerView::Read(state),
            Err(error) => {
                log::warn!("translation daemon: {error}");
                if error == Error::Incompatible {
                    *self = ServerView::Incompatible;
                } else if matches!(self, ServerView::Reading | ServerView::Failed(_)) {
                    *self = ServerView::Failed(error);
                }
            }
        }
    }

    /// The key as the rows show it; unknown until an answer is there.
    pub fn key(&self) -> ServerKeyStatus {
        match self.state().map(|state| state.key) {
            Some(KeyStatus::None) => ServerKeyStatus::Missing,
            Some(KeyStatus::ForCurrentUrl) => ServerKeyStatus::ForCurrentUrl,
            Some(KeyStatus::ForOtherUrl) => ServerKeyStatus::ForOtherUrl,
            Some(KeyStatus::Unavailable) | None => ServerKeyStatus::Unavailable,
        }
    }
}

/// Whether a window is to say that the daemon is of another version, as told
/// by the request the rows of its backend are read with. Each host says so
/// apart from those rows, which are not always there.
pub fn incompatible(external: bool, shared: &Shared, server: &ServerView) -> bool {
    if external {
        *server == ServerView::Incompatible
    } else {
        shared.problem == Some(Failure::Incompatible)
    }
}

/// What a window says when the service did not do what was asked of the
/// server's settings or key (#2016): `operation` (the locale key of what
/// failed), why and what to do, and what the system said. `text` looks a
/// locale key up. None of it holds a secret.
pub fn server_failure(
    text: impl Fn(&'static str) -> String,
    operation: &'static str,
    error: &Error,
) -> String {
    let cause = match error {
        Error::KeyChanged => "translation_server_failure_changed",
        Error::KeyStore(_) => "translation_server_failure_key_store",
        Error::SettingsNotSaved(_) => "translation_server_failure_settings",
        Error::BadInput => "translation_server_failure_refused",
        Error::NotResponding => "translation_error_not_responding",
        Error::Incompatible => "translation_error_incompatible",
        _ => "translation_server_failure_service",
    };
    let mut said = format!("{}\n{}", text(operation), text(cause));
    let detail = match error {
        Error::KeyStore(detail) | Error::SettingsNotSaved(detail) | Error::Engine(detail) => detail,
        _ => "",
    };
    if !detail.is_empty() {
        said = format!(
            "{said}\n{}: {detail}",
            text("translation_server_failure_detail")
        );
    }
    log::warn!("translation daemon: {error}");
    said
}

/// What a window knows of the daemon's settings.
#[derive(Debug, Default)]
pub struct Shared {
    value: Option<Settings>,
    /// A request is on its way. The window sends one at a time, so the
    /// answers come in the order the daemon made them and the last one is
    /// the daemon's latest.
    in_flight: bool,
    /// What was asked meanwhile, as one request: a later item wins.
    queued: Option<Update>,
    /// Why the last request failed, when the rows have something to say of
    /// it: the daemon did not answer (#1736) or is of another version.
    problem: Option<Failure>,
}

impl Shared {
    /// The settings as the last answer gave them; `None` before one.
    pub fn value(&self) -> Option<Settings> {
        self.value
    }

    /// Whether every request has been answered.
    pub fn idle(&self) -> bool {
        !self.in_flight && self.queued.is_none()
    }

    /// Takes in a request; returns it when it is to be sent now.
    fn submit(&mut self, update: Update) -> Option<Update> {
        if self.in_flight {
            let queued = self.queued.get_or_insert_with(Update::default);
            queued.model = update.model.or(queued.model);
            queued.device = update.device.or(queued.device);
            return None;
        }
        self.in_flight = true;
        Some(update)
    }

    /// Takes in the answer of the request in flight; returns the settings it
    /// gave and the request to send next, if one was asked meanwhile.
    fn settle(&mut self, result: Result<Settings, Error>) -> (Option<Settings>, Option<Update>) {
        self.problem = result
            .as_ref()
            .err()
            .and_then(Failure::of)
            .filter(|failure| matches!(failure, Failure::NotResponding | Failure::Incompatible));
        let settings = result.ok().map(|settings| *self.value.insert(settings));
        self.in_flight = self.queued.is_some();
        (settings, self.queued.take())
    }
}

/// Sends `update` (the default one reads) to the daemon on a thread of the
/// executor, after the requests of this window sent before it, and calls
/// `done` with the settings of each answer. A daemon that cannot be reached
/// leaves what is shown as it is.
pub fn ask<V: 'static>(
    this: &mut V,
    client: Arc<Client>,
    update: Update,
    shared: fn(&mut V) -> &mut Shared,
    done: fn(&mut V, Settings, &mut Context<V>),
    cx: &mut Context<V>,
) {
    if let Some(update) = shared(this).submit(update) {
        send(client, update, shared, done, cx);
    }
}

fn send<V: 'static>(
    client: Arc<Client>,
    update: Update,
    shared: fn(&mut V) -> &mut Shared,
    done: fn(&mut V, Settings, &mut Context<V>),
    cx: &mut Context<V>,
) {
    let again = client.clone();
    let answer = cx.background_spawn(async move { client.change_settings(update) });
    cx.spawn(async move |this, cx| {
        let result = answer.await;
        if let Err(error) = &result {
            log::warn!("translation daemon: {error}");
        }
        let _ = this.update(cx, |this, cx| {
            let (settings, next) = shared(this).settle(result);
            if let Some(settings) = settings {
                done(this, settings, cx);
            }
            cx.notify();
            if let Some(next) = next {
                send(again, next, shared, done, cx);
            }
        });
    })
    .detach();
}

/// The words of the rows, in the host's language.
pub struct Labels {
    /// That the rows are the same in CayenChat and Cayenslate.
    pub shared_note: String,
    /// Shown under the note while the daemon does not answer.
    pub not_responding: String,
    pub model_title: String,
    pub model_hint: String,
    pub device_title: String,
    pub device_hint: String,
    pub models: Vec<(ModelId, String)>,
    /// CPU, automatic, GPU.
    pub devices: [String; 3],
}

/// The host's end of the rows: where its window keeps [`Shared`] and what it
/// does with a change.
pub struct Host<V> {
    pub shared: fn(&V) -> &Shared,
    pub change: fn(&mut V, Update, &mut Context<V>),
}

impl<V> Clone for Host<V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<V> Copy for Host<V> {}

/// The rows: a note that they are shared, the default model and the device.
/// Exactly three items, in that order.
pub fn items<V: 'static>(
    this: &gpui::WeakEntity<V>,
    host: Host<V>,
    labels: Labels,
) -> Vec<SettingItem> {
    let Labels {
        shared_note,
        not_responding,
        model_title,
        model_hint,
        device_title,
        device_hint,
        models,
        devices,
    } = labels;
    let note = kit::element_item(this, move |this, _, cx| {
        use gpui::{IntoElement as _, ParentElement as _, Styled as _, div};
        use gpui_component::ActiveTheme as _;
        let problem = ((host.shared)(this).problem == Some(Failure::NotResponding))
            .then(|| not_responding.clone());
        div()
            .text_color(cx.theme().muted_foreground)
            .child(shared_note.clone())
            .children(problem.map(|text| div().text_color(cx.theme().warning).child(text)))
            .into_any_element()
    });
    let model = row(
        this,
        host,
        model_title,
        model_hint,
        models
            .into_iter()
            .map(|(model, label)| (model.code(), label))
            .collect(),
        |settings| settings.model.code(),
        |code| {
            ModelId::from_code(code).map(|model| Update {
                model: Some(model),
                device: None,
            })
        },
    );
    let device = row(
        this,
        host,
        device_title,
        device_hint,
        [DeviceChoice::Cpu, DeviceChoice::Auto, DeviceChoice::Gpu]
            .into_iter()
            .map(|choice| choice.code())
            .zip(devices)
            .collect(),
        |settings| settings.device.code(),
        |code| {
            DeviceChoice::from_code(code).map(|device| Update {
                model: None,
                device: Some(device),
            })
        },
    );
    vec![note, model, device]
}

fn row<V: 'static>(
    this: &gpui::WeakEntity<V>,
    host: Host<V>,
    title: String,
    hint: String,
    options: Vec<(&'static str, String)>,
    code: fn(&Settings) -> &'static str,
    update: fn(&str) -> Option<Update>,
) -> SettingItem {
    let options = options
        .into_iter()
        .map(|(code, label)| (SharedString::from(code), SharedString::from(label)))
        .collect();
    let read = {
        let this = this.clone();
        move |cx: &App| {
            let shown = this
                .read_with(cx, |this, _| (host.shared)(this).value().map(|s| code(&s)))
                .ok()
                .flatten();
            SharedString::from(shown.unwrap_or_default())
        }
    };
    let write = {
        let this = this.clone();
        move |chosen: SharedString, cx: &mut App| {
            let Some(update) = update(&chosen) else {
                return;
            };
            let _ = this.update(cx, |this, cx| (host.change)(this, update, cx));
        }
    };
    kit::choice_item(title, hint, options, read, write)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu() -> Settings {
        Settings {
            device: DeviceChoice::Gpu,
            ..Settings::default()
        }
    }

    fn device(device: DeviceChoice) -> Update {
        Update {
            model: None,
            device: Some(device),
        }
    }

    #[test]
    fn an_unset_shared_server_is_told_apart_from_one_not_allowed_here() {
        let url = "https://translate.example/v1";
        let read = |url: &str, model: &str| {
            let mut state = ServerState::default();
            state.server.url = url.into();
            state.server.model = model.into();
            ServerView::Read(state)
        };
        let not_set = Some("translation_server_shared_not_set");
        let not_allowed = Some("translation_server_not_allowed");
        assert_eq!(server_unready(&read("", ""), url), not_set);
        assert_eq!(server_unready(&read(url, ""), url), not_set);
        assert_eq!(server_unready(&read(url, "m"), ""), not_allowed);
        assert_eq!(
            server_unready(&read(url, "m"), "https://other.example"),
            not_allowed
        );
        // One destination written two ways, as the daemon compares them.
        assert_eq!(
            server_unready(&read(url, "m"), "HTTPS://Translate.example:443/v1"),
            None
        );
        assert_eq!(server_unready(&ServerView::Reading, ""), None);
    }

    #[test]
    fn the_plain_file_and_leaving_an_unread_key_are_asked_about() {
        use CredentialBackendKind::{LocalFile, System};
        let mut state = ServerState {
            store: Some(System),
            key: KeyStatus::ForCurrentUrl,
            ..ServerState::default()
        };
        let mut choice = StoreChoice::default();
        assert_eq!(choice.choose(Some(&state), System), None);
        assert_eq!(choice.choose(Some(&state), LocalFile), None);
        assert!(choice.asking().is_some_and(|asked| !asked.leave));
        assert_eq!(choice.answer(false), None);
        assert_eq!(choice.answer(true), None);

        state.store = Some(LocalFile);
        assert!(
            choice
                .choose(Some(&state), System)
                .is_some_and(|chosen| !chosen.leave)
        );
        state.key = KeyStatus::Unavailable;
        assert_eq!(choice.choose(Some(&state), System), None);
        assert!(choice.answer(true).is_some_and(|chosen| chosen.leave));
    }

    #[test]
    fn the_device_status_names_what_runs_and_a_fallback() {
        use DeviceStatus::*;
        let cpu = |fell_back| Some((Device::Cpu, fell_back));
        assert_eq!(DeviceStatus::of(true, None), NotLoaded);
        assert_eq!(DeviceStatus::of(false, cpu(false)), Cpu);
        assert_eq!(DeviceStatus::of(true, Some((Device::Gpu, false))), Gpu);
        assert_eq!(DeviceStatus::of(false, Some((Device::Gpu, false))), Gpu);
        // A GPU was asked for and failed: the CPU runs and it is said.
        assert_eq!(DeviceStatus::of(true, cpu(true)), FellBack);
        // Chosen while the CPU runs, not tried yet: no fallback is claimed.
        assert_eq!(DeviceStatus::of(true, cpu(false)), GpuNext);
        // "Auto" on the CPU is ordinary, with or without a failed GPU.
        assert_eq!(DeviceStatus::of(false, cpu(true)), Cpu);
    }

    #[test]
    fn requests_asked_while_one_is_on_its_way_are_sent_after_it_as_one() {
        let mut shared = Shared::default();
        assert_eq!(shared.submit(Update::default()), Some(Update::default()));
        // Nothing is sent until the answer: the daemon would see them in the
        // order the threads happen to run.
        assert_eq!(shared.submit(device(DeviceChoice::Auto)), None);
        let model = Update {
            model: Some(ModelId::Plamo2b),
            device: None,
        };
        assert_eq!(shared.submit(model), None);
        assert_eq!(shared.submit(device(DeviceChoice::Gpu)), None);
        assert!(!shared.idle());
        let next = Update {
            model: Some(ModelId::Plamo2b),
            device: Some(DeviceChoice::Gpu),
        };
        assert_eq!(
            shared.settle(Ok(Settings::default())),
            (Some(Settings::default()), Some(next))
        );
        assert!(!shared.idle());
        assert_eq!(shared.settle(Ok(gpu())), (Some(gpu()), None));
        assert!(shared.idle());
    }

    #[test]
    fn a_failed_last_request_keeps_the_answer_before_it() {
        let mut shared = Shared::default();
        shared.submit(device(DeviceChoice::Gpu));
        shared.submit(device(DeviceChoice::Auto));
        assert_eq!(
            shared.settle(Ok(gpu())),
            (Some(gpu()), Some(device(DeviceChoice::Auto)))
        );
        assert_eq!(shared.settle(Err(Error::Unavailable)), (None, None));
        assert_eq!(shared.value(), Some(gpu()));
        assert!(shared.idle());
    }

    #[test]
    fn a_refused_server_is_said_until_it_is_read_again() {
        let shared = Shared::default();
        let mut server = ServerView::default();
        server.answered(Ok(ServerState::default()));
        server.answered(Err(Error::Incompatible));
        assert!(incompatible(true, &shared, &server));
        assert!(!incompatible(false, &shared, &server));
        server.answered(Err(Error::Unavailable));
        assert!(incompatible(true, &shared, &server));
        server.answered(Ok(ServerState::default()));
        assert!(!incompatible(true, &shared, &server));
    }

    #[test]
    fn a_key_refused_for_an_unknown_store_is_not_called_a_change() {
        let refused = |server: &ServerView| server.key_save_revision(str::to_owned, "save");
        let why = |cause: &str| Err(format!("save\n{cause}"));
        let mut server = ServerView::default();
        assert_eq!(refused(&server), why("translation_server_failure_reading"));
        server.answered(Err(Error::Engine("os error 21".into())));
        assert_eq!(
            refused(&server),
            why(
                "translation_server_failure_service\ntranslation_server_failure_detail: os error 21"
            )
        );
        server.answered(Err(Error::NotResponding));
        assert_eq!(refused(&server), why("translation_error_not_responding"));
        server.answered(Err(Error::Incompatible));
        assert_eq!(refused(&server), why("translation_error_incompatible"));
        // A daemon of an earlier version does not say where the key is kept.
        server.answered(Ok(ServerState::default()));
        assert_eq!(
            refused(&server),
            why("translation_server_key_store_old_service")
        );
        server.answered(Ok(ServerState {
            store: Some(CredentialBackendKind::System),
            ..ServerState::default()
        }));
        assert_eq!(refused(&server), Ok(0));
    }

    #[test]
    fn the_shared_server_cannot_turn_the_sentence_around() {
        let mut state = ServerState::default();
        assert_eq!(shown_server(&state), None);
        state.server.url = "http://127.0.0.1/\u{202e}abc".into();
        state.server.model = "m\u{2067}123".into();
        assert_eq!(
            shown_server(&state),
            Some(["http://127.0.0.1/\u{200b}abc".into(), "m\u{200b}123".into()])
        );
    }
}

#[cfg(all(test, unix))]
mod daemon_tests {
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use cayenchat_translate::daemon::{Client, DeviceChoice, Settings, Update, serve};
    use cayenchat_translate::{ModelId, Translator, openai};
    use gpui::{AppContext as _, Context, TestAppContext};

    use super::{Shared, ask};

    /// One product's settings window.
    #[derive(Default)]
    struct Window {
        shared: Shared,
    }

    fn change(window: &mut Window, client: &Arc<Client>, update: Update, cx: &mut Context<Window>) {
        ask(
            window,
            client.clone(),
            update,
            |window| &mut window.shared,
            |_, _, _| {},
            cx,
        );
    }

    /// Waits for every request of `window` to be answered.
    fn settled(window: &gpui::Entity<Window>, cx: &mut TestAppContext) -> Option<Settings> {
        for _ in 0..4000 {
            cx.run_until_parked();
            if window.read_with(cx, |window, _| window.shared.idle()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        window.read_with(cx, |window, _| window.shared.value())
    }

    #[gpui::test]
    fn items_changed_one_after_another_in_two_windows_all_stay(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let directory = tempfile::tempdir().unwrap();
        let endpoint = directory.path().join("daemon.sock");
        let models = directory.path().join("models");
        let (at, kept) = (endpoint.clone(), models.clone());
        let translator =
            Translator::external(|_| Ok(openai::OpenAiBackend::new("", String::new(), None)));
        let (started, result) = mpsc::channel();
        std::thread::spawn(move || {
            let result = serve(
                &at,
                translator,
                &kept,
                Duration::from_secs(60),
                // No key is saved, so no store is opened.
                Arc::new(cayenchat_storage::CredentialStore::open),
            );
            let _ = started.send(result);
        });
        // Wait until the socket is actually listening before asking the
        // client to connect. The client has no daemon program to start, and
        // probing it before serve acquires the endpoint lock can count as a
        // failed daemon start.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match std::os::unix::net::UnixStream::connect(&endpoint) {
                Ok(stream) => {
                    drop(stream);
                    break;
                }
                Err(_) => {
                    match result.try_recv() {
                        Ok(Err(error)) => panic!("the daemon failed to start: {error}"),
                        Ok(Ok(())) => panic!("the daemon stopped before listening"),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            panic!("the daemon thread ended before listening")
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                    assert!(Instant::now() < deadline, "the daemon did not listen");
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let client = Arc::new(Client::new(&endpoint, "cayenslated-not-there", &models));
        let (first, second) = (cx.new(|_| Window::default()), cx.new(|_| Window::default()));
        // Another product changes the device while this one holds the older
        // view of the model.
        first.update(cx, |window, cx| {
            change(window, &client, Update::default(), cx)
        });
        assert_eq!(settled(&first, cx), Some(Settings::default()));
        second.update(cx, |window, cx| {
            let device = Some(DeviceChoice::Auto);
            change(
                window,
                &client,
                Update {
                    model: None,
                    device,
                },
                cx,
            )
        });
        first.update(cx, |window, cx| {
            let model = Some(ModelId::Plamo2b);
            change(
                window,
                &client,
                Update {
                    model,
                    device: None,
                },
                cx,
            )
        });
        let expected = Settings {
            model: ModelId::Plamo2b,
            device: DeviceChoice::Auto,
        };
        // Both are done; each window reads what the daemon holds now.
        settled(&second, cx);
        for window in [&first, &second] {
            window.update(cx, |window, cx| {
                change(window, &client, Update::default(), cx)
            });
            assert_eq!(settled(window, cx), Some(expected));
        }
    }
}
