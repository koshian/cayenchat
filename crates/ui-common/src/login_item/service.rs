// SPDX-License-Identifier: GPL-3.0-only
//! `SMAppService`: the app itself as a login item, and what the system says of
//! a launch agent in `~/Library/LaunchAgents`.

use std::path::Path;

use objc2::rc::autoreleasepool;
use objc2_foundation::{NSString, NSURL};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use super::Status;

pub fn status(service: &SMAppService) -> Status {
    // SAFETY: a plain message send to the service object.
    match unsafe { service.status() } {
        SMAppServiceStatus::Enabled => Status::Enabled,
        SMAppServiceStatus::RequiresApproval => Status::DisabledByUser,
        // Not registered. A bare binary outside an app bundle cannot
        // register, and the call then fails with an error shown to the user.
        _ => Status::Disabled,
    }
}

pub fn register(service: &SMAppService) -> Result<(), String> {
    // SAFETY: as above.
    unsafe { service.registerAndReturnError() }
        .map_err(|error| error.localizedDescription().to_string())
}

pub fn unregister(service: &SMAppService) -> Result<(), String> {
    // SAFETY: as above.
    unsafe { service.unregisterAndReturnError() }
        .map_err(|error| error.localizedDescription().to_string())
}

/// Whether the user turned off, in the system's settings, the launch agent
/// whose plist is at `path`.
pub fn agent_turned_off(path: &Path) -> bool {
    // Asked every second by a background helper, which has no run loop to
    // drain a pool.
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: a plain message send with a file URL.
        let status = unsafe { SMAppService::statusForLegacyURL(&url) };
        status == SMAppServiceStatus::RequiresApproval
    })
}
