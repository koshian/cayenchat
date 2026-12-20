// SPDX-License-Identifier: GPL-3.0-only
//! What both products ask of the operating system to start something when the
//! user logs in (#153, #1695): the states a registration can be in, and the
//! calls of the macOS and Windows mechanisms. What is registered, and when, is
//! each product's own.

/// The state of a login registration, as the system reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Enabled,
    Disabled,
    /// Registered, but switched off in the system's own settings.
    DisabledByUser,
    /// This installation cannot register itself.
    Unavailable,
}

impl Status {
    /// What a checkbox shows. A user-disabled entry counts as off.
    pub fn is_on(self) -> bool {
        self == Self::Enabled
    }
}

#[cfg(target_os = "windows")]
pub mod run_key;

#[cfg(target_os = "macos")]
pub mod service;
