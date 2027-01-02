// SPDX-License-Identifier: GPL-3.0-only
//! Reusable GPUI components shared by CayenChat (desktop and WebUI) and
//! Cayenslate, with no knowledge of chat or translation (D127).

#[cfg(feature = "about")]
pub mod about;
pub mod button_order;
pub mod dialog;
#[path = "input/focus_reveal.rs"]
pub mod focus_reveal;
pub mod input;
pub mod key_recorder;
pub mod list_keys;
pub mod localization;
pub mod log_list;
pub mod login_item;
pub mod page_focus;
pub mod splitter;
pub mod theme;
