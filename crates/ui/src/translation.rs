// SPDX-License-Identifier: GPL-3.0-only
//! Translating a received message on request (#1162, experimental).
//!
//! [`Translations`] is the window's whole state for it and knows nothing of
//! GPUI: which message has a translation, whether it is running, shown or
//! failed. A translation belongs to its message (the conversation and the
//! message's sequence, which is never reused) and lives only while the window
//! does; it is never written to the log, sent, or searched.
//!
//! What starts, stops and replaces a request is decided here, by the message
//! it belongs to. A request that comes back is applied only to the entry that
//! still waits for that very request (its [`CancelToken`]), so a result of a
//! translation that was cancelled, pressed again or removed is dropped.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use cayenchat_app::Selection;
use cayenchat_model::{ConversationId, display};
use cayenchat_storage::{
    Experimental, Secret, SecretKey, TranslationBackend, TranslationDevice, TranslationModel,
    TranslationTarget,
};
#[cfg(not(test))]
use cayenchat_translate::model::ModelStore;
use cayenchat_translate::{
    CancelToken, Device, Error, Language, ModelId, Request, Translator, openai,
};
use gpui::{prelude::*, *};

use crate::ChatWindow;
use crate::copy_helper;
use crate::localization::Key as TextKey;
use crate::theme::Theme;
use crate::tooltip::TextTooltip;
use crate::translate_daemon;

/// The group of a message row: its button shows while the row is hovered.
pub(crate) const ROW_GROUP: &str = "message-row";

/// The width reserved at the right end of a row for the button.
const BUTTON_WIDTH: f32 = 30.;

/// How far the log's scrollbar strip reaches into a row's right end: the
/// strip is `TRACK_WIDTH` wide and the frame's side padding is `FRAME_X`
/// (#1172 moves the strip to the pane's edge, so only the difference is left).
/// The button stays this far from the row's right end, clear of the strip.
const SCROLLBAR_OVERLAP: f32 = crate::scrollbar::TRACK_WIDTH - crate::channel_look::FRAME_X;

/// Translations kept at once. A bounded log drops old messages; this bounds
/// what is kept for them.
pub(crate) const MAX_ENTRIES: usize = 200;

/// The message a translation belongs to.
pub(crate) type Key = (ConversationId, u64);

/// Why there is no translation, in the terms the window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Too many translations are waiting.
    Busy,
    /// The message is too long to translate.
    TooLong,
    /// The model file is missing.
    NoModel,
    /// This build has no engine.
    Unavailable,
    /// Loading the model or generating failed.
    Engine,
    /// The model file does not match its official SHA-256 (#1205).
    ModelDamaged,
    /// The external server is not set up, cannot be reached, refused the
    /// request or answered for another model (#1390).
    Server,
}

impl Failure {
    pub(crate) fn of(error: &Error) -> Option<Self> {
        match error {
            Error::Cancelled => None,
            Error::Busy => Some(Self::Busy),
            Error::BadInput => Some(Self::TooLong),
            Error::NoModel => Some(Self::NoModel),
            Error::Unavailable => Some(Self::Unavailable),
            Error::Engine(_) => Some(Self::Engine),
            Error::GpuContextInit(_) => Some(Self::Engine),
            Error::ModelMismatch | Error::Server => Some(Self::Server),
            Error::ModelDamaged => Some(Self::ModelDamaged),
        }
    }

    /// The localization key of the text shown in the row.
    pub(crate) fn text_key(self) -> TextKey {
        match self {
            Self::Busy => TextKey::TranslationErrorBusy,
            Self::TooLong => TextKey::TranslationErrorTooLong,
            Self::NoModel => TextKey::TranslationErrorNoModel,
            Self::Unavailable => TextKey::TranslationErrorUnavailable,
            Self::Engine => TextKey::TranslationErrorEngine,
            Self::ModelDamaged => TextKey::TranslationErrorModelDamaged,
            Self::Server => TextKey::TranslationErrorServer,
        }
    }
}

/// The external server the settings name (#1390). The API key is not here:
/// it is read from the credential store when a translator is made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Server {
    pub(crate) url: String,
    pub(crate) model: String,
    usable: bool,
    /// The address the saved API key was saved for, if one is saved.
    key_url: Option<String>,
}

/// The address the saved API key of the settings is for, `None` without a
/// saved key.
pub(crate) fn key_url(settings: &Experimental) -> Option<String> {
    settings
        .translation_server_key_saved
        .then(|| settings.translation_server_key_url.trim().to_owned())
}

impl Server {
    /// The server of the settings, `None` while the local model translates.
    pub(crate) fn of(settings: &Experimental) -> Option<Self> {
        (settings.translation_backend == TranslationBackend::External).then(|| {
            let url = settings.translation_server_url.trim().to_owned();
            let model = settings.translation_server_model.trim().to_owned();
            let usable = !model.is_empty() && openai::check_server_url(&url).is_ok();
            Self {
                url,
                model,
                usable,
                key_url: key_url(settings),
            }
        })
    }

    /// Whether it can be asked: an address the backend accepts and a model.
    pub(crate) fn is_set_up(&self) -> bool {
        self.usable
    }

    /// Whether the saved key goes to it: only to the address it was saved
    /// for, never to one the address was changed to afterwards.
    fn sends_key(&self) -> bool {
        self.key_url.as_deref() == Some(self.url.as_str())
    }
}

enum State {
    Pending(CancelToken),
    Done(String),
    Failed(Failure),
}

struct Entry {
    state: State,
    /// Done translations toggle; the others are always shown.
    shown: bool,
}

/// What a row shows under its message.
pub(crate) enum View<'a> {
    Pending,
    Text(&'a str),
    Failed(Failure),
}

/// What pressing the button did.
#[derive(Debug)]
pub(crate) enum Pressed {
    /// Translate: the caller submits the request with this token.
    Start(CancelToken),
    /// A running translation was cancelled and removed.
    Cancelled,
    /// A finished translation was shown or hidden.
    Toggled,
}

/// What a translation is for. Each use has its model in the settings (#1189).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    /// Received messages (and what no setting of its own covers).
    Received,
    /// "Translate and send".
    Send,
    /// The translation window.
    Panel,
}

/// The model of the settings file as the translation crate names it.
pub(crate) fn model_id(model: TranslationModel) -> ModelId {
    match model {
        TranslationModel::Plamo0_8b => ModelId::Plamo0_8b,
        TranslationModel::Plamo2b => ModelId::Plamo2b,
        TranslationModel::Plamo8b => ModelId::Plamo8b,
        TranslationModel::Plamo31b => ModelId::Plamo31b,
    }
}

/// The model of the translation crate as the settings file names it.
pub(crate) fn model_setting(model: ModelId) -> TranslationModel {
    match model {
        ModelId::Plamo0_8b => TranslationModel::Plamo0_8b,
        ModelId::Plamo2b => TranslationModel::Plamo2b,
        ModelId::Plamo8b => TranslationModel::Plamo8b,
        ModelId::Plamo31b => TranslationModel::Plamo31b,
    }
}

/// The models whose file is there (name and size only, cheap enough for the
/// UI thread).
#[cfg(not(test))]
pub(crate) fn models_on_disk() -> HashSet<ModelId> {
    let Ok(directory) = cayenchat_storage::translation_model_directory() else {
        return HashSet::new();
    };
    ModelId::ALL
        .into_iter()
        .filter(|&model| ModelStore::for_model(&directory, model).is_installed())
        .collect()
}

/// Whether a partial file of `model` is there.
#[cfg(not(test))]
pub(crate) fn partial_model_on_disk(model: ModelId) -> bool {
    cayenchat_storage::translation_model_directory()
        .is_ok_and(|directory| ModelStore::for_model(directory, model).partial_bytes() > 0)
}

#[cfg(test)]
thread_local! {
    static TEST_MODELS: std::cell::RefCell<HashSet<ModelId>> = Default::default();
    static TEST_PARTIALS: std::cell::RefCell<HashSet<ModelId>> = Default::default();
}

/// The partial files "on disk" for the running test.
#[cfg(test)]
pub(crate) fn partial_model_on_disk(model: ModelId) -> bool {
    TEST_PARTIALS.with_borrow(|models| models.contains(&model))
}

/// Puts the partial file of `model` there, or takes it away, for the running
/// test.
#[cfg(test)]
pub(crate) fn put_test_partial(model: ModelId, there: bool) {
    TEST_PARTIALS.with_borrow_mut(|models| {
        if there {
            models.insert(model);
        } else {
            models.remove(&model);
        }
    });
}

/// A test never looks at the user's models: these are the ones "on disk" for
/// the running test.
#[cfg(test)]
pub(crate) fn models_on_disk() -> HashSet<ModelId> {
    TEST_MODELS.with_borrow(Clone::clone)
}

/// Puts the file of `model` there, or takes it away, for the running test.
#[cfg(test)]
pub(crate) fn put_test_model(model: ModelId, there: bool) {
    TEST_MODELS.with_borrow_mut(|models| {
        if there {
            models.insert(model);
        } else {
            models.remove(&model);
        }
    });
}

/// The short name of a model: its size.
pub(crate) fn model_key(model: ModelId) -> TextKey {
    match model {
        ModelId::Plamo0_8b => TextKey::TranslationModelName08b,
        ModelId::Plamo2b => TextKey::TranslationModelName2b,
        ModelId::Plamo8b => TextKey::TranslationModelName8b,
        ModelId::Plamo31b => TextKey::TranslationModelName31b,
    }
}

pub(crate) struct Translations {
    enabled: bool,
    /// The model files that are there. Whether this install has the daemon is
    /// not part of it ([`translate_daemon::available`]).
    installed: HashSet<ModelId>,
    /// The model of received messages, and of the uses that name none.
    model: ModelId,
    send_model: Option<ModelId>,
    panel_model: Option<ModelId>,
    target: Language,
    /// The languages "translate and send" opens with (#1167): what the user
    /// writes in, and what it is translated into.
    send_from: Language,
    send_into: Language,
    /// The external server every use translates with instead of the local
    /// model (#1390).
    server: Option<Server>,
    /// Where the local model runs (#1468). Applied to the one translator,
    /// whether it exists yet or not, so every use follows it.
    device: TranslationDevice,
    translator: Option<Arc<Translator>>,
    /// The longest the translation window's update effects take (#1188).
    animation_ms: u32,
    entries: HashMap<Key, Entry>,
    /// Oldest first, for the bound.
    order: VecDeque<Key>,
}

impl Translations {
    pub(crate) fn new() -> Self {
        Self {
            enabled: false,
            installed: HashSet::new(),
            model: ModelId::default(),
            send_model: None,
            panel_model: None,
            target: Language::Japanese,
            send_from: Language::Japanese,
            send_into: Language::English,
            server: None,
            device: TranslationDevice::default(),
            translator: None,
            animation_ms: cayenchat_storage::TRANSLATE_ANIMATION_DEFAULT_MS,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub(crate) fn animation_ms(&self) -> u32 {
        self.animation_ms
    }

    pub(crate) fn set_animation_ms(&mut self, ms: u32) {
        self.animation_ms = ms;
    }

    /// Whether the experimental translation is switched on, whether or not
    /// the model is there (the translation window is offered then, and says
    /// what is missing).
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Whether the button and the menu item of a received message are
    /// offered: the switch is on and the model of received messages is there.
    pub(crate) fn ready(&self) -> bool {
        self.usable(self.model)
    }

    /// Whether `model` can translate now: the switch is on and the model is
    /// there (and this build can run it, see `refresh_translation_model`).
    /// With an external server, whatever the model: the switch is on and the
    /// server is set up.
    pub(crate) fn usable(&self, model: ModelId) -> bool {
        self.enabled
            && match &self.server {
                Some(server) => server.is_set_up(),
                None => self.installed.contains(&model),
            }
    }

    /// The external server, when one translates instead of the local model.
    pub(crate) fn server(&self) -> Option<&Server> {
        self.server.as_ref()
    }

    /// Applies the backend of the settings. A change ends what the old one
    /// runs or queues (its requests answer `Cancelled`) and the next request
    /// makes a translator for the new one. Returns whether it changed.
    pub(crate) fn set_server(&mut self, server: Option<Server>) -> bool {
        if self.server == server {
            return false;
        }
        self.server = server;
        self.translator = None;
        true
    }

    /// Applies the device of the settings (#1468): to the translator that
    /// exists, which takes it with its next request, and to the one made
    /// later. Nothing that runs is cancelled.
    pub(crate) fn set_device(&mut self, device: TranslationDevice) {
        // Applying other settings again must not make the worker forget that
        // the GPU failed (the model would load again to try it): only a
        // change of the choice does. "Auto" and "GPU" ask for the same device,
        // so the daemon, which remembers the failure, is told to try again
        // ([`Translator::retry_gpu`]).
        if self.device == device {
            return;
        }
        self.device = device;
        if let Some(translator) = &self.translator {
            translator.set_device(engine_device(device));
            translator.retry_gpu();
        }
    }

    /// What the settings show about where the local model runs.
    pub(crate) fn device_status(&self) -> DeviceStatus {
        let Some(translator) = &self.translator else {
            return DeviceStatus::NotLoaded;
        };
        let in_use = translator.device_in_use();
        let fell_back = in_use.is_some_and(|(_, fell_back)| fell_back);
        DeviceStatus::of(self.device, in_use.map(|(device, _)| device), fell_back)
    }

    /// The API key of the server was saved (for the address `key_url`) or
    /// deleted (`None`): the next request reads it again. What runs with the
    /// old key is cancelled.
    pub(crate) fn key_changed(&mut self, key_url: Option<String>) {
        if let Some(server) = &mut self.server {
            server.key_url = key_url;
            self.translator = None;
        }
    }

    /// Whether the file of `model` is there.
    pub(crate) fn is_installed(&self, model: ModelId) -> bool {
        self.installed.contains(&model)
    }

    /// The model the settings name for `purpose`.
    pub(crate) fn model_for(&self, purpose: Use) -> ModelId {
        match purpose {
            Use::Received => self.model,
            Use::Send => self.send_model.unwrap_or(self.model),
            Use::Panel => self.panel_model.unwrap_or(self.model),
        }
    }

    pub(crate) fn set_models(
        &mut self,
        model: ModelId,
        send: Option<ModelId>,
        panel: Option<ModelId>,
    ) {
        self.model = model;
        self.send_model = send;
        self.panel_model = panel;
    }

    /// The switch on and every model there, as a headless test cannot set up.
    #[cfg(test)]
    pub(crate) fn force_ready(&mut self) {
        self.enabled = true;
        self.installed = ModelId::ALL.into_iter().collect();
    }

    pub(crate) fn target(&self) -> Language {
        self.target
    }

    pub(crate) fn set_target(&mut self, target: Language) {
        self.target = target;
    }

    /// The languages the "translate and send" dialog opens with.
    pub(crate) fn send_languages(&self) -> (Language, Language) {
        (self.send_from, self.send_into)
    }

    pub(crate) fn set_send_languages(&mut self, from: Language, into: Language) {
        self.send_from = from;
        self.send_into = into;
    }

    /// The model files that are there, without the release of the loaded
    /// model that losing one causes.
    #[cfg(test)]
    pub(crate) fn force_installed(&mut self, installed: HashSet<ModelId>) {
        self.installed = installed;
    }

    /// Whether a translator (and with it a loaded model) exists.
    #[cfg(test)]
    pub(crate) fn has_translator(&self) -> bool {
        self.translator.is_some()
    }

    /// Answers with `translator` instead of loading the model.
    #[cfg(test)]
    pub(crate) fn use_translator(&mut self, translator: Translator) {
        translator.set_device(engine_device(self.device));
        self.translator = Some(Arc::new(translator));
    }

    /// Applies the switch. Turning it off cancels everything, forgets the
    /// translations and releases the model. Returns the messages whose rows
    /// changed.
    pub(crate) fn set_enabled(&mut self, enabled: bool) -> Vec<Key> {
        if self.enabled == enabled {
            return Vec::new();
        }
        self.enabled = enabled;
        if enabled {
            return Vec::new();
        }
        self.clear()
    }

    /// Notes which model files are there. Losing a model ends the requests
    /// that wait for it or run with it, whoever made them, and releases it
    /// if loaded (a deleted file must not stay in use); requests for the
    /// other models and the translations already shown stay. Their rows
    /// settle when the cancelled requests answer. Returns the lost models.
    pub(crate) fn set_installed(&mut self, installed: HashSet<ModelId>) -> Vec<ModelId> {
        let lost: Vec<ModelId> = ModelId::ALL
            .into_iter()
            .filter(|model| self.installed.contains(model) && !installed.contains(model))
            .collect();
        self.installed = installed;
        for &model in &lost {
            self.release_then(model, |_| {});
        }
        lost
    }

    /// The model of `model`'s file is about to go: stops what uses it before
    /// the file is removed.
    /// `done` is called once the daemon has let go of the model, which it may
    /// hold for any client, or at once when there is nothing to wait for
    /// (#1201), with false when it could not be made to
    /// ([`translate_daemon::release`]).
    pub(crate) fn release_then(&self, model: ModelId, done: impl FnOnce(bool) + Send + 'static) {
        if let Some(translator) = &self.translator {
            translator.release(model);
        }
        translate_daemon::release(model, done);
    }

    fn clear(&mut self) -> Vec<Key> {
        // Dropping the translator tells what still waits in it and ends the
        // thread, which frees the model once the running request stops.
        self.translator = None;
        self.order.clear();
        let mut changed = Vec::new();
        for (key, entry) in self.entries.drain() {
            if let State::Pending(token) = &entry.state {
                token.cancel();
            }
            changed.push(key);
        }
        changed
    }

    /// The translator, made on first use by `make` for the backend of the
    /// settings (`None` is the local model). The one translator serves every
    /// use (received messages, translate and send, the translation window
    /// and with it the copy helper, and `cayenslate`), so a model two uses
    /// share is loaded once and there is one queue.
    pub(crate) fn translator(
        &mut self,
        make: impl FnOnce(Option<&Server>) -> Option<Translator>,
    ) -> Option<Arc<Translator>> {
        if self.translator.is_none() {
            let translator = make(self.server.as_ref())?;
            translator.set_device(engine_device(self.device));
            // The choice may have changed while there was no translator, or
            // the app restarted, with the daemon still running.
            translator.retry_gpu();
            self.translator = Some(Arc::new(translator));
        }
        self.translator.clone()
    }

    /// What the row of `key` shows, if anything.
    pub(crate) fn view(&self, key: Key) -> Option<View<'_>> {
        let entry = self.entries.get(&key)?;
        match &entry.state {
            State::Pending(_) => Some(View::Pending),
            State::Done(_) if !entry.shown => None,
            State::Done(text) => Some(View::Text(text)),
            State::Failed(failure) => Some(View::Failed(*failure)),
        }
    }

    /// The button or menu item of the message `key`. The messages whose rows
    /// changed (the entry, and the oldest one when the bound was reached) are
    /// added to `changed`.
    pub(crate) fn press(&mut self, key: Key, changed: &mut Vec<Key>) -> Pressed {
        changed.push(key);
        match self.entries.get_mut(&key).map(|entry| &mut entry.state) {
            Some(State::Pending(token)) => {
                token.cancel();
                self.forget(key);
                Pressed::Cancelled
            }
            Some(State::Done(_)) => {
                let entry = self.entries.get_mut(&key).expect("looked up above");
                entry.shown = !entry.shown;
                Pressed::Toggled
            }
            // A failure is retried.
            Some(State::Failed(_)) => Pressed::Start(self.start(key)),
            None => {
                while self.entries.len() >= MAX_ENTRIES {
                    let Some(oldest) = self.order.front().copied() else {
                        break;
                    };
                    self.remove(oldest);
                    changed.push(oldest);
                }
                Pressed::Start(self.start(key))
            }
        }
    }

    fn start(&mut self, key: Key) -> CancelToken {
        let token = CancelToken::new();
        let entry = Entry {
            state: State::Pending(token.clone()),
            shown: true,
        };
        if self.entries.insert(key, entry).is_none() {
            self.order.push_back(key);
        }
        token
    }

    fn forget(&mut self, key: Key) {
        self.entries.remove(&key);
        self.order.retain(|kept| *kept != key);
    }

    /// Removes the translation of `key` (the × of the row), cancelling it if
    /// it runs. Returns whether there was one.
    pub(crate) fn remove(&mut self, key: Key) -> bool {
        let Some(entry) = self.entries.get(&key) else {
            return false;
        };
        if let State::Pending(token) = &entry.state {
            token.cancel();
        }
        self.forget(key);
        true
    }

    /// Applies the result of the request made with `token`. Only the entry
    /// that still waits for that request takes it; anything else (cancelled,
    /// pressed again, removed) is dropped. Returns whether the row changed.
    pub(crate) fn finish(
        &mut self,
        key: Key,
        token: &CancelToken,
        result: Result<String, Error>,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        let State::Pending(waiting) = &entry.state else {
            return false;
        };
        if !waiting.same(token) {
            return false;
        }
        match result {
            Ok(text) => {
                entry.state = State::Done(text);
                entry.shown = true;
            }
            Err(error) => match Failure::of(&error) {
                Some(failure) => entry.state = State::Failed(failure),
                None => self.forget(key),
            },
        }
        true
    }

    /// Ends the translations of conversations that are gone. Returns nothing
    /// to redraw: their rows are gone with them.
    pub(crate) fn forget_conversations(&mut self, removed: &[ConversationId]) {
        let keys: Vec<Key> = self
            .entries
            .keys()
            .filter(|(id, _)| removed.contains(id))
            .copied()
            .collect();
        for key in keys {
            self.remove(key);
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The engine's device for a choice of the settings: both GPU choices ask for
/// a GPU, which the worker replaces by the CPU when none can be used (D120).
pub(crate) fn engine_device(choice: TranslationDevice) -> Device {
    match choice {
        TranslationDevice::Cpu => Device::Cpu,
        TranslationDevice::Auto | TranslationDevice::Gpu => Device::Gpu,
    }
}

/// Where the local model runs, for the settings (#1468): the choice and the
/// device the loaded model actually uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceStatus {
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
    /// `fell_back`: the worker saw the GPU load fail (not merely a CPU run).
    /// With "auto", running on the CPU is ordinary and never a fallback.
    fn of(choice: TranslationDevice, running: Option<Device>, fell_back: bool) -> Self {
        match running {
            None => Self::NotLoaded,
            Some(Device::Gpu) => Self::Gpu,
            Some(Device::Cpu) if choice != TranslationDevice::Gpu => Self::Cpu,
            Some(Device::Cpu) if fell_back => Self::FellBack,
            Some(Device::Cpu) => Self::GpuNext,
        }
    }
}

/// The longest translation drawn, in characters (the text is cut by the
/// display gate, [`display::shown_line`]).
const SHOWN_LIMIT: usize = 1000;

/// What the credential store holds for the API key saved for `url`: the
/// address and the key, so the key cannot be taken for another address,
/// whatever the settings file says.
pub(crate) fn bind_key(url: &str, key: &str) -> Secret {
    Secret::new(format!("{url}\n{key}"))
}

/// The key in `secret` if it was saved for `url`.
fn key_for<'a>(secret: &'a Secret, url: &str) -> Option<&'a str> {
    let (saved_for, key) = secret.expose().split_once('\n')?;
    (saved_for == url && !key.is_empty()).then_some(key)
}

/// The translator of the backend the settings choose, for the app and
/// `cayenslate` alike: `server`, or the shared daemon (D125) with the model
/// files of this user. `None` without the daemon. `read_key` reads the saved
/// API key of the server.
pub(crate) fn backend_translator(
    server: Option<&Server>,
    read_key: impl Fn(&CancelToken) -> Result<Option<Secret>, Error> + Send + 'static,
) -> Option<Translator> {
    match server {
        Some(server) => Some(server_translator(server, read_key)),
        None => translate_daemon::translator(),
    }
}

/// Reads the saved API key through the app's store thread (D087).
fn app_key_reader(cx: &App) -> impl Fn(&CancelToken) -> Result<Option<Secret>, Error> + use<> {
    let reader = crate::secrets::Reader::new(cx);
    move |cancel| {
        let mut reading = reader.get(SecretKey::TranslationServerKey);
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            match reading.try_recv() {
                Ok(Some(Ok(secret))) => return Ok(secret),
                // The read failed, or the store thread is gone.
                Ok(Some(Err(_))) | Err(_) => return Err(Error::Server),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

/// A translator for `server`. Without a key saved for its address, nothing
/// is read from the store. With one, the key is read each time the worker
/// connects, so a failed read is tried again with the next request, and it is
/// sent only if it was saved for this address.
fn server_translator(
    server: &Server,
    read_key: impl Fn(&CancelToken) -> Result<Option<Secret>, Error> + Send + 'static,
) -> Translator {
    let sends_key = server.sends_key();
    let Server { url, model, .. } = server.clone();
    if !sends_key {
        return Translator::external(move |_| {
            Ok(openai::OpenAiBackend::new(&url, model.clone(), None))
        });
    }
    Translator::external(move |cancel| {
        let secret = read_key(cancel)?;
        let key = secret
            .as_ref()
            .and_then(|secret| key_for(secret, &url))
            .map(str::to_owned);
        Ok(openai::OpenAiBackend::new(&url, model.clone(), key))
    })
}

impl ChatWindow {
    /// The shared translator of every use, for the backend of the settings.
    pub(crate) fn shared_translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>> {
        let mut changes = None;
        let translator = self.translation.translator(|server| {
            let translator = backend_translator(server, app_key_reader(cx))?;
            // Whatever the use that loads, drops or falls back the model, the
            // settings window shows it: one notice from the worker instead
            // of one redraw per use.
            let (sender, receiver) = futures_channel::mpsc::unbounded();
            translator.on_device_change(move || {
                let _ = sender.unbounded_send(());
            });
            changes = Some(receiver);
            Some(translator)
        });
        if let Some(mut changes) = changes {
            cx.spawn(async move |this, cx| {
                use futures_util::StreamExt as _;
                while changes.next().await.is_some() {
                    if this
                        .update(cx, |this, cx| this.refresh_settings(cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        translator
    }

    /// Applies the switch and the target of the saved settings, and notes
    /// whether the model file is there.
    pub(crate) fn apply_translation_settings(
        &mut self,
        settings: &Experimental,
        cx: &mut Context<Self>,
    ) {
        let changed = self.translation.set_enabled(settings.translation);
        let language = |target| match target {
            TranslationTarget::Japanese => Language::Japanese,
            TranslationTarget::English => Language::English,
        };
        self.translation
            .set_target(language(settings.translation_target));
        self.translation.set_send_languages(
            language(settings.translate_send_source),
            language(settings.translate_send_target),
        );
        self.translation.set_animation_ms(settings.animation_ms());
        self.translation.set_models(
            model_id(settings.translation_model),
            settings.translate_send_model.map(model_id),
            settings.translate_panel_model.map(model_id),
        );
        // A change of the backend ends what the old one runs; those requests
        // answer `Cancelled` and settle as they do for a removed model.
        self.translation.set_server(Server::of(settings));
        self.translation.set_device(settings.translation_device);
        let lost = self.refresh_translation_model();
        // The View menu offers the translation window only while it is on.
        self.refresh_menus(cx);
        self.sync_translate_ipc(cx);
        // Only while the translation is on: the helper hands text to the
        // door that is open only then.
        let key = copy_helper::effective_key(settings.copy_helper_key.as_deref());
        if !self.translation.enabled() || !settings.copy_helper {
            self.copy_helper = None;
        } else if self.copy_helper.as_ref().map(copy_helper::Helper::key) != Some(key) {
            // Not running, or waiting for another key: a new one.
            self.copy_helper = None;
            self.copy_helper = copy_helper::Helper::start(key);
        }
        self.close_unusable_translation_views(&lost, cx);
        self.redraw_translations(&changed, cx);
        // Whether rows offer translation may have changed too.
        self.redraw_channel_log(cx);
    }

    /// What is on screen for a translation that cannot run any more: the
    /// window goes with the switch, and what waits for a model that is gone
    /// (the model the window or the dialog itself uses, not the settings')
    /// stops.
    fn close_unusable_translation_views(&mut self, lost: &[ModelId], cx: &mut Context<Self>) {
        if !self.translation.enabled() {
            self.close_translate_panel(cx);
        } else if !lost.is_empty() {
            self.stop_translate_panel(lost, cx);
        }
        // Turned off or its model gone: the dialog's translation is too.
        let gone = self.translate_dialog.as_ref().is_some_and(|dialog| {
            !self.translation.usable(dialog.model()) || lost.contains(&dialog.model())
        });
        if gone {
            self.translate_dialog = None;
        }
    }

    /// The API key of the translation server was saved or deleted in the
    /// settings window, which saved `settings` with the note of it (and the
    /// address the key is for): the next request uses the new key.
    pub(crate) fn translation_key_changed(
        &mut self,
        settings: &Experimental,
        cx: &mut Context<Self>,
    ) {
        self.apply_translation_settings(settings, cx);
        self.translation.key_changed(key_url(settings));
    }

    /// A model file was downloaded or deleted in the settings window.
    pub(crate) fn translation_model_changed(&mut self, cx: &mut Context<Self>) {
        let lost = self.refresh_translation_model();
        self.close_unusable_translation_views(&lost, cx);
        // The buttons appear or go.
        self.redraw_channel_log(cx);
    }

    fn refresh_translation_model(&mut self) -> Vec<ModelId> {
        // Without the daemon no model counts as there.
        let installed = if translate_daemon::available() {
            models_on_disk()
        } else {
            HashSet::new()
        };
        self.translation.set_installed(installed)
    }

    /// Run once at startup: a model that is already there means the first
    /// setup is over, also for settings saved before that was recorded, so
    /// their off stays off even if the model is later lost without this app
    /// seeing it go (#1232). Settings that were never saved hold no choice to
    /// keep.
    pub(crate) fn note_earlier_translation_setup(&mut self, cx: &mut Context<Self>) {
        if self.saved.experimental.translation_set_up || models_on_disk().is_empty() {
            return;
        }
        if matches!(crate::settings_file::load(), Ok(Some(_))) {
            self.save_view_setting(
                |settings| settings.experimental.translation_set_up = true,
                cx,
            );
            self.saved.experimental.translation_set_up = true;
        }
    }

    /// Redraws the rows of `keys`: the row's height changed, so the one the
    /// list measured is forgotten.
    fn redraw_translations(&mut self, keys: &[Key], cx: &mut Context<Self>) {
        self.channel_log.update(cx, |log, _| {
            for &(id, sequence) in keys {
                if let Some(list) = log.lists.get_mut(&Selection::Channel(id)) {
                    list.invalidate(sequence);
                }
            }
        });
        if !keys.is_empty() {
            self.redraw_channel_log(cx);
        }
    }

    /// Whether a message row offers translation.
    pub(crate) fn translatable(&self, message: &cayenchat_model::Message) -> bool {
        self.translation.ready() && !message.activity
    }

    /// The button or the menu item of a message: translate it, cancel the
    /// running translation, or show and hide the finished one.
    pub(crate) fn press_translation(
        &mut self,
        id: ConversationId,
        sequence: u64,
        cx: &mut Context<Self>,
    ) {
        if !self.translation.ready() {
            return;
        }
        let Some(text) = self
            .state
            .conversation(id)
            .and_then(|conversation| {
                conversation
                    .messages
                    .iter()
                    .find(|message| message.sequence == sequence && !message.activity)
            })
            // The model reads the words, not the colors.
            .map(|message| display::strip_formatting(&message.text))
        else {
            return;
        };
        let key = (id, sequence);
        let mut changed = Vec::new();
        if let Pressed::Start(token) = self.translation.press(key, &mut changed) {
            self.start_translation(key, text, token, cx);
        }
        self.redraw_translations(&changed, cx);
    }

    fn start_translation(
        &mut self,
        key: Key,
        text: String,
        token: CancelToken,
        cx: &mut Context<Self>,
    ) {
        let target = self.translation.target();
        let model = self.translation.model_for(Use::Received);
        let Some(translator) = self.shared_translator(cx) else {
            self.translation_finished(key, &token, Err(Error::NoModel), cx);
            return;
        };
        let (done, result) = futures_channel::oneshot::channel();
        let request = Request {
            text,
            source: None,
            target: Some(target),
            model: Some(model),
        };
        let submitted = translator.submit(request, token.clone(), move |result| {
            let _ = done.send(result);
        });
        if let Err(error) = submitted {
            self.translation_finished(key, &token, Err(error), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            // A dropped sender means the worker is gone without an answer.
            let result = result
                .await
                .unwrap_or_else(|_| Err(Error::Engine("the worker stopped".into())));
            let _ = this.update(cx, |this, cx| {
                this.translation_finished(key, &token, result, cx)
            });
        })
        .detach();
    }

    fn translation_finished(
        &mut self,
        key: Key,
        token: &CancelToken,
        result: Result<String, Error>,
        cx: &mut Context<Self>,
    ) {
        if let Err(Error::Engine(detail)) = &result {
            log::warn!("translation failed: {detail}");
        }
        if self.translation.finish(key, token, result) {
            self.redraw_translations(&[key], cx);
        }
    }

    /// The cross of a translated row.
    fn remove_translation(&mut self, key: Key, cx: &mut Context<Self>) {
        if self.translation.remove(key) {
            self.redraw_translations(&[key], cx);
        }
    }

    /// The right gutter of a row: the button, visible only while the pointer
    /// is on the row (`group_hover` of the row's `message-row` group, drawn
    /// without any state change). It is always as wide, so it never covers
    /// the text.
    pub(crate) fn translation_button(
        &self,
        id: ConversationId,
        sequence: u64,
        index: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        // The gutter has no height of its own, so the button never makes a
        // one-line row taller.
        div()
            .relative()
            .flex_shrink_0()
            .w(px(BUTTON_WIDTH))
            .h(px(0.))
            .child(
                div()
                    .id(("translate-button", index))
                    .debug_selector(move || format!("translate-button-{index}"))
                    .absolute()
                    .top_0()
                    .right(px(SCROLLBAR_OVERLAP))
                    .whitespace_nowrap()
                    .p(px(3.))
                    .invisible()
                    .group_hover(ROW_GROUP, |style| style.visible())
                    .border_1()
                    .border_color(theme.separator)
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.hover_strong))
                    // Lucide `languages` (assets/icons/ui/README.md).
                    .child(
                        svg()
                            .path("icons/ui/languages.svg")
                            .size(px(14.))
                            .text_color(theme.text_secondary),
                    )
                    .tooltip({
                        let label: SharedString = self.i18n.text(TextKey::TranslateButton).into();
                        move |_, cx| cx.new(|_| TextTooltip(label.clone())).into()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.press_translation(id, sequence, cx);
                        cx.stop_propagation();
                    })),
            )
    }

    /// The translation under a row, if it has one.
    pub(crate) fn translation_row(
        &self,
        id: ConversationId,
        sequence: u64,
        index: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let key = (id, sequence);
        let (text, color) = match self.translation.view(key)? {
            View::Pending => (self.i18n.text(TextKey::TranslationPending), theme.time),
            View::Text(text) => (
                display::shown_line(&display::strip_formatting(text), Some(SHOWN_LIMIT)),
                theme.time,
            ),
            View::Failed(failure) => (self.i18n.text(failure.text_key()), theme.warning),
        };
        Some(
            div()
                .id(("translation", index))
                .w_full()
                .flex()
                .items_start()
                .gap_1()
                .pl_2()
                .text_xs()
                .text_color(color)
                .child("└")
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    div()
                        .id(("translation-close", index))
                        .flex_shrink_0()
                        .px_1()
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.hover_strong))
                        .child("×")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_translation(key, cx);
                            cx.stop_propagation();
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it would bring GPUI's `test` attribute in.
    use super::{Failure, Key, MAX_ENTRIES, Pressed, Server, Translations, View};
    use cayenchat_model::ConversationId;
    use cayenchat_storage::{Experimental, TranslationBackend};
    use cayenchat_translate::{CancelToken, Error};

    fn key(sequence: u64) -> Key {
        (ConversationId(1), sequence)
    }

    #[test]
    fn a_saved_key_is_only_enabled_for_the_address_where_it_was_saved() {
        let mut settings = Experimental {
            translation_backend: TranslationBackend::External,
            translation_server_url: "https://one.example/v1".into(),
            translation_server_model: "model".into(),
            translation_server_key_saved: true,
            translation_server_key_url: "https://one.example/v1".into(),
            ..Experimental::default()
        };
        assert!(Server::of(&settings).unwrap().sends_key());
        settings.translation_server_url = "https://one.example:8443/v1".into();
        assert!(!Server::of(&settings).unwrap().sends_key());
    }

    #[test]
    fn the_stored_key_is_only_given_for_the_address_it_was_saved_with() {
        let secret = super::bind_key("https://one.example/v1", "sk-one");
        assert_eq!(
            super::key_for(&secret, "https://one.example/v1"),
            Some("sk-one")
        );
        assert_eq!(super::key_for(&secret, "https://two.example/v1"), None);
        assert_eq!(super::key_for(&secret, "https://one.example"), None);
        // A key stored without an address is never sent.
        let bare = cayenchat_storage::Secret::new("sk-one");
        assert_eq!(super::key_for(&bare, "https://one.example/v1"), None);
    }

    fn started(translations: &mut Translations, key: Key) -> CancelToken {
        match translations.press(key, &mut Vec::new()) {
            Pressed::Start(token) => token,
            other => panic!("expected a start, got {other:?}"),
        }
    }

    #[test]
    fn a_result_is_shown_and_pressing_again_toggles_it() {
        let mut t = Translations::new();
        let token = started(&mut t, key(1));
        assert!(matches!(t.view(key(1)), Some(View::Pending)));
        assert!(t.finish(key(1), &token, Ok("出ました".into())));
        assert!(matches!(t.view(key(1)), Some(View::Text("出ました"))));
        assert!(matches!(t.press(key(1), &mut Vec::new()), Pressed::Toggled));
        assert!(t.view(key(1)).is_none());
        assert!(matches!(t.press(key(1), &mut Vec::new()), Pressed::Toggled));
        assert!(matches!(t.view(key(1)), Some(View::Text(_))));
    }

    #[test]
    fn pressing_a_running_translation_cancels_it_and_a_late_result_is_dropped() {
        let mut t = Translations::new();
        let token = started(&mut t, key(1));
        assert!(matches!(
            t.press(key(1), &mut Vec::new()),
            Pressed::Cancelled
        ));
        assert!(token.is_cancelled());
        assert!(t.view(key(1)).is_none());
        assert!(!t.finish(key(1), &token, Ok("late".into())));
        // Pressed again, the old request's result still does not apply.
        let second = started(&mut t, key(1));
        assert!(!t.finish(key(1), &token, Ok("late".into())));
        assert!(matches!(t.view(key(1)), Some(View::Pending)));
        assert!(t.finish(key(1), &second, Ok("new".into())));
    }

    #[test]
    fn the_cross_removes_and_cancels() {
        let mut t = Translations::new();
        let token = started(&mut t, key(1));
        assert!(t.remove(key(1)));
        assert!(token.is_cancelled());
        assert!(!t.remove(key(1)));
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn a_failure_is_shown_and_pressing_retries() {
        let mut t = Translations::new();
        let token = started(&mut t, key(1));
        assert!(t.finish(key(1), &token, Err(Error::Busy)));
        assert!(matches!(t.view(key(1)), Some(View::Failed(Failure::Busy))));
        let retry = started(&mut t, key(1));
        assert!(!retry.same(&token));
        assert!(t.finish(key(1), &retry, Err(Error::Cancelled)));
        assert!(t.view(key(1)).is_none());
    }

    #[test]
    fn closed_conversations_cancel_their_translations() {
        let mut t = Translations::new();
        let a = started(&mut t, (ConversationId(1), 1));
        let b = started(&mut t, (ConversationId(2), 2));
        t.forget_conversations(&[ConversationId(1)]);
        assert!(a.is_cancelled());
        assert!(!b.is_cancelled());
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn the_bound_drops_the_oldest_and_reports_its_row() {
        let mut t = Translations::new();
        for sequence in 0..MAX_ENTRIES as u64 {
            started(&mut t, key(sequence));
        }
        let mut changed = Vec::new();
        let first = t.press(key(1000), &mut changed);
        assert!(matches!(first, Pressed::Start(_)));
        assert_eq!(t.len(), MAX_ENTRIES);
        assert!(t.view(key(0)).is_none());
        assert!(changed.contains(&key(0)) && changed.contains(&key(1000)));
    }

    #[test]
    fn turning_it_off_cancels_everything() {
        let mut t = Translations::new();
        t.set_enabled(true);
        let token = started(&mut t, key(1));
        let changed = t.set_enabled(false);
        assert!(token.is_cancelled());
        assert_eq!(changed, vec![key(1)]);
        assert_eq!(t.len(), 0);
    }
}

#[cfg(test)]
mod device_tests {
    use super::{DeviceStatus, Translations, engine_device};
    use cayenchat_storage::TranslationDevice;
    use cayenchat_translate::{Device, Translator};

    #[test]
    fn both_gpu_choices_ask_the_engine_for_a_gpu() {
        assert_eq!(engine_device(TranslationDevice::Cpu), Device::Cpu);
        assert_eq!(engine_device(TranslationDevice::Auto), Device::Gpu);
        assert_eq!(engine_device(TranslationDevice::Gpu), Device::Gpu);
    }

    #[test]
    fn the_status_names_what_runs_and_a_fallback() {
        use DeviceStatus::*;
        use TranslationDevice as Choice;
        let cpu = Some(Device::Cpu);
        assert_eq!(DeviceStatus::of(Choice::Gpu, None, false), NotLoaded);
        assert_eq!(DeviceStatus::of(Choice::Cpu, cpu, false), Cpu);
        assert_eq!(DeviceStatus::of(Choice::Gpu, Some(Device::Gpu), false), Gpu);
        assert_eq!(
            DeviceStatus::of(Choice::Auto, Some(Device::Gpu), false),
            Gpu
        );
        // A GPU was asked for and failed: the CPU runs and it is said.
        assert_eq!(DeviceStatus::of(Choice::Gpu, cpu, true), FellBack);
        // Chosen while the CPU runs, not tried yet: no fallback is claimed.
        assert_eq!(DeviceStatus::of(Choice::Gpu, cpu, false), GpuNext);
        // "Auto" on the CPU is ordinary, with or without a failed GPU.
        assert_eq!(DeviceStatus::of(Choice::Auto, cpu, true), Cpu);
        assert_eq!(DeviceStatus::of(Choice::Auto, cpu, false), Cpu);
    }

    #[test]
    fn the_device_is_given_to_the_translator_made_later_and_the_one_that_exists() {
        let make = |_: Option<&super::Server>| Some(Translator::from_fn(|_, _| Ok(String::new())));
        let mut translations = Translations::new();
        translations.set_device(TranslationDevice::Gpu);
        let translator = translations.translator(make).unwrap();
        assert_eq!(translator.device(), Device::Gpu);
        translations.set_device(TranslationDevice::Cpu);
        assert_eq!(translator.device(), Device::Cpu);
    }
}

#[cfg(all(test, unix))]
mod retry_tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{Arc, mpsc};

    use cayenchat_storage::TranslationDevice;
    use cayenchat_translate::daemon::Client;
    use cayenchat_translate::{CancelToken, ModelId, Request};

    use super::{Translations, backend_translator};

    /// The daemon keeps a GPU failure until it is told the user chose again,
    /// also between "auto" and "GPU", which are the same device to it.
    #[test]
    fn choosing_the_device_again_asks_the_daemon_to_retry_the_gpu() {
        let directory = crate::support::tempdir().unwrap();
        let endpoint = directory.path().join("daemon.sock");
        let listener = UnixListener::bind(&endpoint).unwrap();
        // Answers every request and tells which device it asked for.
        let (asked, devices) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let mut header = String::new();
                stream.read_line(&mut header).unwrap();
                let fields: Vec<String> = header.trim_end().split(' ').map(Into::into).collect();
                let mut body = vec![0; fields[6].parse().unwrap()];
                stream.read_exact(&mut body).unwrap();
                stream.get_mut().write_all(b"ok 1 cpu-fallback\ny").unwrap();
                asked.send(fields[5].clone()).unwrap();
            }
        });
        let client = Client::new(endpoint, "/nonexistent/cayenslated", directory.path());
        crate::support::put_model(directory.path(), ModelId::default());
        crate::translate_daemon::set_daemon(Some((Arc::new(client), directory.path().into())));
        let mut translations = Translations::new();
        translations.set_device(TranslationDevice::Auto);
        let translator = translations
            .translator(|server| backend_translator(server, |_| Ok(None)))
            .unwrap();
        let ask = || {
            let (done, result) = mpsc::channel();
            let request = Request {
                text: "x".into(),
                source: None,
                target: None,
                model: None,
            };
            translator
                .submit(request, CancelToken::new(), move |translated| {
                    let _ = done.send(translated);
                })
                .unwrap();
            result.recv().unwrap().unwrap();
            devices.recv().unwrap()
        };
        assert_eq!(ask(), "gpu-retry");
        assert_eq!(ask(), "gpu");
        translations.set_device(TranslationDevice::Gpu);
        assert_eq!(ask(), "gpu-retry");
        assert_eq!(ask(), "gpu");
        translations.set_device(TranslationDevice::Cpu);
        assert_eq!(ask(), "cpu");
        translations.set_device(TranslationDevice::Auto);
        assert_eq!(ask(), "gpu-retry");
        crate::translate_daemon::set_daemon(None);
    }
}
