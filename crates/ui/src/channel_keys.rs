// SPDX-License-Identifier: GPL-3.0-only
//! Channel keys (`+k`): asking for one when a JOIN is refused with 475, and
//! keeping it in the credential store once the JOIN worked.
//!
//! A JOIN we sent is tracked in [`cayenchat_runtime::Session::key_joins`] until the
//! server answers it. Only a 475 for a tracked JOIN opens the key dialog, so
//! another server's or another channel's refusal never does. The key typed
//! in the dialog is saved only when our own JOIN is reported back, never
//! when it was merely sent or refused. A key never reaches the settings
//! file, a log, the diagnostics or the input history.

use crate::localization::Key;
use std::collections::BTreeMap;
use std::future::Future;

use cayenchat_irc_core::{ConnectionConfig, valid_channel_key};
use cayenchat_model::{NetworkId, names::NameRule};
pub(crate) use cayenchat_runtime::KeyJoin;
pub(crate) use cayenchat_runtime::connection::StoredKeys;
use cayenchat_storage::{CredentialStore, Secret, SecretKey, ServerProfile};
use gpui::{prelude::*, *};

use crate::{ChatWindow, button_order, dialog, input::TextInput, secrets, settings_theme, theme};

use cayenchat_runtime::channel_keys::StoreChange;

// The `generation` captured by the structs below is the connection an
// asynchronous key operation started on. A profile can reconnect to a
// different destination without changing its `NetworkId`, but that always
// bumps `ServerSession::generation`, so comparing it alone is enough.

pub(super) struct KeyStoreWrite {
    pub(super) profile: String,
    pub(super) generation: u64,
    pub(super) revision: u64,
    /// Place in the order the writes were queued (`key_write_clock`); the
    /// store thread runs them in this order.
    pub(super) order: u64,
    pub(super) channel: String,
    pub(super) key: Option<String>,
}

/// What a channel's note needs while its store writes are in flight: an older
/// success arriving late must not undo a newer one. Dropped with the last
/// write, as no older success can arrive then.
#[derive(Default)]
pub(super) struct KeyNoteOrder {
    in_flight: usize,
    /// `KeyStoreWrite::order` of the newest success noted, 0 for none.
    noted: u64,
}

pub(super) struct JoinRead {
    pub(super) profile: String,
    pub(super) generation: u64,
    pub(super) revision: u64,
    pub(super) channels: Vec<(String, bool)>,
    pub(super) request_id: Option<u64>,
}

pub(super) struct PendingJoinRead {
    pub(super) request: JoinRead,
    pub(super) keyed: Vec<(String, Option<Secret>)>,
}

/// The dialog asking for the key of one channel on one server.
pub struct KeyPrompt {
    pub network: NetworkId,
    pub channel: String,
    stale: bool,
    rejected: bool,
    pub(crate) remember: bool,
    input: Entity<TextInput>,
    error: Option<String>,
    focus_pending: bool,
}

/// Gives `config` the saved keys read for it (`read_stored_keys`). A saved
/// key the connection cannot send just means no key: the 475 then asks for
/// it.
pub fn use_keys(config: &mut ConnectionConfig, keys: BTreeMap<String, String>) {
    cayenchat_runtime::connection::use_saved_channel_keys(config, keys);
}

/// The saved keys of the auto-join channels `profile` notes as keyed, read on
/// the store thread. The store is not touched when no channel is noted (#643).
pub fn read_stored_keys(
    cx: &App,
    profile: &ServerProfile,
) -> impl Future<Output = StoredKeys> + use<> {
    let profile = profile.clone();
    let reading = (!profile.channels_to_read_keys_for().is_empty())
        .then(|| secrets::run(cx, move |store| stored_channel_keys(&profile, store)));
    async move {
        match reading {
            Some(reading) => reading.await.unwrap_or_default(),
            None => StoredKeys {
                keys: BTreeMap::new(),
                complete: true,
            },
        }
    }
}

pub(crate) use cayenchat_runtime::connection::update_keys_if_valid;

/// Gives the keys `config` holds the spelling the auto-join list now has, so
/// that renaming `#a` to `#A` keeps the key without reading the store: the
/// connection looks keys up by exact name.
pub fn follow_channel_spelling(config: &mut ConnectionConfig) {
    let renamed: Vec<(String, String)> = config
        .channel_keys
        .keys()
        .filter(|held| !config.channels.contains(held))
        .filter_map(|held| {
            let now = config
                .channels
                .iter()
                .find(|name| name.eq_ignore_ascii_case(held))?;
            Some((held.clone(), now.clone()))
        })
        .collect();
    for (held, now) in renamed {
        if let Some(key) = config.channel_keys.remove(&held) {
            config.channel_keys.insert(now, key);
        }
    }
}

/// Whether `profile`'s auto-join list gained a channel the store is read for,
/// compared with the list `before`. Only then do keys need reading again.
pub fn keyed_channel_added(before: &[String], profile: &ServerProfile) -> bool {
    profile
        .channels_to_read_keys_for()
        .iter()
        .any(|channel| !before.iter().any(|name| name.eq_ignore_ascii_case(channel)))
}

/// The saved keys of the channels `profile` notes as keyed. The store is not
/// touched when there are none (#643).
pub(crate) fn stored_channel_keys(profile: &ServerProfile, store: &CredentialStore) -> StoredKeys {
    cayenchat_runtime::connection::stored_channel_keys(profile, store)
}

/// The saved key of each channel flagged as noted; the store is not read for
/// the others.
pub(crate) fn join_keys(
    store: &CredentialStore,
    profile: &str,
    channels: Vec<(String, bool)>,
) -> Vec<(String, Option<Secret>)> {
    channels
        .into_iter()
        .map(|(channel, noted)| {
            let saved = noted
                .then(|| store.get(&SecretKey::channel_key(profile, &channel)))
                .and_then(Result::ok)
                .flatten()
                .filter(|key| valid_channel_key(key.expose()));
            (channel, saved)
        })
        .collect()
}

impl ChatWindow {
    /// Sends `JOIN` for each channel with its saved key, if there is one.
    /// The keys are read off the UI thread; the JOINs go out when they are in.
    pub(crate) fn join_channels(
        &mut self,
        network: NetworkId,
        channels: &[String],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.join_channels_for_request(network, channels, None, cx)
    }

    pub(crate) fn join_channels_for_request(
        &mut self,
        network: NetworkId,
        channels: &[String],
        request_id: Option<u64>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let session = self
            .sessions
            .get(&network)
            .ok_or_else(|| self.i18n.text(Key::NotConnected))?;
        let profile = session.profile_id.clone();
        let generation = session.lifecycle.generation();
        let revision = session.channel_key_revision;
        self.registered_connection(network, cx)?;
        // The store is read only for channels noted as keyed (#643); a JOIN
        // of any other channel that a key refuses asks for it (475).
        let channels: Vec<(String, bool)> = channels
            .iter()
            .map(|channel| {
                let noted = self
                    .saved
                    .profile(&profile)
                    .is_some_and(|saved| saved.channel_key_noted(channel));
                (channel.clone(), noted)
            })
            .collect();
        self.spawn_join_read(
            network,
            JoinRead {
                profile,
                generation,
                revision,
                channels,
                request_id,
            },
            cx,
        );
        Ok(())
    }

    /// Starts the saved-key read for a manual JOIN.
    fn spawn_join_read(&mut self, network: NetworkId, request: JoinRead, cx: &mut Context<Self>) {
        let JoinRead {
            profile,
            generation,
            revision,
            channels,
            request_id,
        } = request;
        let request = JoinRead {
            profile: profile.clone(),
            generation,
            revision,
            channels: channels.clone(),
            request_id,
        };
        let reading = secrets::run(cx, {
            let profile = profile.clone();
            move |store| join_keys(store, &profile, channels)
        });
        cx.spawn(async move |this, cx| {
            let Some(keyed) = reading.await else {
                let _ = this.update(cx, |this, cx| {
                    this.cancel_join_request(network, request_id, cx);
                    let error = this.i18n.text(Key::ChannelKeyReadFailed);
                    this.raise_error(Some(network), error, crate::notices::Origin::User, cx);
                });
                return;
            };
            let _ = this.update(cx, |this, cx| this.send_joins(network, request, keyed, cx));
        })
        .detach();
    }

    /// Sends the JOINs whose keys were read, unless the connection went away
    /// or became another server's meanwhile.
    pub(super) fn send_joins(
        &mut self,
        network: NetworkId,
        request: JoinRead,
        keyed: Vec<(String, Option<Secret>)>,
        cx: &mut Context<Self>,
    ) {
        let JoinRead {
            profile,
            generation,
            revision,
            channels,
            request_id,
        } = request;
        let Some(session) = self.sessions.get(&network) else {
            self.cancel_join_request(network, request_id, cx);
            return;
        };
        if session.profile_id != profile || session.lifecycle.generation() != generation {
            self.cancel_join_request(network, request_id, cx);
            return;
        }
        if !session.key_refresh_current(&profile, generation, revision) {
            let Some(session) = self.sessions.get(&network) else {
                self.cancel_join_request(network, request_id, cx);
                return;
            };
            if session.profile_id != profile || session.lifecycle.generation() != generation {
                self.cancel_join_request(network, request_id, cx);
                return;
            }
            if session.channel_key_writes_pending > 0 {
                self.pending_join_reads
                    .entry(network)
                    .or_default()
                    .push(PendingJoinRead {
                        request: JoinRead {
                            profile,
                            generation,
                            revision,
                            channels,
                            request_id,
                        },
                        keyed,
                    });
                return;
            }
            let channels = channels
                .into_iter()
                .map(|(channel, _)| {
                    let noted = self
                        .saved
                        .profile(&profile)
                        .is_some_and(|saved| saved.channel_key_noted(&channel));
                    (channel, noted)
                })
                .collect();
            self.spawn_join_read(
                network,
                JoinRead {
                    profile: profile.to_owned(),
                    generation: session.lifecycle.generation(),
                    revision: session.channel_key_revision,
                    channels,
                    request_id,
                },
                cx,
            );
            return;
        }
        let rule = self.state.read(cx).name_rule(network);
        let mut sent = Vec::new();
        for (index, (channel, saved)) in keyed.iter().enumerate() {
            let result = self
                .registered_connection(network, cx)
                .and_then(|connection| {
                    connection.join_channel(channel, saved.as_ref().map(Secret::expose))
                });
            match result {
                Ok(()) => {
                    sent.push(channel.as_str());
                    self.note_join(network, channel, saved.is_some(), cx)
                }
                Err(error) => {
                    if let Some(request_id) = request_id {
                        for (unsent, _) in &keyed[index..] {
                            if !sent.iter().any(|sent| rule.same(sent, unsent)) {
                                self.state.update(cx, |state, _| {
                                    state.cancel_join_channel(network, request_id, unsent);
                                });
                            }
                        }
                    }
                    self.raise_error(Some(network), error, crate::notices::Origin::User, cx);
                    break;
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn cancel_join_request(
        &mut self,
        network: NetworkId,
        request_id: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if let Some(request_id) = request_id {
            self.state
                .update(cx, |state, _| state.cancel_join_switch(network, request_id));
        }
        cx.notify();
    }

    /// Remembers a JOIN just sent: a refusal of a channel with no conversation
    /// yet can be shown, and a 475 for it asks for the key. `stale` says a
    /// saved key was sent.
    pub(crate) fn note_join(
        &mut self,
        network: NetworkId,
        channel: &str,
        stale: bool,
        cx: &mut App,
    ) {
        let Some(session) = self.sessions.get_mut(&network) else {
            return;
        };
        self.state
            .update(cx, |state, _| state.expect_join(network, channel));
        session.track_key_join(KeyJoin::untyped(channel, stale));
    }

    /// A new connection registered: its auto-join JOINs (with the saved keys
    /// it was configured with) are about to be answered.
    pub(crate) fn start_key_tracking(&mut self, network: NetworkId, cx: &mut Context<Self>) {
        self.key_prompts.retain(|prompt| prompt.network != network);
        let Some(session) = self.sessions.get_mut(&network) else {
            return;
        };
        session.key_joins.clear();
        let Some(config) = session.active_config.as_ref() else {
            return;
        };
        let joins: Vec<KeyJoin> = config
            .channels
            .iter()
            .map(|channel| KeyJoin::untyped(channel, config.channel_keys.contains_key(channel)))
            .collect();
        let (read, found) = (config.channels.clone(), config.channel_keys.clone());
        for join in joins {
            session.track_key_join(join);
        }
        // What the connection was configured with is what the store held for
        // the channels it was read for: correct the notes to it, and finish
        // the first scan of a file without notes.
        self.correct_key_notes(network, &read, &found, cx);
    }

    /// The connection ended: its JOINs will never be answered.
    pub(crate) fn end_key_tracking(&mut self, network: NetworkId, cx: &mut Context<Self>) {
        self.key_prompts.retain(|prompt| prompt.network != network);
        if let Some(requests) = self.pending_join_reads.remove(&network) {
            for pending in requests {
                self.cancel_join_request(network, pending.request.request_id, cx);
            }
        }
        if let Some(session) = self.sessions.get_mut(&network) {
            session.key_joins.clear();
        }
    }

    fn key_prompt_index(&self, network: NetworkId, channel: &str, cx: &App) -> Option<usize> {
        let casemapping = self.state.read(cx).name_rule(network);
        self.key_prompts.iter().position(|prompt| {
            prompt.network == network && same_channel(casemapping, &prompt.channel, channel)
        })
    }

    /// The server refused our JOIN of `channel`. Only 475 for a JOIN we
    /// sent asks for a key; 471, 473, 474 and the like cannot be cured by one.
    /// Returns whether the key dialog now asks for this channel, which is the
    /// notice of the refusal: it is not logged as well, since the JOIN
    /// usually works with the key typed.
    pub(crate) fn key_join_refused(
        &mut self,
        network: NetworkId,
        channel: &str,
        bad_key: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let rule = self.state.read(cx).name_rule(network);
        let Some(join) = self
            .sessions
            .get_mut(&network)
            .and_then(|s| s.take_key_join(rule, channel))
        else {
            return false;
        };
        if !bad_key {
            return false;
        }
        let rejected = join.typed.is_some();
        if let Some(index) = self.key_prompt_index(network, channel, cx) {
            let prompt = &mut self.key_prompts[index];
            prompt.stale |= join.stale;
            prompt.rejected = rejected;
            prompt.focus_pending = true;
            return true;
        }
        let placeholder = self.i18n.text(Key::KeyPromptPlaceholder);
        let input = cx.new(|cx| TextInput::new_field(&placeholder, "", true, cx));
        self.key_prompts.push(KeyPrompt {
            network,
            channel: channel.to_owned(),
            stale: join.stale,
            rejected,
            // The choice made for the attempt that was refused stands.
            remember: if rejected { join.remember } else { true },
            input,
            error: None,
            focus_pending: true,
        });
        self.server_menu = None;
        self.close_member_menu(cx);
        self.channel_menu = None;
        self.log_menu = None;
        cx.notify();
        true
    }

    /// We are in `channel`: the JOIN worked, so the key typed for it may now
    /// be saved, or a saved key that stopped working removed. The store is
    /// written off the UI thread.
    pub(crate) fn key_join_succeeded(
        &mut self,
        network: NetworkId,
        channel: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get_mut(&network) else {
            return;
        };
        let rule = self.state.read(cx).name_rule(network);
        let Some((change, revision)) = session.confirm_key_join(rule, channel) else {
            return;
        };
        let generation = session.lifecycle.generation();
        let profile = session.profile_id.clone();
        let key = SecretKey::channel_key(&profile, channel);
        let channel = channel.to_owned();
        let remembered = match &change {
            StoreChange::Save(typed) => Some(typed.expose().to_owned()),
            StoreChange::Forget => None,
        };
        let order = self.queue_key_note(&profile, &channel);
        let failure = match &change {
            StoreChange::Save(_) => Key::ChannelKeySaveFailed,
            StoreChange::Forget => Key::ChannelKeyForgetFailed,
        };
        let writing = secrets::run(cx, move |store| match change {
            StoreChange::Save(typed) => store
                .set(&key, &typed)
                .map_err(|error| (Key::ChannelKeySaveFailed, error)),
            StoreChange::Forget => store
                .delete(&key)
                .map_err(|error| (Key::ChannelKeyForgetFailed, error)),
        });
        cx.spawn(async move |this, cx| {
            let result = writing
                .await
                .unwrap_or_else(|| Err((failure, secrets::stopped())));
            let _ = this.update(cx, |this, cx| {
                this.key_store_written(
                    network,
                    KeyStoreWrite {
                        profile,
                        generation,
                        revision,
                        order,
                        channel,
                        key: remembered,
                    },
                    result,
                    cx,
                )
            });
        })
        .detach();
    }

    /// Counts a store write about to be queued and gives its place in the
    /// order. `key_store_written` must take in its result.
    pub(super) fn queue_key_note(&mut self, profile: &str, channel: &str) -> u64 {
        let key = (profile.to_owned(), channel.to_ascii_lowercase());
        self.key_note_orders.entry(key).or_default().in_flight += 1;
        self.key_write_clock += 1;
        self.key_write_clock
    }

    /// The store answered a save or removal.
    pub(super) fn key_store_written(
        &mut self,
        network: NetworkId,
        write: KeyStoreWrite,
        result: Result<(), (Key, cayenchat_storage::CredentialError)>,
        cx: &mut Context<Self>,
    ) {
        let current = self.sessions.get_mut(&network).is_some_and(|session| {
            session.finish_key_write(
                &write.profile,
                &write.channel,
                write.generation,
                write.revision,
                result.is_ok(),
            )
        });
        // A store write that succeeded is the truth about the store whatever
        // became of its connection, so the note follows it (CRED-4); only a
        // newer success that already arrived wins over it. The running
        // connection is touched only when this is still its write.
        let key = (write.profile.clone(), write.channel.to_ascii_lowercase());
        let order = self.key_note_orders.entry(key.clone()).or_default();
        order.in_flight = order.in_flight.saturating_sub(1);
        let noted = result.is_ok() && order.noted < write.order;
        if noted {
            order.noted = write.order;
        }
        if order.in_flight == 0 {
            self.key_note_orders.remove(&key);
        }
        if noted {
            // The store holds the key now (or no longer): note it, so the
            // next connection reads it (or leaves the store alone). A note
            // the file did not take stays pending for the next save.
            self.update_profile_note(&write.profile, |p| {
                p.note_channel_key(&write.channel, write.key.is_some())
            });
            self.write_pending_notes();
        }
        // The profile was removed while the save was running: the removal
        // could not know of this key, so it is deleted here (#1001).
        if result.is_ok() && write.key.is_some() && self.saved.profile(&write.profile).is_none() {
            let key = SecretKey::channel_key(&write.profile, &write.channel);
            let deleting = secrets::run(cx, move |store| store.delete(&key));
            cx.spawn(async move |_, _| {
                let _ = deleting.await;
            })
            .detach();
        }
        self.resume_pending_join_reads(network, cx);
        if !current {
            cx.notify();
            return;
        }
        match result {
            Ok(()) => {
                // Only the connection the key was confirmed on is updated.
                if noted
                    && self
                        .sessions
                        .get(&network)
                        .is_some_and(|session| session.profile_id == write.profile)
                {
                    self.sync_config_key(network, &write.channel, write.key, cx);
                }
            }
            Err((message, error)) => {
                let text = self.i18n.format(
                    message,
                    &[
                        (
                            "channel",
                            &cayenchat_model::display::neutralize_bidi(&write.channel),
                        ),
                        ("error", &secrets::error_text(&self.i18n, &error)),
                    ],
                );
                self.state
                    .as_mut(cx)
                    .append_server_message(network, text.clone());
                self.raise_error(Some(network), text, crate::notices::Origin::User, cx);
            }
        }
        cx.notify();
    }

    /// A stale read waits here until the serialized credential writes finish.
    /// Then it reads once against the final store state, or is dropped if its
    /// connection ended while waiting.
    fn resume_pending_join_reads(&mut self, network: NetworkId, cx: &mut Context<Self>) {
        if self
            .sessions
            .get(&network)
            .is_some_and(|session| session.channel_key_writes_pending > 0)
        {
            return;
        }
        let Some(requests) = self.pending_join_reads.remove(&network) else {
            return;
        };
        for pending in requests {
            let request = pending.request;
            let current = self.sessions.get(&network).is_some_and(|session| {
                session.profile_id == request.profile
                    && session.lifecycle.generation() == request.generation
            });
            if !current {
                self.cancel_join_request(network, request.request_id, cx);
                continue;
            }
            if self.sessions[&network].channel_key_revision == request.revision {
                self.send_joins(network, request, pending.keyed, cx);
                continue;
            }
            let revision = self.sessions[&network].channel_key_revision;
            let channels = request
                .channels
                .into_iter()
                .map(|(channel, _)| {
                    let noted = self
                        .saved
                        .profile(&request.profile)
                        .is_some_and(|saved| saved.channel_key_noted(&channel));
                    (channel, noted)
                })
                .collect();
            self.spawn_join_read(
                network,
                JoinRead {
                    profile: request.profile,
                    generation: request.generation,
                    revision,
                    channels,
                    request_id: request.request_id,
                },
                cx,
            );
        }
    }

    /// Gives the running connection's configuration the saved keys of its
    /// profile's auto-join channels, read off the UI thread, so reconnects
    /// use them.
    pub(crate) fn refresh_stored_keys(
        &mut self,
        network: NetworkId,
        profile: &ServerProfile,
        cx: &mut Context<Self>,
    ) {
        let read = profile.channels_to_read_keys_for();
        if read.is_empty() {
            return;
        }
        let profile = profile.clone();
        let Some((generation, revision)) = self.sessions.get(&network).and_then(|session| {
            if session.profile_id != profile.id {
                return None;
            }
            Some((session.lifecycle.generation(), session.channel_key_revision))
        }) else {
            return;
        };
        let reading = read_stored_keys(cx, &profile);
        cx.spawn(async move |this, cx| {
            let keys = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_key_refresh(network, &profile, &read, generation, revision, keys, cx);
            });
        })
        .detach();
    }

    /// Applies a completed refresh only while its connection and key state
    /// are still the ones it read.
    #[allow(clippy::too_many_arguments)] // The state the refresh read, as the join read has.
    pub(super) fn finish_key_refresh(
        &mut self,
        network: NetworkId,
        profile: &ServerProfile,
        read: &[String],
        generation: u64,
        revision: u64,
        stored: StoredKeys,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get_mut(&network) else {
            return;
        };
        if !session.key_refresh_current(&profile.id, generation, revision) {
            return;
        }
        let found = stored.keys.clone();
        if let Some(config) = session.active_config.as_mut() {
            update_keys_if_valid(config, stored);
        }
        self.correct_key_notes(network, read, &found, cx);
    }

    /// Corrects the notes of which of `read` (channels whose key was looked
    /// up) have a key in `found`, when that differs from the note; the first
    /// scan of a file without notes ends here too. The file follows with the
    /// next settings save; a note lost before that is corrected at the next
    /// connection.
    ///
    /// A key missing from `found` may be missing because the store could not
    /// be read (`stored_channel_keys` cannot tell), so a note is cleared only
    /// after a read of that key succeeds and finds none. A failed read leaves
    /// the note, and a first scan unfinished, and is not repeated in this
    /// session (`key_read_failed`): the user is asked for the key when the
    /// server refuses it, and saves it again.
    pub(crate) fn correct_key_notes(
        &mut self,
        network: NetworkId,
        read: &[String],
        found: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(&network) else {
            return;
        };
        let profile_id = session.profile_id.clone();
        let Some(profile) = self.saved.profile(&profile_id) else {
            return;
        };
        let scanning = profile.channel_key_scan_pending();
        let mut unsure: Vec<String> = read
            .iter()
            .filter(|channel| scanning || profile.channel_key_noted(channel))
            .filter(|channel| !found.keys().any(|name| name.eq_ignore_ascii_case(channel)))
            .cloned()
            .collect();
        // A read that failed in this session is not repeated: the note stays
        // and the channel is unknown, as after the failure itself.
        let (skipped, rest): (Vec<String>, Vec<String>) = unsure.drain(..).partition(|channel| {
            session
                .key_read_failed
                .contains(&channel.to_ascii_lowercase())
        });
        let unsure = rest;
        if unsure.is_empty() {
            self.apply_key_notes(&profile_id, read, found, &skipped);
            return;
        }
        let (generation, revision) = (session.lifecycle.generation(), session.channel_key_revision);
        let (found, read) = (found.clone(), read.to_vec());
        let checking = secrets::run(cx, {
            let (profile_id, unsure) = (profile_id.clone(), unsure.clone());
            move |store| {
                unsure
                    .into_iter()
                    .map(|channel| {
                        let got = store.get(&SecretKey::channel_key(&profile_id, &channel));
                        let key = match got {
                            Ok(Some(key)) if valid_channel_key(key.expose()) => {
                                Some(Some(key.expose().to_owned()))
                            }
                            Ok(_) => None,
                            Err(_) => Some(None),
                        };
                        (channel, key)
                    })
                    .collect::<Vec<_>>()
            }
        });
        cx.spawn(async move |this, cx| {
            let Some(checked) = checking.await else {
                return;
            };
            let _ = this.update(cx, |this, _| {
                let Some(session) = this.sessions.get_mut(&network) else {
                    return;
                };
                if !session.key_refresh_current(&profile_id, generation, revision) {
                    return;
                }
                let mut found = found;
                let mut unknown = skipped;
                for (channel, got) in checked {
                    match got {
                        // Not there (read succeeded): the note is cleared.
                        None => {}
                        Some(Some(key)) => {
                            found.insert(channel, key);
                        }
                        Some(None) => {
                            session.key_read_failed.insert(channel.to_ascii_lowercase());
                            unknown.push(channel);
                        }
                    }
                }
                this.apply_key_notes(&profile_id, &read, &found, &unknown);
            });
        })
        .detach();
    }

    /// Notes each of `read` as keyed or not by `found`, except the `unknown`
    /// ones, whose read failed. A first scan with an unknown channel waits.
    fn apply_key_notes(
        &mut self,
        profile_id: &str,
        read: &[String],
        found: &BTreeMap<String, String>,
        unknown: &[String],
    ) {
        self.update_profile_note(profile_id, |profile| {
            let scanning = profile.channel_key_scan_pending();
            if scanning && !unknown.is_empty() {
                return false;
            }
            if scanning {
                // The early keys are in `read`, so the scan notes them.
                profile.keyed_channels = Some(Vec::new());
                profile.early_keyed_channels.clear();
            }
            let mut changed = scanning;
            for channel in read {
                if unknown
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(channel))
                {
                    continue;
                }
                if scanning || profile.channel_key_noted(channel) {
                    let saved = found.keys().any(|name| name.eq_ignore_ascii_case(channel));
                    changed |= profile.note_channel_key(channel, saved);
                }
            }
            changed
        });
    }

    /// Applies `change` to the profile in the copy this window keeps. The
    /// settings file is not written: the profile is remembered as pending
    /// and the settings window's next save writes it (`overlay_pending_notes`).
    pub(crate) fn update_profile_note(
        &mut self,
        profile_id: &str,
        change: impl FnOnce(&mut ServerProfile) -> bool,
    ) {
        if let Some(profile) = self.saved.profile_mut(profile_id)
            && change(profile)
        {
            self.pending_notes.insert(profile_id.to_owned());
        }
    }

    /// Puts the corrected notes into `settings`, about to be written by a
    /// save that started from the file or the settings form. Nothing is
    /// pending afterwards (`notes_written`).
    pub(crate) fn overlay_pending_notes(&self, settings: &mut cayenchat_storage::Settings) {
        for id in &self.pending_notes {
            if let (Some(ours), Some(theirs)) = (self.saved.profile(id), settings.profile_mut(id)) {
                theirs.server_saved = ours.server_saved;
                theirs.sasl_saved = ours.sasl_saved;
                theirs.sasl_key_saved = ours.sasl_key_saved;
                theirs.remember_passwords = ours.remember_passwords;
                theirs.keyed_channels.clone_from(&ours.keyed_channels);
                theirs
                    .early_keyed_channels
                    .clone_from(&ours.early_keyed_channels);
            }
        }
    }

    /// Writes the pending notes to the settings file now. Used when the
    /// store was written or emptied (not merely read): a restart must find
    /// the note, as nothing else corrects it. A failed write leaves them
    /// pending for the next save.
    pub(crate) fn write_pending_notes(&mut self) {
        let mut settings = match crate::settings_file::load() {
            Ok(Some(settings)) => settings,
            Ok(None) => self.saved.clone(),
            // Saving over a file that cannot be read could destroy it.
            Err(_) => return,
        };
        self.overlay_pending_notes(&mut settings);
        if crate::settings_file::save(&settings).is_ok() {
            self.notes_written();
        }
    }

    /// The overlaid notes reached the settings file.
    pub(crate) fn notes_written(&mut self) {
        self.pending_notes.clear();
    }

    /// Keeps the configuration reconnects reuse in step with the store.
    fn sync_config_key(
        &mut self,
        network: NetworkId,
        channel: &str,
        key: Option<String>,
        cx: &App,
    ) {
        let casemapping = self.state.read(cx).name_rule(network);
        let Some(config) = self
            .sessions
            .get_mut(&network)
            .and_then(|session| session.active_config.as_mut())
        else {
            return;
        };
        let Some(name) = config
            .channels
            .iter()
            .find(|name| same_channel(casemapping, name, channel))
            .cloned()
        else {
            return;
        };
        match key {
            Some(key) => config.channel_keys.insert(name, key),
            None => config.channel_keys.remove(&name),
        };
    }

    /// The server whose key field has focus, with the channel.
    pub(crate) fn focused_key_prompt(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(NetworkId, String)> {
        self.key_prompts
            .iter()
            .find(|prompt| prompt.input.read(cx).focus_handle(cx).is_focused(window))
            .map(|prompt| (prompt.network, prompt.channel.clone()))
    }

    pub(crate) fn submit_key_prompt(
        &mut self,
        network: NetworkId,
        channel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.key_prompt_index(network, channel, cx) else {
            return;
        };
        let prompt = &self.key_prompts[index];
        if prompt.input.read(cx).is_composing() {
            return;
        }
        let key = Secret::new(prompt.input.read(cx).text().trim());
        let channel = prompt.channel.clone();
        let (remember, stale) = (prompt.remember, prompt.stale);
        let sent = if key.is_empty() {
            Err(self.i18n.text(Key::KeyPromptRequired))
        } else if !valid_channel_key(key.expose()) {
            Err(self.i18n.text(Key::KeyPromptInvalid))
        } else {
            self.registered_connection(network, cx)
                .and_then(|connection| connection.join_channel(&channel, Some(key.expose())))
        };
        match sent {
            Ok(()) => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    self.state
                        .update(cx, |state, _| state.expect_join(network, &channel));
                    session.track_key_join(KeyJoin {
                        channel,
                        typed: Some(key),
                        remember,
                        stale,
                    });
                }
                self.close_key_prompt(index, window, cx);
            }
            Err(error) => self.key_prompts[index].error = Some(error),
        }
        cx.notify();
    }

    /// Gives up: nothing is joined or saved.
    pub(crate) fn cancel_key_prompt(
        &mut self,
        network: NetworkId,
        channel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.key_prompt_index(network, channel, cx) {
            self.close_key_prompt(index, window, cx);
        }
        cx.notify();
    }

    fn close_key_prompt(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.key_prompts.remove(index);
        match self.key_prompts.first() {
            Some(next) => window.focus(&next.input.focus_handle(cx), cx),
            None => window.focus(
                &self
                    .draft_for(self.state.read(cx).selection(), cx)
                    .focus_handle(cx),
                cx,
            ),
        }
    }

    /// One centered dialog with a row per channel waiting for a key.
    pub(crate) fn render_key_prompts(
        &mut self,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.key_prompts.is_empty() {
            return None;
        }
        let typing = self.focused_key_prompt(window, cx).is_some();
        let pending = self
            .key_prompts
            .iter()
            .position(|prompt| prompt.focus_pending);
        for prompt in &mut self.key_prompts {
            prompt.focus_pending = false;
        }
        if let Some(index) = pending
            && !typing
        {
            window.focus(&self.key_prompts[index].input.focus_handle(cx), cx);
        }
        let theme = theme::current(cx);
        let border = theme.border;
        let mut dialog = dialog::prompt_list("key-prompts", origin, window, &theme);
        for (index, prompt) in self.key_prompts.iter().enumerate() {
            let network = prompt.network;
            let channel = prompt.channel.clone();
            let server = self.prompt_server_label(network, cx);
            let title = self
                .i18n
                .key_prompt_title(&cayenchat_model::display::neutralize_bidi(&prompt.channel));
            let hint = if prompt.rejected {
                Some(self.i18n.text(Key::KeyPromptRejected))
            } else if prompt.stale {
                Some(self.i18n.text(Key::KeyPromptStale))
            } else {
                None
            };
            let remember = prompt.remember;
            let (submit_channel, cancel_channel, toggle_channel) =
                (channel.clone(), channel.clone(), channel);
            dialog = dialog
                .when(index > 0, |d| d.child(settings_theme::separator(cx)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_weight(FontWeight::BOLD).child(server))
                        .child(title)
                        .when_some(hint, |d, hint| {
                            d.child(div().text_color(theme.warning).child(hint))
                        })
                        .child(prompt.input.clone())
                        .child(
                            div()
                                .id(("key-prompt-remember", index))
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .child(settings_theme::checkbox(
                                    ("key-prompt-box", index),
                                    self.i18n.text(Key::KeyPromptRemember),
                                    remember,
                                    cx,
                                ))
                                .child(self.i18n.text(Key::KeyPromptRemember))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(prompt) = this.key_prompts.iter_mut().find(|p| {
                                        p.network == network && p.channel == toggle_channel
                                    }) {
                                        prompt.remember = !prompt.remember;
                                    }
                                    cx.notify();
                                })),
                        )
                        .when_some(prompt.error.clone(), |d, error| {
                            d.child(div().text_color(theme.warning).child(error))
                        })
                        .child(
                            button_order::row(div().flex().gap_2())
                                .child(
                                    div()
                                        .id(("key-prompt-submit", index))
                                        .px_2()
                                        .py_1()
                                        .bg(theme.selected)
                                        .cursor_pointer()
                                        .child(self.i18n.text(Key::KeyPromptSubmit))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.submit_key_prompt(
                                                network,
                                                &submit_channel,
                                                window,
                                                cx,
                                            )
                                        })),
                                )
                                .child(
                                    div()
                                        .id(("key-prompt-cancel", index))
                                        .px_2()
                                        .py_1()
                                        .border_1()
                                        .border_color(border)
                                        .cursor_pointer()
                                        .child(self.i18n.text(Key::KeyPromptCancel))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.cancel_key_prompt(
                                                network,
                                                &cancel_channel,
                                                window,
                                                cx,
                                            )
                                        })),
                                ),
                        ),
                );
        }
        Some(dialog.into_any_element())
    }
}

impl KeyPrompt {
    pub fn input(&self) -> &Entity<TextInput> {
        &self.input
    }
}

fn same_channel(casemapping: NameRule, a: &str, b: &str) -> bool {
    casemapping.fold(a) == casemapping.fold(b)
}

#[cfg(test)]
mod refresh_tests {
    use super::{
        BTreeMap, ConnectionConfig, StoredKeys, stored_channel_keys, update_keys_if_valid,
    };
    use cayenchat_storage::{
        CredentialBackendKind, CredentialError, CredentialStore, Secret, SecretKey, ServerProfile,
        credentials::{CredentialBackend, MemoryBackend},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    /// A memory store whose reads of `#bad` fail while `broken` is set.
    struct Flaky {
        inner: MemoryBackend,
        broken: Arc<AtomicBool>,
    }

    impl CredentialBackend for Flaky {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }
        fn is_memory(&self) -> bool {
            true
        }
        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            if self.broken.load(Ordering::SeqCst) && key.name().ends_with("/#bad") {
                return Err(CredentialError::Access("locked".into()));
            }
            self.inner.get(key)
        }
        fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
            self.inner.set(key, value)
        }
        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.inner.delete(key)
        }
    }

    fn flaky_store() -> (CredentialStore, Arc<AtomicBool>, ServerProfile) {
        let broken = Arc::new(AtomicBool::new(true));
        let store = CredentialStore::with_backend(Arc::new(Flaky {
            inner: MemoryBackend::new(CredentialBackendKind::System),
            broken: broken.clone(),
        }));
        let profile = ServerProfile {
            id: "p".into(),
            channels: "#good,#bad".into(),
            keyed_channels: Some(vec!["#good".into(), "#bad".into()]),
            ..Default::default()
        };
        for channel in ["#good", "#bad"] {
            store
                .set(&SecretKey::channel_key("p", channel), &Secret::new("k"))
                .unwrap();
        }
        (store, broken, profile)
    }

    #[test]
    fn an_unreadable_channel_makes_the_read_incomplete_but_keeps_the_others() {
        let (store, _, profile) = flaky_store();
        let stored = stored_channel_keys(&profile, &store);
        assert!(!stored.complete);
        assert_eq!(stored.keys.keys().collect::<Vec<_>>(), ["#good"]);
    }

    #[test]
    fn a_read_of_every_channel_is_complete() {
        let (store, broken, profile) = flaky_store();
        broken.store(false, Ordering::SeqCst);
        let stored = stored_channel_keys(&profile, &store);
        assert!(stored.complete);
        assert_eq!(stored.keys.len(), 2);
    }

    #[test]
    fn a_reconnect_after_the_store_recovers_gives_the_connection_its_keys() {
        let (store, broken, profile) = flaky_store();
        // The read at connect time failed: only `#good` was found.
        let mut config = ConnectionConfig::tls(
            "irc.example".into(),
            "nick".into(),
            vec!["#good".into(), "#bad".into()],
        );
        update_keys_if_valid(&mut config, stored_channel_keys(&profile, &store));
        assert!(!config.channel_keys.contains_key("#bad"));
        // The store recovers; a reconnect reads again and only adds (as
        // `connect_auth` does, with `complete` cleared).
        broken.store(false, Ordering::SeqCst);
        let mut stored = stored_channel_keys(&profile, &store);
        stored.complete = false;
        update_keys_if_valid(&mut config, stored);
        assert_eq!(config.channel_keys["#good"], "k");
        assert_eq!(config.channel_keys["#bad"], "k");
    }

    fn update_with_complete_read(config: &mut ConnectionConfig, keys: BTreeMap<String, String>) {
        update_keys_if_valid(
            config,
            StoredKeys {
                keys,
                complete: true,
            },
        );
    }

    #[test]
    fn an_incomplete_read_keeps_the_keys_it_did_not_find() {
        let mut config = config_with("old");
        update_keys_if_valid(
            &mut config,
            StoredKeys {
                keys: BTreeMap::new(),
                complete: false,
            },
        );
        assert_eq!(config.channel_keys["#a"], "old");
    }

    #[test]
    fn an_incomplete_read_adds_what_it_found() {
        let mut config = config_with("old");
        update_keys_if_valid(
            &mut config,
            StoredKeys {
                keys: BTreeMap::from([("#b".to_owned(), "kb".to_owned())]),
                complete: false,
            },
        );
        assert_eq!(config.channel_keys["#a"], "old");
        assert_eq!(config.channel_keys["#b"], "kb");
    }

    fn config_with(key: &str) -> ConnectionConfig {
        let mut config =
            ConnectionConfig::tls("irc.example".into(), "nick".into(), vec!["#a".into()]);
        config.channel_keys = BTreeMap::from([("#a".to_owned(), key.to_owned())]);
        config
    }

    #[test]
    fn a_valid_new_set_replaces_the_keys() {
        let mut config = config_with("old");
        update_with_complete_read(
            &mut config,
            BTreeMap::from([("#a".to_owned(), "new".to_owned())]),
        );
        assert_eq!(config.channel_keys["#a"], "new");
    }

    #[test]
    fn a_sasl_configuration_without_its_password_takes_the_new_keys() {
        let mut config = config_with("old");
        config.sasl = Some(cayenchat_irc_core::SaslCredentials {
            mechanism: Default::default(),
            username: "acct".into(),
            password: String::new(),
        });
        update_with_complete_read(
            &mut config,
            BTreeMap::from([("#a".to_owned(), "new".to_owned())]),
        );
        assert_eq!(config.channel_keys["#a"], "new");
        assert!(config.sasl.unwrap().password.is_empty());
    }

    #[test]
    fn an_invalid_new_set_keeps_the_keys_it_had() {
        let mut config = config_with("old");
        assert!(config.validate().is_ok());
        update_with_complete_read(
            &mut config,
            BTreeMap::from([("#a".to_owned(), "k".repeat(1000))]),
        );
        assert_eq!(config.channel_keys["#a"], "old");
    }
}
