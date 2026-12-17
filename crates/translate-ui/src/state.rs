// SPDX-License-Identifier: GPL-3.0-only
//! Bounded translation state for received messages.

use std::collections::{HashMap, VecDeque};

use cayenchat_model::ConversationId;
use cayenchat_translate::{CancelToken, Error};

/// A translated message is identified by its conversation and stable sequence.
pub type Key = (ConversationId, u64);

/// What a translated row shows.
pub enum View<'a> {
    Pending,
    Text(&'a str),
    Failed(crate::Failure),
}

/// Result of pressing a message's translate button.
#[derive(Debug)]
pub enum Pressed {
    Start(CancelToken),
    Cancelled,
    Toggled,
}

enum State {
    Pending(CancelToken),
    Done(String),
    Failed(crate::Failure),
}

struct Entry {
    state: State,
    shown: bool,
}

/// Per-message translation state. The oldest entries are discarded at the
/// bound, and every result is accepted only for the request token still held.
pub struct ReceivedTranslations {
    entries: HashMap<Key, Entry>,
    order: VecDeque<Key>,
}

impl ReceivedTranslations {
    pub const MAX_ENTRIES: usize = 200;

    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn view(&self, key: Key) -> Option<View<'_>> {
        let entry = self.entries.get(&key)?;
        match &entry.state {
            State::Pending(_) => Some(View::Pending),
            State::Done(_) if !entry.shown => None,
            State::Done(text) => Some(View::Text(text)),
            State::Failed(failure) => Some(View::Failed(*failure)),
        }
    }

    pub fn press(&mut self, key: Key, changed: &mut Vec<Key>) -> Pressed {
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
            Some(State::Failed(_)) => Pressed::Start(self.start(key)),
            None => {
                while self.entries.len() >= Self::MAX_ENTRIES {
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

    pub fn remove(&mut self, key: Key) -> bool {
        let Some(entry) = self.entries.get(&key) else {
            return false;
        };
        if let State::Pending(token) = &entry.state {
            token.cancel();
        }
        self.forget(key);
        true
    }

    pub fn finish(&mut self, key: Key, token: &CancelToken, result: Result<String, Error>) -> bool {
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
            Err(error) => match crate::Failure::of(&error) {
                Some(failure) => entry.state = State::Failed(failure),
                None => self.forget(key),
            },
        }
        true
    }

    pub fn forget_conversations(&mut self, removed: &[ConversationId]) {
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

    pub fn clear(&mut self) -> Vec<Key> {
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

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Default for ReceivedTranslations {
    fn default() -> Self {
        Self::new()
    }
}
