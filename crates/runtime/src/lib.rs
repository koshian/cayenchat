// SPDX-License-Identifier: MPL-2.0
//! GPUI-free host operations shared by CayenChat's desktop and headless hosts
//! (D134): joins `cayenchat-irc-core` and the settings and credential store to
//! `cayenchat-app`.

pub mod channel_keys;
pub mod charset_command;
pub mod connection;
pub mod conversation_ids;
pub mod events;
pub mod help_command;
pub mod host;
pub mod input_history;
pub mod logs;
pub mod mentions;
pub mod pending_notes;
pub mod reply_guess;
pub mod send;
pub mod session;
pub mod start;
pub use conversation_ids::ConversationIds;
pub use session::{KeyJoin, PeerAvatarConnection, Session, stage_line};

/// Loads the existing saved application settings for a host.
pub fn load_settings() -> Result<Option<cayenchat_storage::Settings>, String> {
    cayenchat_storage::load()
}
