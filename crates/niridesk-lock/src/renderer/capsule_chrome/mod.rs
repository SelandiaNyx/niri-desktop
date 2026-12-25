//! Footer hint pill, status overline/frosted badges, error feedback pill, tactile password
//! capsule, and vector padlock icon for `niridesk-lock::renderer`.
//!
//! - **Owns**:
//!   - `guards.rs`: Finite Cairo/Pango coordinate, dimension, scale, alpha, and phase guards.
//!   - `badges.rs`: Footer hint pill, status overline badge, frosted status badge & error pill.
//!   - `capsule.rs`: Tactile password capsule surface, elevation shadows, accent spine & ring.
//!   - `indicators.rs`: Verifying spinner, typing dots + Return keycap & vector padlock icon.
//!   - `tests.rs`: Focused unit tests for finite guards, state variants & pixel output.
//! - **Does NOT own**: Clock/date typography (`frame.rs`), battery/media chrome (`status_media.rs`),
//!   or localized copy definitions (`types_copy.rs`).
//! - **Zero-GTK**: Strictly uses `cairo`, `pango`, `niridesk-backdrop`, `niridesk-design`, and
//!   `niridesk-ipc`.

mod badges;
mod capsule;
mod guards;
mod indicators;
#[cfg(test)]
mod tests;

pub(super) use self::badges::{
    draw_error_feedback_pill, draw_footer_pill, draw_status_overline_badge,
};
pub(super) use self::capsule::draw_password_capsule;
