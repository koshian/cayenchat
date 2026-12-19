// SPDX-License-Identifier: GPL-3.0-only
//! The copy helper's two ways of running (#1695): tied to the window, or in
//! the background, started at login and kept after the window closes.
//!
//! The settings file says what is wanted ([`wanted`]) and the system's login
//! registration whether it may stay in the background ([`reconcile`]). The
//! window always starts a helper tied to it while the watch is on, and starts
//! a background one too (`copy-helper --resident`, also what the login
//! registration starts) when that is registered. The background one reads the
//! same two and ends itself when they no longer ask for it, or ask for another
//! key; the window's then takes the watch over, so the window need not notice.

use std::process::Command;
use std::thread::JoinHandle;
use std::time::Duration;

use cayenchat_translate_ui::copy_helper::{self, Helper};
use cayenchat_ui_common::login_item::Status;
use cayenslate::{Settings, panel, settings};

use crate::app::usable_saved_key;

/// The argument after `copy-helper` of a helper in the background.
pub const RESIDENT_ARG: &str = "--resident";

/// What the settings ask of the helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub background: bool,
    /// `None` is the double copy.
    pub key: Option<String>,
}

pub fn wanted(settings: &Settings) -> Option<Want> {
    settings.copy_helper.then(|| Want {
        background: settings.copy_helper_background,
        key: usable_saved_key(settings.copy_helper_key.as_deref()).map(str::to_owned),
    })
}

/// The system's side of the helper: its login registration and its processes.
/// Tests stand in for it.
pub trait System: Send + Sync {
    fn status(&self) -> Result<Status, String>;
    /// Registers the background helper for login. Leaves a registration the
    /// user turned off in the system's settings turned off.
    fn register(&self) -> Result<(), String>;
    fn unregister(&self) -> Result<(), String>;
    /// Starts the helper tied to the window; `None` when it could not be
    /// started.
    fn start(&self, want: &Want) -> Option<Helper>;
    /// Starts the background helper; the thread is finished once it ended.
    fn start_resident(&self) -> Option<JoinHandle<()>>;
}

/// Makes the login registration what is `wanted` and answers its state after
/// that. What the user turned off in the system is not turned on again.
pub fn reconcile(wanted: bool, system: &dyn System) -> Result<Status, String> {
    let status = system.status()?;
    if wanted {
        if status != Status::DisabledByUser
            && let Err(error) = system.register()
        {
            // macOS refuses to register what the user turned off; that is a
            // state to show, not a failure.
            return match system.status() {
                Ok(Status::DisabledByUser) => Ok(Status::DisabledByUser),
                _ => Err(error),
            };
        }
    } else if matches!(status, Status::Enabled | Status::DisabledByUser) {
        system.unregister()?;
    }
    system.status()
}

/// The key a background helper is to wait for, `None` when it is not to run.
fn resident_key(settings: &Settings, system: &dyn System) -> Option<Option<String>> {
    let want = wanted(settings).filter(|want| want.background)?;
    // A state that cannot be read ends nothing.
    (system.status() != Ok(Status::DisabledByUser)).then_some(want.key)
}

/// Whether a background helper waiting for `key` is still what is asked for.
fn still_wanted(settings: &Settings, system: &dyn System, key: &Option<String>) -> bool {
    resident_key(settings, system).as_ref() == Some(key)
}

/// How often a background helper looks whether it is still wanted.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How long a new background helper waits for the one before it, which ends
/// at its next look when the settings changed.
const HANDOVER: Duration = Duration::from_secs(10);

/// The process of `copy-helper --resident`; the result is the exit status. It
/// loads no model and opens no window until a double copy or the key.
pub fn run_resident(system: &'static dyn System) -> i32 {
    let current = || {
        settings::load()
            .ok()
            .and_then(|settings| resident_key(&settings, system))
    };
    if current().is_none() {
        return 0;
    }
    let (Ok(watch), Ok(door)) = (
        cayenchat_storage::copy_helper_lock_path(),
        cayenchat_storage::cayenslate_ipc_path(),
    ) else {
        return 1;
    };
    // One background helper at a time, however many logins and windows asked.
    let only = watch.with_file_name("cayenslate-resident.lock");
    let _only = match copy_helper::lock_within(&only, Duration::from_millis(100), HANDOVER) {
        Ok(Some(file)) => file,
        Ok(None) => return 0,
        Err(_) => return 1,
    };
    let Some(key) = current() else {
        return 0;
    };
    let watched = key.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(LOOK_EVERY);
            // A file that cannot be read for a moment changes nothing.
            if let Ok(settings) = settings::load()
                && !still_wanted(&settings, system, &watched)
            {
                std::process::exit(0);
            }
        }
    });
    // Looked at again at each double copy or key press, before the clipboard
    // is read: one turned off or given another key since the last look reads
    // nothing.
    let allowed = || settings::load().is_ok_and(|settings| still_wanted(&settings, system, &key));
    copy_helper::run(&watch, key.as_deref(), allowed, |text| {
        // The road of `cayenslate --panel`: the window is started when it is
        // not running, and a text it refuses is not sent anywhere else.
        let _ = panel::open_panel(
            &door,
            &copy_helper::panel_request(text),
            panel::start_window,
            panel::start_wait(),
        );
    })
}

/// The real system.
pub struct Os;

impl System for Os {
    fn status(&self) -> Result<Status, String> {
        platform::status()
    }

    fn register(&self) -> Result<(), String> {
        platform::register()
    }

    fn unregister(&self) -> Result<(), String> {
        platform::unregister()
    }

    fn start(&self, want: &Want) -> Option<Helper> {
        if !cfg!(any(target_os = "macos", target_os = "windows")) || cfg!(test) {
            return None;
        }
        let door = cayenchat_storage::cayenslate_ipc_path().ok()?;
        let lock = cayenchat_storage::copy_helper_lock_path().ok()?;
        Helper::start(&door, &lock, want.key.as_deref())
    }

    fn start_resident(&self) -> Option<JoinHandle<()>> {
        if !cfg!(any(target_os = "macos", target_os = "windows")) || cfg!(test) {
            return None;
        }
        let mut command = Command::new(std::env::current_exe().ok()?);
        command.args(["copy-helper", RESIDENT_ARG]);
        // A test build's new directory is this launch's: the helper reads the
        // settings it was started for.
        #[cfg(feature = "test-build")]
        command.env(
            "CAYENCHAT_TEST_DIR",
            cayenchat_storage::test_build_directory().ok()?,
        );
        copy_helper::spawn_detached(command)
    }
}

/// A launch agent inside the app bundle, which the package puts there
/// (`cayenslate-package.yml`); it runs `copy-helper --resident`. A test build
/// is another bundle, so its agent is another registration.
#[cfg(target_os = "macos")]
mod platform {
    use cayenchat_ui_common::login_item::{Status, service};
    use objc2::rc::{Retained, autoreleasepool};
    use objc2_foundation::NSString;
    use objc2_service_management::SMAppService;

    const PLIST: &str = "com.cayenchat.cayenslate.copy-helper.plist";

    fn agent() -> Retained<SMAppService> {
        // SAFETY: a plain message send with a constant name.
        unsafe { SMAppService::agentServiceWithPlistName(&NSString::from_str(PLIST)) }
    }

    pub fn status() -> Result<Status, String> {
        // Asked every second by a background helper, which has no run loop
        // to drain a pool.
        Ok(autoreleasepool(|_| service::status(&agent())))
    }

    pub fn register() -> Result<(), String> {
        let agent = agent();
        // Registering what is registered is an error to the system.
        if service::status(&agent) == Status::Enabled {
            return Ok(());
        }
        service::register(&agent)
    }

    pub fn unregister() -> Result<(), String> {
        service::unregister(&agent())
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use cayenchat_ui_common::login_item::{Status, run_key};

    use super::RESIDENT_ARG;

    /// An isolated test build registers apart from the real Cayenslate.
    const VALUE: &str = if cfg!(feature = "test-build") {
        "Cayenslate (isolated test)"
    } else {
        "Cayenslate"
    };

    pub fn status() -> Result<Status, String> {
        run_key::status(VALUE)
    }

    pub fn register() -> Result<(), String> {
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        // Written again each time, so a folder that was moved is found.
        run_key::register(
            VALUE,
            &format!("\"{}\" copy-helper {RESIDENT_ARG}", executable.display()),
        )
    }

    pub fn unregister() -> Result<(), String> {
        run_key::remove(VALUE)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use cayenchat_ui_common::login_item::Status;

    pub fn status() -> Result<Status, String> {
        Ok(Status::Unavailable)
    }

    pub fn register() -> Result<(), String> {
        Err("not supported on this platform".into())
    }

    pub fn unregister() -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
pub mod fake {
    use std::sync::Mutex;
    use std::sync::mpsc::{Sender, channel};

    use super::*;

    /// A system that only notes what was asked of it.
    #[derive(Default)]
    pub struct Fake {
        pub state: Mutex<State>,
    }

    #[derive(Default)]
    pub struct State {
        pub registered: bool,
        pub disabled_by_user: bool,
        pub refuse: bool,
        pub registrations: usize,
        /// The helpers tied to the window asked for.
        pub started: Vec<Want>,
        /// The background helpers started; dropping or sending on one ends it.
        pub residents: Vec<Sender<()>>,
    }

    impl System for Fake {
        fn status(&self) -> Result<Status, String> {
            let state = self.state.lock().unwrap();
            Ok(match (state.registered, state.disabled_by_user) {
                (false, _) => Status::Disabled,
                (true, false) => Status::Enabled,
                (true, true) => Status::DisabledByUser,
            })
        }

        fn register(&self) -> Result<(), String> {
            let mut state = self.state.lock().unwrap();
            if state.refuse {
                return Err("refused".into());
            }
            state.registered = true;
            state.registrations += 1;
            Ok(())
        }

        fn unregister(&self) -> Result<(), String> {
            self.state.lock().unwrap().registered = false;
            Ok(())
        }

        fn start(&self, want: &Want) -> Option<Helper> {
            self.state.lock().unwrap().started.push(want.clone());
            None
        }

        fn start_resident(&self) -> Option<JoinHandle<()>> {
            let (end, ended) = channel();
            self.state.lock().unwrap().residents.push(end);
            Some(std::thread::spawn(move || {
                let _ = ended.recv();
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;

    fn settings(copy_helper: bool, background: bool) -> Settings {
        Settings {
            copy_helper,
            copy_helper_background: background,
            ..Default::default()
        }
    }

    #[test]
    fn the_background_needs_both_switches() {
        assert_eq!(wanted(&settings(false, true)), None);
        assert!(!wanted(&settings(true, false)).unwrap().background);
        assert!(wanted(&settings(true, true)).unwrap().background);
        let fake = Fake::default();
        assert_eq!(resident_key(&settings(true, false), &fake), None);
        assert_eq!(resident_key(&settings(false, true), &fake), None);
        assert_eq!(resident_key(&settings(true, true), &fake), Some(None));
    }

    #[test]
    fn a_background_helper_follows_the_key_and_the_systems_switch() {
        let fake = Fake::default();
        let mut settings = settings(true, true);
        settings.copy_helper_key = Some("ctrl-shift-t".into());
        assert_eq!(
            resident_key(&settings, &fake),
            Some(Some("ctrl-shift-t".into()))
        );
        fake.register().unwrap();
        fake.state.lock().unwrap().disabled_by_user = true;
        assert_eq!(resident_key(&settings, &fake), None);
    }

    #[test]
    fn a_background_helper_reads_only_what_is_still_asked_for() {
        let fake = Fake::default();
        let key = None;
        assert!(still_wanted(&settings(true, true), &fake, &key));
        assert!(!still_wanted(&settings(false, true), &fake, &key));
        assert!(!still_wanted(&settings(true, false), &fake, &key));
        let mut other = settings(true, true);
        other.copy_helper_key = Some("f9".into());
        assert!(!still_wanted(&other, &fake, &key));
    }

    #[test]
    fn registration_follows_the_wish_but_not_over_the_users_own_switch() {
        let fake = Fake::default();
        assert_eq!(reconcile(false, &fake), Ok(Status::Disabled));
        assert_eq!(reconcile(true, &fake), Ok(Status::Enabled));
        assert_eq!(reconcile(false, &fake), Ok(Status::Disabled));

        fake.register().unwrap();
        fake.state.lock().unwrap().disabled_by_user = true;
        let before = fake.state.lock().unwrap().registrations;
        assert_eq!(reconcile(true, &fake), Ok(Status::DisabledByUser));
        assert_eq!(fake.state.lock().unwrap().registrations, before);
        assert_eq!(reconcile(false, &fake), Ok(Status::Disabled));

        fake.state.lock().unwrap().refuse = true;
        assert_eq!(reconcile(true, &fake), Err("refused".into()));
    }
}
