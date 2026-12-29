//! Reversible backlight controls for Studio and session-bound shortcuts.
//! Discovery reads only sysfs metadata. External brightness is opt-in and
//! uses the optional ddcutil CLI with an exact, verified bus. This module
//! does not manage layout, color temperature, permissions or boot settings.

mod backlight;
mod controller;
mod ddcci;
mod discovery;
mod transaction;
mod types;

#[cfg(test)]
mod tests;

pub use controller::{BrightnessController, BrightnessFeedback};
pub use types::{
    BrightnessBackend, BrightnessDevice, BrightnessError, BrightnessInventory, BrightnessKey,
    BrightnessProblem, BrightnessReading,
};

/// Blocking metadata check for dependency diagnostics. Not for GTK.
pub fn ddcutil_cli_available() -> bool {
    ddcci::available()
}
