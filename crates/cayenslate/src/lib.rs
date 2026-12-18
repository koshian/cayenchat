// SPDX-License-Identifier: MPL-2.0
//! What Cayenslate's command line (`cayenslate`) and its window
//! (`cayenslate-gui`) share (#1586): the settings of the product, the
//! translator they choose, and where the daemon and the window are.
//!
//! Nothing here knows GPUI, IRC or CayenChat's settings. The local model runs
//! in the daemon `cayenslated` (D125); this crate only asks it.

pub mod backend;
pub mod settings;

pub use backend::{Server, daemon, daemon_program, engine_device, translator};
pub use settings::Settings;

/// The product's name as the window and the help show it.
pub const PRODUCT_NAME: &str = "Cayenslate";

/// The executable of the window, found beside the command's own.
pub const GUI_PROGRAM: &str = "cayenslate-gui";

pub mod panel;
