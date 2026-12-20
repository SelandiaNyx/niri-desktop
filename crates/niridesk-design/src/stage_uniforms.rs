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
//!    When an opaque maximized or tiled window touches the Rail (`window_adjacent_fade == 0.0`),
//!    Snell refraction displacement is strictly `0.0` (zero bleed, preserving WCAG AAA
//!    `13.80 / 10.36`, leaving only the crisp 1 px rim hairline).
//! 4. **Fixed `256`-byte `std140` UBO**: 16 × `vec4` (`[f32; 4]`), 16-byte aligned, serialized
//!    safely via [`ThemeUniformBlock::to_std140_bytes`] with zero `unsafe`.
//!
//! # Color Space Convention
//! RGBA uniform fields store normalized sRGB channels `[r/255, g/255, b/255, alpha]` in `0.0..=1.0`.
//! [`ThemeUniformBlock::lerp_oklch`] interpolates RGB triplets along shortest-arc OKLCH geodesics
//! in continuous `f64` precision (eliminating 8-bit banding and rainbow hue flips across grays)
//! while linearly interpolating alpha and scalar uniforms.
//!
//! # Non-Responsibilities
//! - Does NOT create EGL/OpenGL/Vulkan buffers or touch Wayland surfaces.

use serde::{Deserialize, Serialize};

use crate::contrast::Rgb;
use crate::i18n::{IntoUiLocale, UiLocale};
use crate::tokens::{CornerProfile, EyeCareMode, ResolvedTheme};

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
        let fade = if window_adjacent_fade.is_finite() {
            window_adjacent_fade.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let sanitized_luma = edge_luma_p95.map(|v| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        });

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

    /// Serialize this block to an exact 256-byte native-endian `std140` buffer with zero `unsafe`.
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
                out[offset..offset + 4].copy_from_slice(&val.to_ne_bytes());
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
        let w = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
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

fn clamp_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn rgba_from_rgb(rgb: Rgb, alpha: f32) -> [f32; 4] {
    [
        f32::from(rgb.r) / 255.0,
        f32::from(rgb.g) / 255.0,
        f32::from(rgb.b) / 255.0,
        clamp_unit(alpha),
    ]
}

fn lerp_f32(a: f32, b: f32, w: f32) -> f32 {
    a + (b - a) * w
}

fn lerp_vec4(a: [f32; 4], b: [f32; 4], w: f32) -> [f32; 4] {
    [
        lerp_f32(a[0], b[0], w),
        lerp_f32(a[1], b[1], w),
        lerp_f32(a[2], b[2], w),
        lerp_f32(a[3], b[3], w),
    ]
}

fn srgb_to_linear_f64(c: f64) -> f64 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_f64(c: f64) -> f64 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_f64_to_oklch(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let lr = srgb_to_linear_f64(r);
    let lg = srgb_to_linear_f64(g);
    let lb = srgb_to_linear_f64(b);

    let l = (0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb)
        .max(0.0)
        .cbrt();
    let m = (0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb)
        .max(0.0)
        .cbrt();
    let s = (0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb)
        .max(0.0)
        .cbrt();

    let ok_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let ok_a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let ok_b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;

    let c = ok_a.hypot(ok_b);
    let h = if c < 1e-6 {
        0.0
    } else {
        ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0)
    };
    (ok_l, c, h)
}

fn oklab_to_linear_srgb_f64(ok_l: f64, ok_a: f64, ok_b: f64) -> (f64, f64, f64) {
    let l_ = ok_l + 0.3963377774 * ok_a + 0.2158037573 * ok_b;
    let m_ = ok_l - 0.1055613458 * ok_a - 0.0638541728 * ok_b;
    let s_ = ok_l - 0.0894841775 * ok_a - 1.2914855480 * ok_b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    (
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    )
}

fn oklch_to_srgb_f64(l: f64, c: f64, h_deg: f64) -> (f64, f64, f64) {
    let l_clamped = l.clamp(0.0, 1.0);
    if l_clamped <= 1e-6 {
        return (0.0, 0.0, 0.0);
    }
    if l_clamped >= 1.0 - 1e-6 {
        return (1.0, 1.0, 1.0);
    }
    let (sin_h, cos_h) = h_deg.rem_euclid(360.0).to_radians().sin_cos();
    let target_c = c.max(0.0);

    let in_gamut = |chroma: f64| -> bool {
        let (r, g, b) = oklab_to_linear_srgb_f64(l_clamped, chroma * cos_h, chroma * sin_h);
        (-1e-5..=1.0 + 1e-5).contains(&r)
            && (-1e-5..=1.0 + 1e-5).contains(&g)
            && (-1e-5..=1.0 + 1e-5).contains(&b)
    };

    // Constant-hue chroma bisection keeps saturated transitions inside sRGB without clipping.
    let safe_c = if in_gamut(target_c) {
        target_c
    } else {
        let mut lo = 0.0_f64;
        let mut hi = target_c;
        for _ in 0..18 {
            let mid = (lo + hi) * 0.5;
            if in_gamut(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    };

    let (lr, lg, lb) = oklab_to_linear_srgb_f64(l_clamped, safe_c * cos_h, safe_c * sin_h);
    (
        linear_to_srgb_f64(lr),
        linear_to_srgb_f64(lg),
        linear_to_srgb_f64(lb),
    )
}

fn lerp_rgba_oklch(from: [f32; 4], to: [f32; 4], w: f64) -> [f32; 4] {
    let (l1, c1, h1) = srgb_f64_to_oklch(f64::from(from[0]), f64::from(from[1]), f64::from(from[2]));
    let (l2, c2, h2) = srgb_f64_to_oklch(f64::from(to[0]), f64::from(to[1]), f64::from(to[2]));

    let l = l1 + (l2 - l1) * w;
    let c = c1 + (c2 - c1) * w;
    // Inherit the chromatic endpoint's hue when crossing achromatic gray/white/black so transitions
    // never sweep spuriously through hue 0 degrees.
    let h = if c1 < 1e-5 {
        h2
    } else if c2 < 1e-5 {
        h1
    } else {
        let mut delta = (h2 - h1).rem_euclid(360.0);
        if delta > 180.0 {
            delta -= 360.0;
        }
        (h1 + delta * w).rem_euclid(360.0)
    };

    let (r, g, b) = oklch_to_srgb_f64(l, c, h);
    let a = f64::from(from[3]) + (f64::from(to[3]) - f64::from(from[3])) * w;
    [
        r.clamp(0.0, 1.0) as f32,
        g.clamp(0.0, 1.0) as f32,
        b.clamp(0.0, 1.0) as f32,
        a.clamp(0.0, 1.0) as f32,
    ]
}

/// Process residence policy for the GTK UI host (`niridesk-shell`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageUiResidencePolicy {
    /// Keep the UI host resident in memory for sub-2 ms Omni-Ray summoning (default).
    #[default]
    BalancedResident,
    /// Opt-in deep reclaim of hidden overlay surfaces and CSS caches after 30 s idle while
    /// keeping hotkeys, IPC, and notifications live.
    EcoOnDemand,
    /// Opt-in pre-realized overlay windows and pipelines for minimum summon latency.
    UltraLowLatency,
}

impl StageUiResidencePolicy {
    pub const ALL: [Self; 3] = [
        Self::BalancedResident,
        Self::EcoOnDemand,
        Self::UltraLowLatency,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BalancedResident => "balanced_resident",
            Self::EcoOnDemand => "eco_on_demand",
            Self::UltraLowLatency => "ultra_low_latency",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "balanced_resident" | "balanced-resident" | "balanced" | "resident" => {
                Some(Self::BalancedResident)
            }
            "eco_on_demand" | "eco-on-demand" | "eco" | "on_demand" | "on-demand" => {
                Some(Self::EcoOnDemand)
            }
            "ultra_low_latency" | "ultra-low-latency" | "ultra" | "prewarm" => {
                Some(Self::UltraLowLatency)
            }
            _ => None,
        }
    }

    pub fn label(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::BalancedResident, UiLocale::ZhCn) => "常驻均衡",
            (Self::EcoOnDemand, UiLocale::ZhCn) => "按需节能",
            (Self::UltraLowLatency, UiLocale::ZhCn) => "极速预热",
            (Self::BalancedResident, UiLocale::EnUs) => "Balanced Resident",
            (Self::EcoOnDemand, UiLocale::EnUs) => "Eco On-Demand",
            (Self::UltraLowLatency, UiLocale::EnUs) => "Ultra-Low Latency",
        }
    }

    pub fn description(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::BalancedResident, UiLocale::ZhCn) => {
                "保持面板进程常驻内存，确保瞬时呼出与极低延迟交互。"
            }
            (Self::EcoOnDemand, UiLocale::ZhCn) => {
                "面板闲置三十秒后深度释放隐藏窗口与样式缓存以节省内存，同时保持快捷键与通知即时响应。"
            }
            (Self::UltraLowLatency, UiLocale::ZhCn) => {
                "预先初始化面板窗口与渲染管线，优先保障最快响应速度。"
            }
            (Self::BalancedResident, UiLocale::EnUs) => {
                "Keep the panel process resident in memory for instant sub-2 ms Omni-Ray summoning."
            }
            (Self::EcoOnDemand, UiLocale::EnUs) => {
                "Release hidden panel surfaces and style caches after 30 seconds idle to save memory while keeping hotkeys and notifications live."
            }
            (Self::UltraLowLatency, UiLocale::EnUs) => {
                "Pre-realize panel windows and render pipelines to prioritize minimum summon latency."
            }
        }
    }
}

/// GTK4 renderer backend preference for `niridesk-shell`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiGtkRendererPreference {
    /// Prefer Vulkan with automatic OpenGL fallback when unavailable (default).
    #[default]
    VulkanFirst,
    /// Force the OpenGL backend for driver compatibility troubleshooting.
    GlForced,
    /// Defer renderer selection to GTK defaults for the active GPU driver.
    Auto,
}

impl UiGtkRendererPreference {
    pub const ALL: [Self; 3] = [Self::VulkanFirst, Self::GlForced, Self::Auto];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VulkanFirst => "vulkan_first",
            Self::GlForced => "gl_forced",
            Self::Auto => "auto",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "vulkan_first" | "vulkan-first" | "vulkan" => Some(Self::VulkanFirst),
            "gl_forced" | "gl-forced" | "gl" | "opengl" => Some(Self::GlForced),
            "auto" | "automatic" => Some(Self::Auto),
            _ => None,
        }
    }

    pub fn label(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::VulkanFirst, UiLocale::ZhCn) => "Vulkan 优先",
            (Self::GlForced, UiLocale::ZhCn) => "强制 OpenGL",
            (Self::Auto, UiLocale::ZhCn) => "自动探测",
            (Self::VulkanFirst, UiLocale::EnUs) => "Vulkan First",
            (Self::GlForced, UiLocale::EnUs) => "Force OpenGL",
            (Self::Auto, UiLocale::EnUs) => "Automatic",
        }
    }

    pub fn description(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::VulkanFirst, UiLocale::ZhCn) => {
                "默认优先使用 Vulkan 渲染器，驱动不支持时自动平滑回退至 OpenGL。"
            }
            (Self::GlForced, UiLocale::ZhCn) => {
                "始终使用 OpenGL 渲染器，适用于特定驱动兼容性排查场景。"
            }
            (Self::Auto, UiLocale::ZhCn) => {
                "交由 GTK 根据当前显卡驱动与环境自动选择渲染后端。"
            }
            (Self::VulkanFirst, UiLocale::EnUs) => {
                "Prefer the Vulkan renderer by default with automatic OpenGL fallback when unavailable."
            }
            (Self::GlForced, UiLocale::EnUs) => {
                "Always use the OpenGL renderer for driver compatibility troubleshooting."
            }
            (Self::Auto, UiLocale::EnUs) => {
                "Let GTK automatically select the rendering backend for the current GPU driver."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::validate_single_language_copy;
    use crate::presets::{all_presets, default_preset, find_preset};
    use crate::tokens::{ColorMode, EyeCareMode};

    fn assert_block_finite(block: &ThemeUniformBlock) {
        for field in [
            block.bg_rgba,
            block.surface_card_rgba,
            block.surface_high_rgba,
            block.accent_rgba,
            block.accent_secondary_rgba,
            block.ink_rgba,
            block.ink_muted_rgba,
            block.border_rgba,
            block.warning_rgba,
            block.error_rgba,
            block.success_rgba,
            block.rim_highlight_rgba,
            block.edge_luma_p95,
            block.optical_params,
            block.geometry_params,
            block.motion_flags,
        ] {
            for lane in field {
                assert!(lane.is_finite(), "non-finite uniform lane in {block:?}");
            }
        }
    }

    #[test]
    fn uniform_block_size_alignment_and_std140_byte_layout() {
        assert_eq!(std::mem::size_of::<ThemeUniformBlock>(), 256);
        assert_eq!(std::mem::align_of::<ThemeUniformBlock>(), 16);

        let theme = default_preset()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
            .with_optical_frost_ring(true);
        let luma = [0.12_f32, 0.34, 0.56, 0.78];
        let block = ThemeUniformBlock::from_resolved_theme(&theme, luma, 1.0);
        assert_block_finite(&block);
        assert!(block.is_dark_mode());
        assert!(!block.is_reduced_motion());
        assert!(block.has_optical_frost_ring());
        assert!((block.geometry_params[0] - 4.0).abs() < 1e-6);

        let bytes = block.to_std140_bytes();
        assert_eq!(bytes.len(), 256);

        let read_f32 = |offset: usize| -> f32 {
            f32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap())
        };
        assert_eq!(read_f32(0), block.bg_rgba[0]);
        assert_eq!(read_f32(12), block.bg_rgba[3]);
        assert_eq!(read_f32(192), 0.12);
        assert_eq!(read_f32(196), 0.34);
        assert_eq!(read_f32(200), 0.56);
        assert_eq!(read_f32(204), 0.78);
        assert_eq!(read_f32(208), block.optical_params[0]);
        assert_eq!(read_f32(220), block.optical_params[3]);
        assert_eq!(read_f32(224), 4.0);
        assert_eq!(read_f32(248), 1.0);
    }

    #[test]
    fn adaptive_fade_zero_strictly_zeros_refraction_and_fresnel_across_all_36_states() {
        let mut count = 0usize;
        for preset in all_presets() {
            for mode in ColorMode::ALL {
                count += 1;
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);

                let open = ThemeUniformBlock::from_resolved_theme(&theme, [0.2; 4], 1.0);
                assert!(
                    open.effective_refraction_px() > 0.0,
                    "{} {:?}: expected positive refraction when fade=1.0",
                    preset.id,
                    mode
                );
                assert!(
                    open.fresnel_strength() > 0.0,
                    "{} {:?}: expected positive fresnel when fade=1.0",
                    preset.id,
                    mode
                );
                assert_eq!(open.adaptive_fade(), 1.0);

                let half = ThemeUniformBlock::from_resolved_theme(&theme, [0.2; 4], 0.5);
                assert!(
                    (half.effective_refraction_px() - open.effective_refraction_px() * 0.5).abs()
                        < 1e-5
                );
                assert!(
                    (half.fresnel_strength() - open.fresnel_strength() * 0.5).abs() < 1e-5
                );

                // Strictly zero at fade=0.0, negative, and NaN (fail-closed!).
                for closed_fade in [0.0_f32, -0.5, f32::NAN] {
                    let closed =
                        ThemeUniformBlock::from_resolved_theme(&theme, [0.2; 4], closed_fade);
                    assert_eq!(
                        closed.effective_refraction_px(),
                        0.0,
                        "{} {:?} fade={closed_fade}: refraction must be strictly 0.0",
                        preset.id,
                        mode
                    );
                    assert_eq!(
                        closed.fresnel_strength(),
                        0.0,
                        "{} {:?} fade={closed_fade}: fresnel must be strictly 0.0",
                        preset.id,
                        mode
                    );
                    assert_eq!(closed.adaptive_fade(), 0.0);
                    assert!(
                        closed.geometry_params[1] >= 1.0,
                        "{} {:?}: 1px rim hairline must remain intact",
                        preset.id,
                        mode
                    );
                }
            }
        }
        assert_eq!(count, 36);
    }

    #[test]
    fn lerp_oklch_interpolates_smoothly_and_snaps_on_reduced_motion() {
        let dark = find_preset("miku_blueprint")
            .unwrap()
            .resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        let light = find_preset("sakura")
            .unwrap()
            .resolve(ColorMode::Light, EyeCareMode::NightWarm, false);

        let a = ThemeUniformBlock::from_resolved_theme(&dark, [0.1; 4], 1.0);
        let b = ThemeUniformBlock::from_resolved_theme(&light, [0.9; 4], 0.0);

        assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, 0.0), a);
        assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, -1.0), a);
        assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, f32::NAN), a);
        assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, 1.0), b);
        assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, 2.0), b);

        let mid = ThemeUniformBlock::lerp_oklch(&a, &b, 0.5);
        assert_block_finite(&mid);
        assert!((mid.adaptive_fade() - 0.5).abs() < 1e-5);
        assert!((mid.edge_luma_p95[0] - 0.5).abs() < 1e-5);
        // Background luminance midpoint must sit strictly between dark and light endpoints.
        assert!(mid.bg_rgba[0] > a.bg_rgba[0] && mid.bg_rgba[0] < b.bg_rgba[0]);
        assert!(mid.effective_refraction_px() > 0.0);
        assert!(mid.effective_refraction_px() < a.effective_refraction_px());

        // Reduced motion target snaps immediately even at t=0.25.
        let light_reduced = find_preset("sakura")
            .unwrap()
            .resolve(ColorMode::Light, EyeCareMode::Standard, true);
        let b_reduced = ThemeUniformBlock::from_resolved_theme(&light_reduced, [0.5; 4], 0.4);
        assert!(b_reduced.is_reduced_motion());
        assert_eq!(b_reduced.motion_flags[3], 0.0);
        assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b_reduced, 0.25), b_reduced);
    }

    #[test]
    fn residence_and_renderer_policies_defaults_slugs_and_single_language_copy() {
        assert_eq!(
            StageUiResidencePolicy::default(),
            StageUiResidencePolicy::BalancedResident
        );
        assert_eq!(
            UiGtkRendererPreference::default(),
            UiGtkRendererPreference::VulkanFirst
        );

        for policy in StageUiResidencePolicy::ALL {
            assert_eq!(StageUiResidencePolicy::from_slug(policy.as_str()), Some(policy));
            for locale in UiLocale::ALL {
                assert_eq!(
                    validate_single_language_copy(locale, policy.label(locale)),
                    Ok(()),
                    "policy {:?} label failed {:?}",
                    policy,
                    locale
                );
                assert_eq!(
                    validate_single_language_copy(locale, policy.description(locale)),
                    Ok(()),
                    "policy {:?} description failed {:?}",
                    policy,
                    locale
                );
            }
        }

        for pref in UiGtkRendererPreference::ALL {
            assert_eq!(UiGtkRendererPreference::from_slug(pref.as_str()), Some(pref));
            for locale in UiLocale::ALL {
                assert_eq!(
                    validate_single_language_copy(locale, pref.label(locale)),
                    Ok(()),
                    "renderer {:?} label failed {:?}",
                    pref,
                    locale
                );
                assert_eq!(
                    validate_single_language_copy(locale, pref.description(locale)),
                    Ok(()),
                    "renderer {:?} description failed {:?}",
                    pref,
                    locale
                );
            }
        }
    }
}
