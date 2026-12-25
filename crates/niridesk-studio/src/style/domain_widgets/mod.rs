//! Domain-specific Studio widget stylesheet facade (badges, telemetry, code inspector,
//! modal overlays, Home overview tiles/banners, sub-tabs, and live preview containers).
//!
//! - **Owns**: Dispatching `append_css` across cohesive rule-section submodules in exact
//!   original cascade order (`badges_and_telemetry` → `overlays_and_modals` → `home_overview`
//!   → `subtabs_and_previews`).
//! - **Does NOT own**: Chrome/rail layout (`chrome_and_nav`), input controls
//!   (`controls_and_inputs`), or OKLab flattening (`niridesk-design`).
//! - **Fault-isolation & safety boundaries**: Pure string assembly emitting only GTK 4.12-safe
//!   properties and `var(--nd-*)` placeholders flattened by `niridesk_design::flatten_niridesk_css`.

use super::tokens::StyleVars;

mod badges_and_telemetry;
mod home_overview;
mod overlays_and_modals;
mod subtabs_and_previews;

#[cfg(test)]
mod tests;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    badges_and_telemetry::append_css(out, v);
    overlays_and_modals::append_css(out, v);
    home_overview::append_css(out, v);
    subtabs_and_previews::append_css(out, v);
}
