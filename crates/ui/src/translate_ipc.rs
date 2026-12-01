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
}

/// Carries a command from a connection thread to the window.
struct Bridge(UnboundedSender<Job>);

impl Handler for Bridge {
    fn handle(&self, command: Command) -> Result<String, Reason> {
        let (answer, wait) = mpsc::channel();
        self.0
            .unbounded_send(Job { command, answer })
            .map_err(|_| Reason::Disabled)?;
        // No answer comes when the translation was switched off meanwhile.
        wait.recv().map_err(|_| Reason::Cancelled)?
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
        let (sender, receiver) = unbounded();
        match Server::start(path, Arc::new(Bridge(sender))) {
            Ok(server) => {
                self.translate_ipc = Some(server);
                self.serve_translate_ipc(receiver, cx);
            }
            Err(error) => log::warn!("translation socket: could not listen: {error}"),
        }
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
        let Job { command, answer } = job;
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
            Command::Translate(request) => self.translate_for_ipc(request, answer),
        }
    }

    fn translate_for_ipc(&mut self, request: Request, answer: Answer) {
        let Some(translator) = self.translation.translator(Self::translation_store) else {
            let _ = answer.send(Err(Reason::NoModel));
            return;
        };
        let reply = answer.clone();
        let submitted = translator.submit(request, CancelToken::new(), move |result| {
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
