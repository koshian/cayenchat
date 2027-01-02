// SPDX-License-Identifier: MPL-2.0
//! What is known about the running build, fixed when it was built
//! (`build.rs`). Shared by the About windows, CTCP VERSION and the
//! translation daemon's status. A crate of its own, so that a new commit
//! rebuilds only what reports it.

/// The commit that was built; absent when the build had no repository to ask.
pub const COMMIT: Option<&str> = option_env!("CAYENCHAT_COMMIT");
/// The CI run that built this binary; absent for a local build.
pub const BUILD_NUMBER: Option<&str> = option_env!("CAYENCHAT_BUILD_NUMBER");
