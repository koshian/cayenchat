// SPDX-License-Identifier: GPL-3.0-only
//! The window's end of the socket `cayenslate --panel` knocks on. A
//! connection's thread hands the command to the window through a channel and
//! waits for the answer.

use std::sync::mpsc;
use std::time::Duration;

use cayenchat_translate::CancelToken;
use cayenchat_translate::ipc::{Command, Handler, Peer, Reason};
use futures_channel::mpsc::UnboundedSender;

pub type Answer = mpsc::Sender<Result<String, Reason>>;

pub struct Job {
    pub command: Command,
    pub answer: Answer,
    /// Belongs to this connection: cancelled when the door is closed or the
    /// client has gone, so nothing nobody awaits is carried out.
    pub cancel: CancelToken,
}

pub struct Bridge {
    jobs: UnboundedSender<Job>,
    door: CancelToken,
}

impl Bridge {
    pub fn new(jobs: UnboundedSender<Job>, door: CancelToken) -> Self {
        Self { jobs, door }
    }
}

impl Handler for Bridge {
    fn handle(&self, command: Command, peer: &Peer) -> Result<String, Reason> {
        let (answer, wait) = mpsc::channel();
        if self.door.is_cancelled() {
            return Err(Reason::Disabled);
        }
        // Closing the door cancels it too.
        let cancel = self.door.child();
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
            if self.door.is_cancelled() {
                cancel.cancel();
                return Err(Reason::Disabled);
            }
            if peer.is_gone() {
                // Nobody awaits the answer: answer no one.
                cancel.cancel();
                return Err(Reason::Cancelled);
            }
        }
    }
}
