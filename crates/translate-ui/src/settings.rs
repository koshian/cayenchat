// SPDX-License-Identifier: GPL-3.0-only
//! Translation settings state shared by GPUI front ends.
//!
//! The host owns persistence, model files and credentials. This module keeps
//! the state shown by shared translation settings independent of those host
//! facilities.

use cayenchat_translate::{CancelToken, download::Progress};

/// Work shown for one local model.
pub enum ModelState {
    Idle,
    Downloading {
        progress: Progress,
        cancel: CancelToken,
    },
    /// A failed download can be resumed without asking for the license again.
    Failed(String),
    /// Removal failed; a future download still needs license consent.
    RemovalFailed(String),
}

/// The state displayed for one model. Entries are independent: activity on
/// one model must not change the progress or failure shown for another.
pub struct ModelEntry {
    pub state: ModelState,
    pub installed: bool,
    pub partial: bool,
    pub removing: bool,
}

/// Operations the host should offer for one model row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelActions {
    pub cancel: bool,
    pub remove: bool,
    pub retry: bool,
    pub download: bool,
}

impl ModelEntry {
    pub fn new(installed: bool, partial: bool) -> Self {
        Self {
            state: ModelState::Idle,
            installed,
            partial,
            removing: false,
        }
    }

    pub fn is_downloading(&self) -> bool {
        matches!(self.state, ModelState::Downloading { .. })
    }

    pub fn actions(&self) -> ModelActions {
        let downloading = self.is_downloading();
        let failed = matches!(self.state, ModelState::Failed(_));
        ModelActions {
            cancel: downloading,
            remove: !downloading && (self.installed || self.partial),
            retry: !downloading && !self.installed && failed,
            download: !downloading && !self.installed && !failed,
        }
    }

    pub fn cancel_download(&self) {
        if let ModelState::Downloading { cancel, .. } = &self.state {
            cancel.cancel();
        }
    }
}

/// Values that can be shared with translation settings without exposing the
/// host's credential store or serialized settings type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerSettings {
    pub url: String,
    pub model: String,
    pub key_for_current_url: bool,
    pub key_for_other_url: bool,
}

impl ServerSettings {
    /// Returns whether a stored key belongs to the currently configured URL.
    /// The key itself is never part of this snapshot.
    pub fn key_status(&self) -> ServerKeyStatus {
        if self.key_for_current_url {
            ServerKeyStatus::ForCurrentUrl
        } else if self.key_for_other_url {
            ServerKeyStatus::ForOtherUrl
        } else {
            ServerKeyStatus::Missing
        }
    }
}

/// API-key presence that is safe for a host to pass to the settings view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ServerKeyStatus {
    #[default]
    Missing,
    ForCurrentUrl,
    ForOtherUrl,
}

/// Translation backend choice shown by the shared settings UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendChoice {
    #[default]
    Local,
    External,
}

/// Progress percentage for a download row. A zero or malformed total is
/// treated as zero progress.
pub fn download_percent(progress: &Progress) -> u64 {
    if progress.total == 0 {
        return 0;
    }
    ((progress.done as u128 * 100) / progress.total as u128).min(100) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_translate::download::Phase;

    #[test]
    fn download_percentage_handles_zero_total_and_large_values() {
        let mut progress = Progress {
            phase: Phase::Downloading,
            done: 0,
            total: 0,
        };
        assert_eq!(download_percent(&progress), 0);
        progress.done = u64::MAX;
        progress.total = u64::MAX;
        assert_eq!(download_percent(&progress), 100);
    }

    #[test]
    fn model_entries_keep_removal_and_download_states_local() {
        let mut downloading = ModelEntry::new(false, true);
        downloading.state = ModelState::Downloading {
            progress: Progress {
                phase: Phase::Downloading,
                done: 1,
                total: 2,
            },
            cancel: CancelToken::new(),
        };
        let idle = ModelEntry::new(true, false);
        assert!(downloading.is_downloading());
        assert!(!idle.is_downloading());
        assert!(downloading.partial);
        assert!(idle.installed);
        assert_eq!(
            downloading.actions(),
            ModelActions {
                cancel: true,
                ..ModelActions::default()
            }
        );
        assert_eq!(
            idle.actions(),
            ModelActions {
                remove: true,
                ..ModelActions::default()
            }
        );
        assert_eq!(
            ModelEntry::new(false, false).actions(),
            ModelActions {
                download: true,
                ..ModelActions::default()
            }
        );
    }

    #[test]
    fn failed_downloads_can_retry_without_license_and_removal_failures_stay_removable() {
        let mut failed = ModelEntry::new(false, true);
        failed.state = ModelState::Failed("download failed".into());
        assert_eq!(
            failed.actions(),
            ModelActions {
                remove: true,
                retry: true,
                ..ModelActions::default()
            }
        );
        failed.partial = false;
        assert_eq!(
            failed.actions(),
            ModelActions {
                retry: true,
                ..ModelActions::default()
            }
        );

        failed.state = ModelState::RemovalFailed("remove failed".into());
        failed.partial = true;
        assert_eq!(
            failed.actions(),
            ModelActions {
                remove: true,
                download: true,
                ..ModelActions::default()
            }
        );
        failed.installed = true;
        assert_eq!(
            failed.actions(),
            ModelActions {
                remove: true,
                ..ModelActions::default()
            }
        );
    }

    #[test]
    fn server_key_status_does_not_expose_a_key() {
        let mut settings = ServerSettings::default();
        assert_eq!(settings.key_status(), ServerKeyStatus::Missing);
        settings.key_for_other_url = true;
        assert_eq!(settings.key_status(), ServerKeyStatus::ForOtherUrl);
        settings.key_for_current_url = true;
        assert_eq!(settings.key_status(), ServerKeyStatus::ForCurrentUrl);
    }
}
