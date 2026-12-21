// SPDX-License-Identifier: GPL-3.0-only
//! The WebUI HTTP service of the host (#1570): the one path that starts,
//! replaces and stops it from the settings, and answers its requests.

use cayenchat_runtime::host::public_name;
use cayenchat_storage::Experimental;
use cayenchat_webui_server::{
    Batch, EventRequests, Server, SnapshotRequests, UPDATE_INTERVAL, capture, poll, subscribe,
};
use gpui::{AppContext as _, Context, Task};

use crate::ChatWindow;

/// The listener the settings ask for and how it fares. Settings and the
/// listener's own failure both end up in [`WebuiService::status`].
#[derive(Default)]
pub(crate) struct WebuiService {
    /// The settings the listener was last applied for.
    applied: Option<(bool, u16, String)>,
    server: Option<Server>,
    error: Option<String>,
    /// Answers the server's snapshot requests, and waits for its failure.
    /// Both end with the server, so they are replaced with it.
    tasks: Vec<Task<()>>,
    /// Names the current server so that a failure report of a replaced one
    /// is ignored.
    generation: u64,
}

impl WebuiService {
    /// Makes the listener match `settings`. Does nothing when they are the
    /// ones it was applied for.
    pub(crate) fn apply(&mut self, settings: &Experimental, cx: &mut Context<ChatWindow>) {
        let config = (
            settings.webui_enabled,
            settings.webui_port,
            settings.webui_proxy_origins.clone(),
        );
        if self.applied.as_ref() == Some(&config) {
            return;
        }
        self.applied = Some(config);
        self.generation = self.generation.wrapping_add(1);
        self.server = None;
        self.error = None;
        self.tasks.clear();
        if settings.webui_enabled {
            match self.start(settings, cx) {
                Ok(()) => {}
                Err(error) => {
                    log::warn!("WebUI HTTP service could not start: {error}");
                    self.error = Some(error);
                }
            }
        }
        cx.notify();
    }

    fn start(
        &mut self,
        settings: &Experimental,
        cx: &mut Context<ChatWindow>,
    ) -> Result<(), String> {
        let (mut server, requests, event_requests) =
            Server::start(settings.webui_port, &settings.webui_proxy_origins, None)?;
        if let Some(failure) = server.take_failure_receiver() {
            let generation = self.generation;
            self.tasks.push(cx.spawn(async move |chat, cx| {
                if let Ok(error) = failure.await {
                    let _ = chat.update(cx, |chat, cx| {
                        let webui = &mut chat.webui;
                        if webui.generation == generation && webui.server.is_some() {
                            webui.server = None;
                            webui.tasks.clear();
                            webui.error = Some(error);
                            cx.notify();
                        }
                    });
                }
            }));
        }
        self.tasks.push(serve_requests(requests, cx));
        self.tasks.push(serve_events(event_requests, cx));
        self.server = Some(server);
        Ok(())
    }

    /// The address it serves, or why it does not; `None` when it is off.
    pub(crate) fn status(&self) -> Option<Result<String, String>> {
        if !self
            .applied
            .as_ref()
            .is_some_and(|(enabled, _, _)| *enabled)
        {
            return None;
        }
        match (&self.server, &self.error) {
            (Some(server), _) => Some(Ok(format!("http://{}/api/snapshot", server.address()))),
            (_, Some(error)) => Some(Err(error.clone())),
            _ => Some(Err("HTTP listener is unavailable".into())),
        }
    }
}

/// Answers each GET with a short subscription on the state, taken on the UI
/// thread; the JSON is written on a background executor.
fn serve_requests(mut requests: SnapshotRequests, cx: &mut Context<ChatWindow>) -> Task<()> {
    cx.spawn(async move |chat, cx| {
        while let Some(reply) = requests.recv().await {
            let encoding = chat.update(cx, |chat, cx| {
                let (sessions, saved) = (&chat.sessions, &chat.saved);
                let capture = chat.state.update(cx, |state, _| {
                    capture(state, |id| public_name(sessions, saved, id))
                })?;
                Some(cx.background_spawn(async move { capture.encode() }))
            });
            let snapshot = match encoding {
                Ok(Some(encoding)) => match encoding.await {
                    Ok(snapshot) => Ok(snapshot),
                    Err(error) => {
                        log::warn!("WebUI snapshot could not be encoded: {error}");
                        Err(())
                    }
                },
                _ => Err(()),
            };
            let _ = reply.send(snapshot);
        }
    })
}

/// Gives each `GET /api/events` connection a subscription (D128) of its own.
/// A task per connection waits for the subscription's signal, takes what
/// waits on the UI thread (a drain of a bounded queue; the JSON is written
/// on the HTTP thread) and ends the subscription when the connection goes,
/// is too slow, or the subscription is cut off for falling behind.
fn serve_events(mut requests: EventRequests, cx: &mut Context<ChatWindow>) -> Task<()> {
    cx.spawn(async move |chat, cx| {
        while let Some(request) = requests.recv().await {
            let opened = chat.update(cx, |chat, cx| {
                chat.state.update(cx, |state, _| {
                    let id = subscribe(state, request.selected())?;
                    state
                        .watch_subscription(id, request.feed().waker())
                        .then_some(id)?;
                    let (sessions, saved) = (&chat.sessions, &chat.saved);
                    let items = poll(state, id, |network| public_name(sessions, saved, network));
                    items.map(|items| (id, items))
                })
            });
            let Ok(Some((subscription, items))) = opened else {
                request.respond(false);
                continue;
            };
            // Room for the sync is always free in the new feed's queue.
            request
                .feed()
                .send(Batch {
                    subscription,
                    items,
                })
                .await;
            let feed = request.respond(true);
            let chat = chat.clone();
            cx.spawn(async move |cx| {
                while feed.news().await {
                    // Let a burst of changes become one update.
                    cx.background_executor().timer(UPDATE_INTERVAL).await;
                    let Ok(items) = chat.update(cx, |chat, cx| {
                        let (sessions, saved) = (&chat.sessions, &chat.saved);
                        chat.state.update(cx, |state, _| {
                            poll(state, subscription, |network| {
                                public_name(sessions, saved, network)
                            })
                        })
                    }) else {
                        return;
                    };
                    match items {
                        Some(items) if items.is_empty() => {}
                        Some(items) => {
                            if !feed
                                .send(Batch {
                                    subscription,
                                    items,
                                })
                                .await
                            {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                let _ = chat.update(cx, |chat, cx| {
                    chat.state
                        .update(cx, |state, _| state.unsubscribe(subscription))
                });
            })
            .detach();
        }
    })
}
