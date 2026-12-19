// SPDX-License-Identifier: GPL-3.0-only
//! Desktop test helper for shared session state.

#[cfg(test)]
use cayenchat_app::{AppState, events::NetworkSession};
#[cfg(test)]
use cayenchat_model::NetworkId;

pub(crate) use cayenchat_runtime::{PeerAvatarConnection, Session as ServerSession, stage_line};

/// The application's record of what `network`'s events depend on.
#[cfg(test)]
pub(crate) fn app_session(state: &AppState, network: NetworkId) -> NetworkSession {
    state.session(network).cloned().unwrap_or_default()
}
