// SPDX-License-Identifier: GPL-3.0-only
//! The chat window's end of the translation socket (#1179, experimental).
//!
//! `cayenchat_translate::ipc::Server` listens only while the experimental
//! translation is on, so with it off nothing is open and nothing is loaded.
//! A connection's thread hands each command to the window through a channel
//! and waits for the answer; the window answers from the same translator, with
//! the same queue and limits, as the rest of the translation (the model's
//! input is the text of the request and nothing else).

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use cayenchat_translate::ipc::{Command, Handler, Reason, Server};
use cayenchat_translate::{CancelToken, Error, Request};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use gpui::*;

use crate::ChatWindow;

pub(crate) type Answer = mpsc::Sender<Result<String, Reason>>;

pub(crate) struct Job {
    pub(crate) command: Command,
    pub(crate) answer: Answer,
    /// Belongs to the door that took the command: cancelled when that door is
    /// closed, so a command that was still on its way (or waiting, or being
    /// translated) when the translation went off is not carried out later,
    /// not even after it is switched on again.
    pub(crate) door: CancelToken,
}

/// An open door: the server, and the token its commands carry.
pub(crate) struct TranslateIpc {
    door: CancelToken,
    _server: Server,
}

impl Drop for TranslateIpc {
    fn drop(&mut self) {
        self.door.cancel();
    }
}

/// Carries a command from a connection thread to the window.
struct Bridge {
    jobs: UnboundedSender<Job>,
    door: CancelToken,
}

impl Handler for Bridge {
    fn handle(&self, command: Command) -> Result<String, Reason> {
        let (answer, wait) = mpsc::channel();
        let door = self.door.clone();
        if door.is_cancelled() {
            return Err(Reason::Disabled);
        }
        self.jobs
            .unbounded_send(Job {
                command,
                answer,
                door: door.clone(),
            })
            .map_err(|_| Reason::Disabled)?;
        loop {
            match wait.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) if !door.is_cancelled() => {}
                Err(_) => return Err(Reason::Disabled),
            }
        }
    }
}

impl ChatWindow {
    /// Opens the socket while the translation is on and closes it otherwise.
    pub(crate) fn sync_translate_ipc(&mut self, cx: &mut Context<Self>) {
        if !self.translation.enabled() {
            self.translate_ipc = None;
            return;
        }
        if self.translate_ipc.is_some() {
            return;
        }
        // The tests of the window do not open the user's own socket.
        if cfg!(test) {
            return;
        }
        match cayenchat_storage::translation_ipc_path() {
            Ok(path) => self.listen_translate_ipc(&path, cx),
            Err(error) => log::warn!("translation socket: {error}"),
        }
    }

    pub(crate) fn listen_translate_ipc(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        if !self.try_listen_translate_ipc(path, cx) {
            self.listen_translate_ipc_later(path.to_owned(), cx);
        }
    }

    /// False when the socket could not be opened.
    fn try_listen_translate_ipc(&mut self, path: &std::path::Path, cx: &mut Context<Self>) -> bool {
        let (sender, receiver) = unbounded();
        let door = CancelToken::new();
        let bridge = Bridge {
            jobs: sender,
            door: door.clone(),
        };
        match Server::start(path, Arc::new(bridge)) {
            Ok(server) => {
                self.translate_ipc = Some(TranslateIpc {
                    door,
                    _server: server,
                });
                self.serve_translate_ipc(receiver, cx);
            }
            Err(error) => {
                log::warn!("translation socket: could not listen: {error}");
                return false;
            }
        }
        true
    }

    /// The name may still be held by the connections of the door that was
    /// closed a moment ago (Windows keeps a pipe's name until the last
    /// server handle is closed): try again while the translation stays on,
    /// without making the window wait.
    fn listen_translate_ipc_later(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        const ATTEMPTS: usize = 40;
        const PAUSE: Duration = Duration::from_millis(100);
        cx.spawn(async move |this, cx| {
            for _ in 0..ATTEMPTS {
                cx.background_executor().timer(PAUSE).await;
                let done = this.update(cx, |chat, cx| {
                    if !chat.translation.enabled() || chat.translate_ipc.is_some() {
                        return true;
                    }
                    chat.try_listen_translate_ipc(&path, cx)
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    fn serve_translate_ipc(&mut self, mut jobs: UnboundedReceiver<Job>, cx: &mut Context<Self>) {
        // Ends when the server (and with it the senders) is dropped.
        cx.spawn(async move |this, cx| {
            while let Some(job) = jobs.next().await {
                if this
                    .update(cx, |chat, cx| chat.answer_translate_ipc(job, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn answer_translate_ipc(&mut self, job: Job, cx: &mut Context<Self>) {
        let Job {
            command,
            answer,
            door,
        } = job;
        if door.is_cancelled() {
            let _ = answer.send(Err(Reason::Disabled));
            return;
        }
        if !self.translation.ready() {
            let reason = if !self.translation.enabled() {
                Reason::Disabled
            } else if cayenchat_translate::engine_available() {
                Reason::NoModel
            } else {
                Reason::Unavailable
            };
            let _ = answer.send(Err(reason));
            return;
        }
        match command {
            Command::Panel(request) => {
                self.open_translate_panel_with(Some(request), cx);
                let _ = answer.send(Ok(String::new()));
            }
            Command::Translate(request) => self.translate_for_ipc(request, door, answer),
        }
    }

    fn translate_for_ipc(&mut self, request: Request, door: CancelToken, answer: Answer) {
        let Some(translator) = self.translation.translator(Self::translation_store) else {
            let _ = answer.send(Err(Reason::NoModel));
            return;
        };
        let reply = answer.clone();
        // The door's token: closing the door also stops this translation.
        let submitted = translator.submit(request, door, move |result| {
            if let Err(Error::Engine(detail)) = &result {
                log::warn!("translation failed: {detail}");
            }
            let _ = reply.send(result.map_err(|error| Reason::from(&error)));
        });
        if let Err(error) = submitted {
            let _ = answer.send(Err(Reason::from(&error)));
        }
    }
}
