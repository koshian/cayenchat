// SPDX-License-Identifier: GPL-3.0-only
//! Settings tabs for credential storage and IRC image upload accounts.

use crate::localization::Key;
use cayenchat_storage::{
    CredentialBackendKind, MIN_UPLOAD_JPEG_QUALITY, Secret, SecretKey, Settings,
    UPLOAD_JPEG_QUALITY_STEP, UPLOAD_LONG_EDGES, credentials,
};
use gpui::{prelude::*, *};
use gpui_component::setting::{SettingField, SettingItem, SettingPage};

use crate::{
    SettingsTab, SettingsWindow,
    os_text::WindowOsText,
    secrets, settings_file,
    settings_kit::{EnglishSearch as _, Group, element_item, field_item, footer_item, group, page},
    settings_theme,
};

/// Every secret this configuration may have stored, for moving them when the
/// credential backend changes.
pub fn all_secret_keys(settings: &Settings) -> Vec<SecretKey> {
    let mut keys = settings.connection_secret_keys();
    keys.extend(
        cayenchat_upload::providers()
            .iter()
            .map(|provider| SecretKey::uploader_token(provider.id)),
    );
    keys.push(SecretKey::TranslationServerKey);
    keys
}

/// Why moving the secrets to another store failed.
pub(crate) enum MoveError {
    Store(cayenchat_storage::CredentialError),
    Settings(String),
    /// A switch failed, and the copies that could not be removed again could
    /// not be recorded either (#2048, #2059), so this report is the only
    /// warning.
    UnrecordedCopies {
        cause: Box<MoveError>,
        store: CredentialBackendKind,
        keys: Vec<SecretKey>,
        record_error: String,
    },
}

impl From<cayenchat_storage::CredentialError> for MoveError {
    fn from(error: cayenchat_storage::CredentialError) -> Self {
        Self::Store(error)
    }
}

/// What a completed switch did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Moved {
    /// The old store could not be read, so nothing was moved from it.
    pub(crate) source_unavailable: bool,
    pub(crate) count: usize,
    /// Originals the old store refused to delete; the switch itself stands.
    pub(crate) left_behind: usize,
}

/// An error about the record of leftover credentials, with its file.
fn with_record_path(error: String) -> String {
    credentials::leftovers::path()
        .map(|path| format!("{error} ({})", path.display()))
        .unwrap_or(error)
}

/// The error of a switch that failed during or after the copy. The copies
/// were removed again, except `left`: those are recorded on top of `before`
/// for the unused `store`, so that the window warns (#2040, #2059). `restore`
/// says that the record on disk goes back to `before` even with nothing left.
/// If `left` cannot be recorded, the error names them: nothing else will.
fn abandoned(
    cause: MoveError,
    store: CredentialBackendKind,
    left: Vec<SecretKey>,
    before: &credentials::leftovers::Leftovers,
    restore: bool,
) -> MoveError {
    // Those recorded earlier are warned about whatever happens here.
    let unrecorded: Vec<_> = left
        .into_iter()
        .filter(|key| !before.keys(store).contains(key))
        .collect();
    if unrecorded.is_empty() && !restore {
        return cause;
    }
    let mut record = before.clone();
    record.add(store, &unrecorded);
    match settings_file::save_leftovers(&record) {
        Err(error) if !unrecorded.is_empty() => MoveError::UnrecordedCopies {
            cause: Box::new(cause),
            store,
            keys: unrecorded,
            record_error: with_record_path(error),
        },
        // A record that could not be restored is a superset of `before`;
        // what it adds is in use, so it is not shown.
        _ => cause,
    }
}

/// Runs on the store thread: copies the secrets from `from` to `to`, records
/// `kind` in the settings file, then deletes the originals (or, if the
/// choice cannot be recorded, the copies). A failed deletion of an original
/// is reported in [`Moved`], not undone. The stores' write lock is held from
/// start to end, so no other program writes, deletes or switches meanwhile
/// (#2017); what it asks for waits. Returns what moved.
pub(crate) fn move_secrets(
    from: &cayenchat_storage::CredentialStore,
    to: &cayenchat_storage::CredentialStore,
    kind: CredentialBackendKind,
    form: &Settings,
    mut keys: Vec<SecretKey>,
    // Why a missing file must not be made anew from `form`; `None` while
    // there has been none.
    missing: Option<String>,
) -> Result<Moved, MoveError> {
    // Moving to the store already in use changes nothing; copying onto
    // itself and deleting the originals would erase the secrets.
    if from.kind() == kind {
        return Ok(Moved {
            source_unavailable: false,
            count: 0,
            left_behind: 0,
        });
    }
    let locked = cayenchat_storage::CredentialStore::lock_for_switch(&[from.clone(), to.clone()])?;
    let [from, to] = &locked[..] else {
        unreachable!("one locked store for each given");
    };
    let saved = settings_file::load().map_err(MoveError::Settings)?;
    // Another program has switched already: its secrets are in `to`, and
    // what is left in `from` must not be copied over them.
    if saved
        .as_ref()
        .is_some_and(|saved| saved.credential_backend == kind)
    {
        return Ok(Moved {
            source_unavailable: false,
            count: 0,
            left_behind: 0,
        });
    }
    // Known to be gone already: stop before anything is copied.
    if saved.is_none()
        && let Some(error) = &missing
    {
        return Err(MoveError::Settings(error.clone()));
    }
    keys.extend(all_secret_keys(saved.as_ref().unwrap_or(form)));
    keys.sort();
    keys.dedup();
    // The record of originals that earlier switches could not delete must be
    // readable: a switch rewrites it, and one that could not be read would be
    // lost. Nothing is committed yet, so a failure here just stops.
    let before = settings_file::load_leftovers()
        .map_err(|error| MoveError::Settings(with_record_path(error)))?;
    let copied = match credentials::copy_secrets(from, to, &keys, &before) {
        Ok(copied) => copied,
        Err(failed) => {
            return Err(abandoned(
                failed.error.into(),
                to.kind(),
                failed.left,
                &before,
                false,
            ));
        }
    };
    // The originals are recorded before the choice is, so that a crash or a
    // failure between the choice and the end of the deletion cannot leave
    // them unknown (#1208). While the old store is still the one the file
    // names, its record is not shown as a leftover. If the record cannot be
    // written the switch does not happen.
    let mut committed = before.clone();
    committed.add(from.kind(), copied.keys());
    // A settings file that can no longer be read cannot be changed either:
    // stop while the copies can still be removed.
    let ready = settings_file::load().and_then(|_| {
        if committed != before {
            settings_file::save_leftovers(&committed)
        } else {
            Ok(())
        }
    });
    if let Err(error) = ready {
        let left = copied.remove_copies(to);
        let cause = MoveError::Settings(error);
        return Err(abandoned(cause, to.kind(), left, &before, false));
    }
    // The copy can take long (a permission dialog per secret), so the file
    // is read only now, and changed in one step that sets nothing but the
    // backend: a setting another window saved during the copy is kept, and
    // from here on no whole-file save of an older snapshot can put the old
    // backend back (`settings_file::save` keeps the file's choice).
    let fallback = match &missing {
        Some(error) => Err(error.as_str()),
        None => Ok(form),
    };
    if let Err(error) = settings_file::set_credential_backend(kind, fallback) {
        // The error can come after the file was replaced (a failed flush of
        // the directory). Delete the copies only when the file still names
        // the old store; if it names the new one, or cannot be read, the
        // next start may use the new store, so keep the copies and the
        // originals both. The leftovers are harmless, a lost secret is not.
        let unchanged = settings_file::load()
            .is_ok_and(|file| file.is_none_or(|file| file.credential_backend != kind));
        if unchanged {
            let left = copied.remove_copies(to);
            // The originals are intact and in use: they are not left over.
            let restore = committed != before;
            let cause = MoveError::Settings(error);
            return Err(abandoned(cause, to.kind(), left, &before, restore));
        }
        return Err(MoveError::Settings(error));
    }
    // The choice is saved: whatever happens to the originals, the new store
    // stays (no rollback, no deletion of the copies).
    let left = copied.remove_originals(from);
    // The new store is in use now, so what is recorded for it is live, and
    // only the originals that could not be deleted stay recorded. If this
    // write fails the record written above, a superset, stays; a retry
    // finds the deleted ones gone and drops them.
    let mut record = committed.clone();
    record.forget(kind);
    record.remove(from.kind(), copied.keys());
    record.add(from.kind(), &left);
    if record != committed {
        let _ = settings_file::save_leftovers(&record);
    }
    Ok(Moved {
        source_unavailable: copied.source_unavailable,
        count: copied.count(),
        left_behind: left.len(),
    })
}

/// Runs on the store thread: deletes the recorded originals of every store in
/// `olds` that is not the store in use (`live`) and that can be shown to hold
/// a copy of what `live` holds, and records what remains. Returns how many
/// were deleted and how many remain.
pub(crate) fn retry_originals(
    olds: &[cayenchat_storage::CredentialStore],
    live: &cayenchat_storage::CredentialStore,
) -> Result<(usize, usize), String> {
    // No other program switches or writes between the comparisons and the
    // deletions (#2017).
    let mut stores = olds.to_vec();
    stores.push(live.clone());
    let locked = cayenchat_storage::CredentialStore::lock_for_switch(&stores)
        .map_err(|error| error.to_string())?;
    let (live, olds) = locked.split_last().expect("`live` was pushed");
    // Another program may have switched since this one opened its store: the
    // store in use is the one the file names.
    let chosen = settings_file::load()?.map(|file| file.credential_backend);
    let live = olds
        .iter()
        .find(|old| Some(old.kind()) == chosen)
        .unwrap_or(live);
    let mut record = settings_file::load_leftovers()?;
    let mut removed = 0;
    for old in olds {
        removed += record.retry(old, live).removed;
    }
    settings_file::save_leftovers(&record)?;
    let remaining = record
        .pending(live.kind())
        .map(|(_, keys)| keys.len())
        .sum();
    Ok((removed, remaining))
}

impl SettingsWindow {
    /// Checks the system store off the UI thread; D-Bus can take a while to
    /// answer when no Secret Service is running.
    pub(crate) fn probe_system_store(&mut self, cx: &mut Context<Self>) {
        self.system_store = None;
        let probe = secrets::probe_system(cx);
        cx.spawn(async move |this, cx| {
            let result = probe.await.map_err(|error| error.to_string());
            let _ = this.update(cx, |this, cx| {
                this.system_store = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn select_credential_backend(
        &mut self,
        kind: CredentialBackendKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if secrets::store(cx).kind() == kind {
            return;
        }
        if kind == CredentialBackendKind::System {
            let probe = secrets::probe_system(cx);
            cx.spawn(async move |this, cx| {
                let result = probe.await;
                let _ = this.update(cx, |this, cx| match result {
                    Ok(()) => this.switch_credential_backend(kind, cx),
                    Err(error) => {
                        this.system_store = Some(Err(error.to_string()));
                        this.feedback = Some(secrets::error_text(&this.i18n, &error));
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        // Plaintext storage is never chosen without an explicit confirmation.
        let answer = window.os_prompt(
            PromptLevel::Warning,
            &self.i18n.text(Key::CredentialSwitchTitle),
            Some(
                &self
                    .i18n
                    .credential_switch_detail(&secrets::local_path_text()),
            ),
            &[
                PromptButton::ok(self.i18n.text(Key::CredentialSwitchConfirm)),
                PromptButton::cancel(self.i18n.text(Key::Cancel)),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.switch_credential_backend(kind, cx));
            }
        })
        .detach();
    }

    /// Moves saved secrets to the new backend and records the choice.
    pub(crate) fn switch_credential_backend(
        &mut self,
        kind: CredentialBackendKind,
        cx: &mut Context<Self>,
    ) {
        // A second switch waits for the first.
        if self.store_busy() {
            return;
        }
        let to = secrets::open(kind, cx);
        let form = self.settings.values.clone();
        let keys_of = all_secret_keys(&form);
        let missing = self
            .file_seen
            .then(|| self.i18n.text(Key::SettingsFileMissing));
        // The whole move is one job of the store thread, so a password saved
        // or removed while it runs is queued before it (and copied) or after
        // it (and goes to the new store), never in between. Copy first,
        // record the choice, and only then delete the originals, so a
        // failure before the choice is saved leaves every secret in the
        // backend still in use.
        self.store_wait(cx);
        cx.spawn(async move |this, cx| {
            // The move lists the keys from the settings file. A channel key
            // saved before it is noted there only once the save's result has
            // been taken in on the UI thread, so the move is queued when no
            // job is outstanding any more (#1001).
            let Ok(idle) = this.update(cx, |_, cx| secrets::idle(cx)) else {
                return;
            };
            idle.await;
            let Ok(moving) = this.update(cx, |_, cx| {
                let to = to.clone();
                secrets::run_switching(cx, move |from| {
                    let same = from.kind() == kind;
                    let moved = move_secrets(from, &to, kind, &form, keys_of, missing);
                    let switched = (moved.is_ok() && !same).then_some(to);
                    (moved, switched)
                })
            }) else {
                return;
            };
            let moved = moving
                .await
                .unwrap_or_else(|| Err(secrets::stopped().into()));
            let _ = this.update(cx, |this, cx| {
                this.store_done(cx);
                this.credential_backend_moved(kind, to, moved, cx)
            });
        })
        .detach();
    }

    /// The store thread moved the secrets (or failed to): shows the outcome
    /// and, once moved, makes the new store the one the UI asks about.
    pub(crate) fn credential_backend_moved(
        &mut self,
        kind: CredentialBackendKind,
        to: cayenchat_storage::CredentialStore,
        moved: Result<Moved, MoveError>,
        cx: &mut Context<Self>,
    ) {
        self.refresh_leftovers();
        let Moved {
            source_unavailable,
            count,
            left_behind,
        } = match moved {
            Ok(moved) => moved,
            Err(error) => {
                self.feedback = Some(self.move_error_text(&error));
                cx.notify();
                return;
            }
        };
        self.settings.values.credential_backend = kind;
        // The move wrote the file.
        self.file_seen = true;
        // The store thread made `to` current when the job ended; without a
        // worker (tests) the global is the only owner.
        if !cx.has_global::<secrets::Worker>() {
            cx.set_global(secrets::Credentials(to));
        }
        // Refresh first: it clears the feedback, which the result sets below.
        self.show_selected_server(cx);
        self.feedback = Some(if left_behind > 0 {
            // Distinct from a normal completion: the switch is done, but
            // secrets may remain (in plaintext, for the local file).
            self.i18n
                .credential_switched_originals_left(&left_behind.to_string())
        } else if source_unavailable {
            self.i18n.text(Key::CredentialSwitchedSourceUnavailable)
        } else {
            self.i18n.credential_switched(&count.to_string())
        });
        cx.notify();
        self.refresh_upload_account(cx);
    }

    /// Reads the record of leftover originals again (#1208).
    pub(crate) fn refresh_leftovers(&mut self) {
        self.leftovers = settings_file::load_leftovers();
    }

    /// Tries to delete the originals a switch left in the previous store. The
    /// job runs on the store thread, where the store in use is known without
    /// a race with a switch, and deletes only what `Leftovers::retry` can show
    /// to be a copy of what is in use.
    pub(crate) fn retry_leftovers(&mut self, cx: &mut Context<Self>) {
        if self.store_busy() {
            return;
        }
        let olds: Vec<_> = [
            CredentialBackendKind::System,
            CredentialBackendKind::LocalFile,
        ]
        .into_iter()
        .map(|kind| secrets::open(kind, cx))
        .collect();
        self.store_wait(cx);
        let retrying = secrets::run(cx, move |live| retry_originals(&olds, live));
        cx.spawn(async move |this, cx| {
            let result = retrying.await.unwrap_or_else(|| Err("stopped".into()));
            let _ = this.update(cx, |this, cx| {
                this.store_done(cx);
                this.refresh_leftovers();
                this.feedback = Some(match result {
                    Ok((_, 0)) => this.i18n.text(Key::CredentialLeftoversCleared),
                    Ok((removed, remaining)) => this
                        .i18n
                        .credential_leftovers_kept(&removed.to_string(), &remaining.to_string()),
                    Err(error) => error,
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// What a failed switch of the credential backend shows.
    fn move_error_text(&self, error: &MoveError) -> String {
        match error {
            MoveError::Store(error) => secrets::error_text(&self.i18n, error),
            MoveError::Settings(error) => error.clone(),
            MoveError::UnrecordedCopies {
                cause,
                store,
                keys,
                record_error,
            } => self.i18n.credential_copies_unrecorded(
                &self.move_error_text(cause),
                &keys.len().to_string(),
                &self.leftover_location(*store),
                &leftover_names(keys),
                record_error,
            ),
        }
    }

    /// How a warning about leftover credentials names `kind`'s store.
    fn leftover_location(&self, kind: CredentialBackendKind) -> String {
        match kind {
            CredentialBackendKind::System => self.i18n.text(Key::CredentialLeftoversWhereSystem),
            CredentialBackendKind::LocalFile => self
                .i18n
                .credential_leftovers_where_file(&shown_name(&secrets::local_path_text())),
        }
    }

    /// The warning about originals still in a store that is no longer in
    /// use, with the button that tries to delete them. It stays until the
    /// record is empty, so a restart or a reopened window shows it again.
    fn render_leftovers(&self, cx: &mut Context<Self>) -> Option<Div> {
        let theme = settings_theme::palette(cx);
        let live = secrets::store(cx).kind();
        let lines = match &self.leftovers {
            Err(detail) => vec![self.i18n.credential_leftovers_unreadable(detail)],
            Ok(record) => record
                .pending(live)
                .map(|(kind, keys)| {
                    self.i18n.credential_leftovers_warning(
                        &keys.len().to_string(),
                        &self.leftover_location(kind),
                        &leftover_names(keys),
                    )
                })
                .collect(),
        };
        if lines.is_empty() {
            return None;
        }
        let retry = self.leftovers.is_ok().then(|| {
            settings_theme::button("credential-leftovers-retry", false, cx)
                .child(self.i18n.text(Key::CredentialLeftoversRetry))
                .on_click(cx.listener(|this, _, _, cx| this.retry_leftovers(cx)))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .children(
                    lines
                        .into_iter()
                        .map(|line| div().text_color(theme.warning).child(line)),
                )
                .when(retry.is_some(), |d| {
                    d.child(
                        div()
                            .text_color(theme.text_secondary)
                            .child(self.i18n.text(Key::CredentialLeftoversManual)),
                    )
                })
                .children(retry),
        )
    }

    /// The Credentials tab: where secrets are kept, a dropdown whose choice
    /// moves the saved ones, with the state of each place under it.
    pub(crate) fn credentials_page(
        &self,
        title: String,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> SettingPage {
        let i18n = &self.i18n;
        let options = vec![
            (
                SharedString::from("system"),
                SharedString::from(i18n.text(Key::CredentialSystem)),
            ),
            (
                SharedString::from("local"),
                SharedString::from(i18n.text(Key::CredentialLocal)),
            ),
        ];
        let target = this.clone();
        let window = self.window;
        let location = SettingItem::new(
            i18n.text(Key::CredentialLocation),
            SettingField::dropdown(
                options,
                |cx| match secrets::store(cx).kind() {
                    CredentialBackendKind::System => "system".into(),
                    CredentialBackendKind::LocalFile => "local".into(),
                },
                move |value, cx| {
                    let kind = if value.as_ref() == "local" {
                        CredentialBackendKind::LocalFile
                    } else {
                        CredentialBackendKind::System
                    };
                    // The choice may open a confirmation, which needs the
                    // window; it is not free while this event is handled.
                    let target = target.clone();
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, cx| {
                            let _ = target.update(cx, |this, cx| {
                                this.select_credential_backend(kind, window, cx)
                            });
                        });
                    });
                },
            ),
        )
        .english(&[
            &i18n.text(Key::CredentialLocation),
            &i18n.text(Key::CredentialLocationHint),
        ])
        .description(i18n.text(Key::CredentialLocationHint));
        let notes = element_item(this, |this, _, cx| {
            let theme = settings_theme::palette(cx);
            let status = match &this.system_store {
                None => (
                    theme.text_secondary,
                    this.i18n.text(Key::CredentialSystemChecking),
                ),
                Some(Ok(())) => (
                    theme.text_secondary,
                    this.i18n.text(Key::CredentialSystemAvailable),
                ),
                Some(Err(error)) => (
                    theme.warning,
                    this.i18n.credential_system_unavailable(error),
                ),
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_color(theme.text_secondary)
                        .child(this.i18n.text(secrets::system_store_key())),
                )
                .child(div().text_color(status.0).child(status.1))
                .child(
                    div().text_color(theme.warning).child(
                        this.i18n
                            .credential_local_detail(&secrets::local_path_text()),
                    ),
                )
                .children(this.render_leftovers(cx))
                .into_any_element()
        });
        page(
            title,
            [group(
                i18n.text(Key::GroupCredentialsStorage),
                Some(i18n.text(Key::CredentialsIntro)),
                vec![location, notes],
            )],
            cx,
        )
    }
}

impl SettingsWindow {
    /// Shows whether the selected provider is noted as having a saved
    /// account credential. The store is not read for this (#642): an upload
    /// corrects the note when the store disagrees.
    pub(crate) fn refresh_upload_account(&mut self, cx: &mut Context<Self>) {
        let upload = &self.settings.values.image_upload;
        self.upload_connected = upload
            .provider
            .as_deref()
            .is_some_and(|id| upload.token_noted(id));
        self.upload_token_open = false;
        cx.notify();
    }

    /// Writes the note for `provider`'s token to the settings file and, once
    /// that worked, to the form and the copy this window saved.
    fn note_upload_token(&mut self, provider: &str, saved: bool) -> Result<(), String> {
        let notes = settings_file::note_upload_token(provider, saved)?;
        self.settings.values.image_upload.token_saved = notes.clone();
        self.saved.image_upload.token_saved = notes;
        Ok(())
    }

    /// Applies a provider choice at once, like the account buttons do.
    pub(crate) fn select_upload_provider(
        &mut self,
        provider: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let provider = provider.map(str::to_owned);
        let result = settings_file::update(|saved| {
            saved.image_upload.provider = provider.clone();
            Ok(())
        });
        match result {
            Ok(_) => {
                self.settings.values.image_upload.provider = provider.clone();
                self.feedback = None;
                let _ = self
                    .owner
                    .update(cx, |owner, _, _| owner.image_provider = provider);
                self.refresh_upload_account(cx);
            }
            Err(error) => {
                self.feedback = Some(error);
                cx.notify();
            }
        }
    }

    pub(crate) fn connect_upload_account(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.settings.values.image_upload.provider.clone() else {
            return;
        };
        let token = self.upload_token.read(cx).text().trim().to_owned();
        if token.is_empty() {
            self.feedback = Some(self.i18n.text(Key::ImageTokenRequired));
            cx.notify();
            return;
        }
        let key = SecretKey::uploader_token(&provider);
        let writing = secrets::run(cx, move |store| store.set(&key, &Secret::new(token)));
        self.store_wait(cx);
        cx.spawn(async move |this, cx| {
            let result = writing.await.unwrap_or_else(|| Err(secrets::stopped()));
            let _ = this.update(cx, |this, cx| {
                this.store_done(cx);
                match result {
                    Ok(()) => {
                        this.upload_token
                            .update(cx, |field, cx| field.set_text("", cx));
                        let noted = this.note_upload_token(&provider, true);
                        this.refresh_upload_account(cx);
                        this.feedback = Some(match noted {
                            Ok(()) => this.i18n.text(Key::ImageAccountSaved),
                            Err(error) => error,
                        });
                    }
                    Err(error) => this.feedback = Some(secrets::error_text(&this.i18n, &error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn disconnect_upload_account(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.settings.values.image_upload.provider.clone() else {
            return;
        };
        let key = SecretKey::uploader_token(&provider);
        let deleting = secrets::run(cx, move |store| store.delete(&key));
        self.store_wait(cx);
        cx.spawn(async move |this, cx| {
            let result = deleting.await.unwrap_or_else(|| Err(secrets::stopped()));
            let _ = this.update(cx, |this, cx| {
                this.store_done(cx);
                match result {
                    Ok(()) => {
                        let noted = this.note_upload_token(&provider, false);
                        this.refresh_upload_account(cx);
                        this.feedback = Some(match noted {
                            Ok(()) => this.i18n.text(Key::ImageAccountDisconnected),
                            Err(error) => error,
                        });
                    }
                    Err(error) => this.feedback = Some(secrets::error_text(&this.i18n, &error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The Image Upload tab: the hosting service as a dropdown and the
    /// account of that service (its state, the buttons and, while a token is
    /// being entered, the field for it), under the note on who can see an
    /// uploaded image.
    pub(crate) fn image_upload_page(
        &self,
        title: String,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> SettingPage {
        let i18n = &self.i18n;
        let none = SharedString::default();
        let mut options = vec![(
            none.clone(),
            SharedString::from(i18n.text(Key::ImageProviderNone)),
        )];
        options.extend(cayenchat_upload::providers().iter().map(|provider| {
            (
                SharedString::from(provider.id),
                SharedString::from(provider.name),
            )
        }));
        let reader = this.clone();
        let writer = this.clone();
        let provider = SettingItem::new(
            i18n.text(Key::ImageProvider),
            SettingField::dropdown(
                options,
                move |cx| {
                    reader
                        .read_with(cx, |this, _| {
                            this.settings.values.image_upload.provider.clone()
                        })
                        .ok()
                        .flatten()
                        .map(SharedString::from)
                        .unwrap_or_default()
                },
                move |value, cx| {
                    let id = cayenchat_upload::providers()
                        .iter()
                        .map(|provider| provider.id)
                        .find(|id| *id == value.as_ref());
                    let _ = writer.update(cx, |this, cx| this.select_upload_provider(id, cx));
                },
            ),
        )
        .english(&[
            &i18n.text(Key::ImageProvider),
            &i18n.text(Key::ImageProviderHint),
        ])
        .description(i18n.text(Key::ImageProviderHint));
        let mut items = Vec::new();
        items.extend(self.avatar_return_item(this));
        items.push(provider);
        if let Some(info) = self
            .settings
            .values
            .image_upload
            .provider
            .as_deref()
            .and_then(cayenchat_upload::provider)
        {
            items.push(field_item(
                this,
                i18n.text(Key::ImageAccount),
                i18n.text(Key::ImageAccountHint),
                |this, _, cx| this.render_upload_account(cx).into_any_element(),
            ));
            if self.upload_token_open {
                items.push(element_item(this, move |this, _, cx| {
                    this.render_upload_token_entry(info, cx).into_any_element()
                }));
            }
        }
        page(
            title,
            [
                group(
                    i18n.text(Key::GroupImageHosting),
                    Some(format!(
                        "{} {}",
                        i18n.text(Key::ImageUploadIntro),
                        i18n.text(Key::ImageUploadPrivacy)
                    )),
                    items,
                ),
                group(
                    i18n.text(Key::GroupImageConversion),
                    None,
                    self.image_conversion_items(this),
                ),
                Group::untitled(footer_item(this, SettingsTab::ImageUpload)),
            ],
            cx,
        )
    }

    /// The size and JPEG quality of uploaded images, saved by the autosave.
    fn image_conversion_items(&self, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        // The original size is the empty value.
        let mut sizes = vec![(
            SharedString::default(),
            SharedString::from(i18n.text(Key::ImageMaxLongEdgeOriginal)),
        )];
        sizes.extend(UPLOAD_LONG_EDGES.map(|edge| {
            (
                SharedString::from(edge.to_string()),
                SharedString::from(format!("{edge} px")),
            )
        }));
        let (reader, writer) = (this.clone(), this.clone());
        let size = SettingItem::new(
            i18n.text(Key::ImageMaxLongEdge),
            SettingField::dropdown(
                sizes,
                move |cx| {
                    reader
                        .read_with(cx, |this, _| {
                            this.settings.values.image_upload.max_long_edge
                        })
                        .ok()
                        .flatten()
                        .map(|edge| SharedString::from(edge.to_string()))
                        .unwrap_or_default()
                },
                move |value, cx| {
                    let _ = writer.update(cx, |this, cx| {
                        this.settings.values.image_upload.max_long_edge = value.parse().ok();
                        cx.notify();
                    });
                },
            ),
        )
        .english(&[
            &i18n.text(Key::ImageMaxLongEdge),
            &i18n.text(Key::ImageMaxLongEdgeHint),
        ])
        .description(i18n.text(Key::ImageMaxLongEdgeHint));
        let qualities = (MIN_UPLOAD_JPEG_QUALITY..=100)
            .step_by(UPLOAD_JPEG_QUALITY_STEP.into())
            .map(|quality| {
                (
                    SharedString::from(quality.to_string()),
                    SharedString::from(format!("{quality}%")),
                )
            })
            .collect();
        let (reader, writer) = (this.clone(), this.clone());
        let quality = SettingItem::new(
            i18n.text(Key::ImageJpegQuality),
            SettingField::dropdown(
                qualities,
                move |cx| {
                    reader
                        .read_with(cx, |this, _| this.settings.values.image_upload.jpeg_quality)
                        .map(|quality| SharedString::from(quality.to_string()))
                        .unwrap_or_default()
                },
                move |value, cx| {
                    if let Ok(quality) = value.parse() {
                        let _ = writer.update(cx, |this, cx| {
                            this.settings.values.image_upload.jpeg_quality = quality;
                            cx.notify();
                        });
                    }
                },
            ),
        )
        .english(&[
            &i18n.text(Key::ImageJpegQuality),
            &i18n.text(Key::ImageJpegQualityHint),
        ])
        .description(i18n.text(Key::ImageJpegQualityHint));
        vec![size, quality]
    }

    /// The way back to the server setup the avatar quick setup came from.
    fn avatar_return_item(&self, this: &WeakEntity<Self>) -> Option<SettingItem> {
        self.avatar_return.as_ref()?;
        Some(element_item(this, |this, _, cx| {
            this.render_avatar_return(cx)
                .map(IntoElement::into_any_element)
                .unwrap_or_else(|| div().into_any_element())
        }))
    }

    /// The state of the account and the buttons that change it.
    fn render_upload_account(&self, cx: &mut Context<Self>) -> Div {
        let connected = self.upload_connected;
        let button =
            |id: &'static str, text: String| settings_theme::button(id, false, cx).child(text);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(self.i18n.text(if connected {
                Key::ImageAccountConnected
            } else {
                Key::ImageAccountNotConnected
            }))
            .child(
                button(
                    "upload-account-connect",
                    self.i18n.text(if connected {
                        Key::ImageAccountReconnect
                    } else {
                        Key::ImageAccountConnect
                    }),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.upload_token_open = true;
                    this.feedback = None;
                    window.focus(&this.upload_token.focus_handle(cx), cx);
                    cx.notify();
                })),
            )
            .when(connected, |d| {
                d.child(
                    button(
                        "upload-account-disconnect",
                        self.i18n.text(Key::ImageAccountDisconnect),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.disconnect_upload_account(cx))),
                )
            })
    }

    /// How to get the token of `info`, the field for it and its buttons.
    fn render_upload_token_entry(
        &self,
        info: &'static cayenchat_upload::ProviderInfo,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = settings_theme::palette(cx);
        let setup_url = info.setup_url;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_color(theme.text_secondary)
                    .child(image_setup_text(&self.i18n, info.id)),
            )
            .child(
                div()
                    .id("upload-setup-page")
                    .text_color(theme.link)
                    .cursor_pointer()
                    .child(format!(
                        "{} ({setup_url})",
                        self.i18n.text(Key::ImageOpenSetupPage)
                    ))
                    .on_click(move |_, _, cx| cx.open_url(setup_url)),
            )
            .child(crate::settings_field(
                &self.i18n.text(Key::ImageTokenLabel),
                self.upload_token.clone(),
            ))
            .child(
                crate::button_order::row(div().ml(settings_theme::LABEL_INDENT).flex().gap_2())
                    .child(
                        settings_theme::button("upload-token-save", true, cx)
                            .child(self.i18n.text(Key::ImageTokenSave))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.connect_upload_account(cx)),
                            ),
                    )
                    .child(
                        settings_theme::button("upload-token-cancel", false, cx)
                            .child(self.i18n.text(Key::Cancel))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.upload_token_open = false;
                                this.upload_token
                                    .update(cx, |field, cx| field.set_text("", cx));
                                cx.notify();
                            })),
                    ),
            )
    }
}

/// A key name or path as shown: names come from the record file and from
/// imported channel names, so they pass the display gate and are cut short.
fn shown_name(text: &str) -> String {
    cayenchat_model::display::shown_line(text, Some(60))
}

/// The key names a warning about leftover credentials lists.
fn leftover_names(keys: &[SecretKey]) -> String {
    let names: Vec<_> = keys
        .iter()
        .take(10)
        .map(|key| shown_name(&key.name()))
        .collect();
    let more = if keys.len() > names.len() { " …" } else { "" };
    format!("{}{more}", names.join(", "))
}

/// The setup instructions of an upload provider, by its id. A provider added
/// to `cayenchat_upload` needs its text added here and to the catalogs.
fn image_setup_text(i18n: &crate::localization::Localizer, id: &str) -> String {
    match id {
        "imgbb" => i18n.text(Key::ImageSetupImgbb),
        _ => String::new(),
    }
}

#[cfg(test)]
mod shown_name_tests {
    #[test]
    fn names_are_neutralized_and_cut_short() {
        let shown = super::shown_name("#chan\u{202E}gnp\n.exe");
        assert!(!shown.contains('\u{202E}') && !shown.contains('\n'));
        assert!(super::shown_name(&"a".repeat(500)).chars().count() <= 61);
    }
}

#[cfg(test)]
mod move_tests {
    use super::move_secrets;
    use crate::settings_file;
    use cayenchat_storage::{CredentialBackendKind, Secret, SecretKey, Settings};
    use cayenchat_storage::{CredentialStore, credentials::MemoryBackend};
    use std::sync::Arc;

    fn memory(kind: CredentialBackendKind) -> CredentialStore {
        CredentialStore::with_backend(Arc::new(MemoryBackend::new(kind)))
    }

    /// The settings file is replaced but the call still fails (#1016): the
    /// next start uses the new store, so its copies must stay.
    #[gpui::test]
    fn a_failure_after_the_file_changed_keeps_the_copies_and_the_originals(
        _cx: &mut gpui::TestAppContext,
    ) {
        let key = SecretKey::uploader_token("imgbb");
        let mut settings = Settings::default();
        settings.credential_backend = CredentialBackendKind::System;
        let _file = settings_file::TestFile::with(&settings);
        let from = memory(CredentialBackendKind::System);
        let to = memory(CredentialBackendKind::LocalFile);
        from.set(&key, &Secret::new("v")).unwrap();

        settings_file::fail_set_backend_after_replace(true);
        let result = move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            vec![key.clone()],
            None,
        );
        assert!(result.is_err());
        assert_eq!(
            settings_file::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::LocalFile
        );
        assert!(to.contains(&key).unwrap(), "the copy is kept");
        assert!(from.contains(&key).unwrap(), "the original is kept");
    }

    /// Only the deletion from the old store fails (CREDN-1): the switch
    /// stands (new value and settings kept) and the leftovers are reported.
    #[gpui::test]
    fn a_failed_original_deletion_is_reported_and_keeps_the_switch(_cx: &mut gpui::TestAppContext) {
        let key = SecretKey::uploader_token("imgbb");
        let mut settings = Settings::default();
        settings.credential_backend = CredentialBackendKind::LocalFile;
        let _file = settings_file::TestFile::with(&settings);
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        )));
        let to = memory(CredentialBackendKind::System);
        from.set(&key, &Secret::new("v")).unwrap();

        let moved = move_secrets(
            &from,
            &to,
            CredentialBackendKind::System,
            &settings,
            vec![key.clone()],
            None,
        )
        .ok()
        .expect("the switch succeeds");
        assert_eq!(
            moved,
            super::Moved {
                source_unavailable: false,
                count: 1,
                left_behind: 1
            }
        );
        assert_eq!(to.get(&key).unwrap().unwrap().expose(), "v");
        assert_eq!(
            settings_file::load().unwrap().unwrap().credential_backend,
            CredentialBackendKind::System
        );
    }

    /// A normal move leaves nothing behind.
    #[gpui::test]
    fn a_normal_move_leaves_nothing_behind(_cx: &mut gpui::TestAppContext) {
        let key = SecretKey::uploader_token("imgbb");
        let mut settings = Settings::default();
        settings.credential_backend = CredentialBackendKind::LocalFile;
        let _file = settings_file::TestFile::with(&settings);
        let from = memory(CredentialBackendKind::LocalFile);
        let to = memory(CredentialBackendKind::System);
        from.set(&key, &Secret::new("v")).unwrap();
        let moved = move_secrets(
            &from,
            &to,
            CredentialBackendKind::System,
            &settings,
            vec![key.clone()],
            None,
        )
        .ok()
        .unwrap();
        assert_eq!((moved.count, moved.left_behind), (1, 0));
        assert!(!from.contains(&key).unwrap());
    }

    /// A failure that changed nothing still removes the copies.
    #[gpui::test]
    fn a_failure_before_the_file_changed_removes_the_copies(_cx: &mut gpui::TestAppContext) {
        let key = SecretKey::uploader_token("imgbb");
        let mut settings = Settings::default();
        settings.credential_backend = CredentialBackendKind::System;
        let _file = settings_file::TestFile::with(&settings);
        let from = memory(CredentialBackendKind::System);
        let to = memory(CredentialBackendKind::LocalFile);
        from.set(&key, &Secret::new("v")).unwrap();

        settings_file::fail_saves(true);
        let result = move_secrets(
            &from,
            &to,
            CredentialBackendKind::LocalFile,
            &settings,
            vec![key.clone()],
            None,
        );
        assert!(result.is_err());
        assert!(!to.contains(&key).unwrap());
        assert!(from.contains(&key).unwrap());
    }
}
