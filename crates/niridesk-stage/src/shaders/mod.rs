//! Pure GLSL ES 3.20 shaders and CPU reference SDF/smooth-union math for `niridesk-stage`.
//!
//! # Responsibilities
//! - Thin facade re-exporting compile-time GLSL ES 3.20 shader strings and deterministic CPU
//!   reference helpers from focused submodules:
//!   - [`backdrop`]: Fullscreen quad vertex shader, aspect-aware wallpaper cover blit, and
//!     Dual-Kawase downsample/upsample blur passes.
//!   - [`rail`]: Main optical glass rail shader ([`RAIL_OPTICAL_STAGE_FS`]) mirroring
//!     `niridesk_design::ThemeUniformBlock` at `std140` binding `0` (16 × `vec4` = 256 bytes).
//!   - [`ui`]: Zero-VBO UI quad vertex shader, SDF rounded fill, and premultiplied sprite pass.
//!   - [`reference`]: CPU reference implementations [`cpu_squircle_sdf_grad`] and [`cpu_smin`]
//!     for deterministic unit testing without a GPU context.
//!
//! # Key Optical Invariants
//! - **Closed-form analytic gradients**: Exact `m = max(qx, qy)`-factored squircle partial
//!   derivatives and exact `smin` gradient blending — zero `dFdx`/`dFdy` screen-space
//!   finite-difference derivatives, eliminating 2×2 helper-quad staircasing on curved bevels.
//! - **Zero center distortion**: Refraction smoothly attenuates to `0.0` via
//!   `smoothstep(refract_band, 0.0, -d)` across the flat interior behind text and icons.
//! - **Mandatory `adaptive_fade`**: Snell refraction displacement reads `optical_params.x`
//!   (`effective_refraction_px`) and Fresnel reads `optical_params.w` (`fresnel_strength`), both
//!   already multiplied by `adaptive_fade` on the CPU before UBO upload.
//!
//! # Non-Responsibilities
//! - Does NOT create OpenGL objects, compile programs, or bind framebuffers.
//! - Does NOT depend on GTK, Cairo, Pango, or Tokio (Zero-GTK / Zero-tokio isolation ring).

mod backdrop;
mod rail;
mod reference;
mod ui;

pub use backdrop::{DUAL_KAWASE_DOWN_FS, DUAL_KAWASE_UP_FS, FULLSCREEN_QUAD_VS, WALLPAPER_COVER_FS};
pub use rail::RAIL_OPTICAL_STAGE_FS;
pub use reference::{cpu_smin, cpu_squircle_sdf_grad};
pub use ui::{UI_QUAD_VS, UI_ROUNDED_FILL_FS, UI_SPRITE_FS};

#[cfg(test)]
mod tests;
