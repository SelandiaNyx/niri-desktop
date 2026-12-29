//! Precomputed geometry, mode-adaptive badge tints, shadows, scrims, and typography scale
//! variables consumed by the Studio CSS rule emitters.
//!
//! - **Owns**: `StyleVars` and `StyleVars::from_theme`.
//! - **Does NOT own**: CSS selector templates (`chrome_and_nav`, `controls_and_inputs`,
//!   `domain_widgets`) or OKLab flattening (`niridesk-design`).
//! - **Fault-isolation & safety boundaries**: Pure computation with zero I/O or GTK calls.

use niridesk_design::{CornerProfile, ResolvedTheme, Rgb, contrast::WCAG_AAA_NORMAL};

/// Precomputed formatting variables shared across all Studio stylesheet sections.
pub(super) struct StyleVars<'a> {
    pub nav_badge_r: u32,
    pub nav_sky_bg: &'static str,
    pub nav_sky_fg: &'static str,
    pub nav_mint_bg: &'static str,
    pub nav_mint_fg: &'static str,
    pub nav_peach_bg: &'static str,
    pub nav_peach_fg: &'static str,
    pub nav_mauve_bg: &'static str,
    pub nav_mauve_fg: &'static str,
    pub row_title_px: f32,
    pub nav_title_px: f32,
    pub ctrl_sm_px: f32,
    pub nav_sub_px: f32,
    pub badge_px: f32,
    pub kbd_px: f32,
    pub metric_big_px: f32,
    pub metric_sm_px: f32,
    pub code_px: f32,
    pub danger_tint: u32,
    pub badge_tint: u32,
    pub badge_card_bg: &'static str,
    pub flash_wash_tint: u32,
    pub modal_scrim: &'static str,
    pub revert_scrim: &'static str,
    pub modal_shadow: &'static str,
    pub revert_shadow: &'static str,
    pub hero_shadow: &'static str,
    pub card_shadow: &'static str,
    pub subcard_shadow: &'static str,
    pub banner_spine_w: u16,
    pub selected_spine_rule: String,
    pub hero_spine_rule: String,
    pub press_scale: &'static str,
    pub card_r: u16,
    pub ctrl_r: u16,
    pub nav_radius: u32,
    pub card_pad: u32,
    pub pill_r: u16,
    pub subtab_inner_r: u16,
    pub seg_inner_r: u16,
    pub win_r: u16,
    pub border_w: u16,
    pub motion: &'static str,
    pub mono: &'a str,
    pub cjk: &'a str,
    pub sunken: &'a niridesk_design::Rgb,
    pub ink: &'a niridesk_design::Rgb,
    pub accent: &'a niridesk_design::Rgb,
    pub control_fill: Rgb,
    pub control_hover: Rgb,
    pub control_pressed: Rgb,
}

impl<'a> StyleVars<'a> {
    pub(super) fn from_theme(theme: &'a ResolvedTheme) -> Self {
        let g = &theme.geometry;
        let r = &theme.roles;

        // Honor `g.accent_spine_px` faithfully: `0` in `SoftTactile` omits harsh vertical side stripes,
        // while `ArchitecturalCrisp` renders `2px` and `TechnicalChamfer` renders `3px` architectural spines.
        let spine_w = g.accent_spine_px;
        // Freeze density across archetypes: only Chamfer shaves 2px off outer card padding (`14px` vs `16px`).
        let card_pad: u32 = match theme.corner_profile {
            CornerProfile::ArchitecturalCrisp => 16,
            CornerProfile::SoftTactile => 16,
            CornerProfile::TechnicalChamfer => 14,
        };
        let nav_radius = match theme.corner_profile {
            CornerProfile::ArchitecturalCrisp => 6,
            CornerProfile::SoftTactile => 10,
            CornerProfile::TechnicalChamfer => 2,
        };
        let nav_badge_r = match theme.corner_profile {
            CornerProfile::ArchitecturalCrisp => 6,
            CornerProfile::SoftTactile => 8,
            CornerProfile::TechnicalChamfer => 3,
        };
        let is_dark = theme.mode.is_dark();
        let (
            nav_sky_bg,
            nav_sky_fg,
            nav_mint_bg,
            nav_mint_fg,
            nav_peach_bg,
            nav_peach_fg,
            nav_mauve_bg,
            nav_mauve_fg,
        ) = if is_dark {
            (
                "rgba(122, 162, 247, 0.17)",
                "#93B5FF",
                "rgba(120, 214, 168, 0.17)",
                "#8BE0B7",
                "rgba(242, 182, 128, 0.17)",
                "#F5C392",
                "rgba(190, 157, 248, 0.17)",
                "#CCB0FF",
            )
        } else {
            (
                "rgba(37, 99, 235, 0.13)",
                "#1D4ED8",
                "rgba(15, 118, 110, 0.13)",
                "#0F766E",
                "rgba(180, 83, 9, 0.13)",
                "#B45309",
                "rgba(109, 40, 217, 0.13)",
                "#6D28D9",
            )
        };
        let pill_r = g.pill_radius_px;
        let subtab_inner_r = if pill_r >= 999 {
            999
        } else {
            pill_r.saturating_sub(2).max(2)
        };
        let seg_inner_r = g.control_radius_px.saturating_sub(2).max(2);

        let selected_spine_rule = if spine_w > 0 {
            format!("border-left: {spine_w}px solid var(--nd-accent);")
        } else {
            String::new()
        };
        let hero_spine_rule = if spine_w > 0 {
            format!("border-left: {spine_w}px solid var(--nd-accent);")
        } else {
            String::new()
        };
        let banner_spine_w = spine_w.max(3);

        let motion = if theme.reduced_motion {
            "transition: none;"
        } else {
            "transition: background-color 140ms cubic-bezier(0.22, 1, 0.36, 1), border-color 140ms cubic-bezier(0.22, 1, 0.36, 1), color 140ms cubic-bezier(0.22, 1, 0.36, 1), box-shadow 140ms cubic-bezier(0.22, 1, 0.36, 1), transform 110ms cubic-bezier(0.22, 1, 0.36, 1);"
        };
        let press_scale = if theme.reduced_motion {
            ""
        } else {
            "transform: scale(0.985);"
        };
        let hero_shadow = if theme.corner_profile == CornerProfile::TechnicalChamfer {
            "none"
        } else if theme.mode.is_dark() {
            "0 2px 8px rgba(0, 0, 0, 0.18), inset 0 1px 0 var(--nd-specular-top)"
        } else {
            "0 2px 6px rgba(15, 23, 32, 0.05), inset 0 1px 0 var(--nd-specular-top)"
        };
        let card_shadow = if theme.corner_profile == CornerProfile::TechnicalChamfer {
            "none"
        } else if theme.mode.is_dark() {
            "0 1px 4px rgba(0, 0, 0, 0.16), inset 0 1px 0 var(--nd-specular-top)"
        } else {
            "0 1px 3px rgba(15, 23, 32, 0.05), inset 0 1px 0 var(--nd-specular-top)"
        };
        let subcard_shadow = if theme.corner_profile == CornerProfile::TechnicalChamfer {
            "none"
        } else if theme.mode.is_dark() {
            "inset 0 1px 0 rgba(255, 255, 255, 0.04)"
        } else {
            "0 1px 2px rgba(15, 23, 32, 0.04), inset 0 1px 0 rgba(255, 255, 255, 0.62)"
        };
        let modal_scrim = if theme.mode.is_dark() {
            "rgba(4, 7, 11, 0.62)"
        } else {
            "rgba(15, 23, 32, 0.34)"
        };
        let revert_scrim = if theme.mode.is_dark() {
            "rgba(5, 8, 13, 0.72)"
        } else {
            "rgba(15, 23, 32, 0.38)"
        };
        let modal_shadow = if theme.mode.is_dark() {
            "0 18px 46px 2px rgba(0, 0, 0, 0.56), inset 0 1px 0 var(--nd-specular-top)"
        } else {
            "0 18px 42px 2px rgba(15, 23, 32, 0.20), inset 0 1px 0 var(--nd-specular-top)"
        };
        let revert_shadow = if theme.mode.is_dark() {
            "0 20px 52px 4px rgba(0, 0, 0, 0.64), inset 0 1px 0 var(--nd-specular-top)"
        } else {
            "0 20px 46px 4px rgba(15, 23, 32, 0.20), inset 0 1px 0 var(--nd-specular-top)"
        };
        let danger_tint = if theme.mode.is_dark() { 18 } else { 10 };
        let badge_tint = if theme.mode.is_dark() { 16 } else { 10 };
        let badge_card_bg = if theme.mode.is_dark() {
            "var(--nd-sunken)"
        } else {
            "var(--nd-surface-card)"
        };
        let flash_wash_tint = if theme.mode.is_dark() { 14 } else { 9 };

        // Typographic hierarchy anchored to `theme.base_size_px` (`13.5px` default):
        // body / row title 13.5px (weight 500), nav item 13px (weight 500 / selected 600),
        // compact controls 12.5px (weight 500), captions 12px, overlines/badges 11px, big metrics 18px.
        let row_title_px = ((theme.base_size_px * 1.0).max(12.5) * 10.0).round() / 10.0;
        let nav_title_px = ((theme.base_size_px * 0.96).max(12.0) * 10.0).round() / 10.0;
        let ctrl_sm_px = ((theme.base_size_px * 0.92).max(11.5) * 10.0).round() / 10.0;
        let nav_sub_px = ((theme.base_size_px * 0.81).max(10.5) * 10.0).round() / 10.0;
        let badge_px = ((theme.base_size_px * 0.81).max(10.5) * 10.0).round() / 10.0;
        let kbd_px = ((theme.base_size_px * 0.79).max(10.0) * 10.0).round() / 10.0;
        let metric_big_px = ((theme.base_size_px * 1.33).max(16.0) * 10.0).round() / 10.0;
        let metric_sm_px = ((theme.base_size_px * 0.88).max(11.0) * 10.0).round() / 10.0;
        let code_px = ((theme.base_size_px * 0.88).max(11.0) * 10.0).round() / 10.0;

        // An accent suitable for borders can fall between the brightest
        // and darkest fills that allow 7:1 text (even pure white on #ad1457
        // is only 6.97:1). Correct only the filled controls, leaving the
        // user's wallpaper, icons and accent elsewhere untouched.
        let pole = if r.on_accent.relative_luminance() > r.accent.relative_luminance() {
            Rgb::BLACK
        } else {
            Rgb::WHITE
        };
        let fill = |color: Rgb| color.enforce_contrast(pole, r.on_accent, WCAG_AAA_NORMAL);
        let control_fill = fill(r.accent);
        Self {
            control_fill,
            control_hover: fill(r.accent_hover),
            // Pushing a dark-label fill toward black on press used to erase
            // its contrast. Keep the feedback on the same side of the ink.
            control_pressed: fill(control_fill.mix(pole, 0.18)),
            nav_badge_r,
            nav_sky_bg,
            nav_sky_fg,
            nav_mint_bg,
            nav_mint_fg,
            nav_peach_bg,
            nav_peach_fg,
            nav_mauve_bg,
            nav_mauve_fg,
            row_title_px,
            nav_title_px,
            ctrl_sm_px,
            nav_sub_px,
            badge_px,
            kbd_px,
            metric_big_px,
            metric_sm_px,
            code_px,
            danger_tint,
            badge_tint,
            badge_card_bg,
            flash_wash_tint,
            modal_scrim,
            revert_scrim,
            modal_shadow,
            revert_shadow,
            hero_shadow,
            card_shadow,
            subcard_shadow,
            banner_spine_w,
            selected_spine_rule,
            hero_spine_rule,
            press_scale,
            card_r: g.card_radius_px,
            ctrl_r: g.control_radius_px,
            nav_radius,
            card_pad,
            pill_r,
            subtab_inner_r,
            seg_inner_r,
            win_r: g.window_radius_px,
            border_w: g.border_width_px,
            motion,
            mono: &theme.mono_family,
            cjk: &theme.cjk_fallback_family,
            sunken: &r.surface_sunken,
            ink: &r.ink,
            accent: &r.accent,
        }
    }
}
