// SPDX-License-Identifier: GPL-3.0-only
//! The WebUI HTTP service of the host (#1570): the one path that starts,
//! replaces and stops it from the settings, and answers its requests.

use cayenchat_storage::Experimental;
use cayenchat_webui_server::{Server, SnapshotRequests, capture, parse_proxy_origins};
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
        if settings.webui_port == 0 {
            return Err("HTTP port must be between 1 and 65535".into());
        }
        let proxy_origins = parse_proxy_origins(&settings.webui_proxy_origins)?;
        let (client, requests) = cayenchat_webui_server::snapshot_channel();
        let mut server = Server::bind(settings.webui_port, client, proxy_origins)
            .map_err(|error| error.to_string())?;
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
                let sessions = &chat.sessions;
                let saved = &chat.saved;
                // The stream names a network by its connection host; the
                // public name is the profile's display name, or a generic one.
                let capture = capture(&mut chat.state, |id| {
                    sessions
                        .get(&id)
                        .and_then(|session| saved.profile(&session.profile_id))
                        .map(|profile| profile.display_name.trim())
                        .filter(|name| !name.is_empty())
                        .unwrap_or("Network")
                        .to_owned()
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
