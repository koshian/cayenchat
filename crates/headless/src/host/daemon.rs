// SPDX-License-Identifier: MPL-2.0
//! Daemon entry point and the WebUI side of the host queue.

use super::{Host, Message, report};
use cayenchat_app::stream::SubscriptionId;
use cayenchat_runtime::host;
use cayenchat_storage::{CredentialStore, Settings};
use cayenchat_webui_server::{
    Assets, Batch, EventOpen, Server, SnapshotReply, UPDATE_INTERVAL, capture, poll, subscribe,
};
use std::path::Path;
use tokio::sync::{mpsc, oneshot};

pub(super) enum Request {
    Snapshot(SnapshotReply),
    Subscribe(EventOpen),
    Poll {
        subscription: SubscriptionId,
        reply: oneshot::Sender<Option<Vec<cayenchat_app::stream::Item>>>,
    },
    Unsubscribe(SubscriptionId),
}

/// Runs until `stop` resolves, then quits every server and writes the logs.
/// `store` is read once, before the first connection. `latest` reads the
/// settings as saved now: a server whose destination they no longer confirm
/// after that read is not connected.
pub async fn run(
    settings: Settings,
    latest: impl Fn() -> Result<Option<Settings>, String>,
    store: &CredentialStore,
    assets: Option<&Path>,
    stop: impl Future<Output = ()>,
) -> Result<(), String> {
    let (messages, mut inbox) = mpsc::channel(64);
    // Bound before anything connects: a port already in use (another copy of
    // this daemon) stops here.
    let server = start_webui(&settings, assets, &messages)?;

    let mut host = Host::new(settings, messages);
    let latest: super::LoadSettings<'_> = &latest;
    host.connect_startup(store, Some(latest));

    let mut stop = std::pin::pin!(stop);
    loop {
        tokio::select! {
            () = &mut stop => break,
            Some(message) = inbox.recv() => host.handle(message),
        }
        host.report_log_notice();
    }

    report("stopping");
    drop(server);
    host.quit();
    Ok(())
}

/// Starts the WebUI the settings ask for, if any, and the tasks that pass its
/// requests to the host.
fn start_webui(
    settings: &Settings,
    assets: Option<&Path>,
    messages: &mpsc::Sender<Message>,
) -> Result<Option<Server>, String> {
    let experimental = &settings.experimental;
    if !experimental.webui_enabled {
        report("the WebUI is off (\"experimental.webui_enabled\" in the settings)");
        return Ok(None);
    }
    let directory = assets.ok_or(
        "The WebUI is enabled but its files were not found; name their directory with \
         --webui-assets.",
    )?;
    let assets = Assets::load(directory)
        .map_err(|error| format!("Could not read the WebUI files: {error}"))?;
    let (mut server, mut snapshots, mut subscriptions) = Server::start(
        experimental.webui_port,
        &experimental.webui_proxy_origins,
        Some(assets),
    )
    .map_err(|error| format!("The WebUI could not start: {error}"))?;
    report(&format!(
        "WebUI: http://localhost:{}/",
        server.address().port()
    ));
    if let Some(failure) = server.take_failure_receiver() {
        tokio::spawn(async move {
            if let Ok(error) = failure.await {
                report(&format!("the WebUI stopped: {error}"));
            }
        });
    }
    let sender = messages.clone();
    tokio::spawn(async move {
        while let Some(reply) = snapshots.recv().await {
            if sender
                .send(Message::Web(Request::Snapshot(reply)))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let sender = messages.clone();
    tokio::spawn(async move {
        while let Some(request) = subscriptions.recv().await {
            if sender
                .send(Message::Web(Request::Subscribe(request)))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    Ok(Some(server))
}

/// Gives one `GET /api/events` connection its updates until either end goes.
async fn follow(
    request: EventOpen,
    subscription: SubscriptionId,
    items: Vec<cayenchat_app::stream::Item>,
    messages: mpsc::Sender<Message>,
) {
    // Room for the sync is always free in the new feed's queue.
    request
        .feed()
        .send(Batch {
            subscription,
            items,
        })
        .await;
    let feed = request.respond(true);
    while feed.news().await {
        // Let a burst of changes become one update.
        tokio::time::sleep(UPDATE_INTERVAL).await;
        let (reply, items) = oneshot::channel();
        let poll = Request::Poll {
            subscription,
            reply,
        };
        if messages.send(Message::Web(poll)).await.is_err() {
            return;
        }
        match items.await {
            Ok(Some(items)) if items.is_empty() => {}
            Ok(Some(items)) => {
                let batch = Batch {
                    subscription,
                    items,
                };
                if !feed.send(batch).await {
                    break;
                }
            }
            _ => break,
        }
    }
    let _ = messages
        .send(Message::Web(Request::Unsubscribe(subscription)))
        .await;
}

impl Host {
    pub(super) fn handle_web(&mut self, request: Request) {
        match request {
            Request::Snapshot(reply) => {
                let (sessions, settings) = (&self.sessions, &self.settings);
                let capture = capture(&mut self.state, |id| {
                    host::public_name(sessions, settings, id)
                });
                tokio::task::spawn_blocking(move || {
                    let snapshot = capture.ok_or(()).and_then(|capture| {
                        capture.encode().map_err(|error| {
                            report(&format!("WebUI snapshot could not be encoded: {error}"));
                        })
                    });
                    let _ = reply.send(snapshot);
                });
            }
            Request::Subscribe(request) => {
                let opened = subscribe(&mut self.state, request.selected())
                    .filter(|id| self.state.watch_subscription(*id, request.feed().waker()))
                    .and_then(|id| self.poll(id).map(|items| (id, items)));
                match opened {
                    Some((id, items)) => {
                        tokio::spawn(follow(request, id, items, self.messages.clone()));
                    }
                    None => {
                        request.respond(false);
                    }
                }
            }
            Request::Poll {
                subscription,
                reply,
            } => {
                let _ = reply.send(self.poll(subscription));
            }
            Request::Unsubscribe(subscription) => {
                self.state.unsubscribe(subscription);
            }
        }
    }

    fn poll(&mut self, subscription: SubscriptionId) -> Option<Vec<cayenchat_app::stream::Item>> {
        let (sessions, settings) = (&self.sessions, &self.settings);
        poll(&mut self.state, subscription, |network| {
            host::public_name(sessions, settings, network)
        })
    }
}
