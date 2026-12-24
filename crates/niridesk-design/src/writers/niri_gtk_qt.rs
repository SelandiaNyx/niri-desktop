//! Compositor, desktop toolkit, and XDG portal theme renderers/synchronizers:
//! Niri `theme.kdl`, KDE `kdeglobals`, Qt6ct (`qt6ct.conf` + 22-role `QPalette`),
//! GTK 3/4 `settings.ini`, and live `org.gnome.desktop.interface` portal settings.
//!
//! - **What this file owns**:
//!   - `$XDG_CONFIG_HOME/niri/theme/theme.kdl` (`render_niri_kdl`).
//!   - `$XDG_CONFIG_HOME/kdeglobals` (`render_kdeglobals`).
//!   - `$XDG_CONFIG_HOME/qt6ct/colors/niridesk.conf` (`render_qt6ct_color_scheme`) and
//!     `$XDG_CONFIG_HOME/qt6ct/qt6ct.conf` (`render_qt6ct_conf`).
//!   - `$XDG_CONFIG_HOME/gtk-3.0/settings.ini` and `$XDG_CONFIG_HOME/gtk-4.0/settings.ini`
//!     non-destructive key merging (`sync_gtk_settings_ini`).
//!   - `GnomePortalSettings`, `map_accent_to_gnome_portal_name`, `resolve_gnome_portal_settings`,
//!     live GSettings sync (`sync_gnome_desktop_portal_settings`), and `is_live_gtk4_settings_target`.
//! - **Explicitly does NOT own**: GTK CSS generation (`gtk_css.rs`), disk/symlink-safe writes
//!   (`atomic_io.rs`, `mod.rs`), or Niri layout/display/input configs (`niridesk-sys`).
//! - **Symlink-safety & fault-isolation boundaries**: Renderers and INI sync functions perform zero
//!   disk I/O and hardcode zero monitor names, GPUs, or host usernames. Live `gsettings` calls are
//!   serialized by `PORTAL_SYNC_LOCK`, skipped under `cfg!(test)` or sandboxed targets, and ignore
//!   missing `gsettings` binaries gracefully on minimal Arch installs.

use std::path::Path;
use std::sync::Mutex;

use crate::contrast::Rgb;
use crate::gtk_css::GtkVersion;
use crate::tokens::ResolvedTheme;

use super::atomic_io::{
    escape_quoted_string, live_user_config_home, sanitize_comment_token, sanitize_ini_unquoted,
};

static PORTAL_SYNC_LOCK: Mutex<()> = Mutex::new(());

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
    let shadow_alpha = if theme.mode.is_dark() {
        e.shadow_alpha
    } else {
        (e.shadow_alpha * 0.42).clamp(0.10, 0.24)
    };
    let shadow_hex = Rgb::BLACK.to_hex_alpha(shadow_alpha);

    let blur_bool = if e.niri_blur_enabled { "true" } else { "false" };
    let xray_bool = if e.niri_xray { "true" } else { "false" };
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
        (e.shadow_alpha * 0.76).clamp(0.18, 0.38)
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
            noise = e.niri_noise,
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
            noise = e.niri_noise,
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
        noise = e.niri_noise,
    )
}

fn qt_argb_hex(c: Rgb) -> String {
    format!("#ff{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

/// Render KDE `kdeglobals` synchronizing Qt/KDE applications (`Fusion` widget style + `Papirus`
/// icon theme) with the active `ResolvedTheme` surface hierarchy and WCAG AAA contrast tokens.
pub fn render_kdeglobals(theme: &ResolvedTheme) -> String {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let scheme = if dark {
        "NiriDeskDark"
    } else {
        "NiriDeskLight"
    };
    let icon_theme = sanitize_ini_unquoted(theme.effective_icon_theme());
    let ui_pt = (theme.base_size_px * 0.75).round().max(9.0) as u16;
    let mono_pt = theme.mono_size_pt.round().max(9.0) as u16;

    format!(
        r#"# Generated by niridesk-design · {preset} ({mode})
[General]
ColorScheme={scheme}
AccentColor={accent_csv}
font={ui_font},{ui_pt},-1,5,400,0,0,0,0,0
fixed={mono_font},{mono_pt},-1,5,400,0,0,0,0,0

[Icons]
Theme={icon_theme}

[KDE]
widgetStyle=Fusion

[Colors:Window]
BackgroundNormal={bg}
BackgroundAlternate={low}
ForegroundNormal={ink}
ForegroundInactive={muted}
ForegroundActive={accent_csv}
ForegroundLink={accent_csv}
ForegroundVisited={secondary_csv}
ForegroundNegative={error_csv}
ForegroundNeutral={warning_csv}
ForegroundPositive={success_csv}
DecorationFocus={accent_csv}
DecorationHover={accent_hover_csv}

[Colors:View]
BackgroundNormal={sunken}
BackgroundAlternate={low}
ForegroundNormal={ink}
ForegroundInactive={muted}
ForegroundActive={accent_csv}
ForegroundLink={accent_csv}
ForegroundVisited={secondary_csv}
ForegroundNegative={error_csv}
ForegroundNeutral={warning_csv}
ForegroundPositive={success_csv}
DecorationFocus={accent_csv}
DecorationHover={accent_hover_csv}

[Colors:Button]
BackgroundNormal={card}
BackgroundAlternate={high}
ForegroundNormal={ink}
ForegroundInactive={muted}
ForegroundActive={accent_csv}
ForegroundLink={accent_csv}
ForegroundVisited={secondary_csv}
ForegroundNegative={error_csv}
ForegroundNeutral={warning_csv}
ForegroundPositive={success_csv}
DecorationFocus={accent_csv}
DecorationHover={accent_hover_csv}

[Colors:Selection]
BackgroundNormal={accent_csv}
BackgroundAlternate={accent_container_csv}
ForegroundNormal={on_accent_csv}
ForegroundInactive={ink2}
ForegroundActive={on_accent_csv}
ForegroundLink={on_accent_csv}
ForegroundVisited={on_accent_csv}
ForegroundNegative={error_csv}
ForegroundNeutral={warning_csv}
ForegroundPositive={success_csv}
DecorationFocus={accent_csv}
DecorationHover={accent_hover_csv}

[Colors:Tooltip]
BackgroundNormal={highest}
BackgroundAlternate={high}
ForegroundNormal={ink}
ForegroundInactive={muted}
ForegroundActive={accent_csv}
ForegroundLink={accent_csv}
ForegroundVisited={secondary_csv}
ForegroundNegative={error_csv}
ForegroundNeutral={warning_csv}
ForegroundPositive={success_csv}
DecorationFocus={accent_csv}
DecorationHover={accent_hover_csv}

[Colors:Header]
BackgroundNormal={low}
BackgroundAlternate={bg}
ForegroundNormal={ink}
ForegroundInactive={muted}
DecorationFocus={accent_csv}
DecorationHover={accent_hover_csv}
"#,
        preset = sanitize_comment_token(&theme.preset_id),
        mode = theme.mode.as_str(),
        scheme = scheme,
        icon_theme = icon_theme,
        ui_font = sanitize_ini_unquoted(&theme.cjk_fallback_family),
        ui_pt = ui_pt,
        mono_font = sanitize_ini_unquoted(&theme.mono_family),
        mono_pt = mono_pt,
        bg = r.background.to_rgb_csv(),
        low = r.surface_low.to_rgb_csv(),
        sunken = r.surface_sunken.to_rgb_csv(),
        card = r.surface_card.to_rgb_csv(),
        high = r.surface_high.to_rgb_csv(),
        highest = r.surface_highest.to_rgb_csv(),
        ink = r.ink.to_rgb_csv(),
        ink2 = r.ink_secondary.to_rgb_csv(),
        muted = r.ink_muted.to_rgb_csv(),
        accent_csv = r.accent.to_rgb_csv(),
        accent_hover_csv = r.accent_hover.to_rgb_csv(),
        on_accent_csv = r.on_accent.to_rgb_csv(),
        accent_container_csv = r.accent_container.to_rgb_csv(),
        secondary_csv = r.secondary.to_rgb_csv(),
        success_csv = r.success.to_rgb_csv(),
        warning_csv = r.warning.to_rgb_csv(),
        error_csv = r.error.to_rgb_csv(),
    )
}

/// Render Qt6ct 22-role `QPalette` color scheme (`~/.config/qt6ct/colors/niridesk.conf`).
///
/// Qt6 `QPalette::ColorRole` order (0..22):
/// `WindowText`, `Button`, `Light`, `Midlight`, `Dark`, `Mid`, `Text`, `BrightText`, `ButtonText`,
/// `Base`, `Window`, `Shadow`, `Highlight`, `HighlightedText`, `Link`, `LinkVisited`,
/// `AlternateBase`, `NoRole`, `ToolTipBase`, `ToolTipText`, `PlaceholderText`, `Accent`.
pub fn render_qt6ct_color_scheme(theme: &ResolvedTheme) -> String {
    let r = &theme.roles;
    let window_text = r.ink;
    let button = r.surface_card;
    let light = button.mix(Rgb::WHITE, 0.25);
    let midlight = button.mix(Rgb::WHITE, 0.12);
    let dark_shade = button.mix(Rgb::BLACK, 0.35);
    let mid_shade = button.mix(Rgb::BLACK, 0.18);
    let text = r.ink;
    let bright_text = if theme.mode.is_dark() {
        Rgb::WHITE
    } else {
        r.ink
    };
    let button_text = r.ink;
    let base = r.surface_sunken;
    let window = r.background;
    let shadow = Rgb::BLACK;
    let highlight = r.accent;
    let highlighted_text = r.on_accent;
    let link = r.accent;
    let link_visited = r.secondary;
    let alternate_base = r.surface_low;
    let no_role = r.ink;
    let tooltip_base = r.surface_highest;
    let tooltip_text = r.ink;
    let placeholder_text = r.ink_muted;
    let accent = r.accent;

    let active_roles: [Rgb; 22] = [
        window_text,
        button,
        light,
        midlight,
        dark_shade,
        mid_shade,
        text,
        bright_text,
        button_text,
        base,
        window,
        shadow,
        highlight,
        highlighted_text,
        link,
        link_visited,
        alternate_base,
        no_role,
        tooltip_base,
        tooltip_text,
        placeholder_text,
        accent,
    ];

    let mut disabled_roles = active_roles;
    disabled_roles[0] = window_text.mix(window, 0.55);
    disabled_roles[6] = text.mix(base, 0.55);
    disabled_roles[8] = button_text.mix(button, 0.55);
    disabled_roles[12] = highlight.mix(window, 0.65);
    disabled_roles[13] = disabled_roles[0];
    disabled_roles[19] = tooltip_text.mix(tooltip_base, 0.55);
    disabled_roles[21] = disabled_roles[12];

    let active_csv = active_roles
        .iter()
        .map(|c| qt_argb_hex(*c))
        .collect::<Vec<_>>()
        .join(", ");
    let disabled_csv = disabled_roles
        .iter()
        .map(|c| qt_argb_hex(*c))
        .collect::<Vec<_>>()
        .join(", ");

    format!(
        "# Generated by niridesk-design · {preset} ({mode})\n[ColorScheme]\nactive_colors={active_csv}\ninactive_colors={active_csv}\ndisabled_colors={disabled_csv}\n",
        preset = sanitize_comment_token(&theme.preset_id),
        mode = theme.mode.as_str(),
    )
}

/// Render `~/.config/qt6ct/qt6ct.conf` binding Qt6 apps to `niridesk.conf` custom palette.
pub fn render_qt6ct_conf(theme: &ResolvedTheme, color_scheme_path: &Path) -> String {
    let icon_theme = sanitize_ini_unquoted(theme.effective_icon_theme());
    let ui_pt = (theme.base_size_px * 0.75).round().max(9.0) as u16;
    let mono_pt = theme.mono_size_pt.round().max(9.0) as u16;
    let scheme_str = color_scheme_path.to_string_lossy();

    format!(
        r#"# Generated by niridesk-design · {preset} ({mode})
[Appearance]
color_scheme_path="{scheme_str}"
custom_palette=true
icon_theme={icon_theme}
standard_dialogs=xdgdesktopportal
style=Fusion

[Fonts]
fixed="{mono_font},{mono_pt},-1,5,400,0,0,0,0,0"
general="{ui_font},{ui_pt},-1,5,400,0,0,0,0,0"
"#,
        preset = sanitize_comment_token(&theme.preset_id),
        mode = theme.mode.as_str(),
        scheme_str = escape_quoted_string(&scheme_str),
        icon_theme = icon_theme,
        mono_font = escape_quoted_string(&theme.mono_family),
        mono_pt = mono_pt,
        ui_font = escape_quoted_string(&theme.cjk_fallback_family),
        ui_pt = ui_pt,
    )
}

/// Non-destructively merge managed `[Section]` key/value pairs from `managed_ini` into an
/// existing INI file while preserving all unrelated user sections, keys, and comments.
fn merge_ini_sections(existing: Option<&str>, managed_ini: &str) -> String {
    let Some(src) = existing else {
        return managed_ini.to_string();
    };
    let mut managed_order: Vec<String> = Vec::new();
    let mut managed_map: std::collections::BTreeMap<String, Vec<(String, String)>> =
        std::collections::BTreeMap::new();
    let mut cur_sec = String::new();
    for line in managed_ini.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            cur_sec = t.to_string();
            if !managed_map.contains_key(&cur_sec) {
                managed_order.push(cur_sec.clone());
                managed_map.insert(cur_sec.clone(), Vec::new());
            }
        } else if !cur_sec.is_empty()
            && !t.is_empty()
            && !t.starts_with('#')
            && let Some((k, v)) = line.split_once('=')
        {
            managed_map
                .entry(cur_sec.clone())
                .or_default()
                .push((k.trim().to_string(), v.to_string()));
        }
    }

    let mut out: Vec<String> = Vec::new();
    let mut seen_sections: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut active_sec: Option<String> = None;
    let mut emitted_keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    let flush_section_missing = |sec: &str,
                                 emitted: &mut std::collections::BTreeSet<String>,
                                 out: &mut Vec<String>| {
        if let Some(entries) = managed_map.get(sec) {
            for (k, v) in entries {
                if emitted.insert(k.clone()) {
                    out.push(format!("{k}={v}"));
                }
            }
        }
    };

    for line in src.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            if let Some(prev) = active_sec.take() {
                flush_section_missing(&prev, &mut emitted_keys, &mut out);
                emitted_keys.clear();
            }
            if managed_map.contains_key(t) {
                active_sec = Some(t.to_string());
                seen_sections.insert(t.to_string());
            }
            out.push(line.to_string());
            continue;
        }
        if let Some(ref sec) = active_sec
            && !t.is_empty()
            && !t.starts_with('#')
            && !t.starts_with(';')
            && let Some((raw_k, _)) = line.split_once('=')
        {
            let key = raw_k.trim();
            if let Some((_, val)) = managed_map
                .get(sec)
                .and_then(|entries| entries.iter().find(|(mk, _)| mk == key))
            {
                if emitted_keys.insert(key.to_string()) {
                    out.push(format!("{key}={val}"));
                }
                continue;
            }
        }
        out.push(line.to_string());
    }
    if let Some(prev) = active_sec.take() {
        flush_section_missing(&prev, &mut emitted_keys, &mut out);
    }

    for sec in managed_order {
        if seen_sections.contains(&sec) {
            continue;
        }
        if !out.is_empty() && !out.last().is_some_and(String::is_empty) {
            out.push(String::new());
        }
        out.push(sec.clone());
        if let Some(entries) = managed_map.get(&sec) {
            for (k, v) in entries {
                out.push(format!("{k}={v}"));
            }
        }
    }

    let mut joined = out.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Non-destructively update `kdeglobals` theme sections while preserving unrelated user sections
/// and keys (e.g. `[Shortcuts]`, `[KFileDialog Settings]`, custom keybinds).
pub fn sync_kdeglobals(existing: Option<&str>, theme: &ResolvedTheme) -> String {
    merge_ini_sections(existing, &render_kdeglobals(theme))
}

/// Non-destructively update `qt6ct.conf` `[Appearance]` and `[Fonts]` keys while preserving
/// unrelated user sections and settings (e.g. `[Interface]`, `[Troubleshooting]`).
pub fn sync_qt6ct_conf(
    existing: Option<&str>,
    theme: &ResolvedTheme,
    color_scheme_path: &Path,
) -> String {
    merge_ini_sections(existing, &render_qt6ct_conf(theme, color_scheme_path))
}

/// Canonical `org.gnome.desktop.interface` values synchronized with `xdg-desktop-portal`
/// (`org.freedesktop.appearance` `color-scheme` / `accent-color`) so Wayland browsers
/// (Chrome, Chromium, Firefox), Electron apps, Zed, Nautilus, and GTK3/GTK4 follow global
/// Dark/Light polarity and preset accent changes immediately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GnomePortalSettings {
    pub color_scheme: &'static str,
    pub gtk_theme: &'static str,
    pub icon_theme: String,
    pub accent_color: &'static str,
    pub enable_animations: bool,
}

/// Map an arbitrary theme accent color to the closest GNOME 47+ / XDG Desktop Portal
/// `org.gnome.desktop.interface accent-color` enum token.
pub fn map_accent_to_gnome_portal_name(accent: Rgb) -> &'static str {
    let max_c = accent.r.max(accent.g).max(accent.b);
    let min_c = accent.r.min(accent.g).min(accent.b);
    let chroma = max_c.saturating_sub(min_c);
    if chroma <= 28 {
        return "slate";
    }

    // GNOME 47 Adwaita canonical accent palette (sRGB).
    const GNOME_ACCENTS: [(&str, Rgb); 9] = [
        ("blue", Rgb::new(0x35, 0x84, 0xe4)),
        ("teal", Rgb::new(0x21, 0x90, 0xa4)),
        ("green", Rgb::new(0x3a, 0x94, 0x4a)),
        ("yellow", Rgb::new(0xc8, 0x88, 0x00)),
        ("orange", Rgb::new(0xed, 0x5b, 0x00)),
        ("red", Rgb::new(0xe6, 0x2d, 0x42)),
        ("pink", Rgb::new(0xd5, 0x61, 0x99)),
        ("purple", Rgb::new(0x91, 0x41, 0xac)),
        ("slate", Rgb::new(0x6f, 0x83, 0x96)),
    ];

    let mut best_name = "blue";
    let mut best_dist = f64::INFINITY;
    for (name, ref_rgb) in GNOME_ACCENTS {
        // Redmean perceptual sRGB distance weights green/red sensitivity accurately without
        // requiring external color crates.
        let r_mean = (f64::from(accent.r) + f64::from(ref_rgb.r)) * 0.5;
        let dr = f64::from(accent.r) - f64::from(ref_rgb.r);
        let dg = f64::from(accent.g) - f64::from(ref_rgb.g);
        let db = f64::from(accent.b) - f64::from(ref_rgb.b);
        let dist = ((2.0 + r_mean / 256.0) * dr * dr)
            + (4.0 * dg * dg)
            + ((2.0 + (255.0 - r_mean) / 256.0) * db * db);
        if dist < best_dist {
            best_dist = dist;
            best_name = name;
        }
    }
    best_name
}

/// Resolve the `org.gnome.desktop.interface` settings corresponding to `theme`.
///
/// Uses the generated switchable GTK themes `NiriDesk-Dark` / `NiriDesk-Light` (backed by
/// `$XDG_DATA_HOME/themes/NiriDesk-{Dark,Light}/gtk-{3,4}.0/gtk.css`) so running GTK3 apps
/// and Chromium's `GtkUi` receive `notify::gtk-theme-name` and immediately reload Dark/Light
/// colors from disk without needing a browser restart.
pub fn resolve_gnome_portal_settings(theme: &ResolvedTheme) -> GnomePortalSettings {
    let dark = theme.mode.is_dark();
    GnomePortalSettings {
        color_scheme: if dark { "prefer-dark" } else { "prefer-light" },
        gtk_theme: if dark {
            "NiriDesk-Dark"
        } else {
            "NiriDesk-Light"
        },
        icon_theme: sanitize_ini_unquoted(theme.effective_icon_theme()),
        accent_color: map_accent_to_gnome_portal_name(theme.roles.accent),
        enable_animations: !theme.reduced_motion,
    }
}

/// Non-destructively update `gtk-3.0/settings.ini` or `gtk-4.0/settings.ini` `[Settings]`
/// keys for live-switchable NiriDesk GTK themes and Papirus icons while preserving all custom
/// user entries.
///
/// Deliberately strips `gtk-application-prefer-dark-theme` from `settings.ini` because GTK3/GTK4
/// pins that key permanently at startup (never reloading `settings.ini` on disk changes), which
/// would otherwise block running apps like Chrome from switching back to Light mode.
pub fn sync_gtk_settings_ini(
    existing: Option<&str>,
    theme: &ResolvedTheme,
    version: GtkVersion,
) -> String {
    let portal = resolve_gnome_portal_settings(theme);

    let mut managed: Vec<(&str, &str)> = vec![("gtk-icon-theme-name", portal.icon_theme.as_str())];
    if version == GtkVersion::Gtk3 {
        managed.push(("gtk-theme-name", portal.gtk_theme));
    }

    let Some(src) = existing else {
        let mut out = String::from("[Settings]\n");
        for (k, v) in managed {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push('\n');
        }
        return out;
    };

    let mut out: Vec<String> = Vec::new();
    let mut in_settings = false;
    let mut seen_settings_section = false;
    let mut emitted = vec![false; managed.len()];

    let flush_missing = |out: &mut Vec<String>, emitted: &mut [bool]| {
        for (idx, (k, v)) in managed.iter().enumerate() {
            if !emitted[idx] {
                out.push(format!("{k}={v}"));
                emitted[idx] = true;
            }
        }
    };

    for line in src.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_settings {
                flush_missing(&mut out, &mut emitted);
            }
            in_settings = trimmed.eq_ignore_ascii_case("[Settings]");
            if in_settings {
                seen_settings_section = true;
            }
            out.push(line.to_string());
            continue;
        }

        if in_settings
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && !trimmed.starts_with(';')
            && let Some((raw_k, raw_v)) = line.split_once('=')
        {
            let key = raw_k.trim();
            if key == "gtk-application-prefer-dark-theme" {
                continue;
            }
            if let Some(pos) = managed.iter().position(|(mk, _)| *mk == key) {
                if !emitted[pos] {
                    out.push(format!("{}={}", managed[pos].0, managed[pos].1));
                    emitted[pos] = true;
                }
                continue;
            }
            // Strip stale Breeze/Adwaita/NiriDesk theme pins from GTK4 `settings.ini` so
            // GTK4/Libadwaita follows `org.freedesktop.appearance.color-scheme` cleanly.
            if version == GtkVersion::Gtk4 && key == "gtk-theme-name" {
                let lower = raw_v.trim().to_ascii_lowercase();
                if lower.starts_with("breeze")
                    || lower.starts_with("adwaita")
                    || lower.starts_with("niridesk")
                {
                    continue;
                }
            }
        }

        out.push(line.to_string());
    }

    if in_settings {
        flush_missing(&mut out, &mut emitted);
    } else if !seen_settings_section {
        if !out.is_empty() && !out.last().is_some_and(String::is_empty) {
            out.push(String::new());
        }
        out.push("[Settings]".to_string());
        flush_missing(&mut out, &mut emitted);
    }

    let mut joined = out.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Synchronize live `org.gnome.desktop.interface` GSettings keys so `xdg-desktop-portal-gnome` /
/// `xdg-desktop-portal-gtk` immediately emit `org.freedesktop.portal.Settings::SettingChanged`
/// (`color-scheme`, `accent-color`) and GTK3/GTK4/Chrome/Firefox/Electron follow Dark/Light live.
///
/// Serialized by a process-wide mutex and never fails if `gsettings` or an optional key is absent.
pub fn sync_gnome_desktop_portal_settings(theme: &ResolvedTheme) {
    let settings = resolve_gnome_portal_settings(theme);
    let anim = if settings.enable_animations {
        "true"
    } else {
        "false"
    };
    let _guard = PORTAL_SYNC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (key, val) in [
        ("color-scheme", settings.color_scheme),
        ("gtk-theme", settings.gtk_theme),
        ("icon-theme", settings.icon_theme.as_str()),
        ("accent-color", settings.accent_color),
        ("enable-animations", anim),
    ] {
        let mut cmd = std::process::Command::new("gsettings");
        cmd.args(["set", "org.gnome.desktop.interface", key, val]);
        match super::atomic_io::run_command_status_bounded(
            &mut cmd,
            std::time::Duration::from_millis(1500),
        ) {
            super::atomic_io::BoundedCommandOutcome::NotFound
            | super::atomic_io::BoundedCommandOutcome::TimedOut => break,
            super::atomic_io::BoundedCommandOutcome::Exited(_)
            | super::atomic_io::BoundedCommandOutcome::IoError => {}
        }
    }
}

/// Guard ensuring sandboxed writes and unit tests never mutate the live user GSettings database.
pub(crate) fn is_live_gtk4_settings_target(gtk4_settings_path: &Path) -> bool {
    if cfg!(test) {
        return false;
    }
    let Some(cfg_dir) = live_user_config_home() else {
        return false;
    };
    gtk4_settings_path == cfg_dir.join("gtk-4.0/settings.ini")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use super::*;
    use crate::presets::all_presets;
    use crate::tokens::{ColorMode, EyeCareMode};

    #[test]
    fn render_niri_kdl_includes_ai_and_toast_rules_and_validates_with_niri() {
        let sandbox = std::env::temp_dir().join(format!(
            "niridesk-kdl-validate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&sandbox).unwrap();

        let has_niri = Command::new("niri")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());

        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                let kdl = render_niri_kdl(&theme);

                assert!(
                    kdl.contains(&format!(
                        "tab-indicator {{\n        corner-radius {}",
                        theme.geometry.badge_radius_px
                    )),
                    "missing corner-radius in tab-indicator:\n{kdl}"
                );
                assert!(
                    kdl.contains(&format!(
                        "window-rule {{\n    geometry-corner-radius {}\n}}",
                        theme.geometry.window_radius_px
                    )),
                    "missing global window-rule geometry-corner-radius:\n{kdl}"
                );
                assert!(
                    kdl.contains(
                        r##"match app-id=r#"^(org\.niridesk\.Studio|niridesk-studio)$"#"##
                    ),
                    "missing Studio app-id window-rule:\n{kdl}"
                );
                assert!(
                    kdl.contains(r#"match namespace="^niridesk-(deck|omniray|ai|notifications|island|tray-menu)$""#),
                    "missing Tier 1 floating drawer layer-rule:\n{kdl}"
                );
                assert!(
                    kdl.contains(r#"match namespace="^niridesk-osd$""#),
                    "missing Tier 2 OSD layer-rule:\n{kdl}"
                );
                assert!(
                    kdl.contains(r#"match namespace="^niridesk-(power|polkit|passkey)$""#),
                    "missing Tier 3 fullscreen scrim layer-rule:\n{kdl}"
                );
                assert!(
                    kdl.contains(r#"match namespace="^niridesk-toast$""#),
                    "missing Tier 4 toast layer-rule:\n{kdl}"
                );
                assert!(
                    !kdl.contains("block-out-from"),
                    "theme.kdl must not duplicate block-out-from (owned by conf/layer-rules.kdl)"
                );

                if has_niri {
                    let kdl_path = sandbox.join(format!("{}-{}.kdl", preset.id, mode.as_str()));
                    fs::write(&kdl_path, &kdl).unwrap();
                    let out = Command::new("niri")
                        .args(["validate", "-c"])
                        .arg(&kdl_path)
                        .output()
                        .expect("failed to execute niri validate");
                    assert!(
                        out.status.success(),
                        "niri validate failed for {} ({:?}): stdout={} stderr={}",
                        preset.id,
                        mode,
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr),
                    );
                }
            }
        }

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn dark_and_light_niri_kdl_calibrate_window_shadow_alpha() {
        for preset in all_presets() {
            let dark_kdl =
                render_niri_kdl(&preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false));
            let light_kdl =
                render_niri_kdl(&preset.resolve(ColorMode::Light, EyeCareMode::Comfort, false));

            assert!(
                dark_kdl.contains("layout {\n    background-color \"transparent\"\n    shadow {"),
                "missing calibrated global shadow block in Dark layout"
            );
            assert!(
                light_kdl.contains("layout {\n    background-color \"transparent\"\n    shadow {"),
                "missing calibrated global shadow block in Light layout"
            );
            assert!(
                !light_kdl.contains("#00000072"),
                "Light mode theme.kdl must not emit harsh dark shadow #00000072 for {}",
                preset.id
            );

            let extract_shadow_alpha = |kdl: &str| -> u8 {
                let needle = "shadow { on; softness ";
                let line = kdl
                    .lines()
                    .find(|l| l.contains(needle))
                    .expect("shadow line");
                let color_pos = line.find("color \"#000000").expect("shadow color hex");
                let hex = &line[color_pos + 14..color_pos + 16];
                u8::from_str_radix(hex, 16).expect("valid alpha hex")
            };
            let dark_a = extract_shadow_alpha(&dark_kdl);
            let light_a = extract_shadow_alpha(&light_kdl);
            assert!(
                light_a < dark_a && light_a <= 0x3e,
                "expected lighter calibrated shadow in Light mode ({light_a:#x}) vs Dark ({dark_a:#x}) for {}",
                preset.id
            );
        }
    }

    #[test]
    fn qt6ct_and_kdeglobals_use_fusion_and_papirus_across_all_18_presets() {
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                let expected_icon = if mode.is_dark() {
                    "Papirus-Dark"
                } else {
                    "Papirus-Light"
                };

                let kde = render_kdeglobals(&theme);
                assert!(
                    kde.contains("widgetStyle=Fusion\n"),
                    "kdeglobals missing widgetStyle=Fusion for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    kde.contains(&format!("Theme={expected_icon}\n")),
                    "kdeglobals missing Theme={expected_icon} for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    !kde.contains("widgetStyle=Breeze") && !kde.contains("Theme=breeze"),
                    "kdeglobals must not reference uninstalled Breeze for {} {:?}",
                    preset.id,
                    mode
                );

                let qt6ct = render_qt6ct_conf(&theme, Path::new("/tmp/niridesk.conf"));
                assert!(
                    qt6ct.contains("style=Fusion\n"),
                    "qt6ct.conf missing style=Fusion for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    qt6ct.contains(&format!("icon_theme={expected_icon}\n")),
                    "qt6ct.conf missing icon_theme={expected_icon} for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    !qt6ct.contains("style=Breeze") && !qt6ct.contains("icon_theme=breeze"),
                    "qt6ct.conf must not reference uninstalled Breeze for {} {:?}",
                    preset.id,
                    mode
                );
            }
        }
    }

    #[test]
    fn gtk_settings_ini_sync_updates_polarity_preserves_user_keys_and_cleans_breeze() {
        let seed = "[Settings]\ngtk-application-prefer-dark-theme=true\ngtk-cursor-theme-name=Bibata-Modern-Classic\ngtk-cursor-theme-size=24\ngtk-font-name=Adwaita Sans 10\ngtk-icon-theme-name=breeze-dark\ngtk-theme-name=Breeze-Dark\n";
        let light = crate::presets::default_preset().resolve(
            ColorMode::Light,
            EyeCareMode::Standard,
            false,
        );
        let dark =
            crate::presets::default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);

        let gtk3_light = sync_gtk_settings_ini(Some(seed), &light, GtkVersion::Gtk3);
        assert!(!gtk3_light.contains("gtk-application-prefer-dark-theme"));
        assert!(gtk3_light.contains("gtk-icon-theme-name=Papirus-Light\n"));
        assert!(gtk3_light.contains("gtk-theme-name=NiriDesk-Light\n"));
        assert!(gtk3_light.contains("gtk-cursor-theme-name=Bibata-Modern-Classic\n"));
        assert!(!gtk3_light.contains("Breeze"));

        let gtk3_dark = sync_gtk_settings_ini(Some(&gtk3_light), &dark, GtkVersion::Gtk3);
        assert!(!gtk3_dark.contains("gtk-application-prefer-dark-theme"));
        assert!(gtk3_dark.contains("gtk-icon-theme-name=Papirus-Dark\n"));
        assert!(gtk3_dark.contains("gtk-theme-name=NiriDesk-Dark\n"));
        assert!(gtk3_dark.contains("gtk-font-name=Adwaita Sans 10\n"));

        let gtk4_light = sync_gtk_settings_ini(Some(seed), &light, GtkVersion::Gtk4);
        assert!(!gtk4_light.contains("gtk-application-prefer-dark-theme"));
        assert!(gtk4_light.contains("gtk-icon-theme-name=Papirus-Light\n"));
        assert!(!gtk4_light.contains("Breeze-Dark"));
        assert!(gtk4_light.contains("gtk-cursor-theme-size=24\n"));
    }

    #[test]
    fn gnome_portal_settings_maps_dark_light_and_all_18_presets_to_valid_enums() {
        let valid_accents = [
            "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple", "slate",
        ];
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Standard, false);
                let s = resolve_gnome_portal_settings(&theme);
                assert_eq!(
                    s.color_scheme,
                    if mode.is_dark() {
                        "prefer-dark"
                    } else {
                        "prefer-light"
                    }
                );
                assert_eq!(
                    s.gtk_theme,
                    if mode.is_dark() {
                        "NiriDesk-Dark"
                    } else {
                        "NiriDesk-Light"
                    }
                );
                assert_eq!(
                    s.icon_theme,
                    if mode.is_dark() {
                        "Papirus-Dark"
                    } else {
                        "Papirus-Light"
                    }
                );
                assert!(
                    valid_accents.contains(&s.accent_color),
                    "invalid portal accent {} for {}",
                    s.accent_color,
                    preset.id
                );
                assert!(s.enable_animations);
            }
        }
        assert_eq!(
            map_accent_to_gnome_portal_name(Rgb::new(128, 128, 130)),
            "slate"
        );
    }
}
