//! Pure GTK3 and GTK 4.12 static flattened stylesheet generator driven by a contrast-verified
//! `ResolvedTheme`.
//!
//! Emits `generate_shell_gtk4_css` for `niridesk-shell` layer-shell surfaces and `niridesk-studio`
//! (compiling all semantic color tokens and OKLab mixes at generation time into concrete GTK 4.12
//! `#RRGGBB`/`rgba(...)` values with Pango `"tnum"` numerals), plus `GtkVersion`-scoped
//! application CSS (`generate_app_gtk_css`, named dark/light themes, and user overrides using
//! GTK 4.12 + Libadwaita 1.5 `@define-color` solid rules).
//! Does NOT own design tokens (`tokens.rs`), WCAG math (`contrast.rs`), or disk writes (`writers/`).
//! Invariant: emits zero Web-only properties and zero GTK 4.16+ syntax (`var(--*)`, `color-mix()`,
//! `:root`, `@media`).

use crate::contrast::Rgb;
use crate::css_flatten::flatten_niridesk_css;
use crate::tokens::ResolvedTheme;

/// Target GTK toolkit major version for cross-application `gtk.css` generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GtkVersion {
    Gtk3,
    Gtk4,
}

/// Compute polarity-aware `(error_hover, accent_active)` fills guaranteed to preserve foreground
/// readability across both Dark and Light presets.
pub(crate) fn compute_interactive_polarity_colors(theme: &ResolvedTheme) -> (Rgb, Rgb) {
    let r = &theme.roles;
    let error_hover_pole = if r.on_error.relative_luminance() > r.error.relative_luminance() {
        Rgb::BLACK
    } else {
        Rgb::WHITE
    };
    let error_hover = r.error.mix(error_hover_pole, 0.16).enforce_contrast(
        error_hover_pole,
        r.on_error,
        crate::contrast::WCAG_AA_NORMAL.min(r.error.contrast_ratio(r.on_error)),
    );
    let accent_active_pole = if r.on_accent.relative_luminance() > r.accent.relative_luminance() {
        Rgb::BLACK
    } else {
        Rgb::WHITE
    };
    let accent_active = r.accent.mix(accent_active_pole, 0.18).enforce_contrast(
        accent_active_pole,
        r.on_accent,
        crate::contrast::WCAG_AAA_NORMAL.min(r.accent.contrast_ratio(r.on_accent)),
    );
    (error_hover, accent_active)
}

/// Build the complete semantic CSS token substitution table for `theme`, shared across
/// `niridesk-design`, `niridesk-studio`, and `niridesk-capture` during GTK 4.12 static flattening.
pub fn niridesk_css_tokens(theme: &ResolvedTheme) -> Vec<(&'static str, String)> {
    let r = &theme.roles;
    let e = &theme.elevation;
    let island_bg = r.surface_card.to_rgba_css(e.rail_opacity);
    let border_subtle = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.09)"
    } else {
        "rgba(15, 23, 32, 0.11)"
    };
    let border_strong = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.16)"
    } else {
        "rgba(15, 23, 32, 0.20)"
    };
    let specular_top = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.14)"
    } else {
        "rgba(255, 255, 255, 0.86)"
    };
    let specular_bottom = if theme.mode.is_dark() {
        "rgba(0, 0, 0, 0.26)"
    } else {
        "rgba(15, 23, 32, 0.08)"
    };
    let glass_hover = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.09)"
    } else {
        "rgba(15, 23, 32, 0.06)"
    };
    let glass_press = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.14)"
    } else {
        "rgba(15, 23, 32, 0.11)"
    };
    let (error_hover, accent_active) = compute_interactive_polarity_colors(theme);
    let dark = theme.mode.is_dark();
    let warn_soft = format!(
        "rgba({}, {}, {}, {})",
        r.warning.r,
        r.warning.g,
        r.warning.b,
        if dark { "0.16" } else { "0.14" }
    );
    let err_soft = format!(
        "rgba({}, {}, {}, {})",
        r.error.r,
        r.error.g,
        r.error.b,
        if dark { "0.20" } else { "0.16" }
    );

    vec![
        ("--nd-sunken", r.surface_sunken.to_hex()),
        ("--nd-bg", r.background.to_hex()),
        ("--nd-surface-low", r.surface_low.to_hex()),
        ("--nd-surface-card", r.surface_card.to_hex()),
        ("--nd-surface-high", r.surface_high.to_hex()),
        ("--nd-surface-highest", r.surface_highest.to_hex()),
        ("--nd-ink", r.ink.to_hex()),
        ("--nd-ink-secondary", r.ink_secondary.to_hex()),
        ("--nd-ink-muted", r.ink_muted.to_hex()),
        ("--nd-accent", r.accent.to_hex()),
        ("--nd-accent-hover", r.accent_hover.to_hex()),
        ("--nd-accent-active", accent_active.to_hex()),
        ("--nd-on-accent", r.on_accent.to_hex()),
        ("--nd-accent-container", r.accent_container.to_hex()),
        ("--nd-on-accent-container", r.on_accent_container.to_hex()),
        ("--nd-secondary", r.secondary.to_hex()),
        ("--nd-on-secondary", r.on_secondary.to_hex()),
        ("--nd-secondary-container", r.secondary_container.to_hex()),
        (
            "--nd-on-secondary-container",
            r.on_secondary_container.to_hex(),
        ),
        ("--nd-success", r.success.to_hex()),
        ("--nd-on-success", r.on_success.to_hex()),
        ("--nd-warning", r.warning.to_hex()),
        ("--nd-warning-soft", warn_soft),
        ("--nd-on-warning", r.on_warning.to_hex()),
        ("--nd-error", r.error.to_hex()),
        ("--nd-error-soft", err_soft),
        ("--nd-danger", r.error.to_hex()),
        ("--nd-error-hover", error_hover.to_hex()),
        ("--nd-on-error", r.on_error.to_hex()),
        ("--nd-hairline", r.hairline.to_hex()),
        ("--nd-hairline-strong", r.hairline_strong.to_hex()),
        ("--nd-border-subtle", border_subtle.to_string()),
        ("--nd-border-strong", border_strong.to_string()),
        ("--nd-specular-top", specular_top.to_string()),
        ("--nd-specular-bottom", specular_bottom.to_string()),
        ("--nd-glass-hover", glass_hover.to_string()),
        ("--nd-glass-press", glass_press.to_string()),
        ("--nd-island-bg", island_bg),
    ]
}

/// Generate valid, warning-free GTK 4.12 static flattened CSS for the native NiriDesk Shell &
/// Studio surfaces (`Spatial Rail`, `Quick Control Deck`, `10-Domain Studio`, `Omni-Ray`, `AI Drawer`,
/// `Notification Center`, `OSD`, `Lock`, `Power`).
///
/// Flattens all semantic tokens and premultiplied OKLab mixes into concrete `#RRGGBB`/`rgba(...)`
/// values compatible with GTK `>= 4.12` (Ubuntu 24.04 / Debian 13 / Fedora / Arch), keeping Pango
/// OpenType tabular numerals (`font-feature-settings: "tnum"`) and zero Web-only properties.
pub fn generate_shell_gtk4_css(theme: &ResolvedTheme) -> String {
    let r = &theme.roles;
    let g = &theme.geometry;
    let e = &theme.elevation;

    let rail_bg = r.surface_low.to_rgba_css(e.rail_opacity);
    let island_bg = r.surface_card.to_rgba_css(e.rail_opacity);
    let deck_bg = r.surface_card.to_rgba_css(e.deck_opacity);
    let studio_bg = r.background.to_rgba_css(e.studio_opacity);
    let osd_bg = r.surface_highest.to_rgba_css(e.osd_opacity);
    let popover_bg = r.surface_highest.to_rgba_css(e.osd_opacity.max(0.92));
    let shadow_alpha = if theme.mode.is_dark() {
        e.shadow_alpha
    } else {
        (e.shadow_alpha * 0.44).clamp(0.10, 0.20)
    };
    let shadow_color = Rgb::BLACK.to_rgba_css(shadow_alpha);
    let scrim_bg = if theme.mode.is_dark() {
        "rgba(4, 7, 11, 0.62)"
    } else {
        "rgba(15, 23, 32, 0.34)"
    };
    let warn_tint = if theme.mode.is_dark() { 16 } else { 10 };

    let glass_sheen = if theme.mode.is_dark() {
        "linear-gradient(180deg, rgba(255, 255, 255, 0.075) 0%, rgba(255, 255, 255, 0.015) 38%, rgba(0, 0, 0, 0.05) 100%)"
    } else {
        "linear-gradient(180deg, rgba(255, 255, 255, 0.56) 0%, rgba(255, 255, 255, 0.14) 44%, rgba(15, 23, 32, 0.03) 100%)"
    };

    let floating_rim = if theme.mode.is_dark() {
        "inset 0 1px 0 rgba(255, 255, 255, 0.13), inset 0 -1px 0 rgba(0, 0, 0, 0.28)"
    } else {
        "inset 0 1px 0 rgba(255, 255, 255, 0.84), inset 0 -1px 0 rgba(15, 23, 32, 0.07)"
    };
    let island_rim = if theme.mode.is_dark() {
        "inset 0 1px 0 rgba(255, 255, 255, 0.15), inset 0 -1px 0 rgba(0, 0, 0, 0.30)"
    } else {
        "inset 0 1px 0 rgba(255, 255, 255, 0.88), inset 0 -1px 0 rgba(15, 23, 32, 0.08)"
    };
    let specular_card = if theme.mode.is_dark() {
        "0 2px 6px rgba(0, 0, 0, 0.22), inset 0 1px 0 rgba(255, 255, 255, 0.08)"
    } else {
        "0 2px 6px rgba(15, 23, 32, 0.06), inset 0 1px 0 rgba(255, 255, 255, 0.78)"
    };
    let specular_ctrl = if theme.mode.is_dark() {
        "0 1px 2px rgba(0, 0, 0, 0.18), inset 0 1px 0 rgba(255, 255, 255, 0.06)"
    } else {
        "0 1px 2px rgba(15, 23, 32, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.72)"
    };
    let popover_shadow = if theme.mode.is_dark() {
        "0 12px 32px rgba(0, 0, 0, 0.44), inset 0 1px 0 rgba(255, 255, 255, 0.12)"
    } else {
        "0 10px 28px rgba(15, 23, 32, 0.16), inset 0 1px 0 rgba(255, 255, 255, 0.84)"
    };
    let tooltip_shadow = if theme.mode.is_dark() {
        "0 6px 18px rgba(0, 0, 0, 0.42), inset 0 1px 0 rgba(255, 255, 255, 0.10)"
    } else {
        "0 6px 16px rgba(15, 23, 32, 0.14), inset 0 1px 0 rgba(255, 255, 255, 0.80)"
    };

    // Concentric corner-radius math: `R_inner = max(2, R_outer - padding)` so nested active pills
    // and tooltips follow the exact curvature of their enclosing floating glass island.
    let island_r = g.island_radius_px;
    let island_inner_r = island_r
        .saturating_sub(4)
        .max(g.control_radius_px.min(island_r))
        .max(3);
    let tooltip_r = g.control_radius_px.max(6);

    let spine_rule = if g.accent_spine_px > 0 {
        format!(
            "border-left: {}px solid var(--nd-accent);",
            g.accent_spine_px
        )
    } else {
        String::new()
    };
    let h_spine_rule = if g.accent_spine_px > 0 {
        format!(
            "border-bottom: {}px solid var(--nd-accent);",
            g.accent_spine_px.min(2)
        )
    } else {
        String::new()
    };

    let tnum_rule = if theme.tabular_numerals {
        "font-feature-settings: \"tnum\" 1;"
    } else {
        "font-feature-settings: normal;"
    };

    let motion_fast = if theme.reduced_motion {
        "transition: none;"
    } else {
        "transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease, box-shadow 160ms cubic-bezier(0.22, 1, 0.36, 1), transform 130ms cubic-bezier(0.22, 1, 0.36, 1), opacity 140ms ease;"
    };
    let record_pulse_anim = if theme.reduced_motion {
        "animation: none;"
    } else {
        "animation: nd-record-pulse 1800ms ease-in-out infinite;"
    };
    let press_transform = if theme.reduced_motion {
        ""
    } else {
        "transform: scale(0.96);"
    };

    let headline_px = (theme.base_size_px * 1.48).round();
    let title_px = (theme.base_size_px * 1.11).round();
    let caption_px = (theme.base_size_px * 0.88).max(11.5).round();
    let overline_px = (theme.base_size_px * 0.81).max(10.5).round();
    let telem_sub_px = (theme.base_size_px * 0.72).max(10.0).round();
    let telem_num_px = (theme.base_size_px * 0.86).max(12.0).round();
    let telem_val_px = (theme.base_size_px * 0.74).max(10.0).round();

    let raw = format!(
        r#"/* Generated by niridesk-design (GTK 4.12 flattened) · {preset} ({mode}, {eye_care}) */

window.nd-layer-transparent {{
  background-color: transparent;
  color: var(--nd-ink);
  font-family: "{sans}", "{cjk}", sans-serif;
  font-size: {base_px}px;
  font-weight: {body_weight};
}}

.nd-tabular,
.nd-clock,
.nd-telemetry-value,
.nd-workspace-index {{
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
}}

@keyframes nd-record-pulse {{
  0% {{
    opacity: 1.0;
    box-shadow: 0 0 0 0 color-mix(in oklab, var(--nd-error) 46%, transparent);
  }}
  55% {{
    opacity: 0.78;
    box-shadow: 0 0 0 4px color-mix(in oklab, var(--nd-error) 0%, transparent);
  }}
  100% {{
    opacity: 1.0;
    box-shadow: 0 0 0 0 color-mix(in oklab, var(--nd-error) 0%, transparent);
  }}
}}

/* Spatial Glass v2 Floating Multi-Island Rail (Default) & Classic Unified Edge Spine */
.nd-rail {{
  background-color: {rail_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border-right: {border_w}px solid var(--nd-border-strong);
  border-radius: {rail_r}px;
  box-shadow: {island_rim};
  min-width: {rail_w}px;
  padding: 8px 4px;
}}

.nd-rail.edge-left {{
  border-right: {border_w}px solid var(--nd-border-strong);
  border-left: none;
  border-top: none;
  border-bottom: none;
  min-width: {rail_w}px;
  min-height: 0px;
  padding: 8px 4px;
}}

.nd-rail.edge-right {{
  border-left: {border_w}px solid var(--nd-border-strong);
  border-right: none;
  border-top: none;
  border-bottom: none;
  min-width: {rail_w}px;
  min-height: 0px;
  padding: 8px 4px;
}}

.nd-rail.edge-top {{
  border-bottom: {border_w}px solid var(--nd-border-strong);
  border-right: none;
  border-left: none;
  border-top: none;
  min-height: 44px;
  min-width: 0px;
  padding: 4px 10px;
}}

.nd-rail.edge-bottom {{
  border-top: {border_w}px solid var(--nd-border-strong);
  border-right: none;
  border-left: none;
  border-bottom: none;
  min-height: 44px;
  min-width: 0px;
  padding: 4px 10px;
}}

/* Independent Liquid-Glass Floating Islands (`niridesk-rail`, `-apps`, `-center`, `-telemetry`, `-end`) */
.nd-rail-island {{
  background-color: {island_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {island_r}px;
  box-shadow: {island_rim};
  padding: 6px 4px;
  {motion_fast}
}}

.nd-rail-island.edge-left,
.nd-rail-island.edge-right {{
  min-width: {rail_w}px;
  min-height: 0px;
  padding: 6px 4px;
}}

.nd-rail-island.edge-top,
.nd-rail-island.edge-bottom {{
  min-height: 44px;
  min-width: 0px;
  padding: 4px 8px;
}}

.nd-rail-island-center {{
  padding: 7px 4px;
}}

.nd-rail-island-center.edge-top,
.nd-rail-island-center.edge-bottom {{
  padding: 4px 11px;
}}

/* Zero Double-Boxing: inside independent floating islands, inner grouping pods stay frameless */
.nd-rail-island .nd-telemetry-pod,
.nd-rail-island .nd-tray-pod,
.nd-rail-island .nd-controls-pod,
.nd-rail-island .nd-actions-pod,
.nd-rail-island .nd-rail-capsule {{
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 0;
}}

.nd-rail-island .nd-rail-workspace,
.nd-rail-island .nd-app-dock-btn,
.nd-rail-island button.nd-app-dock-btn,
.nd-rail-island button.nd-icon-btn,
.nd-rail-island button.nd-tray-btn,
.nd-rail-island button.nd-telemetry-cell {{
  border-radius: {island_inner_r}px;
}}

.nd-rail-island .nd-clock-hour {{
  font-size: {title_px}px;
  font-weight: 800;
  color: var(--nd-ink);
}}

.nd-rail-island .nd-clock-minute {{
  font-size: {title_px}px;
  font-weight: 700;
  color: var(--nd-accent);
}}

.nd-rail-workspace {{
  background-color: transparent;
  color: var(--nd-ink-muted);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 28px;
  padding: 3px 0;
  font-weight: 600;
  {motion_fast}
}}

.nd-rail-workspace.empty {{
  min-height: 20px;
  padding: 2px 0;
  opacity: 0.62;
}}

.nd-rail-workspace.empty:hover {{
  opacity: 1.0;
}}

.nd-rail-island.edge-top .nd-rail-workspace.empty,
.nd-rail-island.edge-bottom .nd-rail-workspace.empty,
.nd-rail.edge-top .nd-rail-workspace.empty,
.nd-rail.edge-bottom .nd-rail-workspace.empty {{
  min-width: 22px;
  min-height: 28px;
  padding: 0 3px;
}}

.nd-ws-dot {{
  background-color: var(--nd-ink-muted);
  border-radius: 999px;
  min-width: 6px;
  min-height: 6px;
  opacity: 0.72;
  {motion_fast}
}}

.nd-rail-workspace:hover .nd-ws-dot {{
  background-color: var(--nd-accent);
  min-width: 8px;
  min-height: 8px;
  opacity: 1.0;
}}

.nd-rail-workspace:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
  border-color: var(--nd-border-subtle);
}}

.nd-rail-workspace.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {spine_rule}
  box-shadow: {specular_ctrl};
  font-weight: 700;
}}

.nd-rail.edge-top .nd-rail-workspace.active,
.nd-rail.edge-bottom .nd-rail-workspace.active,
.nd-rail-island.edge-top .nd-rail-workspace.active,
.nd-rail-island.edge-bottom .nd-rail-workspace.active {{
  border-left: {border_w}px solid var(--nd-accent);
  {h_spine_rule}
}}

/* Native SNI System Tray Pod, Running Applications Bar & Screen Recording Pill */
.nd-tray-pod {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 3px;
}}

.nd-tray-btn,
button.nd-tray-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 28px;
  min-height: 28px;
  padding: 4px;
  {motion_fast}
}}

.nd-tray-btn:hover,
button.nd-tray-btn:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
  border-color: var(--nd-border-strong);
}}

.nd-tray-btn.attention,
button.nd-tray-btn.attention {{
  border-color: var(--nd-secondary);
  color: var(--nd-secondary);
}}

.nd-app-dock-btn,
button.nd-app-dock-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 34px;
  padding: 4px;
  {motion_fast}
}}

.nd-app-dock-btn:hover,
button.nd-app-dock-btn:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
  border-color: var(--nd-border-subtle);
}}

.nd-app-dock-btn.focused,
button.nd-app-dock-btn.focused {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {spine_rule}
  box-shadow: {specular_ctrl};
}}

.nd-rail.edge-top .nd-app-dock-btn.focused,
.nd-rail.edge-bottom .nd-app-dock-btn.focused,
.nd-rail-island.edge-top .nd-app-dock-btn.focused,
.nd-rail-island.edge-bottom .nd-app-dock-btn.focused {{
  border-left: {border_w}px solid var(--nd-accent);
  {h_spine_rule}
}}

.nd-record-pill,
button.nd-record-pill {{
  background-image: none;
  background-color: var(--nd-secondary-container);
  color: var(--nd-on-secondary-container);
  border: {border_w}px solid var(--nd-error);
  border-radius: {pill_r}px;
  padding: 3px 8px;
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
  {tnum_rule}
  {motion_fast}
}}

.nd-record-pill:hover,
button.nd-record-pill:hover,
.nd-record-pill.pulsing,
button.nd-record-pill.pulsing {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
  {record_pulse_anim}
}}

/* Edge-Anchored Quick Control Deck, Dynamic Island, AI Drawer & Flyouts */
.nd-quick-deck,
.nd-notification-drawer,
.nd-omniray,
.nd-ai-drawer,
.nd-dynamic-island,
.nd-tray-menu-card {{
  background-color: {deck_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {deck_r}px;
  box-shadow: {floating_rim};
  padding: {gap}px;
}}

.nd-tray-menu-card {{
  padding: 6px;
  min-width: 184px;
}}

.nd-dynamic-island {{
  padding: 12px 14px;
}}

.nd-island-art {{
  background-color: var(--nd-sunken);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
}}

.nd-island-title {{
  font-size: {title_px}px;
  font-weight: 700;
  color: var(--nd-ink);
}}

.nd-island-status-dot {{
  min-width: 6px;
  min-height: 6px;
  border-radius: 999px;
  background-color: var(--nd-ink-muted);
}}

.nd-island-status-dot.playing {{
  background-color: var(--nd-accent);
}}

button.nd-island-transport-btn {{
  background-color: transparent;
  color: var(--nd-ink);
  border: {border_w}px solid transparent;
  border-radius: {pill_r}px;
  min-height: 30px;
  min-width: 34px;
  padding: 4px 10px;
  {motion_fast}
}}

button.nd-island-transport-btn:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-border-subtle);
}}

button.nd-island-transport-btn:active {{
  background-color: var(--nd-glass-press);
}}

button.nd-island-transport-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

button.nd-island-transport-btn:disabled {{
  opacity: 0.42;
}}

button.nd-island-play-btn {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border: none;
  border-radius: {pill_r}px;
  min-width: 44px;
  min-height: 34px;
  padding: 4px 14px;
  {motion_fast}
}}

button.nd-island-play-btn:hover {{
  background-color: var(--nd-accent-hover);
}}

button.nd-island-play-btn:active {{
  background-color: var(--nd-accent-active);
}}

button.nd-island-play-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
}}

button.nd-island-play-btn:disabled {{
  opacity: 0.42;
}}

.nd-island-seek-lbl {{
  font-size: {caption_px}px;
  font-weight: 600;
}}

scale.nd-island-scrubber trough {{
  min-height: 4px;
}}

scale.nd-island-scrubber slider {{
  min-width: 12px;
  min-height: 12px;
  margin: -4px;
}}

button.nd-rail-media-pill {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  padding: 2px 8px;
  {motion_fast}
}}

button.nd-rail-media-pill:hover,
button.nd-rail-media-pill.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

.nd-ai-bubble {{
  background-color: transparent;
  color: var(--nd-ink);
  border: none;
  border-radius: {card_r}px;
  box-shadow: none;
  padding: 4px 2px;
  {motion_fast}
}}

.nd-ai-bubble.user {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border: {border_w}px solid var(--nd-border-subtle);
  padding: 8px 12px;
}}

.nd-ai-status-strip {{
  background-color: transparent;
  border-bottom: {border_w}px solid var(--nd-border-subtle);
  padding: 2px 2px 6px 2px;
}}

.nd-ai-drawer button.nd-icon-btn {{
  min-width: 18px;
  min-height: 18px;
  padding: 4px;
}}

.nd-ai-drawer button.nd-action-btn,
.nd-ai-drawer button.nd-chip {{
  min-height: 18px;
  padding: 4px 8px;
  font-size: {caption_px}px;
}}

.nd-ai-drawer textview.nd-omniray-entry {{
  padding: 0px;
  min-height: 0px;
}}

.nd-ai-drawer .nd-code-preview {{
  font-size: 12px;
  padding: 8px 10px;
}}

.nd-bento-card {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {specular_card};
  padding: 12px;
  {motion_fast}
}}

.nd-bento-card:hover {{
  border-color: var(--nd-border-strong);
}}

/* 10-Domain Spatial Studio */
window.nd-studio-window {{
  background-color: {studio_bg};
  color: var(--nd-ink);
  font-family: "{sans}", "{cjk}", sans-serif;
  font-size: {base_px}px;
}}

.nd-headline {{
  font-family: "{display}", "{cjk}", sans-serif;
  font-size: {headline_px}px;
  font-weight: {headline_weight};
  color: var(--nd-ink);
}}

.nd-section-title {{
  font-size: {title_px}px;
  font-weight: 600;
  color: var(--nd-ink);
}}

.nd-overline {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
  letter-spacing: {tracking}px;
  color: var(--nd-ink-muted);
}}

.nd-caption {{
  font-size: {caption_px}px;
  color: var(--nd-ink-secondary);
}}

.nd-caption.error {{
  color: var(--nd-error);
}}

.nd-caption.success {{
  color: var(--nd-success);
}}

/* Tactile Sliders & Performance Mode Pills */
.nd-tactile-slider trough,
scale.nd-tactile-slider trough {{
  background-color: var(--nd-sunken);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-height: 4px;
}}

.nd-tactile-slider highlight,
scale.nd-tactile-slider highlight {{
  background-color: var(--nd-accent);
  border-radius: {pill_r}px;
  min-height: 4px;
}}

.nd-tactile-slider slider,
scale.nd-tactile-slider slider {{
  background-color: var(--nd-ink);
  border: 2px solid var(--nd-accent);
  border-radius: {pill_r}px;
  box-shadow: 0 1px 4px rgba(0, 0, 0, 0.26);
  min-width: 14px;
  min-height: 14px;
  margin: -5px 0;
  {motion_fast}
}}

.nd-tactile-slider:hover slider,
scale.nd-tactile-slider:hover slider {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent-hover);
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 26%, transparent);
}}

.nd-tactile-slider:active slider,
scale.nd-tactile-slider:active slider {{
  background-color: var(--nd-accent);
  {press_transform}
}}

.nd-perf-pill {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 6px 10px;
  font-weight: 600;
  {motion_fast}
}}

button.nd-perf-pill:hover {{
  background-color: var(--nd-surface-high);
  border-color: var(--nd-accent);
}}

.nd-perf-pill.eco {{
  border-color: var(--nd-success);
  color: var(--nd-success);
}}

.nd-perf-pill.balanced {{
  border-color: var(--nd-accent);
  color: var(--nd-accent);
}}

.nd-perf-pill.performance {{
  border-color: var(--nd-warning);
  color: var(--nd-warning);
}}

.nd-perf-pill.gaming {{
  border-color: var(--nd-secondary);
  color: var(--nd-secondary);
}}

/* Omni-Ray Launcher / Clipboard / Switcher */
.nd-omniray-entry {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  caret-color: var(--nd-accent);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 8px 12px;
  min-height: 38px;
}}

.nd-omniray-entry:focus-within {{
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-omniray-row {{
  background-color: transparent;
  color: var(--nd-ink);
  border-radius: {ctrl_r}px;
  padding: 8px 10px;
  {motion_fast}
}}

.nd-omniray-row:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

.nd-omniray-row:selected,
.nd-omniray-row.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  {spine_rule}
}}

/* Non-Focus-Stealing Micro-OSD, Toast, Lock, Power & Optical Popovers / Tooltips */
.nd-osd-pill {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  {spine_rule}
  border-radius: {card_r}px;
  box-shadow: {floating_rim};
  padding: 9px 15px;
}}

.nd-toast {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  {spine_rule}
  border-radius: {card_r}px;
  box-shadow: 0 8px 24px 0 {shadow_color}, {floating_rim};
  padding: 10px 14px;
}}

.nd-toast-title {{
  font-weight: 700;
  color: var(--nd-ink);
}}

.nd-swatch-fg-light {{
  color: #ffffff;
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.35);
}}

.nd-swatch-fg-dark {{
  color: #0f141c;
  text-shadow: 0 1px 2px rgba(255, 255, 255, 0.30);
}}

.nd-lock-card,
.nd-power-overlay {{
  background-color: {popover_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {win_r}px;
  box-shadow: 0 {sh_y}px {sh_blur}px {sh_spread}px {shadow_color}, {floating_rim};
  padding: 24px;
}}

/* Style ONLY `popover > contents` (never outer `popover` + `contents` together) to avoid double borders/padding */
popover,
popover.background {{
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 0;
}}

popover > contents {{
  background-color: {popover_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  box-shadow: {popover_shadow};
  padding: 6px;
}}

popover > arrow {{
  background-color: {popover_bg};
  border: 1px solid var(--nd-border-strong);
}}

tooltip,
tooltip.background {{
  background-color: {popover_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {tooltip_r}px;
  box-shadow: {tooltip_shadow};
  padding: 5px 9px;
  opacity: 1;
}}

/* Cohesive Native GTK4 Stock Controls (Switches, Inputs, Dropdowns, Scrollbars, Separators, Toasts)
 * NOTE: GTK CSS `min-width`/`min-height` constrain the content box (excluding padding & border).
 * Outer height = min-height + 2*padding_v + 2*border -> 40x22 switch, 32px entry/dropdown. */
switch {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-width: 34px;
  min-height: 16px;
  padding: 2px;
  {motion_fast}
}}

switch:hover {{
  border-color: var(--nd-accent);
}}

switch:checked {{
  background-color: var(--nd-accent);
  border-color: var(--nd-accent);
}}

switch > slider {{
  background-color: var(--nd-ink);
  border-radius: {pill_r}px;
  min-width: 16px;
  min-height: 16px;
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.28);
  {motion_fast}
}}

switch:checked > slider {{
  background-color: var(--nd-on-accent);
}}

switch:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
}}

entry,
searchentry,
spinbutton {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  caret-color: var(--nd-accent);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px 10px;
  min-height: 22px;
  {motion_fast}
}}

entry:hover,
searchentry:hover,
spinbutton:hover {{
  border-color: var(--nd-border-strong);
}}

entry:focus-within,
searchentry:focus-within,
spinbutton:focus-within {{
  border-color: var(--nd-accent);
  outline: 2px solid color-mix(in oklab, var(--nd-accent) 55%, transparent);
  outline-offset: -1px;
}}

dropdown > button {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  box-shadow: {specular_ctrl};
  padding: 4px 10px;
  min-height: 22px;
  {motion_fast}
}}

dropdown > button:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

dropdown > button:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

checkbutton > check {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {badge_r}px;
  min-width: 16px;
  min-height: 16px;
  {motion_fast}
}}

checkbutton:checked > check {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
}}

separator {{
  background-color: var(--nd-border-subtle);
  min-height: 1px;
  min-width: 1px;
}}

scrollbar {{
  background-color: transparent;
  border: none;
}}

scrollbar > range > trough {{
  background-color: transparent;
  margin: 2px;
}}

scrollbar > range > trough > slider {{
  background-color: var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-width: 5px;
  min-height: 28px;
  {motion_fast}
}}

scrollbar.horizontal > range > trough > slider {{
  min-width: 28px;
  min-height: 5px;
}}

scrollbar > range > trough > slider:hover {{
  background-color: var(--nd-accent);
}}

toast {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  box-shadow: {popover_shadow};
}}

/* Extended Spatial Shell Widget Classes (GTK 4.24.2 Zero-Warning Verified) */
.nd-rail-workspace.occupied {{
  color: var(--nd-ink-secondary);
}}

.nd-rail-workspace.urgent {{
  border-color: var(--nd-error);
  color: var(--nd-error);
}}

.nd-rail-workspace.disconnected,
.nd-app-dock-btn.disconnected,
button.nd-app-dock-btn.disconnected {{
  opacity: 0.48;
}}

.dim {{
  opacity: 0.52;
}}

.nd-badge-warn {{
  border-color: var(--nd-warning);
  color: var(--nd-warning);
}}

.nd-column-pip {{
  background-color: var(--nd-ink-muted);
  border-radius: 2px;
  min-width: 4px;
  min-height: 4px;
  opacity: 0.55;
  {motion_fast}
}}

.nd-column-pip.active {{
  background-color: var(--nd-accent);
  min-width: 10px;
  min-height: 4px;
  opacity: 1;
}}

button.nd-icon-btn,
button.nd-action-btn,
button.nd-chip {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  padding: 6px;
  min-width: 28px;
  min-height: 28px;
  {motion_fast}
}}

button.nd-action-btn,
button.nd-chip {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border-color: var(--nd-border-subtle);
  box-shadow: {specular_ctrl};
  padding: 6px 10px;
}}

button.nd-icon-btn:hover,
button.nd-action-btn:hover,
button.nd-chip:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
  border-color: var(--nd-border-strong);
}}

button.nd-icon-btn.active,
button.nd-action-btn.active,
button.nd-chip.active,
.nd-bento-card.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-icon-btn.active:hover,
button.nd-action-btn.active:hover,
button.nd-chip.active:hover {{
  background-color: color-mix(in oklab, var(--nd-accent-container) 86%, var(--nd-accent));
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent-hover);
}}

button.nd-action-btn.primary {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-action-btn.primary:hover {{
  background-color: var(--nd-accent-hover);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent-hover);
}}

button.nd-action-btn.destructive {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
  font-weight: 700;
}}

button.nd-action-btn.destructive:hover {{
  background-color: var(--nd-error-hover);
  color: var(--nd-on-error);
  border-color: var(--nd-error-hover);
}}

button.nd-icon-btn.destructive {{
  color: var(--nd-error);
  border-color: var(--nd-error);
}}

button.nd-icon-btn.destructive:hover {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
}}

button.nd-menu-row {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  min-height: 28px;
  {motion_fast}
}}

.nd-tray-menu-list button.nd-menu-row {{
  padding: 3px 10px;
  min-height: 22px;
}}

.nd-tray-menu-list separator {{
  min-height: 1px;
  margin: 3px 4px;
  background-color: var(--nd-border-subtle);
}}

button.nd-menu-row:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.nd-icon-btn:active,
button.nd-action-btn:active,
button.nd-chip:active,
button.nd-perf-pill:active,
button.nd-bento-card:active,
.nd-bento-card:active,
button.nd-telemetry-cell:active,
.nd-rail-workspace:active,
button.nd-rail-workspace:active,
.nd-app-dock-btn:active,
button.nd-app-dock-btn:active,
button.nd-tray-btn:active,
button.nd-menu-row:active {{
  background-color: var(--nd-glass-press);
  {press_transform}
}}

button.nd-action-btn.primary:active,
button.nd-action-btn.active:active,
button.nd-chip.active:active {{
  background-color: var(--nd-accent-active);
  color: var(--nd-on-accent);
}}

button.nd-action-btn.destructive:active,
button.nd-icon-btn.destructive:active {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
}}

button.nd-icon-btn:focus-visible,
button.nd-action-btn:focus-visible,
button.nd-chip:focus-visible,
button.nd-perf-pill:focus-visible,
button.nd-bento-card:focus-visible,
.nd-bento-card:focus-visible,
button.nd-telemetry-cell:focus-visible,
.nd-rail-workspace:focus-visible,
button.nd-rail-workspace:focus-visible,
.nd-app-dock-btn:focus-visible,
button.nd-app-dock-btn:focus-visible,
button.nd-tray-btn:focus-visible,
button.nd-menu-row:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-tactile-slider:focus-visible slider,
scale.nd-tactile-slider:focus-visible slider {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
}}

button.nd-icon-btn:disabled,
button.nd-action-btn:disabled,
button.nd-chip:disabled,
button.nd-perf-pill:disabled,
button.nd-menu-row:disabled,
scale.nd-tactile-slider:disabled {{
  opacity: 0.45;
}}

.nd-rail-capsule {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 4px 2px;
}}

.nd-rail.edge-top .nd-rail-capsule,
.nd-rail.edge-bottom .nd-rail-capsule {{
  padding: 2px 6px;
}}

/* Redesigned Spatial Rail Architectural Dividers & Grouped Pods */
.nd-rail-divider {{
  background-color: var(--nd-border-strong);
  min-width: 20px;
  min-height: 1px;
  margin: 2px 0;
  opacity: 0.72;
}}

.nd-rail.edge-top .nd-rail-divider,
.nd-rail.edge-bottom .nd-rail-divider,
.nd-rail-island.edge-top .nd-rail-divider,
.nd-rail-island.edge-bottom .nd-rail-divider {{
  min-width: 1px;
  min-height: 18px;
  margin: 0 2px;
}}

.nd-telemetry-pod {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 3px 2px;
}}

.nd-rail.edge-top .nd-telemetry-pod,
.nd-rail.edge-bottom .nd-telemetry-pod {{
  padding: 2px 4px;
}}

button.nd-telemetry-cell {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 28px;
  padding: 3px 2px;
  {motion_fast}
}}

.nd-rail.edge-top button.nd-telemetry-cell,
.nd-rail.edge-bottom button.nd-telemetry-cell,
.nd-rail-island.edge-top button.nd-telemetry-cell,
.nd-rail-island.edge-bottom button.nd-telemetry-cell {{
  min-width: 0px;
  min-height: 26px;
  padding: 2px 7px;
}}

button.nd-telemetry-cell:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-border-strong);
}}

button.nd-telemetry-cell.alt-mode {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-telemetry-cell.warn {{
  border-color: var(--nd-warning);
}}

button.nd-telemetry-cell.warn .nd-telemetry-val {{
  color: var(--nd-warning);
}}

button.nd-telemetry-cell.hot {{
  border-color: var(--nd-error);
}}

button.nd-telemetry-cell.hot .nd-telemetry-val {{
  color: var(--nd-error);
}}

.nd-rail.edge-top button.nd-telemetry-monitor,
.nd-rail.edge-bottom button.nd-telemetry-monitor,
.nd-rail-island.edge-top button.nd-telemetry-monitor,
.nd-rail-island.edge-bottom button.nd-telemetry-monitor {{
  min-height: 30px;
  padding: 1px 4px;
}}

.nd-rail.edge-left button.nd-telemetry-monitor,
.nd-rail.edge-right button.nd-telemetry-monitor,
.nd-rail-island.edge-left button.nd-telemetry-monitor,
.nd-rail-island.edge-right button.nd-telemetry-monitor {{
  padding: 4px 2px;
}}

button.nd-telemetry-monitor.sev-warn {{
  background-color: var(--nd-warning-soft);
}}

button.nd-telemetry-monitor.sev-hot {{
  background-color: var(--nd-error-soft);
}}

.nd-telemetry-num {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_num_px}px;
  font-weight: 700;
  color: var(--nd-ink);
  {tnum_rule}
}}

.nd-telemetry-num.idle {{
  color: var(--nd-ink-muted);
}}

.nd-telemetry-num.sev-warn {{
  color: var(--nd-warning);
}}

.nd-telemetry-num.sev-hot {{
  color: var(--nd-error);
}}

.nd-telemetry-sub {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_sub_px}px;
  font-weight: 700;
  color: var(--nd-ink-muted);
  {tnum_rule}
}}

.nd-telemetry-sub.nominal {{
  color: var(--nd-ink-secondary);
}}

.nd-telemetry-sub.sev-warn {{
  color: var(--nd-warning);
}}

.nd-telemetry-sub.sev-hot {{
  color: var(--nd-error);
}}

.nd-telemetry-arrow {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_sub_px}px;
  font-weight: 700;
  color: var(--nd-ink-muted);
}}

.nd-telemetry-arrow.active {{
  color: var(--nd-accent);
}}

.nd-telemetry-val {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_val_px}px;
  font-weight: 700;
  color: var(--nd-ink);
  {tnum_rule}
}}

.nd-controls-pod,
.nd-actions-pod {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  padding: 3px 2px;
}}

.nd-rail.edge-top .nd-controls-pod,
.nd-rail.edge-bottom .nd-controls-pod,
.nd-rail.edge-top .nd-actions-pod,
.nd-rail.edge-bottom .nd-actions-pod {{
  padding: 2px 4px;
}}

.nd-controls-pod button.nd-icon-btn,
.nd-actions-pod button.nd-icon-btn {{
  min-width: 28px;
  min-height: 28px;
  padding: 3px;
}}

.nd-badge-unread {{
  background-color: var(--nd-secondary);
  color: var(--nd-on-secondary);
  border-radius: {pill_r}px;
  padding: 1px 5px;
  font-size: {overline_px}px;
  font-weight: 700;
}}

.nd-keycap {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-strong);
  border-radius: {badge_r}px;
  padding: 2px 6px;
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
}}

.nd-preview-pane {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  padding: 12px;
}}

.nd-code-preview {{
  background-color: var(--nd-bg);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 10px;
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
}}

.nd-notif-card {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  padding: 10px 12px;
  {motion_fast}
}}

.nd-notif-card:hover {{
  border-color: var(--nd-border-strong);
  background-color: var(--nd-surface-highest);
}}

.nd-notif-card.selected,
.nd-notif-stack-wrap.selected > .nd-notif-card {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {spine_rule}
}}

.nd-notif-card.critical,
.nd-toast.critical {{
  border-color: var(--nd-error);
  border-left: 3px solid var(--nd-error);
}}

.nd-notif-count-pill {{
  background-color: var(--nd-accent-container);
  color: var(--nd-accent);
  border-radius: 999px;
  padding: 1px 7px;
  font-size: 10.5px;
  font-weight: 700;
}}

.nd-notif-count-pill.has-unread {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
}}

.nd-stack-peek-1 {{
  min-height: 5px;
  background-color: var(--nd-surface-high);
  opacity: 0.72;
  border: {border_w}px solid var(--nd-border-subtle);
  border-top: none;
  border-radius: 0 0 {ctrl_r}px {ctrl_r}px;
}}

.nd-stack-peek-2 {{
  min-height: 4px;
  background-color: var(--nd-surface-high);
  opacity: 0.46;
  border: {border_w}px solid var(--nd-border-subtle);
  border-top: none;
  border-radius: 0 0 {ctrl_r}px {ctrl_r}px;
}}

.nd-notif-member {{
  border-left: 2px solid var(--nd-accent);
}}

.nd-rail-tooltip-pill {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {tooltip_r}px;
  min-height: 26px;
  padding: 6px 10px;
  box-shadow: {tooltip_shadow};
}}

.nd-rail-tooltip-primary {{
  color: var(--nd-ink);
  font-size: 10pt;
  font-weight: 600;
}}

.nd-rail-tooltip-tech-id {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: 9pt;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nd-sunken);
  color: var(--nd-ink-muted);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {badge_r}px;
  padding: 1px 6px;
}}

.nd-rail-tooltip-secondary {{
  color: var(--nd-ink-muted);
  font-size: 9pt;
  font-weight: 500;
  font-feature-settings: "tnum" 1, "zero" 1;
}}

.nd-cal-selected-hdr {{
  padding: 2px 2px 4px 2px;
}}

.nd-cal-selected-date {{
  font-size: 14px;
  font-weight: 700;
  color: var(--nd-ink);
}}

.nd-cal-chip {{
  border-radius: 999px;
  padding: 1px 7px;
  font-size: 10px;
  font-weight: 600;
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink-muted);
}}

.nd-cal-chip.accent {{
  background-color: var(--nd-accent-container);
  color: var(--nd-accent);
}}

.nd-cal-chip.festival {{
  background-color: var(--nd-secondary-container);
  color: var(--nd-error);
}}

.nd-cal-chip.solar-term {{
  background-color: var(--nd-accent-container);
  color: var(--nd-secondary);
}}

button.nd-calendar-cell {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: 1px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 44px;
  min-height: 40px;
  padding: 2px 1px;
  {motion_fast}
}}

button.nd-calendar-cell:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.nd-calendar-cell:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-calendar-cell.muted {{
  color: var(--nd-ink-muted);
  opacity: 0.36;
}}

button.nd-calendar-cell.selected {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
}}

button.nd-calendar-cell.today {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-calendar-cell.today.selected {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
}}

.nd-cal-day-num {{
  font-size: 13px;
  font-weight: 600;
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
}}

.nd-cal-day-num.weekend {{
  color: var(--nd-secondary);
}}

button.nd-calendar-cell.today .nd-cal-day-num {{
  color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-calendar-cell.selected .nd-cal-day-num,
button.nd-calendar-cell.selected .nd-cal-lunar {{
  color: var(--nd-on-accent);
  opacity: 0.96;
}}

.nd-cal-lunar {{
  font-size: 9.5px;
  color: var(--nd-ink-muted);
  opacity: 0.78;
}}

.nd-cal-lunar.festival {{
  color: var(--nd-error);
  font-weight: 600;
  opacity: 0.95;
}}

.nd-cal-lunar.solar-term {{
  color: var(--nd-secondary);
  font-weight: 600;
  opacity: 0.95;
}}

.nd-cal-dot {{
  min-width: 4px;
  min-height: 4px;
  border-radius: 999px;
  margin-top: 1px;
}}

.nd-cal-dot.pending {{
  background-color: var(--nd-accent);
}}

.nd-cal-dot.done {{
  border: 1px solid var(--nd-ink-muted);
}}

button.nd-calendar-cell.selected .nd-cal-dot.pending {{
  background-color: var(--nd-on-accent);
}}

.nd-cal-reminder-entry {{
  min-height: 30px;
  padding: 2px 8px;
  border-radius: {ctrl_r}px;
}}

.nd-cal-reminder-row {{
  min-height: 26px;
  padding: 2px 4px;
  border-radius: {ctrl_r}px;
}}

.nd-cal-reminder-row:hover {{
  background-color: var(--nd-surface-high);
}}

.nd-cal-reminder-row.done {{
  opacity: 0.56;
}}

.nd-cal-reminder-row label.done {{
  text-decoration: line-through;
}}

.nd-power-scrim {{
  background-color: {scrim_bg};
}}

button.nd-power-card {{
  background-image: none;
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  min-width: 112px;
  min-height: 128px;
  padding: 12px 8px;
  {motion_fast}
}}

button.nd-power-card:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-power-card:hover,
button.nd-power-card.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-power-card.confirming {{
  background-color: var(--nd-secondary-container);
  color: var(--nd-on-secondary-container);
  border-color: var(--nd-error);
}}

button.nd-power-card.confirming.nd-action-danger {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
}}

.nd-caps-banner {{
  background-color: color-mix(in oklab, var(--nd-warning) {warn_tint}%, var(--nd-sunken));
  color: var(--nd-warning);
  border: 1px solid var(--nd-warning);
  border-radius: {pill_r}px;
  padding: 3px 10px;
  font-weight: 700;
}}

.nd-osd-pill.overamp {{
  border-color: var(--nd-warning);
  border-left-color: var(--nd-warning);
}}

.nd-osd-pill.muted {{
  border-color: var(--nd-border-subtle);
  color: var(--nd-ink-muted);
}}

levelbar.nd-osd-level trough {{
  background-color: var(--nd-sunken);
  border-radius: {pill_r}px;
  min-height: 6px;
  min-width: 120px;
}}

levelbar.nd-osd-level block.filled {{
  background-color: var(--nd-accent);
  border-radius: {pill_r}px;
}}

levelbar.nd-osd-level.overamp block.filled {{
  background-color: var(--nd-warning);
}}

levelbar.nd-osd-level.muted block.filled {{
  background-color: var(--nd-ink-muted);
  opacity: 0.55;
}}

levelbar.nd-osd-level.muted trough {{
  opacity: 0.65;
}}

levelbar.nd-osd-level block.empty {{
  background-color: transparent;
}}
"#,
        preset = theme.preset_id,
        mode = theme.mode.as_str(),
        eye_care = theme.eye_care.as_str(),
        glass_sheen = glass_sheen,
        floating_rim = floating_rim,
        island_rim = island_rim,
        specular_card = specular_card,
        specular_ctrl = specular_ctrl,
        popover_bg = popover_bg,
        popover_shadow = popover_shadow,
        tooltip_shadow = tooltip_shadow,
        tooltip_r = tooltip_r,
        island_bg = island_bg,
        island_r = island_r,
        island_inner_r = island_inner_r,
        record_pulse_anim = record_pulse_anim,
        press_transform = press_transform,
        scrim_bg = scrim_bg,
        warn_tint = warn_tint,
        sans = theme.ui_sans_family,
        cjk = theme.cjk_fallback_family,
        display = theme.display_family,
        mono = theme.mono_family,
        base_px = theme.base_size_px,
        body_weight = theme.body_weight,
        tnum_rule = tnum_rule,
        rail_bg = rail_bg,
        border_w = g.border_width_px,
        rail_r = g.rail_radius_px,
        rail_w = g.rail_width_px,
        ctrl_r = g.control_radius_px,
        motion_fast = motion_fast,
        spine_rule = spine_rule,
        h_spine_rule = h_spine_rule,
        deck_bg = deck_bg,
        deck_r = g.deck_radius_px,
        sh_y = e.shadow_offset_y_px,
        sh_blur = e.shadow_blur_px,
        sh_spread = e.shadow_spread_px,
        shadow_color = shadow_color,
        gap = g.layout_gap_px,
        card_r = g.card_radius_px,
        studio_bg = studio_bg,
        headline_px = headline_px,
        headline_weight = theme.headline_weight.min(600),
        title_px = title_px,
        overline_px = overline_px,
        tracking = theme.overline_tracking_px,
        caption_px = caption_px,
        telem_sub_px = telem_sub_px,
        telem_num_px = telem_num_px,
        telem_val_px = telem_val_px,
        pill_r = g.pill_radius_px,
        osd_bg = osd_bg,
        win_r = g.window_radius_px,
        badge_r = g.badge_radius_px,
    );
    flatten_niridesk_css(&raw, theme)
}

fn render_gtk4_app_rules_body(theme: &ResolvedTheme) -> String {
    let r = &theme.roles;
    format!(
        r#"@define-color accent_bg_color {accent};
@define-color accent_fg_color {on_accent};
@define-color accent_color {accent};
@define-color window_bg_color {bg};
@define-color window_fg_color {ink};
@define-color view_bg_color {sunken};
@define-color view_fg_color {ink};
@define-color headerbar_bg_color {low};
@define-color headerbar_fg_color {ink};
@define-color headerbar_border_color {hairline};
@define-color headerbar_backdrop_color {bg};
@define-color headerbar_shade_color {hairline};
@define-color sidebar_bg_color {low};
@define-color sidebar_fg_color {ink};
@define-color sidebar_backdrop_color {low};
@define-color sidebar_border_color {hairline};
@define-color sidebar_shade_color {hairline};
@define-color secondary_sidebar_bg_color {low};
@define-color secondary_sidebar_fg_color {ink};
@define-color card_bg_color {card};
@define-color card_fg_color {ink};
@define-color card_shade_color {hairline};
@define-color dialog_bg_color {high};
@define-color dialog_fg_color {ink};
@define-color popover_bg_color {highest};
@define-color popover_fg_color {ink};
@define-color popover_shade_color {hairline_strong};
@define-color destructive_bg_color {error};
@define-color destructive_fg_color {on_error};
@define-color destructive_color {error};
@define-color success_bg_color {success};
@define-color success_fg_color {on_success};
@define-color success_color {success};
@define-color warning_bg_color {warning};
@define-color warning_fg_color {on_warning};
@define-color warning_color {warning};
@define-color error_bg_color {error};
@define-color error_fg_color {on_error};
@define-color error_color {error};

.navigation-sidebar > row:selected {{
  box-shadow: inset 2px 0 {accent};
}}

tooltip,
tooltip.background {{
  background-color: {highest};
  background-image: none;
  color: {ink};
  border: 1px solid {hairline_strong};
  border-radius: {badge_r}px;
  opacity: 1;
}}"#,
        accent = r.accent,
        on_accent = r.on_accent,
        bg = r.background,
        ink = r.ink,
        sunken = r.surface_sunken,
        low = r.surface_low,
        card = r.surface_card,
        high = r.surface_high,
        highest = r.surface_highest,
        hairline = r.hairline,
        hairline_strong = r.hairline_strong,
        error = r.error,
        on_error = r.on_error,
        success = r.success,
        on_success = r.on_success,
        warning = r.warning,
        on_warning = r.on_warning,
        badge_r = theme.geometry.badge_radius_px,
    )
}

/// Generate cross-application `gtk-3.0/gtk.css` or `gtk-4.0/gtk.css` synchronizing third-party
/// GTK3, GTK 4.12+, and Libadwaita 1.5+ apps with the active NiriDesk theme.
pub fn generate_app_gtk_css(theme: &ResolvedTheme, version: GtkVersion) -> String {
    let r = &theme.roles;
    match version {
        GtkVersion::Gtk4 => format!(
            "/* Generated by niridesk-design for GTK 4.12+ / Libadwaita 1.5+ · {preset} ({mode}) */\n{body}\n",
            preset = theme.preset_id,
            mode = theme.mode.as_str(),
            body = render_gtk4_app_rules_body(theme),
        ),
        GtkVersion::Gtk3 => format!(
            r#"/* Generated by niridesk-design for GTK 3.0 · {preset} ({mode}) */
@define-color theme_fg_color {ink};
@define-color theme_text_color {ink};
@define-color theme_bg_color {bg};
@define-color theme_base_color {card};
@define-color theme_selected_bg_color {accent};
@define-color theme_selected_fg_color {on_accent};
@define-color insensitive_bg_color {low};
@define-color insensitive_fg_color {muted};
@define-color insensitive_base_color {sunken};
@define-color theme_unfocused_fg_color {ink2};
@define-color theme_unfocused_text_color {ink2};
@define-color theme_unfocused_bg_color {bg};
@define-color theme_unfocused_base_color {card};
@define-color theme_unfocused_selected_bg_color {accent_container};
@define-color theme_unfocused_selected_fg_color {on_accent_container};
@define-color borders {hairline_strong};
@define-color unfocused_borders {hairline};
@define-color warning_color {warning};
@define-color error_color {error};
@define-color success_color {success};
@define-color content_view_bg {sunken};
@define-color text_view_bg {sunken};
@define-color link_color {accent};

window,
.background {{
  background-color: {bg};
  color: {ink};
}}

headerbar {{
  box-shadow: inset 0 -1px {hairline};
}}

tooltip,
tooltip.background {{
  background-color: {highest};
  background-image: none;
  color: {ink};
  border: 1px solid {hairline_strong};
  border-left: 2px solid {secondary};
  border-radius: {badge_r}px;
}}

tooltip label {{
  color: {ink};
}}
"#,
            preset = theme.preset_id,
            mode = theme.mode.as_str(),
            ink = r.ink,
            ink2 = r.ink_secondary,
            muted = r.ink_muted,
            bg = r.background,
            card = r.surface_card,
            low = r.surface_low,
            sunken = r.surface_sunken,
            highest = r.surface_highest,
            accent = r.accent,
            on_accent = r.on_accent,
            accent_container = r.accent_container,
            on_accent_container = r.on_accent_container,
            secondary = r.secondary,
            hairline = r.hairline,
            hairline_strong = r.hairline_strong,
            warning = r.warning,
            error = r.error,
            success = r.success,
            badge_r = theme.geometry.badge_radius_px,
        ),
    }
}

/// Generate a standalone named GTK3 theme (`~/.local/share/themes/NiriDesk-{Dark,Light}/gtk-3.0/gtk.css`)
/// importing GTK3's built-in Adwaita dark/light resource plus NiriDesk's semantic palette.
/// Switching `org.gnome.desktop.interface gtk-theme` between `NiriDesk-Dark` and `NiriDesk-Light`
/// triggers immediate live reload inside running GTK3 apps and Chrome's `GtkUi`.
pub fn generate_named_gtk3_theme_css(theme: &ResolvedTheme) -> String {
    let base_import = if theme.mode.is_dark() {
        r#"@import url("resource:///org/gtk/libgtk/theme/Adwaita/gtk-contained-dark.css");"#
    } else {
        r#"@import url("resource:///org/gtk/libgtk/theme/Adwaita/gtk-contained.css");"#
    };
    format!(
        "{base_import}\n{}",
        generate_app_gtk_css(theme, GtkVersion::Gtk3)
    )
}

/// Generate a standalone named GTK4 theme (`~/.local/share/themes/NiriDesk-{Dark,Light}/gtk-4.0/gtk.css`).
pub fn generate_named_gtk4_theme_css(theme: &ResolvedTheme) -> String {
    let base_import = if theme.mode.is_dark() {
        r#"@import url("resource:///org/gtk/libgtk/theme/Default/Default-dark.css");"#
    } else {
        r#"@import url("resource:///org/gtk/libgtk/theme/Default/Default-light.css");"#
    };
    format!(
        "{base_import}\n{}",
        generate_app_gtk_css(theme, GtkVersion::Gtk4)
    )
}

/// Generate `~/.config/gtk-4.0/gtk.css` in the unified GTK 4.12+ / Libadwaita 1.5+
/// `@define-color` solid-color dialect (zero `@media` / `:root` syntax, compatible across
/// Ubuntu 24.04 / Debian 13 / Fedora / Arch; live polarity switching is driven by `gsettings`
/// + `write_cross_app_themes`).
pub fn generate_adaptive_gtk4_user_css(
    active_theme: &ResolvedTheme,
    _opposite_theme: &ResolvedTheme,
) -> String {
    generate_app_gtk_css(active_theme, GtkVersion::Gtk4)
}

/// Generate a non-pinning `~/.config/gtk-3.0/gtk.css` header so `PRIORITY_USER` never freezes
/// stale dark/light `@define-color` rules over live `NiriDesk-Dark` / `NiriDesk-Light` switches.
pub fn generate_clean_gtk3_user_css(theme: &ResolvedTheme) -> String {
    format!(
        "/* Generated by niridesk-design · {preset} ({mode}) */\n/* GTK3 colors are served via $XDG_DATA_HOME/themes/NiriDesk-{{Dark,Light}}/gtk-3.0/gtk.css for live Dark/Light hot-reload. */\n",
        preset = theme.preset_id,
        mode = theme.mode.as_str(),
    )
}
