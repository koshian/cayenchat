// SPDX-License-Identifier: GPL-3.0-only
//! The model rows' end of the daemon (D131). `cayenslated` gets, checks and
//! removes the model files, so a window only asks it and shows what it says:
//! no window downloads, verifies or deletes a file, and what one product does
//! is seen by the other at its next look.
//!
//! A window looks when its tab or window opens and after each of its own
//! requests, and keeps looking while a download runs (the daemon's work has no
//! event to wait for, and is the only thing polled). The calls block, so they
//! run on the executor's threads; the window never waits for them.

use std::sync::Arc;
use std::time::Duration;

use cayenchat_translate::daemon::{Client, ModelError, ModelStatus};
use cayenchat_translate::{Error, ModelId};
use gpui::{AppContext as _, Context};

/// How often a window looks while a download runs.
const WATCH: Duration = Duration::from_millis(500);

/// What a window asks of the daemon about a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Get it: the user has agreed to its license.
    Fetch,
    /// Stop getting it; what was fetched stays.
    Cancel,
    /// Delete its files.
    Remove,
}

/// The daemon's model calls, so that a host's tests can stand in for it.
pub trait Service: Send + Sync + 'static {
    fn models(&self) -> Result<Vec<ModelStatus>, Error>;
    fn operate(&self, operation: Operation, model: ModelId) -> Result<(), ModelError>;
}

impl Service for Client {
    fn models(&self) -> Result<Vec<ModelStatus>, Error> {
        Client::models(self)
    }

    fn operate(&self, operation: Operation, model: ModelId) -> Result<(), ModelError> {
        match operation {
            Operation::Fetch => self.fetch_model(model),
            Operation::Cancel => self.cancel_model(model),
            Operation::Remove => self.remove_model(model),
        }
    }
}

/// Where a window keeps what it knows of its own looking.
#[derive(Debug, Default)]
pub struct Follow {
    /// A look is on its way.
    in_flight: bool,
    /// Something was asked meanwhile: look again right after.
    again: bool,
    /// A timer for the next look of a running download is set.
    waiting: bool,
}

/// The host's end: where its window keeps [`Follow`] and what it does with the
/// daemon's answer. `apply` returns whether a download is running, which keeps
/// the window looking.
pub struct Host<V> {
    pub follow: fn(&mut V) -> &mut Follow,
    pub apply: fn(&mut V, Vec<ModelStatus>, &mut Context<V>) -> bool,
}

impl<V> Clone for Host<V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<V> Copy for Host<V> {}

/// Looks at the daemon's models and calls `host.apply` with what it says; one
/// look at a time, a request that comes meanwhile makes one more after it. A
/// daemon that cannot be reached leaves what is shown as it is.
pub fn refresh<V: 'static>(
    this: &mut V,
    service: Arc<dyn Service>,
    host: Host<V>,
    cx: &mut Context<V>,
) {
    let follow = (host.follow)(this);
    if follow.in_flight {
        follow.again = true;
        return;
    }
    follow.in_flight = true;
    let answer = {
        let service = service.clone();
        cx.background_spawn(async move { service.models() })
    };
    cx.spawn(async move |this, cx| {
        let result = answer.await;
        let _ = this.update(cx, |this, cx| {
            let follow = (host.follow)(this);
            follow.in_flight = false;
            let again = std::mem::take(&mut follow.again);
            let mut watching = false;
            match result {
                Ok(statuses) => {
                    watching = (host.apply)(this, statuses, cx);
                    cx.notify();
                }
                Err(error) => log::warn!("translation daemon: {error}"),
            }
            if again {
                refresh(this, service, host, cx);
            } else if watching {
                watch(this, service, host, cx);
            }
        });
    })
    .detach();
}

/// Looks again after a moment, once however many ask.
fn watch<V: 'static>(this: &mut V, service: Arc<dyn Service>, host: Host<V>, cx: &mut Context<V>) {
    let follow = (host.follow)(this);
    if std::mem::replace(&mut follow.waiting, true) {
        return;
    }
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(WATCH).await;
        let _ = this.update(cx, |this, cx| {
            (host.follow)(this).waiting = false;
            refresh(this, service, host, cx);
        });
    })
    .detach();
}

/// Sends `operation` for `model` on a thread of the executor, then calls
/// `done` with the outcome and looks at the daemon again.
pub fn operate<V: 'static>(
    this: &mut V,
    service: Arc<dyn Service>,
    operation: Operation,
    model: ModelId,
    host: Host<V>,
    done: fn(&mut V, Operation, ModelId, Result<(), ModelError>, &mut Context<V>),
    cx: &mut Context<V>,
) {
    let _ = this;
    let sent = {
        let service = service.clone();
        cx.background_spawn(async move { service.operate(operation, model) })
    };
    cx.spawn(async move |this, cx| {
        let result = sent.await;
        if let Err(error) = &result {
            log::warn!("translation model {operation:?} {}: {error}", model.code());
        }
        let _ = this.update(cx, |this, cx| {
            done(this, operation, model, result, cx);
            cx.notify();
            refresh(this, service, host, cx);
        });
    })
    .detach();
}
