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

use cayenchat_translate::ipc::{Command, Handler, Listening, Peer, Reason};
use cayenchat_translate::{CancelToken, Error, Request};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use gpui::*;

use crate::ChatWindow;
use crate::translation::Use;

pub(crate) type Answer = mpsc::Sender<Result<String, Reason>>;

pub(crate) struct Job {
    pub(crate) command: Command,
    pub(crate) answer: Answer,
    /// Belongs to this connection: cancelled when the door that took the
    /// command is closed, so a command that was still on its way (or waiting,
    /// or being translated) when the translation went off is not carried out
    /// later, not even after it is switched on again; and cancelled when the
    /// client has gone, so a translation nobody awaits is dropped from the
    /// queue or stopped in the worker.
    pub(crate) cancel: CancelToken,
}

/// An open door: the listener, and the token its commands carry.
pub(crate) struct TranslateIpc {
    door: CancelToken,
    _listening: Listening,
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
    fn handle(&self, command: Command, peer: &Peer) -> Result<String, Reason> {
        let (answer, wait) = mpsc::channel();
        let door = &self.door;
        if door.is_cancelled() {
            return Err(Reason::Disabled);
        }
        // Closing the door cancels it too.
        let cancel = door.child();
        self.jobs
            .unbounded_send(Job {
                command,
                answer,
                cancel: cancel.clone(),
            })
            .map_err(|_| Reason::Disabled)?;
        loop {
            match wait.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err(Reason::Disabled),
            }
            if door.is_cancelled() {
                cancel.cancel();
                return Err(Reason::Disabled);
            }
            if peer.is_gone() {
                // Nobody awaits the answer: stop the work, answer no one.
                cancel.cancel();
                return Err(Reason::Cancelled);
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
        // Sets the Kit up while the app is idle, so the system's reduced-motion
        // answer has arrived when the window first opens and a text from
        // outside already shows its effects (#1218).
        crate::settings_theme::ensure_kit(cx);
        match cayenchat_storage::translation_ipc_path() {
            Ok(path) => self.listen_translate_ipc(&path, cx),
            Err(error) => log::warn!("translation socket: {error}"),
        }
    }

    pub(crate) fn listen_translate_ipc(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let (sender, receiver) = unbounded();
        let door = CancelToken::new();
        let bridge = Bridge {
            jobs: sender,
            door: door.clone(),
        };
        // Opening and closing (with the wait for the door closed a moment ago
        // to release the endpoint) happen on the IPC's own thread, so this
        // returns at once.
        let listening = Listening::open(path, Arc::new(bridge));
        self.translate_ipc = Some(TranslateIpc {
            door,
            _listening: listening,
        });
        self.serve_translate_ipc(receiver, cx);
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
            cancel,
        } = job;
        if cancel.is_cancelled() {
            let _ = answer.send(Err(Reason::Disabled));
            return;
        }
        // The model the request names, else the settings' for what it asks
        // for (the default model; the translation window's). One that is not
        // downloaded is an error, never another model in its place (#1189).
        let (purpose, request) = match command {
            Command::Panel(request) => (Use::Panel, request),
            Command::Translate(request) => (Use::Received, request),
        };
        let model = request
            .model
            .unwrap_or_else(|| self.translation.model_for(purpose));
        if !self.translation.usable(model) {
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
        let request = Request {
            model: Some(model),
            ..request
        };
        match purpose {
            Use::Panel => {
                self.open_translate_panel_with(Some(request), cx);
                let _ = answer.send(Ok(String::new()));
            }
            _ => self.translate_for_ipc(request, cancel, answer),
        }
    }

    fn translate_for_ipc(&mut self, request: Request, cancel: CancelToken, answer: Answer) {
        let Some(translator) = self.translation.translator(Self::translation_directory) else {
            let _ = answer.send(Err(Reason::NoModel));
            return;
        };
        let reply = answer.clone();
        // The connection's token: closing the door or the client going also
        // stops this translation, and so does losing its model, which must
        // not cancel the connection's token itself (#1189).
        let submitted = translator.submit(request, cancel.child(), move |result| {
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
