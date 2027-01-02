// SPDX-License-Identifier: GPL-3.0-only
//! The application: Cayenslate's settings, the translator they choose, and
//! the windows. The translation window itself (`cayenchat-translate-ui`) asks
//! this for its services through [`PanelHost`].

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cayenchat_storage::TranslationDevice;
use cayenchat_translate::daemon::{Settings as DaemonSettings, StatusReply, Update};
use cayenchat_translate::ipc::{Command, Listening, Reason};
use cayenchat_translate::model::ModelStore;
use cayenchat_translate::{CancelToken, ModelId, Request, Translator};
use cayenchat_translate_ui::service::{self, DeviceStatus, Shared};
use cayenchat_translate_ui::{PanelHost, TextCatalog, TextKey, copy_helper, panel::Panel};
use cayenchat_ui_common::about::{self as about_window};
use cayenchat_ui_common::key_recorder;
use cayenchat_ui_common::login_item::Status;
use cayenchat_ui_common::theme::UiTheme;
use cayenslate::{Server, Settings, backend, settings};
use futures_util::StreamExt;
use gpui::{prelude::*, *};

use crate::about;
use crate::background::{self, System, Want};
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
    /// Why CayenChat will not find this install's daemon (#2016).
    pub note_failure: Option<String>,
    pub i18n: Text,
    translator: Option<Arc<Translator>>,
    installed: HashSet<ModelId>,
    panel: Option<WindowHandle<Panel<Cayenslate>>>,
    settings_window: Option<WindowHandle<SettingsView>>,
    last_panel_request: Option<Instant>,
    door: CancelToken,
    _listening: Option<Listening>,
    /// The copy-twice helper tied to this program, while the watch is on
    /// (`Some(None)`: it could not be started).
    copy_helper: Option<Option<copy_helper::Helper>>,
    /// The background helper this program started (#1695), which outlives it.
    resident: Option<JoinHandle<()>>,
    /// What `copy_helper` is for, as the settings asked.
    copy_helper_want: Option<Want>,
    /// The login registration as the system last answered (#1695).
    pub registration: Option<Result<Status, String>>,
    system: Arc<dyn System>,
    /// Whether the registration is wanted, as the newest change said; the
    /// calls that make it so run one at a time and read it then.
    register_wanted: Arc<AtomicBool>,
    registering: Arc<Mutex<()>>,
    /// Counts the changes of the registration: an older answer is dropped.
    registration_generation: u64,
    pending_registration: Option<Task<()>>,
    /// What this app knows of the daemon's default model and device (D131).
    service: Shared,
    /// How the About window asks the running daemon; a test answers for it.
    ask_daemon: Arc<dyn Fn() -> StatusReply + Send + Sync>,
    /// The About window's question under way. A new one drops the one before.
    asking_daemon: Option<Task<()>>,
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
            note_failure: None,
            i18n: Text::new(),
            translator: None,
            installed: models_on_disk(),
            panel: None,
            settings_window: None,
            last_panel_request: None,
            door: CancelToken::new(),
            _listening: None,
            copy_helper: None,
            resident: None,
            copy_helper_want: None,
            registration: None,
            system: Arc::new(background::Os),
            register_wanted: Arc::default(),
            registering: Arc::default(),
            registration_generation: 0,
            pending_registration: None,
            service: Shared::default(),
            ask_daemon: Arc::new(about::ask_daemon),
            asking_daemon: None,
        };
        this.listen(cx);
        // Also with the helper off, so that no registration is left over.
        this.copy_helper_want = background::wanted(&this.settings);
        this.apply_copy_helper(cx);
        // However the program ends, an idle translation daemon does not stay
        // behind it.
        cx.on_app_quit(|_, _| {
            backend::leave();
            async {}
        })
        .detach();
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
            note_failure: None,
            i18n: Text::new(),
            translator: None,
            installed: HashSet::new(),
            panel: None,
            settings_window: None,
            last_panel_request: None,
            door: CancelToken::new(),
            _listening: None,
            copy_helper: None,
            resident: None,
            copy_helper_want: None,
            registration: None,
            system: Arc::new(background::fake::Fake::default()),
            register_wanted: Arc::default(),
            registering: Arc::default(),
            registration_generation: 0,
            pending_registration: None,
            service: Shared::default(),
            ask_daemon: Arc::new(|| StatusReply::NotRunning),
            asking_daemon: None,
        }
    }

    /// Runs the copy-twice helper as the settings ask (macOS and Windows).
    /// Only a change of a switch or of the key starts a helper (again): one
    /// that ended on its own is not started over by an unrelated setting, and
    /// a running one is never doubled.
    fn sync_copy_helper(&mut self, cx: &mut Context<Self>) {
        let want = background::wanted(&self.settings);
        if want == self.copy_helper_want {
            return;
        }
        self.copy_helper_want = want;
        self.apply_copy_helper(cx);
    }

    fn apply_copy_helper(&mut self, cx: &mut Context<Self>) {
        self.copy_helper = None;
        // A background helper for what was asked before ends by itself.
        self.resident = None;
        self.registration = None;
        // At once, and whatever becomes of the background one, which waits
        // for the system's answer.
        self.copy_helper = self
            .copy_helper_want
            .as_ref()
            .map(|want| self.system.start(want));
        self.register_copy_helper(cx);
    }

    /// The user may have changed the registration in the system's settings.
    pub fn recheck_copy_helper(&mut self, cx: &mut Context<Self>) {
        if self.wants_background() {
            self.register_copy_helper(cx);
        }
    }

    fn wants_background(&self) -> bool {
        self.copy_helper_want
            .as_ref()
            .is_some_and(|want| want.background)
    }

    /// Brings the login registration to what the settings ask, off the UI
    /// thread, then starts the background helper, only when the system says
    /// the registration is on.
    fn register_copy_helper(&mut self, cx: &mut Context<Self>) {
        // Settings that cannot be read say nothing about the registration.
        if self.unreadable.is_some() {
            return;
        }
        self.register_wanted
            .store(self.wants_background(), Ordering::SeqCst);
        self.registration_generation += 1;
        let generation = self.registration_generation;
        let (system, wanted, order) = (
            self.system.clone(),
            self.register_wanted.clone(),
            self.registering.clone(),
        );
        let change = cx.background_executor().spawn(async move {
            let _order = order.lock().unwrap_or_else(PoisonError::into_inner);
            background::reconcile(wanted.load(Ordering::SeqCst), system.as_ref())
        });
        self.pending_registration = Some(cx.spawn(async move |this, cx| {
            let result = change.await;
            let _ = this.update(cx, |this, cx| {
                if this.registration_generation != generation {
                    return;
                }
                if this.wants_background()
                    && result == Ok(Status::Enabled)
                    && this.resident.as_ref().is_none_or(JoinHandle::is_finished)
                {
                    this.resident = this.system.start_resident();
                }
                this.registration = Some(result);
                cx.notify();
            });
        }));
    }

    /// Whether the helper that the settings ask for is not running: it could
    /// not be started, or it ended (the key is taken by another program).
    /// Looks at the process, so the settings window asks again from time to
    /// time.
    pub fn copy_helper_failed(&mut self) -> bool {
        self.copy_helper
            .as_mut()
            .is_some_and(|helper| helper.as_mut().is_none_or(|helper| helper.has_ended()))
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
                let reason = if backend::available() {
                    Reason::NoModel
                } else {
                    Reason::Unavailable
                };
                let _ = answer.send(Err(reason));
                return;
            }
        } else if !backend::available() {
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
        let device = self.settings.device;
        change(&mut self.settings);
        if rebuild {
            self.translator = None;
        } else if let Some(translator) = &self.translator
            && self.settings.device != device
        {
            // Only for a new choice: it forgets that the GPU failed (D122).
            translator.set_device(backend::engine_device(self.settings.device));
        }
        cx.notify();
        let saved = match &self.unreadable {
            Some(error) => Err(self.i18n.format(
                "cayenslate_settings_unreadable",
                &[("error", error.as_str())],
            )),
            None => settings::save(&self.settings).map_err(|error| {
                self.i18n
                    .format("cayenslate_settings_not_saved", &[("error", &error)])
            }),
        };
        // After saving: a background helper reads the file.
        self.sync_copy_helper(cx);
        saved
    }

    /// Ends the program. Shared server changes are committed to the service
    /// before the settings window reports success.
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        // A registration under way is finished, and its helper started.
        match self.pending_registration.take() {
            Some(registration) => cx
                .spawn(async move |_, cx| {
                    registration.await;
                    cx.update(|cx| cx.quit());
                })
                .detach(),
            None => cx.quit(),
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
        if let Some(handle) = self.panel {
            let _ = handle.update(cx, |panel, _, cx| panel.stop(&[model], cx));
        }
    }

    pub fn server(&self) -> Option<Server> {
        Server::of(&self.settings)
    }

    /// Where the last translation of this program ran, for the settings.
    pub fn device_status(&self) -> DeviceStatus {
        let in_use = self.translator.as_ref().and_then(|t| t.device_in_use());
        DeviceStatus::of(self.settings.device == TranslationDevice::Gpu, in_use)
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

    /// Opens "About Cayenslate" at once with what this program knows, and
    /// fills in the running daemon's part when it answers. While a question
    /// is under way, its answer serves a window opened again.
    pub fn open_about(&mut self, cx: &mut Context<Self>) {
        let content = about::content(&self.i18n, &self.settings, None);
        cx.defer(move |cx| about::open(content, cx));
        if self.asking_daemon.is_some() {
            return;
        }
        // Its own thread: the question blocks, and the executor's threads
        // are for what "Copy Info" and the windows wait for.
        let ask = self.ask_daemon.clone();
        let (answer, reply) = futures_channel::oneshot::channel();
        if let Err(error) = std::thread::Builder::new()
            .name("about-status".into())
            .spawn(move || answer.send(ask()))
        {
            log::warn!("Could not ask the daemon: {error}");
        }
        self.asking_daemon = Some(cx.spawn(async move |this, cx| {
            let reply = reply.await.unwrap_or(StatusReply::Unavailable);
            let _ = this.update(cx, |this, cx| {
                this.asking_daemon = None;
                let content = about::content(&this.i18n, &this.settings, Some(&reply));
                // After the window's own opening, if that is still to come.
                cx.defer(move |cx| {
                    if let Some(handle) = about_window::current(cx) {
                        let _ = handle.update(cx, |view, window, cx| {
                            view.set_content(content, window, cx);
                        });
                    }
                });
            });
        }));
    }
}

/// The translation window's menu bar, where the system has none for the
/// program (macOS has its own).
fn menu_bar(i18n: &Text, theme: &UiTheme) -> impl IntoElement {
    let item = |id: &'static str, key: &str, action: Box<dyn Action>| {
        let hover = theme.hover_strong;
        div()
            .id(id)
            .px_2()
            .py_1()
            .cursor_pointer()
            .hover(move |d| d.bg(hover))
            .child(i18n.text(key))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            .debug_selector(move || id.into())
    };
    div()
        .flex()
        .flex_shrink_0()
        .text_sm()
        .bg(theme.window)
        .text_color(theme.text)
        .border_b_1()
        .border_color(theme.separator)
        .child(item(
            "menu-settings",
            "cayenslate_open_settings",
            Box::new(crate::OpenSettings),
        ))
        .child(item(
            "menu-about",
            "cayenslate_about",
            Box::new(crate::OpenAbout),
        ))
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
            icon: window_icon(),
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

/// The windows' icon on X11. Windows takes it from the executable, macOS from
/// the bundle and Wayland from the desktop file.
pub(crate) fn window_icon() -> Option<Arc<image::RgbaImage>> {
    let png = include_bytes!("../resources/linux/cayenslate.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()
        .map(|icon| Arc::new(icon.into_rgba8()))
}

/// Redraws with the system's light or dark colors when they change.
pub(crate) fn follow_appearance(window: &mut Window, cx: &mut App) {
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
            cx.activate(true);
            window.activate_window();
            if let Some(request) = text {
                panel.receive(request, cx);
            }
        })
        .is_ok()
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
    // Room for the menu bar this window draws itself.
    let menu = if cfg!(target_os = "macos") { 0. } else { 30. };
    let bounds = Bounds::centered(None, size(px(560.), px(580. + menu)), cx);
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(APP_ID.into()),
            icon: window_icon(),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(400.), px(560. + menu))),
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
            let _ = owner.update(cx, |app, _| app.panel = Some(handle));
        }
        Err(error) => log::warn!("Could not open the translation window: {error}"),
    }
}

impl PanelHost for Cayenslate {
    fn translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>> {
        if self.translator.is_none() {
            match backend::translator(&self.settings) {
                Ok(translator) => {
                    // The settings window observes this entity, and shows
                    // where each translation ran.
                    let (sender, mut changes) = futures_channel::mpsc::unbounded();
                    translator.on_device_change(move || {
                        let _ = sender.unbounded_send(());
                    });
                    cx.spawn(async move |this, cx| {
                        while changes.next().await.is_some() {
                            if this.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    self.translator = Some(Arc::new(translator));
                }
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
                backend::available() && model.is_none_or(|model| self.installed.contains(&model))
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
        backend::available()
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
        cx: &App,
    ) -> AnyElement {
        let window = div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(crate::close_window_on_key);
        let window = if cfg!(target_os = "macos") {
            window
        } else {
            window.child(menu_bar(&self.i18n, &self.ui_theme(cx)))
        };
        window
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cayenchat_storage::TranslationDevice;
    use cayenchat_translate::{Device, ModelId, Translator};
    use cayenslate::Settings;
    use gpui::AppContext as _;

    use super::{Cayenslate, usable_saved_key, window_icon};

    /// Choosing the device clears the translator's GPU fallback, which the
    /// settings show, so other settings must leave the translator alone.
    #[gpui::test]
    fn only_a_new_device_choice_reaches_the_translator(cx: &mut gpui::TestAppContext) {
        let translator = Arc::new(Translator::from_fn(|_, _| Ok(String::new())));
        let app = cx.new(|_| {
            let settings = Settings {
                device: TranslationDevice::Gpu,
                ..Settings::default()
            };
            let mut app = Cayenslate::for_test(settings);
            app.translator = Some(translator.clone());
            app
        });
        // The translator starts on the CPU, so any call would show.
        app.update(cx, |app, cx| {
            let other = ModelId::ALL
                .into_iter()
                .find(|model| *model != app.settings.model());
            let _ = app.change_settings(false, |s| s.set_model(other.unwrap()), cx);
        });
        assert_eq!(translator.device(), Device::Cpu);
        for (choice, wanted) in [
            (TranslationDevice::Auto, Device::Gpu),
            (TranslationDevice::Cpu, Device::Cpu),
        ] {
            app.update(cx, |app, cx| {
                let _ = app.change_settings(false, |s| s.device = choice, cx);
            });
            assert_eq!(translator.device(), wanted);
        }
    }

    #[test]
    fn the_window_icon_decodes() {
        let icon = window_icon().expect("the checked-in PNG");
        assert_eq!(icon.dimensions(), (128, 128));
    }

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

#[cfg(test)]
mod background_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use cayenslate::Settings;
    use gpui::{AppContext as _, Entity};

    use super::{Cayenslate, StatusReply, about_window};
    use crate::background::fake::Fake;

    /// An application on a fake system, with settings it may act on. Its
    /// changes go to `sync_copy_helper` directly, so nothing is saved.
    fn app(cx: &mut gpui::TestAppContext) -> (Entity<Cayenslate>, Arc<Fake>) {
        let fake = Arc::new(Fake::default());
        let system = fake.clone();
        let app = cx.new(|_| {
            let mut app = Cayenslate::for_test(Settings::default());
            app.unreadable = None;
            app.system = system;
            app
        });
        (app, fake)
    }

    fn switch(
        app: &Entity<Cayenslate>,
        copy_helper: bool,
        background: bool,
        cx: &mut gpui::TestAppContext,
    ) {
        app.update(cx, |app, cx| {
            app.settings.copy_helper = copy_helper;
            app.settings.copy_helper_background = background;
            app.sync_copy_helper(cx);
        });
        cx.run_until_parked();
    }

    /// How many helpers were started: tied to the window, and background.
    fn started(fake: &Fake) -> (usize, usize) {
        let state = fake.state.lock().unwrap();
        (state.started.len(), state.residents.len())
    }

    #[gpui::test]
    fn the_switches_register_and_start_the_matching_helpers(cx: &mut gpui::TestAppContext) {
        let (app, fake) = app(cx);
        switch(&app, true, false, cx);
        assert!(!fake.state.lock().unwrap().registered);
        assert_eq!(started(&fake), (1, 0));
        // The window keeps a helper of its own beside the background one, so
        // one that ends (turned off in the system, say) is covered with no
        // settings window open.
        switch(&app, true, true, cx);
        assert!(fake.state.lock().unwrap().registered);
        assert_eq!(started(&fake), (2, 1));
        // An unrelated change starts nothing again, nor does another look.
        switch(&app, true, true, cx);
        app.update(cx, |app, cx| app.recheck_copy_helper(cx));
        cx.run_until_parked();
        assert_eq!(started(&fake), (2, 1));
        switch(&app, true, false, cx);
        assert!(!fake.state.lock().unwrap().registered);
        switch(&app, false, false, cx);
        assert_eq!(started(&fake), (3, 1));
        assert!(app.read_with(cx, |app, _| app.copy_helper.is_none()));
    }

    #[gpui::test]
    fn an_ended_background_helper_is_started_again(cx: &mut gpui::TestAppContext) {
        let (app, fake) = app(cx);
        switch(&app, true, true, cx);
        fake.state.lock().unwrap().residents[0].send(()).unwrap();
        app.read_with(cx, |app, _| {
            while !app.resident.as_ref().unwrap().is_finished() {
                std::thread::yield_now();
            }
        });
        app.update(cx, |app, cx| app.recheck_copy_helper(cx));
        cx.run_until_parked();
        assert_eq!(started(&fake), (1, 2));
    }

    #[gpui::test]
    fn without_a_registration_the_helper_stays_with_the_window(cx: &mut gpui::TestAppContext) {
        let (app, fake) = app(cx);
        fake.state.lock().unwrap().refuse = true;
        switch(&app, true, true, cx);
        assert_eq!(
            app.read_with(cx, |app, _| app.registration.clone()),
            Some(Err("refused".into()))
        );
        assert_eq!(started(&fake), (1, 0));

        // Turned off in the system: left so, until the user turns it on there.
        {
            let mut state = fake.state.lock().unwrap();
            state.refuse = false;
            state.registered = true;
            state.disabled_by_user = true;
        }
        app.update(cx, |app, cx| app.recheck_copy_helper(cx));
        cx.run_until_parked();
        assert_eq!(fake.state.lock().unwrap().registrations, 0);
        assert_eq!(started(&fake), (1, 0));
        fake.state.lock().unwrap().disabled_by_user = false;
        app.update(cx, |app, cx| app.recheck_copy_helper(cx));
        cx.run_until_parked();
        assert_eq!(started(&fake), (1, 1));
    }

    /// A daemon that does not answer is asked once however often About is
    /// opened, and "Copy Info" does not wait for it.
    #[gpui::test]
    fn about_asks_once_and_copies_while_waiting(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        // The answer comes from a thread of its own.
        cx.executor().allow_parking();
        let (app, _) = app(cx);
        let asked = Arc::new(AtomicUsize::new(0));
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        let count = asked.clone();
        app.update(cx, |app, _| {
            app.ask_daemon = Arc::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
                let _ = held.lock().unwrap().recv();
                StatusReply::NoResponse
            });
        });
        for _ in 0..12 {
            app.update(cx, |app, cx| app.open_about(cx));
        }
        cx.run_until_parked();
        let window = cx.update(|cx| about_window::current(cx)).unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let button = visual.debug_bounds("about-copy-info").unwrap();
        visual.simulate_click(button.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        let copied = visual.read_from_clipboard().and_then(|item| item.text());
        let i18n = crate::text::Text::new();
        assert!(
            copied
                .unwrap()
                .contains(&i18n.text("cayenslate_about_checking"))
        );

        release.send(()).unwrap();
        let started = Instant::now();
        while app.read_with(cx, |app, _| app.asking_daemon.is_some()) {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
            cx.run_until_parked();
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let rows = window
            .update(cx, |view, _, _| view.content().rows.clone())
            .unwrap();
        let no_response = i18n.text("cayenslate_about_no_response");
        assert!(rows.iter().any(|(_, value)| *value == no_response));
        // Answered, so the next opening asks again.
        release.send(()).unwrap();
        app.update(cx, |app, cx| app.open_about(cx));
        while app.read_with(cx, |app, _| app.asking_daemon.is_some()) {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
            cx.run_until_parked();
        }
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// Off and on again before the system answered: the last wish is made.
    #[gpui::test]
    fn quick_changes_end_in_the_last_one(cx: &mut gpui::TestAppContext) {
        let (app, fake) = app(cx);
        app.update(cx, |app, cx| {
            app.settings.copy_helper = true;
            for background in [true, false, true] {
                app.settings.copy_helper_background = background;
                app.sync_copy_helper(cx);
            }
        });
        cx.run_until_parked();
        assert!(fake.state.lock().unwrap().registered);
        assert_eq!(started(&fake).1, 1);
    }
}
