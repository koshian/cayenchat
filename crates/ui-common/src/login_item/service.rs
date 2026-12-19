// SPDX-License-Identifier: GPL-3.0-only
//! `SMAppService`: the app itself or a launch agent in its bundle.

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
