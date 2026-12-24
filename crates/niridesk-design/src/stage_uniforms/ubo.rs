//! `256`-byte `std140` GPU uniform block ([`ThemeUniformBlock`]) for NiriDesk Stage shaders.
//!
//! - **What this file owns**: Exact `#[repr(C, align(16))]` uniform layout (`16 × vec4`),
//!   compile-time size/alignment assertions, contrast-safe construction from [`ResolvedTheme`],
//!   finite-sanitized `std140` byte serialization, and OKLCH geodesic interpolation.
//! - **Does NOT own**: OKLCH conversion math (`oklch`), residence/renderer enums (`policies`),
//!   or EGL/GLES buffer uploads (`niridesk-stage`).
//! - **Safety invariant**: Non-finite (`NaN`/`±Inf`) lanes are scrubbed to `0.0` before leaving
//!   [`ThemeUniformBlock::to_std140_bytes`] so malformed inputs never poison GPU shaders.

use crate::contrast::Rgb;
use crate::tokens::{CornerProfile, EyeCareMode, ResolvedTheme};

use super::oklch::{
    clamp_unit, lerp_f32, lerp_rgba_oklch, lerp_vec4, rgba_from_rgb, sanitize_f32,
};

/// Exact 256-byte `std140` GPU uniform block driving NiriDesk Stage optical glass shaders.
///
/// Layout (16 × `vec4`, offset increments of 16 bytes):
/// - `[0]`  `0..16`:   `bg_rgba`
/// - `[1]`  `16..32`:  `surface_card_rgba`
/// - `[2]`  `32..48`:  `surface_high_rgba`
/// - `[3]`  `48..64`:  `accent_rgba`
/// - `[4]`  `64..80`:  `accent_secondary_rgba`
/// - `[5]`  `80..96`:  `ink_rgba`
/// - `[6]`  `96..112`: `ink_muted_rgba`
/// - `[7]`  `112..128`: `border_rgba`
/// - `[8]`  `128..144`: `warning_rgba`
/// - `[9]`  `144..160`: `error_rgba`
/// - `[10]` `160..176`: `success_rgba`
/// - `[11]` `176..192`: `rim_highlight_rgba`
/// - `[12]` `192..208`: `edge_luma_p95` (`[top, right, bottom, left]`)
/// - `[13]` `208..224`: `optical_params` (`[effective_refraction_px, ior, adaptive_fade_factor, fresnel_strength]`)
/// - `[14]` `224..240`: `geometry_params` (`[squircle_p, bevel_width_px, corner_radius_px, glass_opacity]`)
/// - `[15]` `240..256`: `motion_flags` (`[reduced_motion, dark_mode, optical_frost_ring, fft_energy_scale]`)
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeUniformBlock {
    pub bg_rgba: [f32; 4],
    pub surface_card_rgba: [f32; 4],
    pub surface_high_rgba: [f32; 4],
    pub accent_rgba: [f32; 4],
    pub accent_secondary_rgba: [f32; 4],
    pub ink_rgba: [f32; 4],
    pub ink_muted_rgba: [f32; 4],
    pub border_rgba: [f32; 4],
    pub warning_rgba: [f32; 4],
    pub error_rgba: [f32; 4],
    pub success_rgba: [f32; 4],
    pub rim_highlight_rgba: [f32; 4],
    pub edge_luma_p95: [f32; 4],
    pub optical_params: [f32; 4],
    pub geometry_params: [f32; 4],
    pub motion_flags: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<ThemeUniformBlock>() == 256);
const _: () = assert!(std::mem::align_of::<ThemeUniformBlock>() == 16);

impl ThemeUniformBlock {
    /// Build a contrast-safe `std140` uniform block from a resolved theme and live fade factor.
    ///
    /// Enforces locked constraint #3: non-finite or zero `window_adjacent_fade` strictly zeroes
    /// `effective_refraction_px` and `fresnel_strength`.
    pub fn from_resolved_theme(
        theme: &ResolvedTheme,
        edge_luma_p95: [f32; 4],
        window_adjacent_fade: f32,
    ) -> Self {
        // Fail-closed toward zero bleed when fade is non-finite or negative.
        let fade = clamp_unit(window_adjacent_fade);
        let sanitized_luma = edge_luma_p95.map(clamp_unit);

        let dark = theme.mode.is_dark();
        let glass_opacity = clamp_unit(theme.elevation.rail_opacity);
        let deck_opacity = clamp_unit(theme.elevation.deck_opacity);
        let border_alpha = clamp_unit(theme.elevation.hairline_strong_alpha);

        let rim_highlight_rgba = if theme.optical_frost_ring {
            if dark {
                [1.0, 1.0, 1.0, 0.58]
            } else {
                rgba_from_rgb(Rgb::hex("#101e24"), 0.48)
            }
        } else if dark {
            rgba_from_rgb(Rgb::WHITE.mix(theme.roles.hairline_strong, 0.35), 0.50)
        } else {
            rgba_from_rgb(theme.roles.hairline_strong, 0.42)
        };

        let profile_refraction = match theme.corner_profile {
            CornerProfile::SoftTactile => 14.0_f32,
            CornerProfile::ArchitecturalCrisp => 10.0_f32,
            CornerProfile::TechnicalChamfer => 7.0_f32,
        };
        let eye_care_refraction_scale = match theme.eye_care {
            EyeCareMode::Standard => 1.0_f32,
            EyeCareMode::Comfort => 0.95_f32,
            EyeCareMode::NightWarm => 0.85_f32,
        };
        let base_refraction_px = profile_refraction * eye_care_refraction_scale;

        let ior = match theme.corner_profile {
            CornerProfile::TechnicalChamfer => 1.38_f32,
            CornerProfile::ArchitecturalCrisp | CornerProfile::SoftTactile => 1.45_f32,
        };

        let eye_care_fresnel_scale = if theme.eye_care == EyeCareMode::NightWarm {
            0.80_f32
        } else {
            1.0_f32
        };
        let base_fresnel = (if dark { 0.62_f32 } else { 0.42_f32 }) * eye_care_fresnel_scale;

        // Mandatory adaptive_fade attenuation: touching opaque windows (fade == 0.0) produce
        // strictly 0.0 Snell refraction displacement and 0.0 Fresnel glare while keeping the
        // 1 px bevel rim hairline intact.
        let effective_refraction_px = base_refraction_px * fade;
        let fresnel_strength = base_fresnel * fade;

        let squircle_p = 4.0_f32;
        let bevel_width_px = f32::from(theme.geometry.border_width_px.max(1));
        let corner_radius_px = f32::from(theme.geometry.island_radius_px);

        let reduced_motion = if theme.reduced_motion { 1.0_f32 } else { 0.0_f32 };
        let dark_mode = if dark { 1.0_f32 } else { 0.0_f32 };
        let optical_frost_ring = if theme.optical_frost_ring {
            1.0_f32
        } else {
            0.0_f32
        };
        let fft_energy_scale = if theme.reduced_motion { 0.0_f32 } else { 1.0_f32 };

        Self {
            bg_rgba: rgba_from_rgb(theme.roles.background, glass_opacity),
            surface_card_rgba: rgba_from_rgb(theme.roles.surface_card, glass_opacity),
            surface_high_rgba: rgba_from_rgb(theme.roles.surface_high, deck_opacity),
            accent_rgba: rgba_from_rgb(theme.roles.accent, 1.0),
            accent_secondary_rgba: rgba_from_rgb(theme.roles.secondary, 1.0),
            ink_rgba: rgba_from_rgb(theme.roles.ink, 1.0),
            ink_muted_rgba: rgba_from_rgb(theme.roles.ink_muted, 1.0),
            border_rgba: rgba_from_rgb(theme.roles.hairline_strong, border_alpha),
            warning_rgba: rgba_from_rgb(theme.roles.warning, 1.0),
            error_rgba: rgba_from_rgb(theme.roles.error, 1.0),
            success_rgba: rgba_from_rgb(theme.roles.success, 1.0),
            rim_highlight_rgba,
            edge_luma_p95: sanitized_luma,
            optical_params: [effective_refraction_px, ior, fade, fresnel_strength],
            geometry_params: [squircle_p, bevel_width_px, corner_radius_px, glass_opacity],
            motion_flags: [reduced_motion, dark_mode, optical_frost_ring, fft_energy_scale],
        }
    }

    /// Return `true` when `motion_flags[0]` signals reduced-motion accessibility mode.
    pub const fn is_reduced_motion(&self) -> bool {
        self.motion_flags[0] >= 0.5
    }

    /// Return `true` when `motion_flags[1]` signals dark polarity.
    pub const fn is_dark_mode(&self) -> bool {
        self.motion_flags[1] >= 0.5
    }

    /// Return `true` when `motion_flags[2]` enables the optical neutral frost rim tint.
    pub const fn has_optical_frost_ring(&self) -> bool {
        self.motion_flags[2] >= 0.5
    }

    /// Effective Snell refraction displacement in pixels after `adaptive_fade` attenuation.
    pub const fn effective_refraction_px(&self) -> f32 {
        self.optical_params[0]
    }

    /// Applied `adaptive_fade` attenuation factor in `0.0..=1.0`.
    pub const fn adaptive_fade(&self) -> f32 {
        self.optical_params[2]
    }

    /// Effective Fresnel rim highlight strength after `adaptive_fade` attenuation.
    pub const fn fresnel_strength(&self) -> f32 {
        self.optical_params[3]
    }

    /// Serialize this block to an exact 256-byte native-endian `std140` buffer with zero `unsafe`,
    /// scrubbing any non-finite (`NaN`/`±Inf`) lane to `0.0` before upload.
    pub fn to_std140_bytes(&self) -> [u8; 256] {
        let mut out = [0u8; 256];
        let vecs: [[f32; 4]; 16] = [
            self.bg_rgba,
            self.surface_card_rgba,
            self.surface_high_rgba,
            self.accent_rgba,
            self.accent_secondary_rgba,
            self.ink_rgba,
            self.ink_muted_rgba,
            self.border_rgba,
            self.warning_rgba,
            self.error_rgba,
            self.success_rgba,
            self.rim_highlight_rgba,
            self.edge_luma_p95,
            self.optical_params,
            self.geometry_params,
            self.motion_flags,
        ];
        for (vec_idx, vec) in vecs.iter().enumerate() {
            let base = vec_idx * 16;
            for (lane_idx, &val) in vec.iter().enumerate() {
                let offset = base + lane_idx * 4;
                out[offset..offset + 4].copy_from_slice(&sanitize_f32(val).to_ne_bytes());
            }
        }
        out
    }

    /// Smoothly interpolate between `from` and `to` using shortest-arc OKLCH geodesics for color
    /// uniforms and linear interpolation for alpha and scalar parameters.
    ///
    /// Snaps immediately to `to` when `to.is_reduced_motion()` is `true`.
    pub fn lerp_oklch(from: &Self, to: &Self, t: f32) -> Self {
        if to.is_reduced_motion() {
            return *to;
        }
        let w = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else if t.is_sign_positive() && t.is_infinite() {
            1.0
        } else {
            0.0
        };
        if w <= 0.0 {
            return *from;
        }
        if w >= 1.0 {
            return *to;
        }
        let wd = f64::from(w);
        let flag = |a: f32, b: f32| if w >= 0.5 { b } else { a };

        Self {
            bg_rgba: lerp_rgba_oklch(from.bg_rgba, to.bg_rgba, wd),
            surface_card_rgba: lerp_rgba_oklch(from.surface_card_rgba, to.surface_card_rgba, wd),
            surface_high_rgba: lerp_rgba_oklch(from.surface_high_rgba, to.surface_high_rgba, wd),
            accent_rgba: lerp_rgba_oklch(from.accent_rgba, to.accent_rgba, wd),
            accent_secondary_rgba: lerp_rgba_oklch(
                from.accent_secondary_rgba,
                to.accent_secondary_rgba,
                wd,
            ),
            ink_rgba: lerp_rgba_oklch(from.ink_rgba, to.ink_rgba, wd),
            ink_muted_rgba: lerp_rgba_oklch(from.ink_muted_rgba, to.ink_muted_rgba, wd),
            border_rgba: lerp_rgba_oklch(from.border_rgba, to.border_rgba, wd),
            warning_rgba: lerp_rgba_oklch(from.warning_rgba, to.warning_rgba, wd),
            error_rgba: lerp_rgba_oklch(from.error_rgba, to.error_rgba, wd),
            success_rgba: lerp_rgba_oklch(from.success_rgba, to.success_rgba, wd),
            rim_highlight_rgba: lerp_rgba_oklch(from.rim_highlight_rgba, to.rim_highlight_rgba, wd),
            edge_luma_p95: lerp_vec4(from.edge_luma_p95, to.edge_luma_p95, w),
            optical_params: lerp_vec4(from.optical_params, to.optical_params, w),
            geometry_params: lerp_vec4(from.geometry_params, to.geometry_params, w),
            motion_flags: [
                flag(from.motion_flags[0], to.motion_flags[0]),
                flag(from.motion_flags[1], to.motion_flags[1]),
                flag(from.motion_flags[2], to.motion_flags[2]),
                lerp_f32(from.motion_flags[3], to.motion_flags[3], w),
            ],
        }
    }
}
