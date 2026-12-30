// SPDX-License-Identifier: GPL-3.0-only
//! The settings file as this app reads and writes it. The rules are here;
//! `disk` is `cayenchat_storage`'s file. A test never touches the user's own
//! file: `disk` is then in memory, and unless the test holds a `TestFile`
//! there is no file and a write is dropped.

use cayenchat_storage::Settings;
use std::marker::PhantomData;

pub(crate) use disk::{load, load_leftovers, save_leftovers};

/// The right to write the file, kept from every other writer (other threads
/// and other programs) until dropped. A read the write depends on belongs
/// under it (#1907): hold it only across small file operations, never across
/// a store copy or an await. Every write here takes it too, on its own when
/// this thread does not already hold it, so a guard stays on its thread.
pub(crate) struct Writing(Option<disk::Lock>, PhantomData<*const ()>);

thread_local! {
    static HOLDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn writing() -> Result<Writing, String> {
    if HOLDING.get() {
        return Ok(Writing(None, PhantomData));
    }
    let lock = disk::lock()?;
    HOLDING.set(true);
    Ok(Writing(Some(lock), PhantomData))
}

impl Drop for Writing {
    fn drop(&mut self) {
        if self.0.is_some() {
            HOLDING.set(false);
        }
    }
}

/// Changes the file as it is now, and returns what it holds afterwards with
/// what `edit` returned. Everything but the settings window's form is saved
/// this way: no other writer comes between the read and the write, so only
/// what `edit` touches can change.
///
/// Without a file `edit` starts from the defaults, as the app does at launch:
/// the copy a window still holds is not written back, since the user may have
/// moved the file away (#1922). A file that cannot be read is an error and
/// stays as it is. Nothing is written when `edit` fails or changes nothing.
pub(crate) fn update<T>(
    edit: impl FnOnce(&mut Settings) -> Result<T, String>,
) -> Result<(Settings, T), String> {
    let _writing = writing()?;
    let before = load()?.unwrap_or_default();
    let mut settings = before.clone();
    let result = edit(&mut settings)?;
    if settings != before {
        disk::write(&settings)?;
    }
    Ok((settings, result))
}

/// Writes `settings` whole, except that the credential backend stays what the
/// file holds: only `set_credential_backend` changes it (CRED-3). A snapshot
/// taken before a move of the secrets therefore cannot write the old store
/// back. A file that cannot be read is not replaced: it may be a newer
/// version's, or damaged but still worth repairing.
pub(crate) fn save(settings: &Settings) -> Result<(), String> {
    let _writing = writing()?;
    disk::write(&with_backend_of(load()?.as_ref(), settings))
}

/// Replaces the file with `settings` after copying the old one beside it;
/// returns where the copy is (`None` when there was no file). Like `save`, it
/// keeps the credential backend the file holds, so an import cannot write
/// back a store the secrets have been moved out of. An unreadable file is
/// replaced too, since the copy keeps it.
pub(crate) fn replace(settings: &Settings) -> Result<Option<std::path::PathBuf>, String> {
    let _writing = writing()?;
    let file = load().ok().flatten();
    disk::replace(&with_backend_of(file.as_ref(), settings))
}

fn with_backend_of(file: Option<&Settings>, settings: &Settings) -> Settings {
    let mut settings = settings.clone();
    if let Some(file) = file {
        settings.credential_backend = file.credential_backend;
    }
    settings
}

/// Records `kind` as the credential backend in the file as it is now,
/// changing nothing else. Without a file, `fallback` is written when there
/// has been none yet, or its error is returned when the file is gone (#1938).
/// It returns once the file is on disk: the caller deletes the old store's
/// secrets next, and a power loss must not leave the old choice with them
/// gone. Only the store thread calls it, so the wait does not stall the UI.
pub(crate) fn set_credential_backend(
    kind: cayenchat_storage::CredentialBackendKind,
    fallback: Result<&Settings, &str>,
) -> Result<(), String> {
    let _writing = writing()?;
    let mut settings = match load()? {
        Some(settings) => settings,
        None => fallback.map_err(str::to_owned)?.clone(),
    };
    settings.credential_backend = kind;
    disk::write_durable(&settings)
}

#[cfg(not(test))]
mod disk {
    use cayenchat_storage::{
        Settings,
        credentials::leftovers::{self, Leftovers},
    };

    pub(super) use cayenchat_storage::{
        SettingsLock as Lock, lock_writes as lock, save as write, save_durable as write_durable,
        transfer::replace_settings as replace,
    };

    pub(crate) fn load() -> Result<Option<Settings>, String> {
        cayenchat_runtime::load_settings()
    }

    /// The record of originals a switch of the credential backend could not
    /// delete (#1208). It is a file of its own, so a whole-file save of an
    /// older settings snapshot, an import or an export neither erases nor
    /// copies it. Only the store thread writes it, one job at a time.
    pub(crate) fn load_leftovers() -> Result<Leftovers, String> {
        Leftovers::load(&leftovers::path()?)
    }

    pub(crate) fn save_leftovers(leftovers: &Leftovers) -> Result<(), String> {
        leftovers.save(&leftovers::path()?)
    }
}

/// The settings file of the running test, in memory.
#[cfg(test)]
mod disk {
    use super::{SharedState, share, with_state};
    use cayenchat_storage::{Settings, credentials::leftovers::Leftovers};

    pub(crate) struct Lock(SharedState);

    pub(super) fn lock() -> Result<Lock, String> {
        with_state(|state| {
            if state.locked_elsewhere {
                return Err("another program is writing the settings file".to_owned());
            }
            state.events.push("lock");
            Ok(())
        })?;
        Ok(Lock(share()))
    }

    impl Drop for Lock {
        fn drop(&mut self) {
            self.0.lock().unwrap().events.push("unlock");
        }
    }

    pub(crate) fn load() -> Result<Option<Settings>, String> {
        with_state(|state| {
            if state.unreadable {
                return Err("cannot read the settings file".into());
            }
            state.events.push("load");
            Ok(state.file.clone())
        })
    }

    pub(super) fn write(settings: &Settings) -> Result<(), String> {
        with_state(|state| {
            state.events.push("save");
            if state.failing {
                return Err("cannot write the settings file".into());
            }
            if state.enabled {
                state.file = Some(settings.clone());
            }
            Ok(())
        })
    }

    pub(super) fn write_durable(settings: &Settings) -> Result<(), String> {
        write(settings)?;
        if with_state(|state| state.fail_after_replace) {
            return Err("cannot flush the settings directory".into());
        }
        Ok(())
    }

    pub(super) fn replace(settings: &Settings) -> Result<Option<std::path::PathBuf>, String> {
        let backup = with_state(|state| state.file.clone()).map(|_| "settings-backup.json".into());
        write(settings).map(|()| backup)
    }

    pub(crate) fn load_leftovers() -> Result<Leftovers, String> {
        with_state(|state| {
            if state.leftovers_unreadable {
                return Err("cannot read the record of leftover credentials".into());
            }
            Ok(state.leftovers.clone())
        })
    }

    pub(crate) fn save_leftovers(leftovers: &Leftovers) -> Result<(), String> {
        with_state(|state| {
            if state.leftovers_unwritable {
                return Err("cannot write the record of leftover credentials".into());
            }
            state.leftovers = leftovers.clone();
            Ok(())
        })
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestState {
    leftovers: cayenchat_storage::credentials::leftovers::Leftovers,
    leftovers_unreadable: bool,
    leftovers_unwritable: bool,
    /// `None` while no test holds a file; then the file's content.
    file: Option<Settings>,
    enabled: bool,
    failing: bool,
    unreadable: bool,
    /// `set_credential_backend` changes the file, then reports an error, as a
    /// failed flush of the directory after the rename does.
    fail_after_replace: bool,
    /// Another program holds the write lock.
    locked_elsewhere: bool,
    /// Loads, saves and the write lock taken and given back, in order.
    events: Vec<&'static str>,
}

/// Makes the write lock look held by another program, or free again.
#[cfg(test)]
pub(crate) fn lock_elsewhere(locked: bool) {
    with_state(|state| state.locked_elsewhere = locked);
}

/// The events since the last call.
#[cfg(test)]
pub(crate) fn take_events() -> Vec<&'static str> {
    with_state(|state| std::mem::take(&mut state.events))
}

/// What a test's file is made of. Each test thread has its own, so tests do
/// not meet; the credential store thread of a test shares its starter's
/// (`share`, `adopt`), as the real one shares the real file.
#[cfg(test)]
pub(crate) type SharedState = std::sync::Arc<std::sync::Mutex<TestState>>;

#[cfg(test)]
thread_local! {
    static STATE: std::cell::RefCell<SharedState> = std::cell::RefCell::new(SharedState::default());
}

#[cfg(test)]
fn with_state<T>(f: impl FnOnce(&mut TestState) -> T) -> T {
    let state = STATE.with_borrow(Clone::clone);
    let mut state = state.lock().unwrap();
    f(&mut state)
}

/// The test file of this thread, to give to a thread it starts.
#[cfg(test)]
pub(crate) fn share() -> SharedState {
    STATE.with_borrow(Clone::clone)
}

/// Makes this thread use the test file of the thread that started it.
#[cfg(test)]
pub(crate) fn adopt(state: SharedState) {
    STATE.with_borrow_mut(|own| *own = state);
}

/// Makes saving fail (or work again) to test what a failed save leaves.
#[cfg(test)]
pub(crate) fn fail_saves(failing: bool) {
    with_state(|state| state.failing = failing);
}

/// Makes loading fail (or work again), as an unsupported or damaged file does.
#[cfg(test)]
pub(crate) fn fail_loads(failing: bool) {
    with_state(|state| state.unreadable = failing);
}

/// Makes the record of leftover credentials unreadable or unwritable.
#[cfg(test)]
pub(crate) fn break_leftovers(unreadable: bool, unwritable: bool) {
    with_state(|state| {
        state.leftovers_unreadable = unreadable;
        state.leftovers_unwritable = unwritable;
    });
}

/// Makes `set_credential_backend` fail after it replaced the file.
#[cfg(test)]
pub(crate) fn fail_set_backend_after_replace(failing: bool) {
    with_state(|state| state.fail_after_replace = failing);
}

/// The directory of the imported themes (#962).
#[cfg(not(test))]
pub(crate) fn library_directory() -> Result<std::path::PathBuf, String> {
    cayenchat_storage::theme_file::library_directory()
}

/// The directory of the wallpapers that applied themes left (#962).
#[cfg(not(test))]
pub(crate) fn wallpaper_directory() -> Result<std::path::PathBuf, String> {
    cayenchat_storage::theme_file::wallpaper_directory()
}

#[cfg(test)]
thread_local! {
    /// Where a test keeps themes and wallpapers; without one there are none.
    static THEME_ROOT: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Points the theme directories of the running test at `root`.
#[cfg(test)]
pub(crate) fn use_theme_root(root: &std::path::Path) {
    THEME_ROOT.with_borrow_mut(|dir| *dir = Some(root.to_owned()));
}

#[cfg(test)]
pub(crate) fn library_directory() -> Result<std::path::PathBuf, String> {
    THEME_ROOT
        .with_borrow(Clone::clone)
        .map(|root| root.join("themes"))
        .ok_or_else(|| "no theme directory in this test".to_owned())
}

#[cfg(test)]
pub(crate) fn wallpaper_directory() -> Result<std::path::PathBuf, String> {
    THEME_ROOT
        .with_borrow(Clone::clone)
        .map(|root| root.join("wallpapers"))
        .ok_or_else(|| "no theme directory in this test".to_owned())
}

/// Notes in the settings file whether the upload token of `provider` is
/// saved, and returns the note as it is then (#642).
pub(crate) fn note_upload_token(
    provider: &str,
    saved: bool,
) -> Result<Option<Vec<String>>, String> {
    update(|settings| {
        settings.image_upload.note_token(provider, saved);
        Ok(())
    })
    .map(|(settings, ())| settings.image_upload.token_saved)
}

/// The in-memory file of the running test, gone again when dropped.
#[cfg(test)]
pub(crate) struct TestFile;

#[cfg(test)]
impl TestFile {
    pub(crate) fn with(settings: &Settings) -> Self {
        with_state(|state| state.enabled = true);
        let _ = save(settings);
        Self
    }

    /// No file there, but a save would make one.
    pub(crate) fn gone() -> Self {
        with_state(|state| {
            state.enabled = true;
            state.file = None;
        });
        Self
    }
}

#[cfg(test)]
impl Drop for TestFile {
    fn drop(&mut self) {
        with_state(|state| *state = TestState::default());
        THEME_ROOT.with_borrow_mut(|dir| *dir = None);
    }
}

#[cfg(test)]
mod tests {
    use crate::localization::Key;
    use std::sync::Arc;

    use cayenchat_storage::credentials::{CredentialBackend, MemoryBackend};
    use cayenchat_storage::{
        Appearance, CredentialBackendKind, CredentialError, CredentialStore, Secret, SecretKey,
        Settings, ThemeMode,
    };
    use gpui::{Focusable, TestAppContext};

    use super::TestFile;
    use crate::{
        SettingsWindow, secrets,
        settings_window::{Credential, SettingsTab},
        settings_with_channels,
    };

    /// A server whose identity is complete, so Connect gets past validation.
    fn connectable(channels: &str) -> Settings {
        let mut settings = settings_with_channels(channels);
        let profile = settings.selected_profile_mut().unwrap();
        profile.nickname = "nick".into();
        profile.username = "user".into();
        profile.use_tls = true;
        settings
    }

    fn open<'a>(
        settings: &Settings,
        cx: &'a mut TestAppContext,
    ) -> (
        gpui::Entity<SettingsWindow>,
        &'a mut gpui::VisualTestContext,
    ) {
        // The credential store works on its own thread; its completion wakes
        // the test scheduler from outside, which GPUI 0.3 refuses unless
        // allowed before the work starts.
        cx.executor().allow_parking();
        cx.update(|cx| {
            if !cx.has_global::<secrets::Credentials>() {
                secrets::install_memory(cx);
            }
            cx.set_global(crate::theme::Theme::new(
                ThemeMode::Light,
                gpui::WindowAppearance::Light,
                &Appearance::default(),
            ));
        });
        let owner = cx.add_window(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        // As `open_settings_tab` does, from the read the values come from.
        let file_seen = matches!(super::load(), Ok(Some(_)));
        let (form, cx) = cx.add_window_view(|window, cx| {
            let mut form = SettingsWindow::new(owner, settings.clone(), window, cx);
            form.file_seen = file_seen;
            form
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (form, cx)
    }

    #[test]
    fn an_update_reads_and_writes_under_one_lock_and_only_when_it_changes_something() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        super::take_events();
        let edit = |show| {
            super::update(|settings| {
                settings.show_toolbar = show;
                Ok(())
            })
        };

        assert!(!edit(false).unwrap().0.show_toolbar);
        assert_eq!(super::take_events(), ["lock", "load", "save", "unlock"]);
        edit(false).unwrap();
        assert_eq!(super::take_events(), ["lock", "load", "unlock"]);
        super::update(|settings| {
            settings.servers.clear();
            Err::<(), _>("refused".into())
        })
        .unwrap_err();
        assert_eq!(super::take_events(), ["lock", "load", "unlock"]);
        super::lock_elsewhere(true);
        edit(true).unwrap_err();
        super::lock_elsewhere(false);

        let mut expected = settings;
        expected.show_toolbar = false;
        assert_eq!(super::load().unwrap().unwrap(), expected);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        super::fail_loads(true);
        super::save(&Settings::default()).unwrap_err();
        super::update(|settings| {
            settings.show_toolbar = false;
            Ok(())
        })
        .unwrap_err();
        super::fail_loads(false);
        assert_eq!(super::load().unwrap().unwrap(), settings);
    }

    /// The file was moved away while the app ran (#1922).
    #[gpui::test]
    fn a_view_choice_does_not_bring_back_the_servers_of_a_file_that_is_gone(
        cx: &mut TestAppContext,
    ) {
        crate::support::install_test_globals(cx);
        let settings = settings_with_channels("#a");
        let _file = TestFile::gone();
        let (chat, cx) = cx.add_window_view(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        chat.update_in(cx, |chat, window, cx| {
            chat.toggle_toolbar(&crate::ToggleToolbar, window, cx);
        });
        let mut expected = Settings::default();
        expected.show_toolbar = false;
        assert_eq!(super::load().unwrap().unwrap(), expected);
    }

    /// The same for the chat window's server order (#1922).
    #[gpui::test]
    fn moving_a_server_does_not_bring_back_the_servers_of_a_file_that_is_gone(
        cx: &mut TestAppContext,
    ) {
        crate::support::install_test_globals(cx);
        let mut settings = settings_with_channels("#a");
        let mut second = settings.servers[0].clone();
        second.id = "second".into();
        settings.servers.push(second);
        let _file = TestFile::gone();
        let (chat, cx) = cx.add_window_view(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        chat.update_in(cx, |chat, window, cx| {
            let network = chat.network_of_profile("second").unwrap();
            chat.server_menu = Some(crate::ServerMenu {
                position: gpui::point(gpui::px(0.), gpui::px(0.)),
                network,
            });
            chat.move_server(true, window, cx);
        });
        assert_eq!(super::load().unwrap(), None);
    }

    /// A theme another program saved is shown when the order is saved, not
    /// only taken into the window's copy (#1943).
    #[gpui::test]
    fn moving_a_server_applies_what_another_program_saved(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        let mut settings = settings_with_channels("#a");
        settings.theme = ThemeMode::Light;
        let mut second = settings.servers[0].clone();
        second.id = "second".into();
        settings.servers.push(second);
        let _file = TestFile::with(&settings);
        let (chat, cx) = cx.add_window_view(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        super::update(|file| {
            file.theme = ThemeMode::Dark;
            Ok(())
        })
        .unwrap();
        chat.update_in(cx, |chat, window, cx| {
            let network = chat.network_of_profile("second").unwrap();
            chat.server_menu = Some(crate::ServerMenu {
                position: gpui::point(gpui::px(0.), gpui::px(0.)),
                network,
            });
            chat.move_server(true, window, cx);
            assert_eq!(chat.theme_mode, ThemeMode::Dark);
            assert_eq!(chat.saved.theme, ThemeMode::Dark);
            assert_eq!(chat.saved.servers[0].id, "second");
        });
    }

    #[gpui::test]
    fn the_auto_join_dialog_edits_toggles_reorders_and_deletes(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a,-#b,#c");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let channels = |form: &SettingsWindow, cx: &gpui::App| {
            form.settings.channels.read(cx).text().to_owned()
        };

        form.update_in(cx, |form, window, cx| form.open_auto_join(window, cx));
        form.update(cx, |form, cx| {
            form.edit_auto_join(|rows| rows[1].enabled = true, cx);
            form.edit_auto_join(|rows| rows[0].enabled = false, cx);
            form.edit_auto_join(
                |rows| {
                    rows.remove(1);
                },
                cx,
            );
            let name = form.auto_join.as_ref().unwrap().rows[0].name.clone();
            name.update(cx, |name, cx| name.set_text("#renamed", cx));
        });
        // However long the pause, the draft stays in the dialog, even when
        // another setting is saved meanwhile (#1981).
        form.update(cx, |form, cx| {
            form.settings
                .nickname
                .update(cx, |field, cx| field.set_text("Other", cx));
            form.autosave_now(None, cx);
        });
        cx.executor()
            .advance_clock(crate::settings_window::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().nickname, "Other");
        assert_eq!(saved.selected_profile().unwrap().channels, "#a,-#b,#c");
        // Save writes the list without the Connection tab's Save button.
        form.update_in(cx, |form, window, cx| {
            assert_eq!(channels(form, cx), "#a,-#b,#c");
            form.save_auto_join(window, cx);
            assert!(form.auto_join.is_none());
            assert_eq!(channels(form, cx), "-#renamed,#c");
            assert!(!form.servers_unsaved(cx));
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().channels, "-#renamed,#c");
        drop(file);
    }

    #[gpui::test]
    fn leaving_the_auto_join_dialog_without_save_drops_the_draft(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let draft = |cx: &mut gpui::VisualTestContext| {
            form.update_in(cx, |form, window, cx| form.open_auto_join(window, cx));
            cx.run_until_parked();
            form.update(cx, |form, cx| {
                let rows = &form.auto_join.as_ref().unwrap().rows;
                assert_eq!(rows.len(), 1);
                let name = rows[0].name.clone();
                assert_eq!(name.read(cx).text(), "#a");
                name.update(cx, |name, cx| name.set_text("#Cay", cx));
            });
            cx.run_until_parked();
        };
        let unchanged = |cx: &mut gpui::VisualTestContext| {
            cx.executor()
                .advance_clock(crate::settings_window::AUTOSAVE_DELAY * 2);
            cx.run_until_parked();
            let saved = super::load().unwrap().unwrap();
            assert_eq!(saved.selected_profile().unwrap().channels, "#a");
        };

        // Cancel.
        draft(cx);
        form.update_in(cx, |form, window, cx| form.close_auto_join(window, cx));
        unchanged(cx);
        // Escape.
        draft(cx);
        cx.simulate_keystrokes("escape");
        assert!(form.read_with(cx, |form, _| form.auto_join.is_none()));
        unchanged(cx);
        // Closing the settings window.
        draft(cx);
        assert!(cx.simulate_close());
        unchanged(cx);
        drop(file);
    }

    #[gpui::test]
    fn a_failed_save_keeps_the_auto_join_draft_for_a_retry(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update_in(cx, |form, window, cx| form.open_auto_join(window, cx));
        form.update(cx, |form, cx| {
            let name = form.auto_join.as_ref().unwrap().rows[0].name.clone();
            name.update(cx, |name, cx| name.set_text("#b", cx));
        });
        super::lock_elsewhere(true);
        form.update_in(cx, |form, window, cx| {
            form.save_auto_join(window, cx);
            let dialog = form.auto_join.as_ref().expect("the dialog stays");
            assert!(dialog.error.is_some());
            assert_eq!(dialog.rows[0].name.read(cx).text(), "#b");
        });
        super::lock_elsewhere(false);
        // A later autosave does not write what was not saved.
        cx.executor()
            .advance_clock(crate::settings_window::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().channels, "#a");
        form.update_in(cx, |form, window, cx| {
            form.save_auto_join(window, cx);
            assert!(form.auto_join.is_none());
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().channels, "#b");
        drop(file);
    }

    #[gpui::test]
    fn only_an_unedited_auto_join_draft_follows_the_file(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let elsewhere = |channels: &'static str, cx: &mut gpui::VisualTestContext| {
            super::update(|file| {
                file.selected_profile_mut().unwrap().channels = channels.into();
                Ok(())
            })
            .unwrap();
            form.update(cx, |form, cx| form.reload_changed_settings(cx));
        };
        let first = |cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, cx| {
                let dialog = form.auto_join.as_ref().unwrap();
                dialog.rows[0].name.read(cx).text().to_owned()
            })
        };

        form.update_in(cx, |form, window, cx| form.open_auto_join(window, cx));
        elsewhere("#b", cx);
        assert_eq!(first(cx), "#b");
        form.update(cx, |form, cx| {
            let name = form.auto_join.as_ref().unwrap().rows[0].name.clone();
            name.update(cx, |name, cx| name.set_text("#mine", cx));
        });
        elsewhere("#c", cx);
        assert_eq!(first(cx), "#mine");
        form.update_in(cx, |form, window, cx| form.save_auto_join(window, cx));
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().channels, "#mine");
        drop(file);
    }

    #[gpui::test]
    fn the_auto_join_dialog_keeps_the_focus_away_from_the_form(cx: &mut TestAppContext) {
        let settings = settings_with_channels("");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let nickname = form.read_with(cx, |form, _| form.settings.nickname.clone());
        let text = |cx: &gpui::App| nickname.read(cx).text().to_owned();
        let before = cx.update(|_, cx| text(cx));
        cx.update(|window, cx| window.focus(&nickname.read(cx).focus_handle(cx), cx));
        form.update_in(cx, |form, window, cx| form.open_auto_join(window, cx));
        cx.simulate_input("X");
        assert_eq!(cx.update(|_, cx| text(cx)), before);

        // Tab and Shift+Tab stay inside the dialog, even with no rows.
        for keys in ["tab", "shift-tab", "tab", "tab"] {
            cx.simulate_keystrokes(keys);
            cx.simulate_input("X");
            let inside = form.update_in(cx, |form, window, cx| {
                form.auto_join
                    .as_ref()
                    .is_some_and(|dialog| dialog.focus.contains_focused(window, cx))
            });
            assert!(inside, "{keys} left the dialog");
        }
        assert_eq!(cx.update(|_, cx| text(cx)), before);
        drop(file);
    }

    #[gpui::test]
    fn tab_in_the_auto_join_dialog_scrolls_its_list_to_the_focused_row(cx: &mut TestAppContext) {
        let names: Vec<String> = (0..14).map(|i| format!("#c{i}")).collect();
        let settings = settings_with_channels(&names.join(","));
        let file = TestFile::with(&settings);
        // The production Tab bindings, which `open` does not install.
        cx.update(|cx| {
            crate::input::bind_keys(false, cx);
            cx.bind_keys(crate::shortcut_bindings(
                cayenchat_storage::ChannelNumberModifier::Ctrl,
                &Default::default(),
                cx,
            ));
        });
        let (form, cx) = open(&settings, cx);
        form.update_in(cx, |form, window, cx| form.open_auto_join(window, cx));
        cx.run_until_parked();
        let state = |form: &gpui::Entity<SettingsWindow>, cx: &mut gpui::VisualTestContext| {
            form.update_in(cx, |form, window, cx| {
                let dialog = form.auto_join.as_ref().unwrap();
                let focused = cayenchat_ui_common::focus_reveal::focused_bounds(window, cx);
                (
                    dialog.scroll.offset().y,
                    dialog.scroll.bounds(),
                    focused,
                    gpui::px(0.),
                )
            })
        };
        let (_, _, _, pane_before) = state(&form, cx);
        assert!(form.read_with(cx, |form, _| {
            form.auto_join.as_ref().unwrap().scroll.max_offset().y > gpui::px(0.)
        }));

        let row_focused = |form: &gpui::Entity<SettingsWindow>,
                           cx: &mut gpui::VisualTestContext,
                           index: usize| {
            form.update_in(cx, |form, window, cx| {
                let rows = &form.auto_join.as_ref().unwrap().rows;
                rows[index].name.focus_handle(cx).is_focused(window)
            })
        };
        let visible = |(_, viewport, focused, _): (_, gpui::Bounds<gpui::Pixels>, Option<_>, _)| {
            let focused: gpui::Bounds<gpui::Pixels> = focused.expect("a row has the focus");
            focused.top() >= viewport.top() && focused.bottom() <= viewport.bottom()
        };

        // Tab from the dialog itself leaves the list; start from the first row.
        form.update_in(cx, |form, window, cx| {
            let first = form.auto_join.as_ref().unwrap().rows[0]
                .name
                .focus_handle(cx);
            window.focus(&first, cx);
        });
        cx.run_until_parked();
        // Forward to the last row: it is shown, and the pane behind stays.
        for _ in 0..100 {
            if row_focused(&form, cx, 13) {
                break;
            }
            cx.simulate_keystrokes("tab");
            // The test platform asks for no further frame; the app does.
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(row_focused(&form, cx, 13));
        cx.run_until_parked();
        let last = state(&form, cx);
        assert!(last.0 < gpui::px(0.), "the list did not follow Tab");
        assert_eq!(last.3, pane_before);
        assert!(visible(last));
        let offset = last.0;

        // Back to the first row: the list returns.
        for _ in 0..100 {
            if row_focused(&form, cx, 0) {
                break;
            }
            cx.simulate_keystrokes("shift-tab");
            // The test platform asks for no further frame; the app does.
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(row_focused(&form, cx, 0));
        let first = state(&form, cx);
        assert!(first.0 > offset, "the list did not follow Shift+Tab");
        assert_eq!(first.3, pane_before);
        assert!(visible(first));

        // A target already in view leaves the list where it is.
        let at = first.0;
        for _ in 0..100 {
            if row_focused(&form, cx, 1) {
                break;
            }
            cx.simulate_keystrokes("tab");
            // The test platform asks for no further frame; the app does.
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(row_focused(&form, cx, 1));
        assert_eq!(state(&form, cx).0, at);

        // Leaving a row and coming back to it after the list was scrolled
        // away must not reuse the place the row painted earlier.
        for _ in 0..100 {
            if row_focused(&form, cx, 0) {
                break;
            }
            cx.simulate_keystrokes("shift-tab");
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(row_focused(&form, cx, 0));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(!row_focused(&form, cx, 0), "Shift+Tab stayed on the row");
        form.update(cx, |form, _| {
            let scroll = &form.auto_join.as_ref().unwrap().scroll;
            let max = scroll.max_offset().y;
            scroll.set_offset(gpui::point(scroll.offset().x, -max));
        });
        for _ in 0..3 {
            if row_focused(&form, cx, 0) {
                break;
            }
            cx.simulate_keystrokes("tab");
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(row_focused(&form, cx, 0));
        let back = state(&form, cx);
        assert!(visible(back), "the list kept the returned row out of view");
        assert_eq!(back.3, pane_before);
        drop(file);
    }

    #[gpui::test]
    fn another_processs_change_is_read_back_instead_of_overwritten(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        // Another process turns a notification off while this window is in
        // the background.
        cx.deactivate_window();
        let mut elsewhere = settings.clone();
        elsewhere.notifications.mentions = false;
        super::save(&elsewhere).unwrap();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| !form.settings.values.notifications.mentions));

        // An edit here is saved on top of it, not of the old copy.
        form.update(cx, |form, cx| {
            form.settings.values.appearance.alternate_rows = true;
            form.autosave_now(None, cx);
        });
        let saved = super::load().unwrap().unwrap();
        assert!(!saved.notifications.mentions);
        assert!(saved.appearance.alternate_rows);
        drop(file);
    }

    #[gpui::test]
    fn another_processs_theme_and_provider_reach_the_chat_window(cx: &mut TestAppContext) {
        let mut settings = settings_with_channels("#a");
        settings.theme = ThemeMode::Light;
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let owner = form.read_with(cx, |form, _| form.owner);

        // Another process changes the theme and the image host while this
        // window is in the background.
        cx.deactivate_window();
        let mut elsewhere = settings.clone();
        elsewhere.theme = ThemeMode::Dark;
        elsewhere.image_upload.provider = Some("elsewhere".into());
        super::save(&elsewhere).unwrap();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let (mode, provider) = cx.update(|_, app| {
            let chat = owner.read(app).unwrap();
            (chat.theme_mode, chat.image_provider.clone())
        });
        assert_eq!(mode, ThemeMode::Dark);
        assert_eq!(provider.as_deref(), Some("elsewhere"));

        // An edit here must not leave the chat window on the older values:
        // the next save compares with what was read back.
        form.update(cx, |form, cx| {
            form.settings.values.appearance.alternate_rows = true;
            form.autosave_now(None, cx);
        });
        let (mode, provider) = cx.update(|_, app| {
            let chat = owner.read(app).unwrap();
            (chat.theme_mode, chat.image_provider.clone())
        });
        assert_eq!(mode, ThemeMode::Dark);
        assert_eq!(provider.as_deref(), Some("elsewhere"));
        drop(file);
    }

    fn upload_settings(provider: &str, saved: bool) -> Settings {
        let mut settings = settings_with_channels("#a");
        settings.image_upload.provider = Some(provider.into());
        settings.image_upload.note_token(provider, saved);
        settings
    }

    #[gpui::test]
    fn showing_the_settings_does_not_read_the_credential_store(cx: &mut TestAppContext) {
        // The store is empty: a read would show "not connected", the note
        // says it is, and a store that fails changes nothing either.
        let settings = upload_settings("imgbb", true);
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        assert!(form.read_with(cx, |form, _| form.upload_connected));
        cx.update(|_, cx| {
            cx.set_global(secrets::Credentials(CredentialStore::with_backend(
                Arc::new(MemoryBackend::unavailable(CredentialBackendKind::System)),
            )));
        });
        form.update(cx, |form, cx| {
            form.refresh_upload_account(cx);
            assert!(form.upload_connected);
        });
        drop(file);
    }

    #[gpui::test]
    fn a_settings_file_without_the_note_reads_the_provider_as_saved(cx: &mut TestAppContext) {
        let mut settings = upload_settings("imgbb", false);
        settings.image_upload.token_saved = None;
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        assert!(form.read_with(cx, |form, _| form.upload_connected));
        drop(file);
    }

    #[gpui::test]
    fn the_upload_token_note_follows_saving_and_deleting(cx: &mut TestAppContext) {
        let settings = upload_settings("imgbb", false);
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let noted = || {
            super::load()
                .unwrap()
                .unwrap()
                .image_upload
                .token_noted("imgbb")
        };
        assert!(!form.read_with(cx, |form, _| form.upload_connected));

        form.update(cx, |form, cx| {
            form.upload_token
                .update(cx, |field, cx| field.set_text("token", cx));
            form.connect_upload_account(cx);
            // The window is held until the note is made.
            assert!(form.store_busy());
            assert!(!form.save_before_leaving(cx));
        });
        cx.run_until_parked();
        assert!(!form.read_with(cx, |form, _| form.store_busy()));
        assert!(form.read_with(cx, |form, _| form.upload_connected));
        assert!(noted());
        let store = cx.update(|_, cx| secrets::store(cx));
        assert!(
            store
                .contains(&cayenchat_storage::SecretKey::uploader_token("imgbb"))
                .unwrap()
        );

        // A deletion the store refuses leaves the note as it was.
        cx.update(|_, cx| {
            cx.set_global(secrets::Credentials(CredentialStore::with_backend(
                Arc::new(MemoryBackend::unavailable(CredentialBackendKind::System)),
            )));
        });
        form.update(cx, |form, cx| form.disconnect_upload_account(cx));
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| form.upload_connected));
        assert!(noted());
        cx.update(|_, cx| cx.set_global(secrets::Credentials(store)));

        form.update(cx, |form, cx| {
            form.disconnect_upload_account(cx);
            assert!(form.store_busy());
        });
        cx.run_until_parked();
        assert!(!form.read_with(cx, |form, _| form.store_busy()));
        assert!(form.read_with(cx, |form, _| !form.upload_connected));
        assert!(!noted());
        drop(file);
    }

    #[gpui::test]
    fn leaving_the_window_saves_what_is_pending(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        form.update(cx, |form, cx| {
            form.settings.values.notifications.private_messages = false;
            cx.notify();
        });
        assert!(
            super::load()
                .unwrap()
                .unwrap()
                .notifications
                .private_messages
        );
        cx.deactivate_window();
        assert!(
            !super::load()
                .unwrap()
                .unwrap()
                .notifications
                .private_messages
        );
        drop(file);
    }

    #[gpui::test]
    fn a_registered_servers_text_is_saved_when_committed_not_while_typing(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        form.update(cx, |form, cx| {
            form.settings
                .channels
                .update(cx, |field, cx| field.set_text("#b", cx));
            // The pause after typing leaves the field alone.
            form.autosave_pause_elapsed(cx);
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().channels, "#a");

        // Leaving the field (or the window) commits it, with no Save.
        form.update(cx, |form, cx| {
            form.autosave_now(None, cx);
            assert!(!form.servers_unsaved(cx));
            assert!(form.status_message().is_none());
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().channels, "#b");
        drop(file);
    }

    #[gpui::test]
    fn a_choice_on_a_registered_server_is_saved_without_save(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            let profile = form.settings.values.selected_profile_mut().unwrap();
            profile.connect_on_startup = !profile.connect_on_startup;
            form.autosave_pause_elapsed(cx);
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(
            saved.selected_profile().unwrap().connect_on_startup,
            !settings.selected_profile().unwrap().connect_on_startup
        );
        drop(file);
    }

    #[gpui::test]
    fn invalid_server_text_keeps_the_saved_server_and_the_typed_text(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let host = settings.selected_profile().unwrap().host.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.settings
                .port
                .update(cx, |field, cx| field.set_text("bad", cx));
            form.settings
                .channels
                .update(cx, |field, cx| field.set_text("#b", cx));
            form.settings.values.notifications.private_messages = false;
            form.autosave_now(None, cx);
            // The bad port is reported, the text stays, nothing of the
            // server was written; other settings still were.
            assert!(form.field_error.is_some());
            assert!(form.status_message().is_some());
            assert_eq!(form.settings.port.read(cx).text(), "bad");
            assert!(form.autosave_error.is_none());
        });
        let saved = super::load().unwrap().unwrap();
        assert!(!saved.notifications.private_messages);
        assert_eq!(saved.selected_profile().unwrap().channels, "#a");

        // An empty hostname is invalid too and never drops the server.
        form.update(cx, |form, cx| {
            form.settings
                .port
                .update(cx, |field, cx| field.set_text("6667", cx));
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text("", cx));
            form.autosave_now(None, cx);
            assert!(form.field_error.is_some());
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().host, host);

        // A hostname the connection would refuse is not saved either.
        form.update(cx, |form, cx| {
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text("bad host", cx));
            form.autosave_now(None, cx);
            assert!(form.field_error.is_some());
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().host, host);

        // Fixing the text saves it and clears the error.
        form.update(cx, |form, cx| {
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text("fixed.example", cx));
            form.autosave_now(None, cx);
            assert!(form.field_error.is_none());
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().host, "fixed.example");
        assert_eq!(saved.selected_profile().unwrap().channels, "#b");
        drop(file);
    }

    #[gpui::test]
    fn a_new_server_is_a_draft_until_save_succeeds(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.settings.values.add_server("new.example");
            form.show_selected_server(cx);
            assert!(!form.shown_server_registered());
            // Leaving the window or any autosave does not register it.
            form.settings.values.notifications.private_messages = false;
            form.autosave_now(None, cx);
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.servers.len(), 1);
        assert!(!saved.notifications.private_messages);

        // A failed save leaves it a draft.
        super::fail_saves(true);
        form.update(cx, |form, cx| {
            form.save_servers(cx);
            assert!(form.feedback.is_some());
            assert!(!form.shown_server_registered());
        });
        super::fail_saves(false);
        assert_eq!(super::load().unwrap().unwrap().servers.len(), 1);

        form.update(cx, |form, cx| {
            form.save_servers(cx);
            assert!(form.feedback.is_none());
            assert!(form.shown_server_registered());
            assert!(!form.servers_unsaved(cx));
        });
        assert_eq!(super::load().unwrap().unwrap().servers.len(), 2);
        drop(file);
    }

    #[gpui::test]
    fn choosing_a_registered_server_is_saved_but_a_draft_selection_is_not(cx: &mut TestAppContext) {
        let mut settings = settings_with_channels("#a");
        let a_id = settings.selected_server.clone();
        let b_id = settings.add_server("b.example").id.clone();
        settings.selected_server = a_id.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.select_server(b_id.clone(), cx);
            form.autosave_now(None, cx);
        });
        assert_eq!(super::load().unwrap().unwrap().selected_server, b_id);

        form.update(cx, |form, cx| {
            form.settings.values.add_server("draft.example");
            form.show_selected_server(cx);
            form.autosave_now(None, cx);
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_server, b_id);
        assert_eq!(saved.servers.len(), 2);
        drop(file);
    }

    #[gpui::test]
    fn removing_the_last_server_is_saved(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.settings.values.remove_selected_server();
            form.show_selected_server(cx);
            form.autosave_now(None, cx);
            assert!(!form.servers_unsaved(cx));
        });
        assert!(super::load().unwrap().unwrap().servers.is_empty());
        drop(file);
    }

    #[gpui::test]
    fn a_server_another_process_added_keeps_its_password(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        // Another process adds a server and stores its password; this window
        // never saw either.
        let mut elsewhere = settings.clone();
        let added = elsewhere.add_server("irc.example.org").clone();
        elsewhere.selected_server = settings.selected_server.clone();
        super::save(&elsewhere).unwrap();
        let store = cx.update(|_, cx| secrets::store(cx));
        store
            .set(&added.server_password_key(), &Secret::new("secret"))
            .unwrap();

        form.update(cx, |form, cx| {
            form.settings.values.appearance.alternate_rows = true;
            form.autosave_now(None, cx);
        });
        assert!(store.contains(&added.server_password_key()).unwrap());
        drop(file);
    }

    #[gpui::test]
    fn saving_a_draft_does_not_register_other_drafts(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let first = settings.selected_server.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.settings.values.add_server("b.example");
            form.show_selected_server(cx);
            // Back to the registered server, then a second draft.
            form.settings.values.selected_server = first;
            form.show_selected_server(cx);
            form.settings.values.add_server("c.example");
            form.show_selected_server(cx);
            form.save_servers(cx);
            assert!(form.feedback.is_none());
        });
        let hosts: Vec<_> = super::load()
            .unwrap()
            .unwrap()
            .servers
            .into_iter()
            .map(|server| server.host)
            .collect();
        assert_eq!(hosts.len(), 2);
        assert!(hosts.contains(&"c.example".to_owned()));
        assert!(!hosts.contains(&"b.example".to_owned()));
        drop(file);
    }

    #[gpui::test]
    fn leaving_after_a_failed_save_is_refused_until_it_succeeds(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        super::fail_saves(true);
        form.update(cx, |form, cx| {
            form.settings.values.notifications.private_messages = false;
            // Asking again never discards the edits.
            for _ in 0..3 {
                assert!(!form.save_before_leaving(cx));
                assert!(form.autosave_error.is_some());
            }
        });
        super::fail_saves(false);
        form.update(cx, |form, cx| {
            assert!(form.save_before_leaving(cx));
            assert!(form.autosave_error.is_none());
        });
        assert!(
            !super::load()
                .unwrap()
                .unwrap()
                .notifications
                .private_messages
        );
        drop(file);
    }

    #[gpui::test]
    fn a_failed_save_leaves_the_draft_unsaved(cx: &mut TestAppContext) {
        let mut settings = settings_with_channels("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.nickname = "nick".into();
        profile.username = "user".into();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.settings
                .channels
                .update(cx, |field, cx| field.set_text("#draft", cx));
        });
        super::fail_saves(true);
        form.update(cx, |form, cx| form.save_servers(cx));
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            assert!(
                form.feedback
                    .as_deref()
                    .is_some_and(|text| text.contains("cannot write the settings file")),
                "the save failure is shown: {:?}",
                form.feedback
            );
            assert!(form.servers_unsaved(cx));
            assert_eq!(form.saved.selected_profile().unwrap().channels, "#a");

            // Another setting autosaves without the text still pending.
            super::fail_saves(false);
            form.settings.values.notifications.private_messages = false;
            form.autosave_pause_elapsed(cx);
        });
        let saved = super::load().unwrap().unwrap();
        assert!(!saved.notifications.private_messages);
        assert_eq!(saved.selected_profile().unwrap().channels, "#a");

        // Save tries the draft again.
        form.update(cx, |form, cx| {
            form.save_servers(cx);
            assert!(form.feedback.is_none());
            assert!(!form.servers_unsaved(cx));
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.selected_profile().unwrap().channels, "#draft");
        drop(file);
    }

    #[gpui::test]
    fn a_registered_servers_password_is_stored_only_by_its_save_button(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let key = settings.selected_profile().unwrap().server_password_key();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));

        // Typing, autosave, Save of the server and leaving do not store it.
        form.update(cx, |form, cx| {
            assert!(form.shown_server_registered());
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("typed", cx));
            form.autosave_now(None, cx);
            form.save_servers(cx);
            assert!(!form.servers_unsaved(cx), "a typed password is not an edit");
            assert!(form.save_before_leaving(cx));
        });
        assert!(!store.contains(&key).unwrap());
        // The Save button writes it, and the note reaches the file.
        form.update_in(cx, |form, window, cx| {
            form.save_credential(Credential::Server, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "typed");
        form.update(cx, |form, cx| {
            assert_eq!(
                form.settings.credential_state(Credential::Server),
                (true, false)
            );
            assert_eq!(form.settings.server_password.read(cx).text(), "");
        });
        assert!(
            super::load()
                .unwrap()
                .unwrap()
                .selected_profile()
                .unwrap()
                .server_password_saved()
        );
        drop(file);
    }

    #[gpui::test]
    fn a_draft_server_gets_only_its_checked_passwords_when_it_is_saved(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        settings.selected_profile_mut().unwrap().sasl_enabled = true;
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));
        let (id, key, sasl_key) = form.update(cx, |form, cx| {
            let server = form.settings.values.add_server("b.example");
            server.nickname = "nick".into();
            server.username = "user".into();
            server.sasl_enabled = true;
            server.sasl_username = "account".into();
            let ids = (
                server.id.clone(),
                server.server_password_key(),
                server.sasl_password_key(),
            );
            form.show_selected_server(cx);
            ids
        });
        form.update_in(cx, |form, window, cx| {
            for which in [Credential::Server, Credential::Sasl] {
                form.settings
                    .credential_field(which)
                    .update(cx, |field, cx| field.set_text("typed", cx));
            }
            // Only the SASL password is checked.
            form.toggle_remember(Credential::Sasl, window, cx);
            // An autosave registers no draft and writes no password.
            form.autosave_now(None, cx);
        });
        assert!(!store.contains(&sasl_key).unwrap());

        form.update(cx, |form, cx| form.save_servers(cx));
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            assert!(form.saved.profile(&id).is_some());
            assert!(form.settings.credential_state(Credential::Sasl).0);
            assert!(
                !form.settings.saved_server_password,
                "its box was not checked"
            );
            assert_eq!(form.settings.server_password.read(cx).text(), "typed");
        });
        assert_eq!(store.get(&sasl_key).unwrap().unwrap().expose(), "typed");
        assert!(!store.contains(&key).unwrap());
        let file_settings = super::load().unwrap().unwrap();
        assert!(file_settings.profile(&id).unwrap().sasl_password_saved());
        assert!(!file_settings.profile(&id).unwrap().server_password_saved());
        drop(file);
    }

    /// Nothing is stored for a new server that is refused, whether by its
    /// input or by the write of the file, and the store keeps what it had.
    #[gpui::test]
    fn a_new_server_that_cannot_be_registered_leaves_no_password(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let other = settings.selected_profile().unwrap().server_password_key();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));
        store.set(&other, &Secret::new("kept")).unwrap();
        let add = |form: &mut SettingsWindow, cx: &mut gpui::Context<SettingsWindow>| {
            form.add_server("irc.example.net", cx);
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("secret", cx));
            form.settings.set_remember(Credential::Server, true);
            form.new_server().unwrap().server_password_key()
        };

        for invalid_port in [true, false] {
            let key = form.update(cx, |form, cx| {
                let key = add(form, cx);
                if invalid_port {
                    form.settings
                        .port
                        .update(cx, |field, cx| field.set_text("0", cx));
                } else {
                    super::fail_saves(true);
                }
                form.save_servers(cx);
                key
            });
            cx.run_until_parked();
            form.update(cx, |form, cx| {
                assert!(form.feedback.is_some());
                assert!(form.new_server().is_some());
                assert_eq!(form.settings.server_password.read(cx).text(), "secret");
                form.cancel_new_server(cx);
                assert!(form.new_server().is_none());
            });
            super::fail_saves(false);
            assert!(!store.contains(&key).unwrap());
            assert_eq!(store.get(&other).unwrap().unwrap().expose(), "kept");
        }
        drop(file);
    }

    /// The store is written only once the server is registered, so a failure
    /// there leaves a registered server whose password can be saved again.
    #[gpui::test]
    fn a_new_server_whose_password_cannot_be_stored_keeps_it_typed(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        cx.update(|_, cx| {
            cx.set_global(secrets::Credentials(CredentialStore::with_backend(
                Arc::new(MemoryBackend::unavailable(CredentialBackendKind::System)),
            )));
        });
        let id = form.update(cx, |form, cx| {
            form.add_server("irc.example.net", cx);
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("secret", cx));
            form.settings.set_remember(Credential::Server, true);
            let id = form.new_server().unwrap().id.clone();
            form.save_servers(cx);
            id
        });
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            assert!(form.feedback.is_some());
            assert!(form.shown_server_registered());
            assert_eq!(
                form.settings.credential_state(Credential::Server),
                (false, false)
            );
            assert_eq!(form.settings.server_password.read(cx).text(), "secret");
        });
        let saved = super::load().unwrap().unwrap();
        assert!(!saved.profile(&id).unwrap().server_password_saved());
        drop(file);
    }

    #[gpui::test]
    fn changing_a_saved_password_keeps_it_until_the_new_one_is_saved(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let key = settings.selected_profile().unwrap().server_password_key();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));
        store.set(&key, &Secret::new("old")).unwrap();
        form.update(cx, |form, cx| {
            // The settings file notes the saved password.
            form.settings
                .values
                .selected_profile_mut()
                .unwrap()
                .set_server_password_saved(true);
            form.settings.show_selected(&form.i18n, cx);
            assert_eq!(
                form.settings.credential_state(Credential::Server),
                (true, false)
            );
        });

        // Change, then Cancel: nothing happened to the saved value.
        form.update_in(cx, |form, window, cx| {
            form.change_credential(Credential::Server, window, cx)
        });
        form.update(cx, |form, cx| {
            assert_eq!(
                form.settings.credential_state(Credential::Server),
                (true, true)
            );
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("half", cx));
            form.cancel_credential_change(Credential::Server, cx);
            assert_eq!(form.settings.server_password.read(cx).text(), "");
        });
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "old");

        // Change and Save replaces it.
        form.update_in(cx, |form, window, cx| {
            form.change_credential(Credential::Server, window, cx);
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("new", cx));
            form.save_credential(Credential::Server, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "new");

        // A failed Save keeps what was saved and says so.
        form.update_in(cx, |form, window, cx| {
            form.change_credential(Credential::Server, window, cx);
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("lost", cx));
        });
        cx.update(|_, cx| {
            cx.set_global(secrets::Credentials(CredentialStore::with_backend(
                Arc::new(MemoryBackend::unavailable(CredentialBackendKind::System)),
            )));
        });
        form.update_in(cx, |form, window, cx| {
            form.save_credential(Credential::Server, window, cx);
        });
        cx.run_until_parked();
        form.update(cx, |form, _| {
            assert!(form.feedback.is_some());
            assert_eq!(
                form.settings.credential_state(Credential::Server),
                (true, true),
                "still being changed"
            );
        });
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "new");
        drop(file);
    }

    #[gpui::test]
    fn a_stale_window_does_not_overwrite_the_password_of_a_moved_server(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let profile = settings.selected_profile().unwrap();
        let (id, key) = (profile.id.clone(), profile.server_password_key());
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));

        // Another client moves the server and saves the new one's password.
        let mut theirs = settings.clone();
        let moved = theirs.profile_mut(&id).unwrap();
        moved.host = "b.example".into();
        moved.set_server_password_saved(true);
        super::save(&theirs).unwrap();
        store.set(&key, &Secret::new("for-b")).unwrap();

        form.update_in(cx, |form, window, cx| {
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("for-a", cx));
            form.save_credential(Credential::Server, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "for-b");
        form.update(cx, |form, _| {
            let refused = form.i18n.text(Key::CredentialDestinationChanged);
            assert!(form.feedback.as_ref().unwrap().contains(&refused));
        });
        // Nothing of the old server is written back either.
        assert_eq!(super::load().unwrap().unwrap(), theirs);
        drop(file);
    }

    #[gpui::test]
    fn a_stale_window_does_not_delete_the_password_of_a_moved_server(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.set_server_password_saved(true);
        let (id, key) = (profile.id.clone(), profile.server_password_key());
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));

        let mut theirs = settings.clone();
        theirs.profile_mut(&id).unwrap().host = "b.example".into();
        super::save(&theirs).unwrap();
        store.set(&key, &Secret::new("for-b")).unwrap();

        form.update(cx, |form, cx| {
            form.delete_credential(Credential::Server, cx);
        });
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "for-b");
        form.update(cx, |form, _| {
            let refused = form.i18n.text(Key::CredentialDestinationChanged);
            assert!(form.feedback.as_ref().unwrap().contains(&refused));
        });
        // B's saved note stays.
        assert_eq!(super::load().unwrap().unwrap(), theirs);
        drop(file);
    }

    #[gpui::test]
    fn a_late_delete_result_keeps_the_note_of_a_moved_server(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.set_server_password_saved(true);
        profile.sasl_key_saved = true;
        profile.filehost.bearer_saved = true;
        let shown = profile.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        // The store deleted the old entries. Before the window hears of it,
        // another client moves the server and saves the new one's secrets.
        let mut theirs = settings.clone();
        let moved = theirs.profile_mut(&shown.id).unwrap();
        moved.host = "b.example".into();
        super::save(&theirs).unwrap();

        form.update(cx, |form, cx| {
            form.credential_done(Credential::Server, &shown.id, Ok(()), Some(&shown), cx);
            form.credential_done(
                Credential::FileHostBearer,
                &shown.id,
                Ok(()),
                Some(&shown),
                cx,
            );
            form.key_done(&shown.id, Ok(()), Some(&shown), cx);
        });
        assert_eq!(super::load().unwrap().unwrap(), theirs);
        // Nor did the window drop its own notes.
        form.read_with(cx, |form, _| {
            let state = form.settings.credential_state(Credential::Server);
            assert_eq!(state, (true, false));
        });
        drop(file);
    }

    #[gpui::test]
    fn a_delete_result_clears_the_note_of_a_server_that_stayed(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.set_server_password_saved(true);
        profile.sasl_key_saved = true;
        let shown = profile.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        // The manual FILEHOST endpoint is not where these two are sent.
        let mut theirs = settings.clone();
        let edited = theirs.profile_mut(&shown.id).unwrap();
        edited.filehost.url = "https://b.example/upload".into();
        super::save(&theirs).unwrap();

        form.update(cx, |form, cx| {
            form.credential_done(Credential::Server, &shown.id, Ok(()), Some(&shown), cx);
            form.key_done(&shown.id, Ok(()), Some(&shown), cx);
        });
        let written = super::load().unwrap().unwrap();
        let profile = written.profile(&shown.id).unwrap();
        assert!(!profile.server_password_saved() && !profile.sasl_key_saved);
        drop(file);
    }

    #[gpui::test]
    fn a_password_whose_note_could_not_be_written_can_be_saved_again(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let profile = settings.selected_profile().unwrap();
        let (id, key) = (profile.id.clone(), profile.server_password_key());
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));
        form.update_in(cx, |form, window, cx| {
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("pw", cx));
            super::lock_elsewhere(true);
            form.save_credential(Credential::Server, window, cx);
        });
        cx.run_until_parked();
        form.read_with(cx, |form, cx| {
            // Not shown as saved, with the typed password still there.
            assert_eq!(
                form.settings.credential_state(Credential::Server),
                (false, false)
            );
            assert_eq!(form.settings.server_password.read(cx).text(), "pw");
            let shown = form.feedback.as_deref().unwrap();
            let failed = form.i18n.text(Key::CredentialNoteFailed);
            assert!(shown.starts_with(failed.split('{').next().unwrap()));
        });
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "pw");
        assert_eq!(super::load().unwrap().unwrap(), settings);

        super::lock_elsewhere(false);
        form.update_in(cx, |form, window, cx| {
            form.save_credential(Credential::Server, window, cx);
        });
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert_eq!(
                form.settings.credential_state(Credential::Server),
                (true, false)
            );
        });
        let written = super::load().unwrap().unwrap();
        assert!(written.profile(&id).unwrap().server_password_saved());
        drop(file);
    }

    #[gpui::test]
    fn a_delete_result_keeps_the_file_locked_from_its_read_to_its_write(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.set_server_password_saved(true);
        profile.sasl_key_saved = true;
        let shown = profile.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let delete_results = |cx: &mut gpui::VisualTestContext| {
            super::take_events();
            form.update(cx, |form, cx| {
                form.credential_done(Credential::Server, &shown.id, Ok(()), Some(&shown), cx);
                form.key_done(&shown.id, Ok(()), Some(&shown), cx);
            });
            super::take_events()
        };

        // While another program writes, the file is left as it is.
        super::lock_elsewhere(true);
        assert!(delete_results(cx).is_empty());
        assert_eq!(super::load().unwrap().unwrap(), settings);
        super::lock_elsewhere(false);

        let locked = ["lock", "load", "save", "unlock"];
        assert_eq!(delete_results(cx), [locked, locked].concat());
        let written = super::load().unwrap().unwrap();
        let profile = written.profile(&shown.id).unwrap();
        assert!(!profile.server_password_saved() && !profile.sasl_key_saved);
        drop(file);
    }

    #[gpui::test]
    fn a_password_typed_for_an_unsaved_host_is_not_stored_for_the_old_one(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let profile = settings.selected_profile().unwrap();
        let (id, key) = (profile.id.clone(), profile.server_password_key());
        let old_host = profile.host.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));
        store.set(&key, &Secret::new("for-a")).unwrap();
        let save_password = |cx: &mut gpui::VisualTestContext| {
            form.update_in(cx, |form, window, cx| {
                form.settings
                    .server_password
                    .update(cx, |field, cx| field.set_text("for-b", cx));
                form.save_credential(Credential::Server, window, cx);
            });
            cx.run_until_parked();
        };

        // Another program holds the file, so the new host is not saved.
        super::lock_elsewhere(true);
        form.update(cx, |form, cx| {
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text("b.example", cx));
            form.autosave_now(None, cx);
            assert!(form.autosave_error.is_some());
        });
        save_password(cx);
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "for-a");
        form.read_with(cx, |form, _| {
            let refused = form.i18n.text(Key::CredentialDestinationUnsaved);
            assert_eq!(form.feedback.as_ref(), Some(&refused));
        });
        let on_file = super::load().unwrap().unwrap();
        assert_eq!(on_file.profile(&id).unwrap().host, old_host);

        // The refusal asks for the save again; then the password is stored.
        super::lock_elsewhere(false);
        cx.executor()
            .advance_clock(crate::settings_window::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        let on_file = super::load().unwrap().unwrap();
        assert_eq!(on_file.profile(&id).unwrap().host, "b.example");
        save_password(cx);
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "for-b");
        drop(file);
    }

    #[gpui::test]
    fn the_window_stays_on_its_server_while_the_store_is_written(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let a_id = settings.selected_server.clone();
        let b_id = settings.add_server("b.example").id.clone();
        settings.selected_server = a_id.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.store_wait(cx);
            // Neither leaving nor showing or removing another server.
            assert!(!form.save_before_leaving(cx));
            form.select_server(b_id.clone(), cx);
            assert_eq!(form.settings.values.selected_server, a_id);
            form.store_done(cx);
            form.select_server(b_id.clone(), cx);
            assert_eq!(form.settings.values.selected_server, b_id);
            assert!(form.save_before_leaving(cx));
        });
        drop(file);
    }

    fn hosts_in_file() -> Vec<String> {
        super::load()
            .unwrap()
            .unwrap()
            .servers
            .into_iter()
            .map(|server| server.host)
            .collect()
    }

    #[gpui::test]
    fn a_new_server_stays_a_draft_across_pages_and_is_not_written(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let a_id = settings.selected_server.clone();
        let file = TestFile::with(&settings);
        let hosts = hosts_in_file();
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.add_server("irc.example.net", cx);
            let draft = form.settings.values.selected_server.clone();
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text("mine.example", cx));
            form.show_tab(SettingsTab::Ircv3, cx);
            // Neither the page's server list nor a selection leaves it.
            form.select_server(a_id.clone(), cx);
            form.add_server("irc.example.org", cx);
            form.show_tab(SettingsTab::Connection, cx);
            assert_eq!(form.settings.values.selected_server, draft);
            assert_eq!(form.settings.values.servers.len(), 2);
            assert_eq!(form.settings.custom_host.read(cx).text(), "mine.example");
            assert!(form.autosave_committed(cx));
        });
        assert_eq!(hosts_in_file(), hosts);
        drop(file);
    }

    #[gpui::test]
    fn cancelling_a_new_server_returns_to_the_registered_one(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let a_id = settings.selected_server.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.add_server("irc.example.net", cx);
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("secret", cx));
            form.cancel_new_server(cx);
            assert_eq!(form.settings.values.selected_server, a_id);
            assert_eq!(form.settings.values.servers.len(), 1);
            assert!(form.settings.drafts.is_empty());
            assert!(form.settings.server_password.read(cx).text().is_empty());
            assert!(form.new_server().is_none());
        });
        drop(file);
    }

    #[gpui::test]
    fn closing_asks_only_for_a_changed_new_server(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        // Untouched, also after choosing a preset: closes without asking.
        form.update_in(cx, |form, window, cx| {
            form.add_server("irc.example.net", cx);
            form.choose_preset("irc.ircnet.ne.jp", cx);
            assert!(!form.new_server_modified(cx));
            assert!(form.draft_allows_leaving(window, cx));
            assert!(form.new_server().is_none());
        });
        assert!(!cx.has_pending_prompt());
        // Changed, also while another page is shown: asks, and keeps it.
        form.update_in(cx, |form, window, cx| {
            form.add_server("irc.example.net", cx);
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text("mine.example", cx));
            form.show_tab(SettingsTab::Ircv3, cx);
            assert!(form.new_server_modified(cx));
            assert!(!form.draft_allows_leaving(window, cx));
        });
        assert!(cx.has_pending_prompt());
        // "Keep editing".
        let keep = form.read_with(cx, |form, _| form.i18n.text(Key::DiscardServerKeep));
        cx.simulate_prompt_answer(&keep);
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            assert!(form.new_server().is_some());
            assert!(!form.leave_prompt_open);
            // A password alone counts as a change.
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text("", cx));
            assert!(!form.new_server_modified(cx));
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("secret", cx));
            assert!(form.new_server_modified(cx));
        });
        // "Discard and close" drops the draft; nothing was written for it.
        form.update_in(cx, |form, window, cx| {
            assert!(!form.draft_allows_leaving(window, cx));
        });
        let discard = form.read_with(cx, |form, _| form.i18n.text(Key::DiscardServerConfirm));
        cx.simulate_prompt_answer(&discard);
        cx.run_until_parked();
        form.update(cx, |form, _| {
            assert!(form.new_server().is_none());
            assert!(form.settings.drafts.is_empty());
        });
        assert_eq!(hosts_in_file().len(), 1);
        drop(file);
    }

    /// Moves the settings file of `file` away, as a user might.
    fn move_away(file: TestFile) -> TestFile {
        drop(file);
        TestFile::gone()
    }

    /// Two servers, the settings window open, the file moved away (#1938).
    #[gpui::test]
    fn a_file_that_is_gone_is_not_written_again_from_the_form(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let a_id = settings.selected_server.clone();
        settings.add_server("b.example");
        settings.selected_server = a_id;
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let _file = move_away(file);
        let missing = form.read_with(cx, |form, _| form.i18n.text(Key::SettingsFileMissing));

        // Renaming and leaving the field with Tab saves; so does the pause.
        let name = form.read_with(cx, |form, _| form.settings.nickname.clone());
        cx.update(|window, cx| window.focus(&name.read(cx).focus_handle(cx), cx));
        name.update(cx, |name, cx| name.set_text("renamed", cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.blur(cx));
        cx.executor()
            .advance_clock(crate::settings_window::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        assert_eq!(super::load().unwrap(), None);
        // The Save button, too.
        form.update(cx, |form, cx| {
            assert_eq!(form.status_message(), Some(missing.clone()));
            form.save_servers(cx);
        });
        cx.run_until_parked();
        assert_eq!(super::load().unwrap(), None);
        form.read_with(cx, |form, cx| {
            assert_eq!(form.status_message(), Some(missing.clone()));
            assert_eq!(form.settings.nickname.read(cx).text(), "renamed");
        });

        // With the file back, the same edit is saved over what it holds now.
        let mut restored = settings.clone();
        restored.show_toolbar = false;
        super::save(&restored).unwrap();
        form.update(cx, |form, cx| {
            assert!(form.save_before_leaving(cx));
            assert_eq!(form.autosave_error, None);
        });
        let saved = super::load().unwrap().unwrap();
        assert!(!saved.show_toolbar);
        assert_eq!(saved.servers.len(), 2);
        assert_eq!(saved.servers[0].nickname, "renamed");
    }

    /// A file that was never there is made by the first save, and counts as
    /// one that can go missing from then on.
    #[gpui::test]
    fn the_first_save_makes_the_file_and_it_is_not_made_again(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let _file = TestFile::gone();
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.settings.values.show_toolbar = false;
            assert!(form.save_before_leaving(cx));
        });
        assert!(super::load().unwrap().is_some());
        let _file = TestFile::gone();
        form.update(cx, |form, cx| {
            form.settings.values.show_toolbar = true;
            assert!(!form.save_before_leaving(cx));
        });
        assert_eq!(super::load().unwrap(), None);
    }

    /// The window the chat window opens takes "there is a file" from the
    /// read that filled it.
    #[gpui::test]
    fn a_file_read_to_open_the_window_is_not_made_again(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let file = TestFile::with(&settings);
        let (_, cx) = open(&settings, cx);
        let chat = cx.update(|_, cx| {
            cx.windows()
                .iter()
                .find_map(|window| window.downcast::<crate::ChatWindow>())
                .unwrap()
        });
        let opened = chat
            .update(cx, |chat, window, cx| {
                chat.open_settings_for(None, window, cx);
                chat.settings_window.unwrap()
            })
            .unwrap();
        let _file = move_away(file);
        opened
            .update(cx, |form, _, cx| {
                form.settings.values.show_toolbar = false;
                assert!(!form.save_before_leaving(cx));
            })
            .unwrap();
        assert_eq!(super::load().unwrap(), None);
    }

    /// A new server that cannot be registered leaves no password behind.
    #[gpui::test]
    fn a_missing_file_stops_a_new_server_before_its_password_is_stored(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let key = form.update(cx, |form, cx| {
            form.add_server("irc.example.net", cx);
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("secret", cx));
            form.settings.set_remember(Credential::Server, true);
            form.new_server().unwrap().server_password_key()
        });
        let store = cx.update(|_, cx| secrets::store(cx));
        let _file = move_away(file);
        form.update(cx, |form, cx| {
            form.save_servers(cx);
            assert!(!form.store_busy());
            let missing = form.i18n.text(Key::SettingsFileMissing);
            assert_eq!(form.status_message(), Some(missing));
            assert_eq!(form.settings.server_password.read(cx).text(), "secret");
        });
        cx.run_until_parked();
        assert!(!store.contains(&key).unwrap());

        super::save(&settings).unwrap();
        form.update(cx, |form, cx| form.save_servers(cx));
        wait_for_store(&form, cx);
        assert!(store.contains(&key).unwrap());
        assert_eq!(super::load().unwrap().unwrap().servers.len(), 2);
    }

    #[gpui::test]
    fn without_edits_a_missing_file_does_not_hold_the_window(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let _file = move_away(file);
        assert!(!TestAppContext::update(cx, crate::settings_block_quit));
        form.update_in(cx, |form, window, cx| {
            assert!(form.save_or_discard(false, window, cx));
        });
        assert!(!cx.has_pending_prompt());
        assert_eq!(super::load().unwrap(), None);
    }

    /// What the file holds and what the chat window has applied (#1988).
    fn file_and_chat(
        form: &gpui::Entity<SettingsWindow>,
        cx: &mut gpui::VisualTestContext,
    ) -> [Settings; 2] {
        let owner = form.read_with(cx, |form, _| form.owner);
        let chat = owner.update(cx, |chat, _, _| chat.saved.clone()).unwrap();
        [super::load().unwrap().unwrap(), chat]
    }

    fn type_nickname(
        form: &gpui::Entity<SettingsWindow>,
        cx: &mut gpui::VisualTestContext,
        text: &str,
    ) {
        form.update(cx, |form, cx| {
            form.settings
                .nickname
                .update(cx, |field, cx| field.set_text(text, cx));
        });
    }

    fn nickname(settings: &Settings) -> &str {
        &settings.selected_profile().unwrap().nickname
    }

    #[gpui::test]
    fn text_being_typed_stays_out_of_the_timer_and_of_another_settings_save(
        cx: &mut TestAppContext,
    ) {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        type_nickname(&form, cx, "second");
        form.update(cx, |form, cx| {
            form.settings.values.confirm_quit = !settings.confirm_quit;
            form.autosave_pause_elapsed(cx);
        });
        for held in file_and_chat(&form, cx) {
            assert_eq!(held.confirm_quit, !settings.confirm_quit);
            assert_eq!(nickname(&held), nickname(&settings));
        }

        form.update(cx, |form, cx| form.autosave_now(None, cx));
        for held in file_and_chat(&form, cx) {
            assert_eq!(nickname(&held), "second");
        }
    }

    #[gpui::test]
    fn a_failed_save_is_not_applied_and_the_retry_writes_what_was_committed(
        cx: &mut TestAppContext,
    ) {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        // Another program's change is taken over even when the write fails.
        let mut theirs = settings.clone();
        theirs.show_toolbar = !settings.show_toolbar;
        super::save(&theirs).unwrap();
        super::fail_saves(true);
        type_nickname(&form, cx, "second");
        form.update(cx, |form, cx| {
            form.settings.values.confirm_quit = !settings.confirm_quit;
            form.autosave_now(None, cx);
            assert!(form.autosave_error.is_some());
        });
        for held in file_and_chat(&form, cx) {
            assert_eq!(held.show_toolbar, theirs.show_toolbar);
            assert_eq!(held.confirm_quit, settings.confirm_quit);
            assert_eq!(nickname(&held), nickname(&settings));
        }

        // The timer's retry writes the committed text, not what is typed by
        // then.
        super::fail_saves(false);
        type_nickname(&form, cx, "third");
        form.update(cx, |form, cx| {
            form.autosave_pause_elapsed(cx);
            assert!(form.autosave_error.is_none());
            assert_eq!(form.settings.nickname.read(cx).text(), "third");
        });
        for held in file_and_chat(&form, cx) {
            assert_eq!(held.show_toolbar, theirs.show_toolbar);
            assert_eq!(held.confirm_quit, !settings.confirm_quit);
            assert_eq!(nickname(&held), "second");
        }

        // Leaving a field takes the text over again first.
        form.update(cx, |form, cx| form.autosave_now(None, cx));
        for held in file_and_chat(&form, cx) {
            assert_eq!(nickname(&held), "third");
        }
    }

    #[gpui::test]
    fn an_invalid_color_holds_the_other_edits_back_until_it_is_fixed(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let type_color = |cx: &mut gpui::VisualTestContext, text: &str| {
            form.update(cx, |form, cx| {
                form.settings
                    .notice_color
                    .update(cx, |field, cx| field.set_text(text, cx));
            });
        };

        type_color(cx, "#12");
        form.update(cx, |form, cx| {
            form.settings.values.confirm_quit = !settings.confirm_quit;
            form.autosave_pause_elapsed(cx);
            assert!(form.autosave_error.is_some());
        });
        for held in file_and_chat(&form, cx) {
            assert_eq!(held, settings);
        }

        type_color(cx, "#123456");
        form.update(cx, |form, cx| form.autosave_pause_elapsed(cx));
        for held in file_and_chat(&form, cx) {
            assert_eq!(held.confirm_quit, !settings.confirm_quit);
            assert_eq!(held.appearance.notice_color, "#123456");
        }
    }

    #[gpui::test]
    fn what_is_cancelled_reaches_neither_the_file_nor_the_chat_window(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);

        // A new server, with another setting saved while it is typed.
        form.update(cx, |form, cx| {
            form.add_server("new.example", cx);
            form.settings.values.confirm_quit = !settings.confirm_quit;
            form.autosave_pause_elapsed(cx);
            form.cancel_new_server(cx);
            form.autosave_now(None, cx);
        });
        for held in file_and_chat(&form, cx) {
            assert_eq!(held.confirm_quit, !settings.confirm_quit);
            assert_eq!(held.servers, settings.servers);
        }

        // Closing drops server text that never became valid.
        type_nickname(&form, cx, "second");
        form.update(cx, |form, cx| {
            form.settings
                .port
                .update(cx, |field, cx| field.set_text("bad", cx));
        });
        form.update_in(cx, |form, window, cx| {
            assert!(form.save_or_discard(false, window, cx));
        });
        for held in file_and_chat(&form, cx) {
            assert_eq!(held.servers, settings.servers);
        }
    }

    #[gpui::test]
    fn leaving_with_edits_a_save_failed_for_asks(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let _file = move_away(file);
        form.update(cx, |form, _| form.settings.values.show_toolbar = false);
        let keep = form.read_with(cx, |form, _| form.i18n.text(Key::DiscardServerKeep));
        let discard = form.read_with(cx, |form, _| form.i18n.text(Key::DiscardServerConfirm));

        // Closing and quitting both ask; "Keep editing" keeps the window.
        form.update_in(cx, |form, window, cx| {
            assert!(!form.save_or_discard(false, window, cx));
        });
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(&keep);
        cx.run_until_parked();
        assert!(TestAppContext::update(cx, crate::settings_block_quit));
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(&keep);
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert!(!form.settings.values.show_toolbar);
            assert!(!form.leave_prompt_open);
        });

        // "Discard and close" closes without writing.
        assert!(TestAppContext::update(cx, crate::settings_block_quit));
        cx.simulate_prompt_answer(&discard);
        cx.run_until_parked();
        assert!(TestAppContext::update(cx, |cx| {
            cx.windows()
                .iter()
                .all(|window| window.downcast::<SettingsWindow>().is_none())
        }));
        assert_eq!(super::load().unwrap(), None);
    }

    #[gpui::test]
    fn a_switch_of_the_store_does_not_make_a_missing_file_again(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let _file = move_away(file);
        form.update(cx, |form, cx| {
            form.switch_credential_backend(CredentialBackendKind::LocalFile, cx)
        });
        wait_for_store(&form, cx);
        assert_eq!(super::load().unwrap(), None);
        form.read_with(cx, |form, _| {
            let missing = form.i18n.text(Key::SettingsFileMissing);
            assert_eq!(form.status_message(), Some(missing));
        });
    }

    #[gpui::test]
    fn closing_waits_for_the_password_of_a_new_server_to_be_stored(cx: &mut TestAppContext) {
        let settings = connectable("#a");
        let a_id = settings.selected_server.clone();
        let file = TestFile::with(&settings);
        let release = cx.update(|cx| Gated::install(true, cx).0);
        let (form, cx) = open(&settings, cx);
        let new_id = form.update(cx, |form, cx| {
            form.add_server("irc.example.net", cx);
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("secret", cx));
            form.settings.set_remember(Credential::Server, true);
            form.save_servers(cx);
            // Registered at once; the password is still on its way.
            assert!(form.store_busy());
            assert!(form.shown_server_registered());
            form.settings.values.selected_server.clone()
        });
        assert_ne!(new_id, a_id);
        // Refused without a prompt, so the outcome reaches the window.
        form.update_in(cx, |form, window, cx| {
            assert!(!form.save_or_discard(false, window, cx));
        });
        assert!(!cx.has_pending_prompt());

        release.send(()).unwrap();
        wait_for_store(&form, cx);
        form.update(cx, |form, _| {
            assert!(form.settings.saved_server_password);
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.servers.len(), 2);
        assert!(saved.profile(&new_id).unwrap().server_password_saved());
        drop(file);
    }

    /// A store that holds a write or a deletion until the test lets it go,
    /// like a system store waiting for the user to allow it.
    struct Gated {
        inner: MemoryBackend,
        gate: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        /// Whether a call is being held now.
        holding: std::sync::atomic::AtomicBool,
        on_set: bool,
    }

    impl Gated {
        /// Installs it with the store thread of a real run; `release` lets
        /// one held call go.
        fn install(on_set: bool, cx: &mut gpui::App) -> (std::sync::mpsc::Sender<()>, Arc<Self>) {
            let (release, gate) = std::sync::mpsc::channel();
            let backend = Arc::new(Self {
                inner: MemoryBackend::new(CredentialBackendKind::System),
                gate: std::sync::Mutex::new(gate),
                holding: std::sync::atomic::AtomicBool::new(false),
                on_set,
            });
            cx.set_global(secrets::Worker::start(CredentialStore::with_backend(
                backend.clone(),
            )));
            (release, backend)
        }

        fn hold(&self) {
            use std::sync::atomic::Ordering::SeqCst;
            self.holding.store(true, SeqCst);
            let released = self
                .gate
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(20));
            self.holding.store(false, SeqCst);
            released.expect("the test lets the call go");
        }

        /// Waits until a call is held.
        fn wait_until_held(&self) {
            let started = std::time::Instant::now();
            while !self.holding.load(std::sync::atomic::Ordering::SeqCst) {
                assert!(started.elapsed().as_secs() < 20, "a call is held");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    impl cayenchat_storage::credentials::CredentialBackend for Gated {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }

        fn is_memory(&self) -> bool {
            true
        }

        fn get(
            &self,
            key: &cayenchat_storage::SecretKey,
        ) -> Result<Option<Secret>, cayenchat_storage::CredentialError> {
            self.inner.get(key)
        }

        fn set(
            &self,
            key: &cayenchat_storage::SecretKey,
            value: &Secret,
        ) -> Result<(), cayenchat_storage::CredentialError> {
            if self.on_set {
                self.hold();
            }
            self.inner.set(key, value)
        }

        fn delete(
            &self,
            key: &cayenchat_storage::SecretKey,
        ) -> Result<(), cayenchat_storage::CredentialError> {
            if !self.on_set {
                self.hold();
            }
            self.inner.delete(key)
        }
    }

    fn wait_for_store(form: &gpui::Entity<SettingsWindow>, cx: &mut gpui::VisualTestContext) {
        cx.executor().allow_parking();
        let started = std::time::Instant::now();
        while form.read_with(cx, |form, _| form.store_busy()) {
            assert!(started.elapsed().as_secs() < 20, "the store finished");
            std::thread::sleep(std::time::Duration::from_millis(10));
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn a_store_that_waits_refuses_leaving_and_says_why(cx: &mut TestAppContext) {
        let mut settings = upload_settings("imgbb", false);
        let a_id = settings.selected_server.clone();
        let b_id = settings.add_server("b.example").id.clone();
        settings.selected_server = a_id.clone();
        let file = TestFile::with(&settings);
        let release = cx.update(|cx| Gated::install(true, cx).0);
        let (form, cx) = open(&settings, cx);

        form.update(cx, |form, cx| {
            form.upload_token
                .update(cx, |field, cx| field.set_text("token", cx));
            form.connect_upload_account(cx);
            assert!(form.store_busy());
            assert!(!form.save_before_leaving(cx));
            form.select_server(b_id.clone(), cx);
            assert_eq!(form.settings.values.selected_server, a_id);
        });
        // Quitting goes through the same check and is refused too.
        assert!(cx.update(|_, cx| crate::settings_block_quit(cx)));

        release.send(()).unwrap();
        wait_for_store(&form, cx);
        form.update(cx, |form, cx| {
            assert!(form.save_before_leaving(cx));
            form.select_server(b_id.clone(), cx);
            assert_eq!(form.settings.values.selected_server, b_id);
        });
        drop(file);
    }

    /// The move records the new store in the file before the form learns of
    /// it; a save in between would write the old one back (#965).
    #[gpui::test]
    fn an_edit_during_a_move_waits_instead_of_writing_the_old_store_back(cx: &mut TestAppContext) {
        let settings = upload_settings("imgbb", true);
        let file = TestFile::with(&settings);
        let (release, backend) = cx.update(|cx| Gated::install(false, cx));
        // A secret to move, so that the originals are deleted at the end.
        cayenchat_storage::credentials::CredentialBackend::set(
            &backend.inner,
            &cayenchat_storage::SecretKey::uploader_token("imgbb"),
            &Secret::new("token"),
        )
        .unwrap();
        let (form, cx) = open(&settings, cx);

        form.update(cx, |form, cx| {
            form.switch_credential_backend(CredentialBackendKind::LocalFile, cx);
            assert!(form.store_busy());
        });
        // The move has recorded the new store in the file and is deleting
        // the originals; the form still shows the old one.
        cx.run_until_parked();
        backend.wait_until_held();
        assert_eq!(
            super::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::LocalFile
        );
        form.update(cx, |form, cx| {
            assert_eq!(
                form.settings.values.credential_backend,
                CredentialBackendKind::System
            );
            form.settings.values.notifications.private_messages = false;
            form.autosave_pause_elapsed(cx);
            form.autosave_now(None, cx);
        });
        let saved = super::load().unwrap().unwrap();
        assert!(saved.notifications.private_messages, "nothing is saved");
        assert_eq!(
            saved.credential_backend,
            CredentialBackendKind::LocalFile,
            "the old store is not written back"
        );

        release.send(()).unwrap();
        wait_for_store(&form, cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        let saved = super::load().unwrap().unwrap();
        assert!(!saved.notifications.private_messages, "saved afterwards");
        assert_eq!(saved.credential_backend, CredentialBackendKind::LocalFile);
        drop(file);
    }

    /// CRED-3: another window's whole-file save of a snapshot taken before
    /// the move cannot write the old store back, during or after the move.
    #[gpui::test]
    fn a_stale_save_from_another_window_keeps_the_new_backend(cx: &mut TestAppContext) {
        let settings = upload_settings("imgbb", true);
        let stale = settings.clone();
        let file = TestFile::with(&settings);
        let (release, backend) = cx.update(|cx| Gated::install(false, cx));
        cayenchat_storage::credentials::CredentialBackend::set(
            &backend.inner,
            &cayenchat_storage::SecretKey::uploader_token("imgbb"),
            &Secret::new("token"),
        )
        .unwrap();
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            form.switch_credential_backend(CredentialBackendKind::LocalFile, cx);
        });
        cx.run_until_parked();
        backend.wait_until_held();
        // Between the file's commit and the deletion of the originals.
        let mut other = stale.clone();
        other.notifications.private_messages = false;
        super::save(&other).unwrap();
        let saved = super::load().unwrap().unwrap();
        assert!(!saved.notifications.private_messages, "their setting lands");
        assert_eq!(saved.credential_backend, CredentialBackendKind::LocalFile);

        release.send(()).unwrap();
        wait_for_store(&form, cx);
        super::save(&stale).unwrap();
        assert_eq!(
            super::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::LocalFile
        );
        // The file names the store that holds the secret, so the next start
        // reads it from there.
        let store = cx.update(|_, cx| secrets::store(cx));
        assert!(
            store
                .get(&cayenchat_storage::SecretKey::uploader_token("imgbb"))
                .unwrap()
                .is_some(),
            "the moved secret is in the new store"
        );
        drop(file);
    }

    #[gpui::test]
    fn an_unfinished_change_is_dropped_when_the_server_is_left(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.use_tls = true;
        profile.sasl_enabled = true;
        profile.sasl_username = "account".into();
        let (a_id, key, sasl_key) = (
            profile.id.clone(),
            profile.server_password_key(),
            profile.sasl_password_key(),
        );
        let b_id = settings.add_server("b.example").id.clone();
        settings.selected_server = a_id.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let store = cx.update(|_, cx| secrets::store(cx));
        store.set(&key, &Secret::new("old")).unwrap();
        store.set(&sasl_key, &Secret::new("old-sasl")).unwrap();
        form.update_in(cx, |form, window, cx| {
            let profile = form.settings.values.selected_profile_mut().unwrap();
            profile.set_server_password_saved(true);
            profile.set_sasl_password_saved(true);
            form.show_selected_server(cx);
            for which in [Credential::Server, Credential::Sasl] {
                form.change_credential(which, window, cx);
                form.settings
                    .credential_field(which)
                    .update(cx, |field, cx| field.set_text("half", cx));
            }
            // Leaving the server and coming back.
            form.select_server(b_id.clone(), cx);
            assert!(!form.settings.drafts.contains_key(&a_id));
            form.select_server(a_id.clone(), cx);
            assert!(!form.settings.drafts.contains_key(&a_id));
            for which in [Credential::Server, Credential::Sasl] {
                let field = form.settings.credential_field(which);
                assert_eq!(field.read(cx).text(), "");
            }
            assert_eq!(form.settings.values.selected_server, a_id);
        });
        drop(file);
    }

    /// A store that counts the reads, which is what can make the operating
    /// system ask the user for permission.
    struct CountingBackend {
        inner: MemoryBackend,
        reads: std::sync::atomic::AtomicUsize,
    }

    impl cayenchat_storage::credentials::CredentialBackend for CountingBackend {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }

        fn is_memory(&self) -> bool {
            true
        }

        fn get(
            &self,
            key: &cayenchat_storage::SecretKey,
        ) -> Result<Option<Secret>, cayenchat_storage::CredentialError> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.get(key)
        }

        fn set(
            &self,
            key: &cayenchat_storage::SecretKey,
            value: &Secret,
        ) -> Result<(), cayenchat_storage::CredentialError> {
            self.inner.set(key, value)
        }

        fn delete(
            &self,
            key: &cayenchat_storage::SecretKey,
        ) -> Result<(), cayenchat_storage::CredentialError> {
            self.inner.delete(key)
        }
    }

    #[gpui::test]
    fn showing_servers_never_reads_the_credential_store(cx: &mut TestAppContext) {
        let mut settings = settings_with_channels("#a");
        let a_id = settings.selected_server.clone();
        settings
            .selected_profile_mut()
            .unwrap()
            .set_server_password_saved(true);
        let b_id = settings.add_server("b.example").id.clone();
        settings.selected_server = a_id.clone();
        let backend = Arc::new(CountingBackend {
            inner: MemoryBackend::new(CredentialBackendKind::System),
            reads: Default::default(),
        });
        cx.update(|cx| {
            cx.set_global(secrets::Credentials(CredentialStore::with_backend(
                backend.clone(),
            )));
        });
        let reads = || backend.reads.load(std::sync::atomic::Ordering::SeqCst);
        let file = TestFile::with(&settings);
        // Opening the window, picking servers and adding one are no use of
        // a password, so the operating system must not be asked about one.
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            assert!(form.settings.saved_server_password, "shown from the note");
            form.select_server(b_id.clone(), cx);
            assert!(!form.settings.saved_server_password);
            form.select_server(a_id.clone(), cx);
            assert!(form.settings.saved_server_password);
            form.settings.values.add_server("c.example");
            form.show_selected_server(cx);
        });
        cx.run_until_parked();
        assert_eq!(reads(), 0);
        drop(file);
    }

    #[gpui::test]
    fn a_save_keeps_the_note_a_connection_wrote_meanwhile(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.sasl_enabled = true;
        profile.sasl_username = "account".into();
        let a_id = profile.id.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, cx| {
            // A draft keeps the window from reloading the file.
            form.settings.values.add_server("b.example");
            form.show_selected_server(cx);
            assert_eq!(
                form.settings.credential_state(Credential::Sasl),
                (false, false)
            );
        });
        // A connection saved both passwords and noted it in the file.
        let mut noted = settings.clone();
        let profile = noted.profile_mut(&a_id).unwrap();
        profile.set_server_password_saved(true);
        profile.set_sasl_password_saved(true);
        super::save(&noted).unwrap();
        form.update(cx, |form, cx| {
            form.settings.values.appearance.alternate_rows ^= true;
            assert!(form.save_before_leaving(cx));
        });
        let written = super::load().unwrap().unwrap();
        let profile = written.profile(&a_id).unwrap();
        assert!(profile.server_password_saved() && profile.sasl_password_saved());
        drop(file);
    }

    #[gpui::test]
    fn a_save_keeps_the_note_this_window_wrote_by_saving_or_deleting(cx: &mut TestAppContext) {
        let mut settings = connectable("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.sasl_enabled = true;
        profile.sasl_username = "account".into();
        let a_id = profile.id.clone();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        for which in [
            Credential::Server,
            Credential::Sasl,
            Credential::FileHostBasic,
            Credential::FileHostBearer,
        ] {
            for saved in [true, false] {
                let shown = settings.profile(&a_id).unwrap().clone();
                form.update(cx, |form, cx| {
                    // Saving or deleting a password, then an ordinary change
                    // that autosaves.
                    let deleted = (!saved).then_some(&shown);
                    form.credential_done(which, &a_id, Ok(()), deleted, cx);
                    form.settings.values.appearance.alternate_rows ^= true;
                    assert!(form.save_before_leaving(cx));
                    assert_eq!(form.settings.credential_state(which), (saved, false));
                });
                let written = super::load().unwrap().unwrap();
                let profile = written.profile(&a_id).unwrap();
                let noted = match which {
                    Credential::Server => profile.server_password_saved(),
                    Credential::Sasl => profile.sasl_password_saved(),
                    Credential::FileHostBasic => profile.filehost.basic_saved,
                    Credential::FileHostBearer => profile.filehost.bearer_saved,
                };
                assert_eq!(noted, saved);
            }
        }
        drop(file);
    }

    #[gpui::test]
    fn the_settings_window_touches_a_password_only_when_it_is_noted_as_saved(
        cx: &mut TestAppContext,
    ) {
        let mut settings = connectable("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.sasl_enabled = true;
        profile.sasl_username = "account".into();
        let (a_id, key, sasl_key) = (
            profile.id.clone(),
            profile.server_password_key(),
            profile.sasl_password_key(),
        );
        let b_id = settings.add_server("b.example").id.clone();
        settings.selected_server = a_id.clone();
        let file = TestFile::with(&settings);
        let (watch, store) = cx.update(|cx| {
            secrets::install_memory(cx);
            secrets::PasswordWatch::install(cx)
        });
        store.set(&key, &Secret::new("stored")).unwrap();
        store.set(&sasl_key, &Secret::new("stored-sasl")).unwrap();
        let (form, cx) = open(&settings, cx);
        form.update_in(cx, |form, _, cx| {
            // Saving and removing a server touch nothing that is not noted
            // as saved.
            form.settings.values.appearance.alternate_rows ^= true;
            assert!(form.save_before_leaving(cx));
            form.select_server(b_id.clone(), cx);
            form.settings.values.remove_selected_server();
            form.show_selected_server(cx);
            assert!(form.save_before_leaving(cx));
        });
        assert_eq!(watch.touches(), 0);
        drop(file);
    }

    #[gpui::test]
    fn an_unsaved_server_gets_its_checked_password_only_when_it_is_saved(cx: &mut TestAppContext) {
        let saved = settings_with_channels("#a");
        let file = TestFile::with(&saved);
        let (form, cx) = open(&saved, cx);
        let store = cx.update(|_, cx| secrets::store(cx));
        let (_, new_key) = form.update(cx, |form, cx| {
            let server = form.settings.values.add_server("b.example");
            server.nickname = "nick".into();
            server.username = "user".into();
            let ids = (
                server.id.clone(),
                cayenchat_storage::SecretKey::server_password(&server.id),
            );
            form.show_selected_server(cx);
            ids
        });
        form.update_in(cx, |form, window, cx| {
            form.settings
                .server_password
                .update(cx, |field, cx| field.set_text("typed", cx));
            form.toggle_remember(Credential::Server, window, cx);
            // A draft server is not saved by an autosave, nor its password.
            form.autosave_now(None, cx);
        });
        assert!(!store.contains(&new_key).unwrap());
        // Its own Save registers it and stores the checked password.
        form.update(cx, |form, cx| form.save_servers(cx));
        cx.run_until_parked();
        assert_eq!(store.get(&new_key).unwrap().unwrap().expose(), "typed");
        form.update(cx, |form, _| assert!(form.settings.saved_server_password));
        drop(file);
    }

    #[gpui::test]
    fn delete_removes_a_saved_password_and_a_failure_keeps_it(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let key = settings.selected_profile().unwrap().server_password_key();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let working = cx.update(|_, cx| secrets::store(cx));
        working.set(&key, &Secret::new("secret")).unwrap();
        form.update(cx, |form, cx| {
            form.settings
                .values
                .selected_profile_mut()
                .unwrap()
                .set_server_password_saved(true);
            form.settings.show_selected(&form.i18n, cx)
        });

        cx.update(|_, cx| {
            cx.set_global(secrets::Credentials(CredentialStore::with_backend(
                Arc::new(MemoryBackend::unavailable(CredentialBackendKind::System)),
            )));
        });
        form.update(cx, |form, cx| {
            form.delete_credential(Credential::Server, cx);
        });
        cx.run_until_parked();
        form.update(cx, |form, _| {
            assert!(form.feedback.is_some(), "the failed deletion is shown");
            assert!(form.settings.saved_server_password, "still shown as saved");
        });
        assert!(working.contains(&key).unwrap());

        cx.update(|_, cx| cx.set_global(secrets::Credentials(working.clone())));
        form.update(cx, |form, cx| {
            form.delete_credential(Credential::Server, cx);
        });
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            let _ = cx;
            assert!(!form.settings.saved_server_password);
            assert_eq!(
                form.settings.credential_state(Credential::Server),
                (false, false)
            );
        });
        assert!(!working.contains(&key).unwrap());
        drop(file);
    }

    #[gpui::test]
    fn a_failed_settings_save_keeps_the_backend_and_every_secret(cx: &mut TestAppContext) {
        use cayenchat_storage::SecretKey;

        let mut settings = settings_with_channels("#a");
        let id = settings.selected_server.clone();
        settings.selected_profile_mut().unwrap().keyed_channels =
            Some(vec!["#a".into(), "#b".into()]);
        settings.credential_backend = CredentialBackendKind::System;
        let keys = [
            SecretKey::channel_key(&id, "#a"),
            SecretKey::channel_key(&id, "#b"),
            SecretKey::uploader_token("imgbb"),
        ];
        let file = TestFile::with(&settings);
        let old = cx.update(secrets::install_memory);
        for key in &keys {
            old.set(key, &Secret::new("v")).unwrap();
        }
        let (form, cx) = open(&settings, cx);

        super::fail_saves(true);
        form.update(cx, |form, cx| {
            form.switch_credential_backend(CredentialBackendKind::LocalFile, cx)
        });
        cx.run_until_parked();
        form.update(cx, |form, _| {
            assert!(form.feedback.is_some());
            assert_eq!(
                form.settings.values.credential_backend,
                CredentialBackendKind::System
            );
        });
        cx.update(|_, cx| {
            assert_eq!(secrets::store(cx).kind(), CredentialBackendKind::System);
            for key in &keys {
                assert!(secrets::store(cx).contains(key).unwrap(), "{key:?} kept");
            }
        });
        let saved = super::load().unwrap().unwrap();
        assert_eq!(saved.credential_backend, CredentialBackendKind::System);

        // Once saving works, the same switch moves everything.
        super::fail_saves(false);
        form.update(cx, |form, cx| {
            form.switch_credential_backend(CredentialBackendKind::LocalFile, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let new = secrets::store(cx);
            assert_eq!(new.kind(), CredentialBackendKind::LocalFile);
            for key in &keys {
                assert!(new.contains(key).unwrap(), "{key:?} moved");
                assert!(!old.contains(key).unwrap(), "{key:?} left behind");
            }
        });
        assert_eq!(
            super::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::LocalFile
        );
        drop(file);
    }

    /// A settings file that names the local file, for a switch away from it.
    fn settings_in_the_local_file() -> Settings {
        let mut settings = settings_with_channels("#a");
        settings.credential_backend = CredentialBackendKind::LocalFile;
        settings
    }

    /// The warning about originals the old store kept survives the form's
    /// refresh (CREDN-1), and the switch stands.
    #[gpui::test]
    fn a_switch_that_left_originals_behind_shows_the_warning(cx: &mut TestAppContext) {
        let settings = settings_in_the_local_file();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        )));
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        from.set(&key, &Secret::new("v")).unwrap();
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::System,
            &settings,
            vec![key.clone()],
            None,
        )
        .ok()
        .expect("the switch succeeds");
        assert_eq!(moved.left_behind, 1);

        form.update(cx, |form, cx| {
            form.credential_backend_moved(CredentialBackendKind::System, to.clone(), Ok(moved), cx);
            let expected = form.i18n.credential_switched_originals_left("1");
            assert_eq!(form.status_message(), Some(expected));
        });
        assert_eq!(to.get(&key).unwrap().unwrap().expose(), "v");
        assert!(from.contains(&key).unwrap(), "the original stays");
        assert_eq!(
            super::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::System
        );
        drop(file);
    }

    /// A switch whose deletion fails leaves a record that outlives the form
    /// (#1208): it names keys only, a retry deletes an original once the
    /// store in use holds the same value, and the live secret is never lost.
    #[gpui::test]
    fn originals_left_behind_are_recorded_and_a_retry_removes_them(cx: &mut TestAppContext) {
        let settings = settings_in_the_local_file();
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let old_backend = Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        ));
        let from = CredentialStore::with_backend(old_backend.clone());
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        from.set(&key, &Secret::new("hunter2-secret")).unwrap();
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::System,
            &settings,
            vec![key.clone()],
            None,
        )
        .ok()
        .expect("the switch succeeds");
        assert_eq!(moved.left_behind, 1);

        // The record is there for a later window, names the key and nothing
        // of the value.
        let record = super::load_leftovers().unwrap();
        assert_eq!(
            record.keys(CredentialBackendKind::LocalFile),
            std::slice::from_ref(&key)
        );
        assert!(!format!("{record:?}").contains("hunter2"));
        form.update(cx, |form, cx| {
            form.credential_backend_moved(CredentialBackendKind::System, to.clone(), Ok(moved), cx);
            assert!(
                form.leftovers
                    .as_ref()
                    .is_ok_and(|record| record.has_pending(CredentialBackendKind::System))
            );
        });

        // The deletion still fails: the record stays.
        let olds = [from.clone()];
        assert_eq!(
            crate::account_settings::retry_originals(&olds, &to),
            Ok((0, 1))
        );
        assert!(
            super::load_leftovers()
                .unwrap()
                .has_pending(CredentialBackendKind::System)
        );

        // The store recovers: the original goes, the live copy stays.
        old_backend.set_failing_deletes(false);
        assert_eq!(
            crate::account_settings::retry_originals(&olds, &to),
            Ok((1, 0))
        );
        assert!(super::load_leftovers().unwrap().is_empty());
        assert_eq!(from.get(&key).unwrap(), None);
        assert_eq!(to.get(&key).unwrap().unwrap().expose(), "hunter2-secret");
        drop(file);
    }

    /// An original that no longer matches the store in use (the secret was
    /// updated or removed after the switch) is kept and stays reported.
    #[gpui::test]
    fn a_retry_keeps_an_original_the_live_store_no_longer_matches(cx: &mut TestAppContext) {
        let settings = settings_in_the_local_file();
        let file = TestFile::with(&settings);
        let (_form, _cx) = open(&settings, cx);
        let (updated, removed) = (
            cayenchat_storage::SecretKey::uploader_token("imgbb"),
            cayenchat_storage::SecretKey::server_password("ircnet"),
        );
        let old_backend = Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        ));
        let from = CredentialStore::with_backend(old_backend.clone());
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        for key in [&updated, &removed] {
            from.set(key, &Secret::new("old")).unwrap();
        }
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::System,
            &settings,
            vec![updated.clone(), removed.clone()],
            None,
        )
        .ok()
        .expect("the switch succeeds");
        assert_eq!(moved.left_behind, 2);
        old_backend.set_failing_deletes(false);
        to.set(&updated, &Secret::new("new")).unwrap();
        to.delete(&removed).unwrap();

        assert_eq!(
            crate::account_settings::retry_originals(std::slice::from_ref(&from), &to),
            Ok((0, 2))
        );
        assert!(from.contains(&updated).unwrap() && from.contains(&removed).unwrap());
        assert_eq!(to.get(&updated).unwrap().unwrap().expose(), "new");
        assert_eq!(
            super::load_leftovers()
                .unwrap()
                .keys(CredentialBackendKind::LocalFile)
                .len(),
            2
        );
        drop(file);
    }

    /// Switching back to the store that still holds originals makes them the
    /// live secrets: the record about them is dropped, nothing is deleted.
    #[gpui::test]
    fn switching_back_to_the_old_store_clears_its_record(cx: &mut TestAppContext) {
        let settings = settings_in_the_local_file();
        let file = TestFile::with(&settings);
        let (_form, _cx) = open(&settings, cx);
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let old_backend = Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        ));
        let a = CredentialStore::with_backend(old_backend.clone());
        let b = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        a.set(&key, &Secret::new("v")).unwrap();
        let go = |from: &CredentialStore, to: &CredentialStore, kind| {
            let keys = vec![key.clone()];
            crate::account_settings::move_secrets(from, to, kind, &settings, keys, None)
                .ok()
                .expect("the switch succeeds")
        };
        assert_eq!(go(&a, &b, CredentialBackendKind::System).left_behind, 1);
        assert!(
            super::load_leftovers()
                .unwrap()
                .has_pending(CredentialBackendKind::System)
        );

        old_backend.set_failing_deletes(false);
        go(&b, &a, CredentialBackendKind::LocalFile);
        assert!(super::load_leftovers().unwrap().is_empty());
        assert_eq!(a.get(&key).unwrap().unwrap().expose(), "v");
        assert_eq!(b.get(&key).unwrap(), None);
        drop(file);
    }

    /// Answers each key once, up to `answers` reads in all, then is
    /// unavailable: a store that goes away in the middle of a switch.
    struct GoesAway {
        inner: MemoryBackend,
        answers: usize,
        read: std::sync::Mutex<Vec<SecretKey>>,
    }

    impl CredentialBackend for GoesAway {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }
        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            let mut read = self.read.lock().unwrap();
            if read.contains(key) || read.len() >= self.answers {
                return Err(CredentialError::Unavailable("gone".into()));
            }
            read.push(key.clone());
            self.inner.get(key)
        }
        fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
            self.inner.set(key, value)
        }
        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.inner.delete(key)
        }
    }

    /// A store in use and a target holding an older value of `key`, recorded
    /// as left behind there by an earlier switch.
    fn recorded_old_value(key: &SecretKey, answers: usize) -> (CredentialStore, CredentialStore) {
        let from = MemoryBackend::new(CredentialBackendKind::System);
        from.set(key, &Secret::new("new")).unwrap();
        let from = CredentialStore::with_backend(Arc::new(GoesAway {
            inner: from,
            answers,
            read: Default::default(),
        }));
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::LocalFile,
        )));
        to.set(key, &Secret::new("old")).unwrap();
        let mut record = super::load_leftovers().unwrap();
        record.add(to.kind(), std::slice::from_ref(key));
        super::save_leftovers(&record).unwrap();
        (from, to)
    }

    /// The store in use is read once for both the check of the recorded
    /// originals and the copy, so its going away in between cannot put the
    /// old value back in use (#2017).
    #[test]
    fn a_source_read_once_replaces_the_recorded_old_value() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let key = SecretKey::uploader_token("imgbb");
        let (from, to) = recorded_old_value(&key, usize::MAX);
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            Vec::new(),
            None,
        )
        .ok()
        .expect("moved");
        assert!(!moved.source_unavailable);
        assert_eq!(to.get(&key).unwrap().unwrap().expose(), "new");
        assert!(super::load_leftovers().unwrap().is_empty());
    }

    /// A source that answered and then fails is not taken for one that was
    /// unavailable from the start: nothing is switched.
    #[test]
    fn a_source_that_fails_after_answering_stops_the_switch() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let key = SecretKey::uploader_token("imgbb");
        let (from, to) = recorded_old_value(&key, 1);
        let record = super::load_leftovers().unwrap();
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            Vec::new(),
            None,
        );
        assert!(moved.is_err());
        assert_eq!(
            super::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::System
        );
        assert_eq!(super::load_leftovers().unwrap(), record);
    }

    /// A recorded original of a key the settings no longer have would be put
    /// in use beside a newer value that is not moved: the switch stops.
    #[test]
    fn a_recorded_key_not_in_the_settings_stops_the_switch() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let key = SecretKey::channel_key("gone", "#a");
        let (from, to) = recorded_old_value(&key, usize::MAX);
        let record = super::load_leftovers().unwrap();
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            Vec::new(),
            None,
        );
        assert!(matches!(
            moved,
            Err(crate::account_settings::MoveError::Store(
                CredentialError::StaleOriginals
            ))
        ));
        assert_eq!(
            super::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::System
        );
        assert_eq!(from.get(&key).unwrap().unwrap().expose(), "new");
        assert_eq!(super::load_leftovers().unwrap(), record);
    }

    type Step = Box<dyn FnOnce(&MemoryBackend) + Send>;

    /// A store that runs a step of the test right after its first write, as
    /// another program acting in the middle of a switch.
    struct AfterSet {
        inner: MemoryBackend,
        then: std::sync::Mutex<Option<Step>>,
        lock: Option<std::path::PathBuf>,
    }

    impl cayenchat_storage::credentials::CredentialBackend for AfterSet {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }

        fn write_lock_file(&self) -> Option<std::path::PathBuf> {
            self.lock.clone()
        }

        fn get(
            &self,
            key: &cayenchat_storage::SecretKey,
        ) -> Result<Option<Secret>, cayenchat_storage::CredentialError> {
            self.inner.get(key)
        }

        fn set(
            &self,
            key: &cayenchat_storage::SecretKey,
            value: &Secret,
        ) -> Result<(), cayenchat_storage::CredentialError> {
            self.inner.set(key, value)?;
            if let Some(then) = self.then.lock().unwrap().take() {
                then(&self.inner);
            }
            Ok(())
        }

        fn delete(
            &self,
            key: &cayenchat_storage::SecretKey,
        ) -> Result<(), cayenchat_storage::CredentialError> {
            self.inner.delete(key)
        }
    }

    #[test]
    fn a_settings_file_unreadable_after_the_copy_leaves_no_copy() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        from.set(&key, &Secret::new("v")).unwrap();
        let to = CredentialStore::with_backend(Arc::new(AfterSet {
            inner: MemoryBackend::new(CredentialBackendKind::LocalFile),
            then: std::sync::Mutex::new(Some(Box::new(|_| super::fail_loads(true)))),
            lock: None,
        }));
        let kind = CredentialBackendKind::LocalFile;
        let moved =
            crate::account_settings::move_secrets(&from, &to, kind, &settings, Vec::new(), None);
        super::fail_loads(false);
        assert!(moved.is_err());
        assert!(from.contains(&key).unwrap());
        assert!(!to.contains(&key).unwrap(), "no copy is left");
        assert!(super::load_leftovers().unwrap().is_empty());
    }

    /// Other programs cannot write, delete or switch from the copy to the
    /// end of a switch: the stores' lock file is held (#2017).
    #[test]
    fn a_switch_holds_the_write_lock_while_it_copies() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let directory = tempfile::tempdir().unwrap();
        let lock = directory.path().join("write.lock");
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        from.set(&key, &Secret::new("v")).unwrap();
        let (held, seen) = (lock.clone(), Arc::new(std::sync::Mutex::new(None)));
        let found = seen.clone();
        let to = CredentialStore::with_backend(Arc::new(AfterSet {
            inner: MemoryBackend::new(CredentialBackendKind::LocalFile),
            then: std::sync::Mutex::new(Some(Box::new(move |_| {
                let other = std::fs::File::open(held).unwrap();
                *found.lock().unwrap() = Some(other.try_lock().is_err());
            }))),
            lock: Some(lock),
        }));
        let kind = CredentialBackendKind::LocalFile;
        let moved =
            crate::account_settings::move_secrets(&from, &to, kind, &settings, Vec::new(), None);
        assert!(moved.is_ok());
        assert_eq!(*seen.lock().unwrap(), Some(true));
    }

    /// A program that still has the old store open, switching after another
    /// one did, copies and deletes nothing: the new store holds what is in
    /// use, also where an original stayed behind.
    #[test]
    fn a_switch_another_program_made_already_moves_nothing() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::LocalFile,
        )));
        let kind = CredentialBackendKind::LocalFile;
        super::set_credential_backend(kind, Ok(&settings)).unwrap();
        from.set(&key, &Secret::new("original")).unwrap();
        to.set(&key, &Secret::new("in use")).unwrap();
        let moved =
            crate::account_settings::move_secrets(&from, &to, kind, &settings, Vec::new(), None)
                .ok()
                .expect("the store is adopted");
        assert_eq!(moved.count, 0);
        assert_eq!(to.get(&key).unwrap().unwrap().expose(), "in use");
        assert!(from.contains(&key).unwrap());
    }

    /// A retry asked by a program that still has the old store open does not
    /// take the store another program switched to for a leftover (#2017).
    #[test]
    fn a_retry_after_another_programs_switch_keeps_what_is_in_use() {
        let settings = settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let stores = [
            CredentialBackendKind::System,
            CredentialBackendKind::LocalFile,
        ]
        .map(|kind| CredentialStore::with_backend(Arc::new(MemoryBackend::new(kind))));
        for store in &stores {
            store.set(&key, &Secret::new("v")).unwrap();
        }
        let [stale, chosen] = &stores;
        super::set_credential_backend(chosen.kind(), Ok(&settings)).unwrap();
        let mut record = super::load_leftovers().unwrap();
        record.add(chosen.kind(), std::slice::from_ref(&key));
        super::save_leftovers(&record).unwrap();

        assert_eq!(
            crate::account_settings::retry_originals(&stores, stale),
            Ok((0, 0))
        );
        assert!(chosen.contains(&key).unwrap());
    }

    /// A secret deleted after a switch does not come back from the original
    /// that switch left behind, and a value saved over that original is not
    /// deleted (#2017).
    #[gpui::test]
    fn switching_back_does_not_bring_back_a_deleted_secret(cx: &mut TestAppContext) {
        let settings = settings_in_the_local_file();
        let file = TestFile::with(&settings);
        let (_form, _cx) = open(&settings, cx);
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let old_backend = Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        ));
        let a = CredentialStore::with_backend(old_backend.clone());
        let b = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        a.set(&key, &Secret::new("v")).unwrap();
        let go = |from: &CredentialStore, to: &CredentialStore, kind| {
            crate::account_settings::move_secrets(from, to, kind, &settings, Vec::new(), None)
        };
        assert!(go(&a, &b, CredentialBackendKind::System).is_ok());
        b.delete(&key).unwrap();

        // Another program has since saved over the original that stayed:
        // neither that value nor the original is deleted, and the switch
        // back stops while it is there.
        old_backend.set_failing_deletes(false);
        a.set(&key, &Secret::new("newer")).unwrap();
        assert!(go(&b, &a, CredentialBackendKind::LocalFile).is_err());
        assert_eq!(a.get(&key).unwrap().unwrap().expose(), "newer");
        assert_eq!(
            super::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::System
        );

        // Nor does a store in use that cannot be read allow it.
        let broken = CredentialStore::with_backend(Arc::new(MemoryBackend::unavailable(
            CredentialBackendKind::System,
        )));
        assert!(go(&broken, &a, CredentialBackendKind::LocalFile).is_err());
        assert!(!super::load_leftovers().unwrap().is_empty());

        // Removed by the user, the switch goes through.
        a.delete(&key).unwrap();
        assert!(go(&b, &a, CredentialBackendKind::LocalFile).is_ok());
        assert_eq!(a.get(&key).unwrap(), None);
        assert!(super::load_leftovers().unwrap().is_empty());
        drop(file);
    }

    /// Stores one secret, then refuses the channel key and every delete.
    struct OneWrite(MemoryBackend);

    impl CredentialBackend for OneWrite {
        fn kind(&self) -> CredentialBackendKind {
            self.0.kind()
        }
        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            self.0.get(key)
        }
        fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
            if *key == SecretKey::channel_key("ircnet", "#a") {
                return Err(CredentialError::Access("refused".into()));
            }
            self.0.set(key, value)
        }
        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.0.delete(key)
        }
    }

    /// The same double failure as below, and the record cannot be written
    /// either (#2048): the report of the switch names what may remain, and
    /// not the copy recorded earlier, which the window still warns about.
    #[gpui::test]
    fn a_copy_that_cannot_be_recorded_is_reported_at_once(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let before = super::load().unwrap().unwrap().credential_backend;
        let recorded = SecretKey::uploader_token("imgbb");
        let new = SecretKey::uploader_token("gyazo");
        let second = SecretKey::channel_key("ircnet", "#a");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(before)));
        let to = CredentialStore::with_backend(Arc::new(OneWrite(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        ))));
        for key in [&recorded, &new, &second] {
            from.set(key, &Secret::new("hunter2-secret")).unwrap();
        }
        let mut record = super::load_leftovers().unwrap();
        record.add(
            CredentialBackendKind::LocalFile,
            std::slice::from_ref(&recorded),
        );
        super::save_leftovers(&record).unwrap();
        super::break_leftovers(false, true);
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            vec![recorded.clone(), new.clone(), second],
            None,
        );
        assert_eq!(super::load_leftovers().unwrap(), record);

        form.update(cx, |form, cx| {
            form.credential_backend_moved(CredentialBackendKind::LocalFile, to, moved, cx);
            let shown = form.status_message().expect("a report");
            // A long path is shown shortened.
            let path = cayenchat_model::display::shown_line(&secrets::local_path_text(), Some(60));
            let location = form.i18n.credential_leftovers_where_file(&path);
            assert!(shown.contains("refused"), "{shown}");
            assert!(shown.contains(&new.name()), "{shown}");
            assert!(!shown.contains(&recorded.name()), "{shown}");
            assert!(shown.contains(&location), "{shown}");
            assert!(shown.contains("cannot write the record"), "{shown}");
            assert!(!shown.contains("hunter2"), "{shown}");
        });
        drop(file);
    }

    /// The second copy and the removal of the first both fail (#2040): the
    /// switch does not happen, and the copy left in the store not in use is
    /// recorded, so a window opened again still warns about it.
    #[gpui::test]
    fn a_copy_left_by_a_failed_switch_is_recorded_and_warned_about(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let before = super::load().unwrap().unwrap().credential_backend;
        assert_eq!(before, CredentialBackendKind::System);
        let first = SecretKey::uploader_token("imgbb");
        let second = SecretKey::channel_key("ircnet", "#a");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(before)));
        let to = CredentialStore::with_backend(Arc::new(OneWrite(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        ))));
        // Copies are made in key order.
        assert!(first < second);
        for key in [&first, &second] {
            from.set(key, &Secret::new("hunter2-secret")).unwrap();
        }
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            vec![first.clone(), second.clone()],
            None,
        );
        assert!(moved.is_err());
        assert!(from.contains(&first).unwrap() && from.contains(&second).unwrap());
        assert_eq!(super::load().unwrap().unwrap().credential_backend, before);

        let record = super::load_leftovers().unwrap();
        assert_eq!(
            record.keys(CredentialBackendKind::LocalFile),
            std::slice::from_ref(&first)
        );
        assert!(!format!("{record:?}").contains("hunter2"));
        let (form, cx) = open(&settings, cx);
        form.update(cx, |form, _| {
            assert!(
                form.leftovers
                    .as_ref()
                    .is_ok_and(|record| record.has_pending(before))
            );
        });
        drop(file);
    }

    /// The switch is abandoned after the copies and they cannot be removed
    /// (#2059): the record write failed, so the report names them.
    #[gpui::test]
    fn copies_left_by_an_unwritable_record_are_reported(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (form, cx) = open(&settings, cx);
        let before = super::load().unwrap().unwrap().credential_backend;
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(before)));
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        )));
        from.set(&key, &Secret::new("hunter2-secret")).unwrap();
        super::break_leftovers(false, true);
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            vec![key.clone()],
            None,
        );
        assert!(to.contains(&key).unwrap(), "the copy could not be removed");
        assert_eq!(super::load().unwrap().unwrap().credential_backend, before);

        form.update(cx, |form, cx| {
            form.credential_backend_moved(CredentialBackendKind::LocalFile, to, moved, cx);
            let shown = form.status_message().expect("a report");
            // A long path is shown shortened.
            let path = cayenchat_model::display::shown_line(&secrets::local_path_text(), Some(60));
            let location = form.i18n.credential_leftovers_where_file(&path);
            assert!(shown.contains(&key.name()), "{shown}");
            assert!(shown.contains(&location), "{shown}");
            assert!(shown.contains("cannot write the record"), "{shown}");
            assert!(!shown.contains("hunter2"), "{shown}");
        });
        drop(file);
    }

    /// The settings file cannot be written after the copies and they cannot
    /// be removed (#2059): they are recorded, and the originals, still in
    /// use, are not.
    #[gpui::test]
    fn copies_left_by_an_unsaved_choice_are_recorded(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (_form, _cx) = open(&settings, cx);
        let before = super::load().unwrap().unwrap().credential_backend;
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(before)));
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        )));
        from.set(&key, &Secret::new("v")).unwrap();
        super::fail_saves(true);
        let moved = crate::account_settings::move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            vec![key.clone()],
            None,
        );
        super::fail_saves(false);
        assert!(moved.is_err());
        let record = super::load_leftovers().unwrap();
        assert_eq!(
            record.keys(CredentialBackendKind::LocalFile),
            std::slice::from_ref(&key)
        );
        assert!(record.keys(before).is_empty());
        drop(file);
    }

    /// A record that cannot be read or written stops the switch before
    /// anything is committed: the originals stay in use and no copy remains.
    #[gpui::test]
    fn a_switch_needs_a_record_it_can_read_and_write(cx: &mut TestAppContext) {
        let settings = settings_with_channels("#a");
        let file = TestFile::with(&settings);
        let (_form, _cx) = open(&settings, cx);
        let before = super::load().unwrap().unwrap().credential_backend;
        let key = cayenchat_storage::SecretKey::uploader_token("imgbb");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::LocalFile,
        )));
        from.set(&key, &Secret::new("v")).unwrap();
        for (unreadable, unwritable) in [(true, false), (false, true)] {
            super::break_leftovers(unreadable, unwritable);
            let moved = crate::account_settings::move_secrets(
                &from,
                &to,
                CredentialBackendKind::LocalFile,
                &settings,
                vec![key.clone()],
                None,
            );
            assert!(moved.is_err());
            assert!(from.contains(&key).unwrap(), "the original stays in use");
            assert!(!to.contains(&key).unwrap(), "no copy is left");
            // The choice was not recorded.
            assert_eq!(super::load().unwrap().unwrap().credential_backend, before);
        }
        drop(file);
    }
}
