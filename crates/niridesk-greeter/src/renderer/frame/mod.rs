//! Full greeter frame compositor, SHM buffer writer, offscreen PNG preview, and shake helper
//! for `niridesk-greeter::renderer`.
//!
//! - **Owns**:
//!   - `guards.rs`: Clock Bidi/control sanitizer, finite Cairo scale/offset guards, and checked
//!     SHM buffer length validation.
//!   - `header_and_clock.rs`: Font stacks, backdrop blit, corner/battery/layout chrome, scrim
//!     halos, status overline badge, hero clock, date subtitle, and accent rule.
//!   - `controls_and_footer.rs`: Selector pills, CapsLock/PAM banners, password capsule,
//!     feedback badge, footer hint pill, power action pills, and `paint_greeter_frame`.
//!   - `output.rs`: `render_greeter_into_shm_buffer`, `render_greeter_preview_png`, and
//!     `compute_error_shake_px`.
//!   - `tests.rs`: Focused unit tests for Bidi sanitization, non-finite Cairo guards, SHM
//!     bounds validation, and shake delegation.
//! - **Does NOT own**: Password capsule internals (`capsule_icons/`), chrome pill/badge widgets
//!   (`chrome_widgets/`), localized copy tables (`types_copy.rs`), or Wayland/greetd I/O.
//! - **Safety & degradation boundary**: Zero GTK/Adw dependencies, zero panicking
//!   `.unwrap()`/`.expect()` in production paths, strict `// SAFETY:` invariants on Cairo raw
//!   SHM surface creation, and finite-float sanitization before handing values to Cairo/Pango.

mod controls_and_footer;
mod guards;
mod header_and_clock;
mod output;
#[cfg(test)]
mod tests;

pub use self::controls_and_footer::paint_greeter_frame;
pub use self::output::{
    compute_error_shake_px, render_greeter_into_shm_buffer, render_greeter_preview_png,
};
