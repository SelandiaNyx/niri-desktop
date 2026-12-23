//! Native 4K (`3840x2160` @ `1.25x` fractional-scale aware) Spatial Glass v2 triangular-dithered
//! frosted-glass Cairo + Pango greeter renderer sharing `niridesk-lock`'s Swiss/Editorial visual
//! language and `niridesk-design`'s 19 WCAG AAA presets.
//!
//! - **Owns**:
//!   - `types_copy.rs`: Focus/hit-map/frame types, `GreeterBackdropCache`, localized copy helpers.
//!   - `chrome_widgets.rs`: Corner captions, battery/layout/status badges, selector & power pills.
//!   - `capsule_icons.rs`: Tactile password capsule, submit keycap & crisp Cairo vector icons.
//!   - `frame.rs`: Full frame compositor, SHM buffer renderer, preview PNG & shake helper.
//!   - `tests.rs`: Unit tests for copy purity, hit maps, backdrop cache & preview rendering.
//! - **Does NOT own**: Wayland layer-shell/event loop (`wayland_greeter/`) or `greetd` IPC (`ipc.rs`).

mod capsule_icons;
mod chrome_widgets;
mod frame;
#[cfg(test)]
mod tests;
mod types_copy;

pub use self::frame::{
    compute_error_shake_px, paint_greeter_frame, render_greeter_into_shm_buffer,
    render_greeter_preview_png,
};
pub use self::types_copy::{
    GreeterAuthVisualState, GreeterBackdropCache, GreeterFocus, GreeterFrameParams, GreeterHitMap,
    HitRect, HoveredTarget, PamBanner, collect_greeter_copy,
};
