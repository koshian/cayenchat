// SPDX-License-Identifier: GPL-3.0-only
//! The application: Cayenslate's settings, the translator they choose, and
//! the windows. The translation window itself (`cayenchat-translate-ui`) asks
//! this for its services through [`PanelHost`].

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cayenchat_translate::daemon::{Settings as DaemonSettings, Update};
use cayenchat_translate::ipc::{Command, Listening, Reason};
use cayenchat_translate::model::ModelStore;
use cayenchat_translate::{CancelToken, ModelId, Request, Translator};
use cayenchat_translate_ui::service::{self, Shared};
use cayenchat_translate_ui::{PanelHost, TextCatalog, TextKey, copy_helper, panel::Panel};
use cayenchat_ui_common::key_recorder;
use cayenchat_ui_common::theme::UiTheme;
use cayenslate::{Server, Settings, backend, settings};
use futures_util::StreamExt;
use gpui::{prelude::*, *};

use crate::ipc::{self, Job};
use crate::settings_window::SettingsView;
use crate::text::Text;
use crate::theme;

/// The id the windows are known by to the window system.
pub const APP_ID: &str = "cayenslate";

/// The shortest time between two `panel` requests that are carried out: a
/// runaway script cannot raise the window and replace its text more often
/// (#1227).
const PANEL_INTERVAL: Duration = Duration::from_millis(500);

pub struct Cayenslate {
    pub settings: Settings,
    /// Why the settings file could not be read. Nothing is saved then, so the
    /// file is not replaced by what this process has made of it.
    pub unreadable: Option<String>,
    pub i18n: Text,
    translator: Option<Arc<Translator>>,
    installed: HashSet<ModelId>,
    panel: Option<WindowHandle<Panel<Cayenslate>>>,
    panels_aside: Vec<WindowHandle<Panel<Cayenslate>>>,
    settings_window: Option<WindowHandle<SettingsView>>,
    last_panel_request: Option<Instant>,
    /// A credential write is running (see `write_key`).
    key_busy: bool,
    /// The program is to end as soon as `key_busy` is over.
    quit_pending: bool,
    door: CancelToken,
    _listening: Option<Listening>,
    /// The copy-twice helper, while its setting is on.
    copy_helper: Option<copy_helper::Helper>,
    /// What `copy_helper` was started for: `None` off, `Some(None)` the
    /// double copy, `Some(Some(key))` that key.
    copy_helper_want: Option<Option<String>>,
    /// What this app knows of the daemon's default model and device (D131).
    service: Shared,
}

impl Drop for Cayenslate {
    fn drop(&mut self) {
        self.door.cancel();
    }
}

/// The models whose file is there (name and size only, cheap enough for the
/// UI thread).
pub fn models_on_disk() -> HashSet<ModelId> {
    let Ok(directory) = cayenchat_storage::translation_model_directory() else {
        return HashSet::new();
    };
    ModelId::ALL
        .into_iter()
        .filter(|&model| ModelStore::for_model(&directory, model).is_installed())
        .collect()
}

/// The saved key when it is one the recorder would have accepted and the
/// system can register; else `None`, the double copy. A settings file is
/// edited by hand, so the recorder's own rules apply again here.
pub(crate) fn usable_saved_key(key: Option<&str>) -> Option<&str> {
    copy_helper::effective_key(key).filter(|key| {
        key_recorder::usable_key_on(key, cfg!(target_os = "macos"), cfg!(target_os = "windows"))
            .is_some()
    })
}

impl Cayenslate {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (settings, unreadable) = match settings::load() {
            Ok(settings) => (settings, None),
            Err(error) => (Settings::default(), Some(error)),
        };
        let mut this = Self {
            settings,
            unreadable,
            i18n: Text::new(),
            translator: None,
            installed: models_on_disk(),
            panel: None,
            panels_aside: Vec::new(),
            settings_window: None,
            last_panel_request: None,
            key_busy: false,
            quit_pending: false,
            door: CancelToken::new(),
            _listening: None,
            copy_helper: None,
            copy_helper_want: None,
            service: Shared::default(),
        };
        this.listen(cx);
        this.sync_copy_helper();
        this
    }

    /// An application for tests: no door, no helper, and settings that are
    /// never written (they count as unreadable), so a test cannot touch the
    /// user's file.
    #[cfg(test)]
    pub fn for_test(settings: Settings) -> Self {
        Self {
            settings,
            unreadable: Some("test".into()),
            i18n: Text::new(),
            translator: None,
            installed: HashSet::new(),
            panel: None,
            panels_aside: Vec::new(),
            settings_window: None,
            last_panel_request: None,
            key_busy: false,
            quit_pending: false,
            door: CancelToken::new(),
            _listening: None,
            copy_helper: None,
            copy_helper_want: None,
            service: Shared::default(),
        }
    }

    /// Runs the copy-twice helper while the setting is on (macOS and
    /// Windows). It hands the text to this program's own door only
    /// (`copy_helper::take_the_watch` makes one helper watch at a time).
    fn sync_copy_helper(&mut self) {
        let want = self
            .settings
            .copy_helper
            .then(|| usable_saved_key(self.settings.copy_helper_key.as_deref()).map(str::to_owned));
        // Only a change of the switch or of the key starts a helper (again):
        // one that ended on its own is not started over by an unrelated
        // setting, and a running one is never doubled.
        if want == self.copy_helper_want {
            return;
        }
        self.copy_helper = None;
        if let Some(key) = &want {
            self.copy_helper = cayenchat_storage::cayenslate_ipc_path()
                .ok()
                .zip(cayenchat_storage::copy_helper_lock_path().ok())
                .and_then(|(door, lock)| copy_helper::Helper::start(&door, &lock, key.as_deref()));
        }
        self.copy_helper_want = want;
    }

    /// Whether the helper that the settings ask for is not running: it could
    /// not be started, or it ended (the key is taken by another program).
    /// Looks at the process, so the settings window asks again from time to
    /// time.
    pub fn copy_helper_failed(&mut self) -> bool {
        if self
            .copy_helper
            .as_mut()
            .is_some_and(|helper| helper.has_ended())
        {
            self.copy_helper = None;
        }
        self.copy_helper_want.is_some() && self.copy_helper.is_none()
    }

    /// Opens the door `cayenslate --panel` knocks on.
    fn listen(&mut self, cx: &mut Context<Self>) {
        let path = match cayenchat_storage::cayenslate_ipc_path() {
            Ok(path) => path,
            Err(error) => {
                log::warn!("panel socket: {error}");
                return;
            }
        };
        let (sender, mut jobs) = futures_channel::mpsc::unbounded();
        let bridge = ipc::Bridge::new(sender, self.door.clone());
        // Opening happens on the transport's own thread, so this returns at
        // once.
        // Another window already listens (two `cayenslate --panel` started
        // this program at once): this one has nothing to do, and ends, so
        // that no window is left that does not receive the texts.
        // Only that case ends the program: a door that cannot be opened for
        // another reason (say, a file in the socket's place) leaves this
        // window usable, just without `--panel`.
        let (failed, taken) = futures_channel::oneshot::channel::<()>();
        self._listening = Some(Listening::open_or(&path, Arc::new(bridge), move |kind| {
            if kind == std::io::ErrorKind::AddrInUse {
                let _ = failed.send(());
            }
        }));
        cx.spawn(async move |this, cx| {
            if taken.await.is_ok() {
                let _ = this.update(cx, |this, cx| this.quit(cx));
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            // Ends when the door is dropped and with it the sender.
            while let Some(job) = jobs.next().await {
                if this
                    .update(cx, |this, cx| this.answer_panel_job(job, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn answer_panel_job(&mut self, job: Job, cx: &mut Context<Self>) {
        let Job {
            command,
            answer,
            cancel,
        } = job;
        if cancel.is_cancelled() {
            let _ = answer.send(Err(Reason::Disabled));
            return;
        }
        // Only the window is asked for here: the command translates through
        // the daemon itself.
        let Command::Panel(request) = command else {
            let _ = answer.send(Err(Reason::Disabled));
            return;
        };
        // An unnamed request uses the daemon's current default. Check a
        // model here only if the request or an existing panel explicitly
        // names one; this app's saved copy can be stale after the other
        // product changed the shared default. The daemon checks its default
        // when it handles the translation.
        let model = request.model.or_else(|| self.chosen_panel_model(cx));
        if self.server_active() {
            if !self.model_usable(None) {
                let _ = answer.send(Err(Reason::Server));
                return;
            }
        } else if let Some(model) = model {
            // A model the other product (CayenChat shares the directory,
            // D129) downloaded or deleted since the last look: refresh the
            // cache before checking the explicitly requested model.
            let there = models_on_disk().contains(&model);
            if self.model_installed(model) && !there {
                self.model_lost(model, cx);
            } else if !self.model_installed(model) && there {
                self.refresh_models(cx);
            }
            if !self.model_usable(Some(model)) {
                let reason = if backend::daemon_program().is_some() {
                    Reason::NoModel
                } else {
                    Reason::Unavailable
                };
                let _ = answer.send(Err(reason));
                return;
            }
        } else if backend::daemon_program().is_none() {
            let _ = answer.send(Err(Reason::Unavailable));
            return;
        }
        let now = Instant::now();
        if self
            .last_panel_request
            .is_some_and(|last| now.saturating_duration_since(last) < PANEL_INTERVAL)
        {
            let _ = answer.send(Err(Reason::RateLimited));
            return;
        }
        self.last_panel_request = Some(now);
        // The window gets the request as it came: whether it names a model
        // decides if the window's selection changes (#1235).
        self.open_panel(Some(request), cx);
        let _ = answer.send(Ok(String::new()));
    }

    /// The model an unnamed text from outside will use if the open panel has
    /// an explicit selection. Otherwise the daemon's current default applies.
    fn chosen_panel_model(&self, cx: &App) -> Option<ModelId> {
        self.panel
            .and_then(|handle| handle.read(cx).ok())
            .filter(|panel| !panel.holds_user_work(cx))
            .filter(|panel| panel.pair.chosen)
            .map(|panel| panel.pair.model)
    }

    // ----- settings -----

    /// Changes the settings and saves them. `rebuild`: the translator must be
    /// made again (the backend or the server changed).
    pub fn change_settings(
        &mut self,
        rebuild: bool,
        change: impl FnOnce(&mut Settings),
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        change(&mut self.settings);
        self.sync_copy_helper();
        if rebuild {
            self.translator = None;
        } else if let Some(translator) = &self.translator {
            translator.set_device(backend::engine_device(self.settings.device));
        }
        cx.notify();
        if let Some(error) = &self.unreadable {
            return Err(self.i18n.format(
                "cayenslate_settings_unreadable",
                &[("error", error.as_str())],
            ));
        }
        settings::save(&self.settings).map_err(|error| {
            self.i18n
                .format("cayenslate_settings_not_saved", &[("error", &error)])
        })
    }

    /// Writes (or, with `key_url` `None`, deletes) the API key in the
    /// credential store and notes the result in the settings. The settings
    /// are changed here, not by the settings window, so a window closed
    /// meanwhile cannot leave the store and the settings disagreeing. One
    /// write at a time: `None` when another is running. The result is sent
    /// to `done` if anyone still waits for it.
    pub fn write_key(
        &mut self,
        write: impl FnOnce() -> Result<(), cayenchat_storage::CredentialError> + Send + 'static,
        key_url: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<futures_channel::oneshot::Receiver<Result<(), String>>> {
        if self.key_busy {
            return None;
        }
        self.key_busy = true;
        let writing = cx.background_executor().spawn(async move { write() });
        let (done, result) = futures_channel::oneshot::channel();
        cx.spawn(async move |this, cx| {
            let written = writing.await;
            let outcome = this
                .update(cx, |this, cx| {
                    this.key_busy = false;
                    let result = match written {
                        Ok(()) => {
                            let saved = key_url.is_some();
                            this.change_settings(
                                true,
                                |settings| {
                                    settings.server_key_saved = saved;
                                    settings.server_key_url = key_url.unwrap_or_default();
                                },
                                cx,
                            )
                        }
                        Err(error) => Err(error.to_string()),
                    };
                    // A quit asked for meanwhile waits for the settings to
                    // match the store.
                    if this.quit_pending {
                        cx.quit();
                    }
                    result
                })
                .unwrap_or(Ok(()));
            let _ = done.send(outcome);
        })
        .detach();
        Some(result)
    }

    /// Ends the program, once a credential write that is running has put its
    /// result in the settings. Every way out goes through here.
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        if self.key_busy {
            self.quit_pending = true;
        } else {
            cx.quit();
        }
    }

    /// The files of the models were looked at again.
    pub fn refresh_models(&mut self, cx: &mut Context<Self>) {
        self.installed = models_on_disk();
        cx.notify();
    }

    pub fn installed(&self) -> &HashSet<ModelId> {
        &self.installed
    }

    /// A model's file is gone: what translates with it stops.
    pub fn model_lost(&mut self, model: ModelId, cx: &mut Context<Self>) {
        self.refresh_models(cx);
        for handle in self.panel.into_iter().chain(self.panels_aside.clone()) {
            let _ = handle.update(cx, |panel, _, cx| panel.stop(&[model], cx));
        }
    }

    pub fn server(&self) -> Option<Server> {
        Server::of(&self.settings)
    }

    // ----- windows -----

    /// Reads the daemon's default model and device, which CayenChat may have
    /// changed, and makes this app's copy follow: the translation window
    /// that is open too, unless its user chose a model. Only for the local
    /// model, since the read starts the daemon.
    pub fn follow_service(&mut self, cx: &mut Context<Self>) {
        if self.server().is_none() {
            self.ask_service(Update::default(), cx);
        }
    }

    /// Sends `update` (the default one only reads) to the daemon, which
    /// keeps the default model and the device, and applies each answer.
    pub fn ask_service(&mut self, update: Update, cx: &mut Context<Self>) {
        let Some((client, _)) = backend::daemon() else {
            return;
        };
        service::ask(
            self,
            client,
            update,
            |this| &mut this.service,
            |this, settings, cx| this.apply_service(settings, cx),
            cx,
        );
    }

    /// The daemon's settings as the last answer gave them: this app's copy,
    /// which its translations name, follows.
    pub fn apply_service(&mut self, service: DaemonSettings, cx: &mut Context<Self>) {
        let device = backend::device_setting(service.device);
        if self.settings.model() == service.model && self.settings.device == device {
            return;
        }
        let _ = self.change_settings(
            false,
            |settings| {
                settings.set_model(service.model);
                settings.device = device;
            },
            cx,
        );
        if let Some(handle) = self.panel {
            let _ = handle.update(cx, |panel, _, cx| panel.follow_model(service.model, cx));
        }
    }

    pub fn open_panel(&mut self, text: Option<Request>, cx: &mut Context<Self>) {
        self.follow_service(cx);
        if text.is_none()
            && let Some(handle) = self.panel
            && raise(handle, &text, cx)
        {
            return;
        }
        let this = cx.weak_entity();
        cx.defer(move |cx| open_panel_window(this, text, cx));
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings_window
            && handle
                .update(cx, |_, window, cx| {
                    cx.activate(true);
                    window.activate_window();
                })
                .is_ok()
        {
            return;
        }
        self.refresh_models(cx);
        // The window reads this entity while it is built.
        let app = cx.weak_entity();
        cx.defer(move |cx| open_settings_window(app, cx));
    }
}

fn open_settings_window(app: WeakEntity<Cayenslate>, cx: &mut App) {
    let title = app
        .read_with(cx, |app, _| app.i18n.text("cayenslate_settings_title"))
        .unwrap_or_default();
    let bounds = Bounds::centered(None, size(px(640.), px(720.)), cx);
    let owner = app.clone();
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(APP_ID.into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(420.), px(420.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            follow_appearance(window, cx);
            cx.new(|cx| SettingsView::new(app, window, cx))
        },
    );
    match opened {
        Ok(handle) => {
            cx.activate(true);
            let _ = owner.update(cx, |app, _| app.settings_window = Some(handle));
        }
        Err(error) => log::warn!("Could not open the settings window: {error}"),
    }
}

/// Redraws with the system's light or dark colors when they change.
fn follow_appearance(window: &mut Window, cx: &mut App) {
    window
        .observe_window_appearance(|window, cx| {
            theme::apply(cx);
            window.refresh();
        })
        .detach();
    let _ = cx;
}

fn raise(handle: WindowHandle<Panel<Cayenslate>>, text: &Option<Request>, cx: &mut App) -> bool {
    handle
        .update(cx, |panel, window, cx| {
            if text.is_some() && panel.holds_user_work(cx) {
                return false;
            }
            cx.activate(true);
            window.activate_window();
            if let Some(request) = text {
                panel.load(request, cx);
            }
            true
        })
        .unwrap_or(false)
}

fn open_panel_window(app: WeakEntity<Cayenslate>, text: Option<Request>, cx: &mut App) {
    if let Some(handle) = app.read_with(cx, |app, _| app.panel).ok().flatten()
        && raise(handle, &text, cx)
    {
        return;
    }
    let owner = app.clone();
    let title = app
        .read_with(cx, |app, _| app.i18n.text("cayenslate_panel_title"))
        .unwrap_or_default();
    let bounds = Bounds::centered(None, size(px(560.), px(580.)), cx);
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(APP_ID.into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(400.), px(560.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            follow_appearance(window, cx);
            cx.new(|cx| {
                let mut panel = Panel::new(app, cx);
                if let Some(request) = &text {
                    panel.load(request, cx);
                }
                panel
            })
        },
    );
    match opened {
        Ok(handle) => {
            cx.activate(true);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            let _ = owner.update(cx, |app, cx| {
                if let Some(kept) = app.panel.replace(handle) {
                    app.panels_aside
                        .retain(|aside| aside.update(cx, |_, _, _| ()).is_ok());
                    if kept.update(cx, |_, _, _| ()).is_ok() {
                        app.panels_aside.push(kept);
                    }
                }
            });
        }
        Err(error) => log::warn!("Could not open the translation window: {error}"),
    }
}

impl PanelHost for Cayenslate {
    fn translator(&mut self, _cx: &mut Context<Self>) -> Option<Arc<Translator>> {
        if self.translator.is_none() {
            match backend::translator(&self.settings) {
                Ok(translator) => self.translator = Some(Arc::new(translator)),
                Err(error) => log::info!("no translator: {error}"),
            }
        }
        self.translator.clone()
    }

    fn animation_ms(&self) -> u32 {
        300
    }

    fn highlight_color(&self, cx: &App) -> Hsla {
        cayenchat_ui_common::theme::current(cx).selected.into()
    }

    fn model_usable(&self, model: Option<ModelId>) -> bool {
        match self.server() {
            Some(server) => server.is_set_up(),
            None => {
                backend::daemon_program().is_some()
                    && model.is_none_or(|model| self.installed.contains(&model))
            }
        }
    }

    fn server_active(&self) -> bool {
        self.server().is_some()
    }

    fn model_installed(&self, model: ModelId) -> bool {
        self.installed.contains(&model)
    }

    fn initial_model(&self) -> ModelId {
        self.settings.model()
    }

    fn engine_available() -> bool {
        backend::daemon_program().is_some()
    }

    fn text(&self, key: TextKey) -> String {
        match key.0 {
            // The panel's own hint names CayenChat's settings.
            "translate_panel_no_model_hint" => self.i18n.format(
                "cayenslate_no_model_hint",
                &[("key", &self.i18n.text("cayenslate_settings_key"))],
            ),
            name => self.i18n.text(name),
        }
    }

    fn text_catalog(&self) -> Box<dyn TextCatalog> {
        Box::new(self.i18n.clone())
    }

    fn time_color(&self, cx: &App) -> Hsla {
        cayenchat_ui_common::theme::current(cx).text_muted.into()
    }

    fn ui_theme(&self, cx: &App) -> UiTheme {
        cayenchat_ui_common::theme::current(cx)
    }

    fn decorate(
        &self,
        content: AnyElement,
        _title: String,
        _window: &mut Window,
        _cx: &App,
    ) -> AnyElement {
        content
    }
}

#[cfg(test)]
mod tests {
    use super::usable_saved_key;

    /// A hand-edited key gets the recorder's rules: a bare letter or a
    /// modifier alone is the double copy, a shortcut or function key is kept.
    #[test]
    fn a_saved_key_follows_the_recorders_rules() {
        assert_eq!(usable_saved_key(None), None);
        assert_eq!(usable_saved_key(Some("a")), None);
        assert_eq!(usable_saved_key(Some("shift-a")), None);
        assert_eq!(usable_saved_key(Some("ctrl-shift-t")), Some("ctrl-shift-t"));
        assert_eq!(usable_saved_key(Some("f9")), Some("f9"));
    }
}
