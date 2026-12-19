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

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_channel::oneshot;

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
    /// A request was answered while the look on its way ran: that look may
    /// show the models as they were before it, and is dropped.
    outdated: bool,
    /// Per model, when the last request of this window to the daemon is over:
    /// the next one waits for it, so they reach the daemon in the order they
    /// were made (a stop right after a start must not get there first).
    last_request: HashMap<ModelId, oneshot::Receiver<()>>,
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
        let _ = this.update(cx, |this, cx| looked(this, result, service, host, cx));
    })
    .detach();
}

/// A look has come back.
fn looked<V: 'static>(
    this: &mut V,
    result: Result<Vec<ModelStatus>, Error>,
    service: Arc<dyn Service>,
    host: Host<V>,
    cx: &mut Context<V>,
) {
    let follow = (host.follow)(this);
    follow.in_flight = false;
    let again = std::mem::take(&mut follow.again);
    let outdated = std::mem::take(&mut follow.outdated);
    let mut watching = false;
    match result {
        // Another look follows (`again`).
        Ok(_) if outdated => {}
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

/// Sends `operation` for `model` on a thread of the executor, after this
/// window's earlier requests for the model, then calls `done` with the outcome
/// and looks at the daemon again.
pub fn operate<V: 'static>(
    this: &mut V,
    service: Arc<dyn Service>,
    operation: Operation,
    model: ModelId,
    host: Host<V>,
    done: fn(&mut V, Operation, ModelId, Result<(), ModelError>, &mut Context<V>),
    cx: &mut Context<V>,
) {
    let (over, next) = oneshot::channel();
    let before = (host.follow)(this).last_request.insert(model, next);
    cx.spawn(async move |this, cx| {
        if let Some(before) = before {
            // Ends when that request is over, answered or not.
            let _ = before.await;
        }
        let result = {
            let service = service.clone();
            cx.background_spawn(async move { service.operate(operation, model) })
                .await
        };
        drop(over);
        if let Err(error) = &result {
            log::warn!("translation model {operation:?} {}: {error}", model.code());
        }
        let _ = this.update(cx, |this, cx| {
            let follow = (host.follow)(this);
            follow.outdated = follow.in_flight;
            done(this, operation, model, result, cx);
            cx.notify();
            refresh(this, service, host, cx);
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use gpui::{TestAppContext, Window};

    use super::*;

    /// A daemon that records what reaches it, in order.
    struct Slow {
        sent: Mutex<Vec<(Operation, ModelId)>>,
    }

    impl Service for Slow {
        fn models(&self) -> Result<Vec<ModelStatus>, Error> {
            Ok(Vec::new())
        }

        fn operate(&self, operation: Operation, model: ModelId) -> Result<(), ModelError> {
            self.sent.lock().unwrap().push((operation, model));
            Ok(())
        }
    }

    struct View {
        follow: Follow,
    }

    impl gpui::Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            gpui::div()
        }
    }

    fn host() -> Host<View> {
        Host {
            follow: |view| &mut view.follow,
            apply: |_, _, _| false,
        }
    }

    /// After a request is answered, only looks that began after the daemon
    /// had it are shown: a window relies on that to tell that an accepted
    /// download is over.
    #[gpui::test]
    fn a_look_from_before_a_request_is_not_shown_after_its_answer(cx: &mut TestAppContext) {
        struct Counting {
            follow: Follow,
            shown: usize,
        }
        impl gpui::Render for Counting {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                gpui::div()
            }
        }
        let service: Arc<dyn Service> = Arc::new(Slow {
            sent: Mutex::default(),
        });
        let (view, cx) = cx.add_window_view(|_: &mut Window, _| Counting {
            follow: Follow::default(),
            shown: 0,
        });
        let host = Host::<Counting> {
            follow: |view| &mut view.follow,
            apply: |view, _, _| {
                view.shown += 1;
                false
            },
        };
        // A look is on its way while the request is answered.
        view.update(cx, |view, cx| {
            view.follow.in_flight = true;
            operate(
                view,
                service.clone(),
                Operation::Fetch,
                ModelId::ALL[0],
                host,
                |_, _, _, _, _| {},
                cx,
            );
        });
        cx.run_until_parked();
        // It comes back: not shown, and the one that follows is.
        view.update(cx, |view, cx| {
            looked(view, Ok(Vec::new()), service.clone(), host, cx);
            assert_eq!(view.shown, 0);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.shown, 1));
    }

    #[gpui::test(iterations = 40)]
    fn a_stop_right_after_a_start_does_not_get_there_first(cx: &mut TestAppContext) {
        let service = Arc::new(Slow {
            sent: Mutex::default(),
        });
        let (view, cx) = cx.add_window_view(|_: &mut Window, _| View {
            follow: Follow::default(),
        });
        let first = ModelId::ALL[0];
        view.update(cx, |view, cx| {
            for (operation, model) in [(Operation::Fetch, first), (Operation::Cancel, first)] {
                operate(
                    view,
                    service.clone(),
                    operation,
                    model,
                    host(),
                    |_, _, _, _, _| {},
                    cx,
                );
            }
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let sent = service.sent.lock().unwrap().clone();
        let position = |wanted| sent.iter().position(|sent| *sent == wanted).unwrap();
        assert!(
            position((Operation::Fetch, first)) < position((Operation::Cancel, first)),
            "{sent:?}"
        );
    }
}
