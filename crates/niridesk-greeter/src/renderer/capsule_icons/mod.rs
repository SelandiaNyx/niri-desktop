//! Tactile password capsule, submit keycap, and crisp Cairo vector icons for
//! `niridesk-greeter::renderer`.
//!
//! - **Owns**:
//!   - `guards.rs`: Finite-float Cairo/Pango geometry, scale, alpha, radius, and phase guards.
//!   - `capsule_shell.rs`: Elevation shadow stack, glass card fill, specular rim, accent spine,
//!     breathing/status ring, glow stroke, and leading icon/spinner.
//!   - `capsule_content.rs`: Capsule inner state rendering (`Idle`, `Verifying`, `StartingSession`,
//!     `Error`, `TypingVisible`, `TypingSecret`) and `draw_password_capsule`.
//!   - `submit_keycap.rs`: Right-aligned tactile enter keycap (`↵`) inside the password capsule.
//!   - `vector_icons.rs`: Six crisp Cairo vector icons (`padlock`, `key_prompt`, `user`, `desktop`,
//!     `reboot`, `power`).
//!   - `tests.rs`: Focused unit tests for non-finite guards, Cairo context integrity, and state
//!     rendering / submit keycap hit regions.
//! - **Does NOT own**: Frame layout/composition (`frame.rs`), chrome pills/badges
//!   (`chrome_widgets/`), or localized copy tables (`types_copy.rs`).
//! - **Safety & degradation boundary**: Zero `unsafe`, zero GTK/Adw dependencies, zero panicking
//!   `.unwrap()`/`.expect()`. Non-finite coordinates, dimensions, scales, alphas, radii, or phases
//!   are sanitized or degrade to no-ops so the Cairo `Context` is never poisoned.

mod capsule_content;
mod capsule_shell;
mod guards;
mod submit_keycap;
#[cfg(test)]
mod tests;
mod vector_icons;

pub(super) use self::capsule_content::draw_password_capsule;
pub(super) use self::vector_icons::{
    draw_vector_desktop_icon, draw_vector_power_icon, draw_vector_reboot_icon,
    draw_vector_user_icon,
};
