//! Niri >= 26.04 `theme.kdl` renderer supporting both `FloatingIslands` and `UnifiedSpine`
//! flush edge rail geometry.

use crate::contrast::Rgb;
use crate::tokens::ResolvedTheme;

use super::super::atomic_io::sanitize_comment_token;

/// Render Niri >= 26.04 `theme.kdl` synchronizing focus-ring, tab-indicator, overview backdrop,
/// window rules, and layer-shell corner/blur/shadow geometry (including `niridesk-ai`) with `ResolvedTheme`.
pub fn render_niri_kdl(theme: &ResolvedTheme) -> String {
    render_niri_kdl_with_rail_style(theme, false)
}

/// Render Niri >= 26.04 `theme.kdl` with optional flush corner geometry for `RailStyle::UnifiedSpine`.
///
/// When `flush_unified_spine` is `true`, `^niridesk-rail$` uses `geometry-corner-radius {rail_r}`
/// (e.g. `0` for `ArchitecturalCrisp` / `TechnicalChamfer`) so a flush continuous edge bar is not
/// clipped by `island_radius_px`, while floating sibling namespaces (`^niridesk-rail-[a-z]+$`)
/// retain `island_radius_px`.
pub fn render_niri_kdl_with_rail_style(theme: &ResolvedTheme, flush_unified_spine: bool) -> String {
    let r = &theme.roles;
    let g = &theme.geometry;
    let e = &theme.elevation;

    let inactive_ring = r.ink.to_hex_alpha(0.28);
    let inactive_tab = r.ink.to_hex_alpha(0.18);
    let insert_from = r.accent.to_hex_alpha(0.33);
    let insert_to = r.secondary.to_hex_alpha(0.27);
    let recent_active = r.accent.to_hex_alpha(0.82);
    let recent_urgent = r.error.to_hex_alpha(0.82);
    let shadow_alpha_raw = if e.shadow_alpha.is_finite() {
        e.shadow_alpha
    } else {
        0.0
    };
    let shadow_alpha = if theme.mode.is_dark() {
        shadow_alpha_raw
    } else {
        (shadow_alpha_raw * 0.42).clamp(0.10, 0.24)
    };
    let shadow_hex = Rgb::BLACK.to_hex_alpha(shadow_alpha);

    let blur_bool = if e.niri_blur_enabled { "true" } else { "false" };
    let xray_bool = if e.niri_xray { "true" } else { "false" };
    let noise = if e.niri_noise.is_finite() {
        e.niri_noise.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Calibrate backdrop saturation per luminance polarity and eye-care filter so Light / NightWarm
    // glass surfaces stay refined without garish neon wallpaper bleed.
    let blur_sat: f32 = match (theme.mode.is_dark(), theme.eye_care) {
        (true, crate::tokens::EyeCareMode::NightWarm) => 1.08,
        (true, _) => 1.18,
        (false, _) => 1.06,
    };
    let island_sh_blur = (e.shadow_blur_px as f32 * 0.78).round().max(12.0) as u16;
    let island_sh_y = (f32::from(e.shadow_offset_y_px) * 0.65).round().max(3.0) as i16;
    let island_shadow_alpha = if theme.mode.is_dark() {
        (shadow_alpha_raw * 0.76).clamp(0.18, 0.38)
    } else {
        (shadow_alpha * 0.72).clamp(0.08, 0.16)
    };
    let island_shadow_hex = Rgb::BLACK.to_hex_alpha(island_shadow_alpha);

    let rail_layer_rules = if flush_unified_spine {
        format!(
            r#"layer-rule {{
    match namespace="^niridesk-rail$"
    geometry-corner-radius {rail_r}
    shadow {{ on; softness {island_sh_blur}; spread 0; offset x=0 y={island_sh_y}; color "{island_shadow_hex}"; }}
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
    popups {{
        geometry-corner-radius {card_r}
        background-effect {{
            blur {blur_bool}
            xray {xray_bool}
        }}
    }}
}}
layer-rule {{
    match namespace="^niridesk-rail-[a-z]+$"
    geometry-corner-radius {island_r}
    shadow {{ on; softness {island_sh_blur}; spread 0; offset x=0 y={island_sh_y}; color "{island_shadow_hex}"; }}
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
    popups {{
        geometry-corner-radius {card_r}
        background-effect {{
            blur {blur_bool}
            xray {xray_bool}
        }}
    }}
}}"#,
            rail_r = g.rail_radius_px,
            island_r = g.island_radius_px,
            card_r = g.card_radius_px,
            noise = noise,
        )
    } else {
        format!(
            r#"layer-rule {{
    match namespace="^niridesk-rail(-[a-z]+)?$"
    geometry-corner-radius {island_r}
    shadow {{ on; softness {island_sh_blur}; spread 0; offset x=0 y={island_sh_y}; color "{island_shadow_hex}"; }}
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
    popups {{
        geometry-corner-radius {card_r}
        background-effect {{
            blur {blur_bool}
            xray {xray_bool}
        }}
    }}
}}"#,
            island_r = g.island_radius_px,
            card_r = g.card_radius_px,
            noise = noise,
        )
    };

    let focus_ring_active = if theme.optical_frost_ring {
        let frost_hex = if theme.mode.is_dark() {
            "#ffffff94"
        } else {
            "#101e247a"
        };
        format!(r#"active-color "{frost_hex}""#)
    } else {
        format!(
            r#"active-gradient from="{accent}" to="{secondary}" angle=135"#,
            accent = r.accent.to_hex(),
            secondary = r.secondary.to_hex(),
        )
    };

    format!(
        r##"// Generated by niridesk-design · {preset} ({mode}, {eye_care}, {corner_profile}).
layout {{
    background-color "transparent"
    shadow {{ on; softness {sh_blur}; spread {sh_spread}; offset x=0 y={sh_y}; color "{shadow_hex}"; }}
    focus-ring {{
        width {ring_w}
        {focus_ring_active}
        inactive-color "{inactive_ring}"
        urgent-color "{error}"
    }}
    tab-indicator {{
        corner-radius {badge_r}
        active-gradient from="{accent}" to="{accent_hover}" angle=90
        inactive-color "{inactive_tab}"
    }}
    insert-hint {{
        gradient from="{insert_from}" to="{insert_to}" angle=135
    }}
}}
overview {{ backdrop-color "{sunken}"; }}
recent-windows {{
    highlight {{
        active-color "{recent_active}"
        urgent-color "{recent_urgent}"
    }}
}}
window-rule {{
    geometry-corner-radius {win_r}
}}
window-rule {{
    match app-id=r#"^(org\.niridesk\.Studio|niridesk-studio)$"#
    geometry-corner-radius {win_r}
    shadow {{ on; softness {sh_blur}; spread {sh_spread}; offset x=0 y={sh_y}; color "{shadow_hex}"; }}
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
}}
window-rule {{
    match app-id=r#"^(Alacritty|alacritty|niridesk-terminal|niridesk-settings|niridesk-monitor)$"#
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
}}
layer-rule {{
    match namespace="^niridesk-(deck|omniray|ai|notifications|island|tray-menu)$"
    geometry-corner-radius {deck_r}
    shadow {{ on; softness {sh_blur}; spread {sh_spread}; offset x=0 y={sh_y}; color "{shadow_hex}"; }}
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
    popups {{
        geometry-corner-radius {card_r}
        background-effect {{
            blur {blur_bool}
            xray {xray_bool}
        }}
    }}
}}
layer-rule {{
    match namespace="^niridesk-osd$"
    geometry-corner-radius {card_r}
    shadow {{ on; softness {sh_blur}; spread {sh_spread}; offset x=0 y={sh_y}; color "{shadow_hex}"; }}
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
}}
layer-rule {{
    match namespace="^niridesk-(power|polkit|passkey)$"
    geometry-corner-radius 0
    shadow {{ off; }}
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
}}
layer-rule {{
    match namespace="^niridesk-toast$"
    geometry-corner-radius {card_r}
    shadow {{ on; softness {island_sh_blur}; spread 0; offset x=0 y={island_sh_y}; color "{island_shadow_hex}"; }}
    background-effect {{
        blur {blur_bool}
        xray {xray_bool}
        saturation {blur_sat:.2}
        noise {noise:.3}
    }}
}}
{rail_layer_rules}
"##,
        preset = sanitize_comment_token(&theme.preset_id),
        mode = theme.mode.as_str(),
        eye_care = theme.eye_care.as_str(),
        corner_profile = theme.corner_profile.as_str(),
        ring_w = g.niri_focus_ring_px,
        accent = r.accent,
        accent_hover = r.accent_hover,
        inactive_ring = inactive_ring,
        error = r.error,
        inactive_tab = inactive_tab,
        insert_from = insert_from,
        insert_to = insert_to,
        sunken = r.surface_sunken,
        recent_active = recent_active,
        recent_urgent = recent_urgent,
        win_r = g.window_radius_px,
        deck_r = g.deck_radius_px,
        card_r = g.card_radius_px,
        badge_r = g.badge_radius_px,
        rail_layer_rules = rail_layer_rules,
        sh_blur = e.shadow_blur_px,
        sh_spread = e.shadow_spread_px,
        sh_y = e.shadow_offset_y_px,
        shadow_hex = shadow_hex,
        island_sh_blur = island_sh_blur,
        island_sh_y = island_sh_y,
        island_shadow_hex = island_shadow_hex,
        blur_bool = blur_bool,
        xray_bool = xray_bool,
        blur_sat = blur_sat,
        noise = noise,
    )
}
