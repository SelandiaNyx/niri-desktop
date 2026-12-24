//! Phase 2 optical glass uniform buffer contract (`256`-byte `std140`) and UI residence policies.
//!
//! # Locked Phase 2 Architectural Constraints
//! 1. **Zero `tiny-skia` CPU optical path**: Stage glass shading runs strictly on the GPU using
//!    [`ThemeUniformBlock`].
//! 2. **Resident GTK UI default, Vulkan-first**: [`StageUiResidencePolicy::BalancedResident`] keeps
//!    the panel UI process warm for sub-2 ms Omni-Ray summoning, and
//!    [`UiGtkRendererPreference::VulkanFirst`] prefers Vulkan with automatic OpenGL fallback
//!    (`AGENTS.md` Rule 1).
//! 3. **Mandatory `adaptive_fade`**: [`ThemeUniformBlock::from_resolved_theme`] multiplies BOTH
//!    `effective_refraction_px` and `fresnel_strength` by `window_adjacent_fade.clamp(0.0, 1.0)`.
//! 4. **Fixed `256`-byte `std140` UBO**: 16 × `vec4` (`[f32; 4]`), 16-byte aligned, sanitized and
//!    serialized safely via [`ThemeUniformBlock::to_std140_bytes`] with zero `unsafe`.
//!
//! # Non-Responsibilities
//! - Does NOT create EGL/OpenGL/Vulkan buffers or touch Wayland surfaces.

mod oklch;
mod policies;
mod ubo;
#[cfg(test)]
mod tests;

pub use policies::{StageUiResidencePolicy, UiGtkRendererPreference};
pub use ubo::ThemeUniformBlock;
