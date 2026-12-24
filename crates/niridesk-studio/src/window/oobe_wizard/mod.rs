//! First-Run OOBE (Out-of-Box Experience) Welcome Wizard overlay for `niridesk-studio`.
//!
//! - **Owns**: Thin module facade exporting shared constants (`OOBE_STEP_COUNT`,
//!   `CURATED_OOBE_PRESETS`) and the modal overlay installer (`OobeHandles`,
//!   `install_oobe_wizard_overlay`).
//! - **Does NOT own**: Eligibility gate / `oobe.json` persistence (`niridesk_sys::oobe`),
//!   daemon auto-launch (`niridesk-shell`), or standalone binary chrome.
//! - **Fault-isolation & safety boundaries**:
//!   - Skippable at any time via top-right "Skip", `Esc`, or window close; persists
//!     `oobe.json` off-thread only when `!runtime.read_only_mode`.
//!   - Holds only `WeakRef` widget handles inside closures to prevent `Rc` cycles.
//!   - Never disturbs already-configured users (`ExistingConfiguredUser` gate in `niridesk-sys`).

mod overlay;
mod steps_identity_look;
mod steps_readiness_keys;

#[cfg(test)]
mod tests;

/// Total number of steps in the OOBE welcome wizard.
pub const OOBE_STEP_COUNT: usize = 4;

/// Six curated signature presets previewed during Step 2 (all verified against `niridesk_design::find_preset`).
pub const CURATED_OOBE_PRESETS: [&str; 6] = [
    "niridesk_architectural",
    "dusk_material",
    "miku_snow",
    "nordic_frost",
    "catppuccin_mocha",
    "gruvbox_paper",
];

pub(super) use overlay::install_oobe_wizard_overlay;
#[cfg(test)]
use overlay::{next_button_label, step_badge_text};
