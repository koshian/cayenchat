// SPDX-License-Identifier: MPL-2.0
//! Run the IRC host as a daemon or embed it in a local client.
//!
//! # Embedding
//!
//! Start at [`host::Client`]. Depend on this crate with
//! `default-features = false` to leave out the daemon and the WebUI server.
//!
//! The embedding surface is `Client`, the request and failure types exported
//! beside it in [`host`], and the types that appear in their signatures and
//! fields:
//!
//! - `cayenchat-model`: IDs, messages, members and, in `display`, the gates
//!   that server text and failure details must pass before being shown.
//! - `cayenchat-storage`: `Settings`, `CredentialStore` and `Secret`.
//! - `cayenchat-app`: only to *read* what [`host::Client::chat`] returns:
//!   `ChatState`, its rows and `ConnectionStatus`. Depend on it to name these.
//!   `AppState`, its commands and effects belong to the host.
//! - `cayenchat-runtime`: `load_settings` reads the desktop's saved settings,
//!   and `connection::MissingCredentials` is the type of
//!   [`host::PasswordRequest::missing`]. Depend on it only to call or name
//!   these. Its send errors are re-exported as [`host::SendError`].
//!
//! Everything else in `app` and `runtime`, and `irc-core`, is how the hosts
//! are built and can change with them. `host::run` and `host::report` serve
//! the bundled daemon and examples, not an embedding client.
//!
//! # Failures
//!
//! Match on these types, not on their text:
//!
//! | Operations | Failure |
//! | --- | --- |
//! | `select`, `submit`, `paste` | [`host::InputError`] |
//! | `connect`, `disconnect`, `answer_*`, `request_older_history` | [`host::Failure`] |
//! | Asynchronous errors, after `drain` or `poll` | `take_problem`: a network and a [`host::Failure`] |
//!
//! `open`, `poll`, `drain` and `next_unread` return `Result<_, String>` but
//! currently never fail. There is nothing to classify, and the signatures stay
//! so that existing callers keep compiling.
//!
//! The text of [`host::SendError::Irc`] stays a string: it says why a line was
//! not queued (its form, its length, a busy or closed connection) and the
//! response to all of these is to keep the draft and show it.

pub mod host;
