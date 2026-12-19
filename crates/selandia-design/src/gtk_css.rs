//! Pure GTK3 and GTK4.24 stylesheet generator driven by a contrast-verified `ResolvedTheme`.
//!
//! Emits `generate_shell_gtk4_css` for `selandia-shell` layer-shell surfaces and `selandia-studio`
//! (using `:root` `--nyx-*` custom properties and Pango `"tnum"` numerals), plus `GtkVersion`-scoped
//! application CSS (`generate_app_gtk_css`, named dark/light themes, and user overrides).
//! Does NOT own design tokens (`tokens.rs`), WCAG math (`contrast.rs`), or disk writes (`writers.rs`).
//! Invariant: emits only valid GTK CSS with zero unsupported Web-only properties and zero I/O.

use crate::contrast::Rgb;
use crate::tokens::ResolvedTheme;

/// Target GTK toolkit major version for cross-application `gtk.css` generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GtkVersion {
    Gtk3,
    Gtk4,
}

/// Generate valid, warning-free GTK 4.24 CSS for the native Selandia Shell & Studio surfaces
/// (`Nyx Rail`, `Quick Control Deck`, `10-Domain Studio`, `Omni-Ray`, `AI Drawer`,
/// `Notification Center`, `OSD`, `Lock`, `Power`).
///
/// Uses modern GTK 4.16+/4.24 `:root` CSS custom properties (`var(--nyx-*)`), Pango OpenType
/// tabular numerals (`font-feature-settings: "tnum"`), and zero unsupported Web-only properties.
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

    // Alpha-aware optical borders & Liquid Glass sheen tokens: remain crisp across ALL 6 surface
    // elevations (never vanishing on surface_high / surface_highest like pre-baked solid RGB).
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
    let glass_sheen = if theme.mode.is_dark() {
        "linear-gradient(180deg, rgba(255, 255, 255, 0.075) 0%, rgba(255, 255, 255, 0.015) 38%, rgba(0, 0, 0, 0.05) 100%)"
    } else {
        "linear-gradient(180deg, rgba(255, 255, 255, 0.56) 0%, rgba(255, 255, 255, 0.14) 44%, rgba(15, 23, 32, 0.03) 100%)"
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
    let island_inner_r = island_r.saturating_sub(4).max(g.control_radius_px.min(island_r)).max(3);
    let tooltip_r = g.control_radius_px.max(6);

    let spine_rule = if g.accent_spine_px > 0 {
        format!("border-left: {}px solid var(--nyx-accent);", g.accent_spine_px)
    } else {
        String::new()
    };
    let h_spine_rule = if g.accent_spine_px > 0 {
        format!(
            "border-bottom: {}px solid var(--nyx-accent);",
            g.accent_spine_px.min(2)
        )
    } else {
        String::new()
    };

    // Polarity-aware hover/active fills: always shift away from foreground `on_*` luminance so
    // Light `destructive:hover` deepens instead of washing out and Dark `primary:active` lifts
    // instead of darkening into unreadable contrast.
    let error_hover_pole = if r.on_error.relative_luminance() > r.error.relative_luminance() {
        Rgb::BLACK
    } else {
        Rgb::WHITE
    };
    let error_hover = r
        .error
        .mix(error_hover_pole, 0.16)
        .enforce_contrast(
            error_hover_pole,
            r.on_error,
            crate::contrast::WCAG_AA_NORMAL.min(r.error.contrast_ratio(r.on_error)),
        );
    let accent_active_pole = if r.on_accent.relative_luminance() > r.accent.relative_luminance() {
        Rgb::BLACK
    } else {
        Rgb::WHITE
    };
    let accent_active = r
        .accent
        .mix(accent_active_pole, 0.18)
        .enforce_contrast(
            accent_active_pole,
            r.on_accent,
            crate::contrast::WCAG_AAA_NORMAL.min(r.accent.contrast_ratio(r.on_accent)),
        );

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
        "animation: nyx-record-pulse 1800ms ease-in-out infinite;"
    };
    let press_transform = if theme.reduced_motion {
        ""
    } else {
        "transform: scale(0.96);"
    };

    let headline_px = (theme.base_size_px * 1.52).round();
    let title_px = (theme.base_size_px * 1.15).round();
    let caption_px = (theme.base_size_px * 0.86).max(11.0).round();
    let overline_px = (theme.base_size_px * 0.78).max(10.0).round();
    let telem_tag_px = (theme.base_size_px * 0.72).max(10.0).round();
    let telem_val_px = (theme.base_size_px * 0.74).max(10.0).round();

    format!(
        r#"/* Generated by selandia-design · {preset} ({mode}, {eye_care}) */
:root {{
  --nyx-sunken: {sunken};
  --nyx-bg: {bg};
  --nyx-surface-low: {low};
  --nyx-surface-card: {card};
  --nyx-surface-high: {high};
  --nyx-surface-highest: {highest};
  --nyx-ink: {ink};
  --nyx-ink-secondary: {ink2};
  --nyx-ink-muted: {muted};
  --nyx-accent: {accent};
  --nyx-accent-hover: {accent_hover};
  --nyx-accent-active: {accent_active};
  --nyx-on-accent: {on_accent};
  --nyx-accent-container: {accent_container};
  --nyx-on-accent-container: {on_accent_container};
  --nyx-secondary: {secondary};
  --nyx-on-secondary: {on_secondary};
  --nyx-secondary-container: {secondary_container};
  --nyx-on-secondary-container: {on_secondary_container};
  --nyx-success: {success};
  --nyx-on-success: {on_success};
  --nyx-warning: {warning};
  --nyx-on-warning: {on_warning};
  --nyx-error: {error};
  --nyx-error-hover: {error_hover};
  --nyx-on-error: {on_error};
  --nyx-hairline: {hairline};
  --nyx-hairline-strong: {hairline_strong};
  --nyx-border-subtle: {border_subtle};
  --nyx-border-strong: {border_strong};
  --nyx-specular-top: {specular_top};
  --nyx-specular-bottom: {specular_bottom};
  --nyx-glass-hover: {glass_hover};
  --nyx-glass-press: {glass_press};
  --nyx-island-bg: {island_bg};
  --accent-bg-color: {accent};
  --accent-fg-color: {on_accent};
  --accent-color: {accent};
  --window-bg-color: {bg};
  --window-fg-color: {ink};
  --view-bg-color: {sunken};
  --view-fg-color: {ink};
  --headerbar-bg-color: {low};
  --headerbar-fg-color: {ink};
  --card-bg-color: {card};
  --card-fg-color: {ink};
  --popover-bg-color: {highest};
  --popover-fg-color: {ink};
}}

window.nyx-layer-transparent {{
  background-color: transparent;
  color: var(--nyx-ink);
  font-family: "{sans}", "{cjk}", sans-serif;
  font-size: {base_px}px;
  font-weight: {body_weight};
}}

.nyx-tabular,
.nyx-clock,
.nyx-telemetry-value,
.nyx-workspace-index {{
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
}}

@keyframes nyx-record-pulse {{
  0% {{
    opacity: 1.0;
    box-shadow: 0 0 0 0 color-mix(in oklab, var(--nyx-error) 46%, transparent);
  }}
  55% {{
    opacity: 0.78;
    box-shadow: 0 0 0 4px color-mix(in oklab, var(--nyx-error) 0%, transparent);
  }}
  100% {{
    opacity: 1.0;
    box-shadow: 0 0 0 0 color-mix(in oklab, var(--nyx-error) 0%, transparent);
  }}
}}

/* Spatial Glass v2 Floating Multi-Island Rail (Default) & Classic Unified Edge Spine */
.nyx-rail {{
  background-color: {rail_bg};
  background-image: {glass_sheen};
  color: var(--nyx-ink);
  border-right: {border_w}px solid var(--nyx-border-strong);
  border-radius: {rail_r}px;
  box-shadow: {island_rim};
  min-width: {rail_w}px;
  padding: 8px 4px;
}}

.nyx-rail.edge-left {{
  border-right: {border_w}px solid var(--nyx-border-strong);
  border-left: none;
  border-top: none;
  border-bottom: none;
  min-width: {rail_w}px;
  min-height: 0px;
  padding: 8px 4px;
}}

.nyx-rail.edge-right {{
  border-left: {border_w}px solid var(--nyx-border-strong);
  border-right: none;
  border-top: none;
  border-bottom: none;
  min-width: {rail_w}px;
  min-height: 0px;
  padding: 8px 4px;
}}

.nyx-rail.edge-top {{
  border-bottom: {border_w}px solid var(--nyx-border-strong);
  border-right: none;
  border-left: none;
  border-top: none;
  min-height: 44px;
  min-width: 0px;
  padding: 4px 10px;
}}

.nyx-rail.edge-bottom {{
  border-top: {border_w}px solid var(--nyx-border-strong);
  border-right: none;
  border-left: none;
  border-bottom: none;
  min-height: 44px;
  min-width: 0px;
  padding: 4px 10px;
}}

/* Independent Liquid-Glass Floating Islands (`selandia-rail`, `-apps`, `-center`, `-telemetry`, `-end`) */
.nyx-rail-island {{
  background-color: {island_bg};
  background-image: {glass_sheen};
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-strong);
  border-radius: {island_r}px;
  box-shadow: {island_rim};
  padding: 6px 4px;
  {motion_fast}
}}

.nyx-rail-island.edge-left,
.nyx-rail-island.edge-right {{
  min-width: {rail_w}px;
  min-height: 0px;
  padding: 6px 4px;
}}

.nyx-rail-island.edge-top,
.nyx-rail-island.edge-bottom {{
  min-height: 44px;
  min-width: 0px;
  padding: 4px 8px;
}}

.nyx-rail-island-center {{
  padding: 7px 4px;
}}

.nyx-rail-island-center.edge-top,
.nyx-rail-island-center.edge-bottom {{
  padding: 4px 11px;
}}

/* Zero Double-Boxing: inside independent floating islands, inner grouping pods stay frameless */
.nyx-rail-island .nyx-telemetry-pod,
.nyx-rail-island .nyx-tray-pod,
.nyx-rail-island .nyx-controls-pod,
.nyx-rail-island .nyx-actions-pod,
.nyx-rail-island .nyx-rail-capsule {{
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 0;
}}

.nyx-rail-island .nyx-rail-workspace,
.nyx-rail-island .nyx-app-dock-btn,
.nyx-rail-island button.nyx-app-dock-btn,
.nyx-rail-island button.nyx-icon-btn,
.nyx-rail-island button.nyx-tray-btn,
.nyx-rail-island button.nyx-telemetry-cell {{
  border-radius: {island_inner_r}px;
}}

.nyx-rail-island .nyx-clock-hour {{
  font-size: {title_px}px;
  font-weight: 800;
  color: var(--nyx-ink);
}}

.nyx-rail-island .nyx-clock-minute {{
  font-size: {title_px}px;
  font-weight: 700;
  color: var(--nyx-accent);
}}

.nyx-rail-workspace {{
  background-color: transparent;
  color: var(--nyx-ink-muted);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 28px;
  padding: 3px 0;
  font-weight: 600;
  {motion_fast}
}}

.nyx-rail-workspace.empty {{
  min-height: 20px;
  padding: 2px 0;
  opacity: 0.62;
}}

.nyx-rail-workspace.empty:hover {{
  opacity: 1.0;
}}

.nyx-rail-island.edge-top .nyx-rail-workspace.empty,
.nyx-rail-island.edge-bottom .nyx-rail-workspace.empty,
.nyx-rail.edge-top .nyx-rail-workspace.empty,
.nyx-rail.edge-bottom .nyx-rail-workspace.empty {{
  min-width: 22px;
  min-height: 28px;
  padding: 0 3px;
}}

.nyx-ws-dot {{
  background-color: var(--nyx-ink-muted);
  border-radius: 999px;
  min-width: 6px;
  min-height: 6px;
  opacity: 0.72;
  {motion_fast}
}}

.nyx-rail-workspace:hover .nyx-ws-dot {{
  background-color: var(--nyx-accent);
  min-width: 8px;
  min-height: 8px;
  opacity: 1.0;
}}

.nyx-rail-workspace:hover {{
  background-color: var(--nyx-glass-hover);
  color: var(--nyx-ink);
  border-color: var(--nyx-border-subtle);
}}

.nyx-rail-workspace.active {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  {spine_rule}
  box-shadow: {specular_ctrl};
  font-weight: 700;
}}

.nyx-rail.edge-top .nyx-rail-workspace.active,
.nyx-rail.edge-bottom .nyx-rail-workspace.active,
.nyx-rail-island.edge-top .nyx-rail-workspace.active,
.nyx-rail-island.edge-bottom .nyx-rail-workspace.active {{
  border-left: {border_w}px solid var(--nyx-accent);
  {h_spine_rule}
}}

/* Native SNI System Tray Pod, Running Applications Bar & Screen Recording Pill */
.nyx-tray-pod {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 3px;
}}

.nyx-tray-btn,
button.nyx-tray-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nyx-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 28px;
  min-height: 28px;
  padding: 4px;
  {motion_fast}
}}

.nyx-tray-btn:hover,
button.nyx-tray-btn:hover {{
  background-color: var(--nyx-glass-hover);
  color: var(--nyx-ink);
  border-color: var(--nyx-border-strong);
}}

.nyx-tray-btn.attention,
button.nyx-tray-btn.attention {{
  border-color: var(--nyx-secondary);
  color: var(--nyx-secondary);
}}

.nyx-app-dock-btn,
button.nyx-app-dock-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nyx-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 34px;
  padding: 4px;
  {motion_fast}
}}

.nyx-app-dock-btn:hover,
button.nyx-app-dock-btn:hover {{
  background-color: var(--nyx-glass-hover);
  color: var(--nyx-ink);
  border-color: var(--nyx-border-subtle);
}}

.nyx-app-dock-btn.focused,
button.nyx-app-dock-btn.focused {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  {spine_rule}
  box-shadow: {specular_ctrl};
}}

.nyx-rail.edge-top .nyx-app-dock-btn.focused,
.nyx-rail.edge-bottom .nyx-app-dock-btn.focused,
.nyx-rail-island.edge-top .nyx-app-dock-btn.focused,
.nyx-rail-island.edge-bottom .nyx-app-dock-btn.focused {{
  border-left: {border_w}px solid var(--nyx-accent);
  {h_spine_rule}
}}

.nyx-record-pill,
button.nyx-record-pill {{
  background-image: none;
  background-color: var(--nyx-secondary-container);
  color: var(--nyx-on-secondary-container);
  border: {border_w}px solid var(--nyx-error);
  border-radius: {pill_r}px;
  padding: 3px 8px;
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
  {tnum_rule}
  {motion_fast}
}}

.nyx-record-pill:hover,
button.nyx-record-pill:hover,
.nyx-record-pill.pulsing,
button.nyx-record-pill.pulsing {{
  background-color: var(--nyx-error);
  color: var(--nyx-on-error);
  border-color: var(--nyx-error);
  {record_pulse_anim}
}}

/* Edge-Anchored Quick Control Deck, AI Drawer & Flyouts */
.nyx-quick-deck,
.nyx-notification-drawer,
.nyx-omniray,
.nyx-ai-drawer {{
  background-color: {deck_bg};
  background-image: {glass_sheen};
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-strong);
  border-radius: {deck_r}px;
  box-shadow: {floating_rim};
  padding: {gap}px;
}}

.nyx-ai-bubble {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {specular_ctrl};
  padding: 10px 12px;
  {motion_fast}
}}

.nyx-ai-bubble.user {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
}}

.nyx-bento-card {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {specular_card};
  padding: 12px;
  {motion_fast}
}}

.nyx-bento-card:hover {{
  border-color: var(--nyx-border-strong);
}}

/* 10-Domain Spatial Studio */
window.nyx-studio-window {{
  background-color: {studio_bg};
  color: var(--nyx-ink);
  font-family: "{sans}", "{cjk}", sans-serif;
  font-size: {base_px}px;
}}

.nyx-headline {{
  font-family: "{display}", "{cjk}", sans-serif;
  font-size: {headline_px}px;
  font-weight: {headline_weight};
  color: var(--nyx-ink);
}}

.nyx-section-title {{
  font-size: {title_px}px;
  font-weight: 700;
  color: var(--nyx-ink);
}}

.nyx-overline {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
  letter-spacing: {tracking}px;
  color: var(--nyx-ink-muted);
}}

.nyx-caption {{
  font-size: {caption_px}px;
  color: var(--nyx-ink-secondary);
}}

.nyx-caption.error {{
  color: var(--nyx-error);
}}

.nyx-caption.success {{
  color: var(--nyx-success);
}}

/* Tactile Sliders & Performance Mode Pills */
.nyx-tactile-slider trough,
scale.nyx-tactile-slider trough {{
  background-color: var(--nyx-sunken);
  border: {border_w}px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  min-height: 8px;
}}

.nyx-tactile-slider highlight,
scale.nyx-tactile-slider highlight {{
  background-color: var(--nyx-accent);
  border-radius: {pill_r}px;
  min-height: 8px;
}}

.nyx-tactile-slider slider,
scale.nyx-tactile-slider slider {{
  background-color: var(--nyx-ink);
  border: 2px solid var(--nyx-accent);
  border-radius: {pill_r}px;
  box-shadow: 0 2px 6px rgba(0, 0, 0, 0.28);
  min-width: 16px;
  min-height: 16px;
  margin: -5px 0;
  {motion_fast}
}}

.nyx-tactile-slider:hover slider,
scale.nyx-tactile-slider:hover slider {{
  background-color: var(--nyx-surface-highest);
  border-color: var(--nyx-accent-hover);
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nyx-accent) 26%, transparent);
}}

.nyx-tactile-slider:active slider,
scale.nyx-tactile-slider:active slider {{
  background-color: var(--nyx-accent);
  {press_transform}
}}

.nyx-perf-pill {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  padding: 6px 10px;
  font-weight: 600;
  {motion_fast}
}}

button.nyx-perf-pill:hover {{
  background-color: var(--nyx-surface-high);
  border-color: var(--nyx-accent);
}}

.nyx-perf-pill.eco {{
  border-color: var(--nyx-success);
  color: var(--nyx-success);
}}

.nyx-perf-pill.balanced {{
  border-color: var(--nyx-accent);
  color: var(--nyx-accent);
}}

.nyx-perf-pill.performance {{
  border-color: var(--nyx-warning);
  color: var(--nyx-warning);
}}

.nyx-perf-pill.gaming {{
  border-color: var(--nyx-secondary);
  color: var(--nyx-secondary);
}}

/* Omni-Ray Launcher / Clipboard / Switcher */
.nyx-omniray-entry {{
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink);
  caret-color: var(--nyx-accent);
  border: {border_w}px solid var(--nyx-border-strong);
  border-radius: {ctrl_r}px;
  padding: 8px 12px;
  min-height: 38px;
}}

.nyx-omniray-entry:focus-within {{
  border-color: var(--nyx-accent);
  outline: 2px solid var(--nyx-accent);
  outline-offset: -2px;
}}

.nyx-omniray-row {{
  background-color: transparent;
  color: var(--nyx-ink);
  border-radius: {ctrl_r}px;
  padding: 8px 10px;
  {motion_fast}
}}

.nyx-omniray-row:hover {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
}}

.nyx-omniray-row:selected,
.nyx-omniray-row.selected {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  {spine_rule}
}}

/* Non-Focus-Stealing Micro-OSD, Toast, Lock, Power & Optical Popovers / Tooltips */
.nyx-osd-pill {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-strong);
  {spine_rule}
  border-radius: {card_r}px;
  box-shadow: {floating_rim};
  padding: 9px 15px;
}}

.nyx-toast {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-strong);
  {spine_rule}
  border-radius: {card_r}px;
  box-shadow: 0 8px 24px 0 {shadow_color}, {floating_rim};
  padding: 10px 14px;
}}

.nyx-toast-title {{
  font-weight: 700;
  color: var(--nyx-ink);
}}

.nyx-swatch-fg-light {{
  color: #ffffff;
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.35);
}}

.nyx-swatch-fg-dark {{
  color: #0f141c;
  text-shadow: 0 1px 2px rgba(255, 255, 255, 0.30);
}}

.nyx-lock-card,
.nyx-power-overlay {{
  background-color: {popover_bg};
  background-image: {glass_sheen};
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-strong);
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
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {card_r}px;
  box-shadow: {popover_shadow};
  padding: 6px;
}}

popover > arrow {{
  background-color: {popover_bg};
  border: 1px solid var(--nyx-border-strong);
}}

tooltip,
tooltip.background {{
  background-color: {popover_bg};
  background-image: {glass_sheen};
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {tooltip_r}px;
  box-shadow: {tooltip_shadow};
  padding: 5px 9px;
  opacity: 1;
}}

/* Cohesive Native GTK4 Stock Controls (Switches, Inputs, Dropdowns, Scrollbars, Separators, Toasts) */
switch {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  min-width: 42px;
  min-height: 22px;
  padding: 2px;
  {motion_fast}
}}

switch:hover {{
  border-color: var(--nyx-accent);
}}

switch:checked {{
  background-color: var(--nyx-accent);
  border-color: var(--nyx-accent);
}}

switch > slider {{
  background-color: var(--nyx-ink);
  border-radius: {pill_r}px;
  min-width: 16px;
  min-height: 16px;
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.28);
  {motion_fast}
}}

switch:checked > slider {{
  background-color: var(--nyx-on-accent);
}}

switch:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 2px;
}}

entry,
searchentry,
spinbutton {{
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink);
  caret-color: var(--nyx-accent);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px 10px;
  min-height: 30px;
  {motion_fast}
}}

entry:hover,
searchentry:hover,
spinbutton:hover {{
  border-color: var(--nyx-border-strong);
}}

entry:focus-within,
searchentry:focus-within,
spinbutton:focus-within {{
  border-color: var(--nyx-accent);
  outline: 2px solid color-mix(in oklab, var(--nyx-accent) 55%, transparent);
  outline-offset: -1px;
}}

dropdown > button {{
  background-image: none;
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {ctrl_r}px;
  box-shadow: {specular_ctrl};
  padding: 4px 10px;
  min-height: 30px;
  {motion_fast}
}}

dropdown > button:hover {{
  background-color: var(--nyx-surface-highest);
  border-color: var(--nyx-accent);
}}

dropdown > button:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 1px;
}}

checkbutton > check {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {badge_r}px;
  min-width: 16px;
  min-height: 16px;
  {motion_fast}
}}

checkbutton:checked > check {{
  background-color: var(--nyx-accent);
  color: var(--nyx-on-accent);
  border-color: var(--nyx-accent);
}}

separator {{
  background-color: var(--nyx-border-subtle);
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
  background-color: var(--nyx-border-strong);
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
  background-color: var(--nyx-accent);
}}

toast {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {card_r}px;
  box-shadow: {popover_shadow};
}}

/* Extended Spatial Shell Widget Classes (GTK 4.24.2 Zero-Warning Verified) */
.nyx-rail-workspace.occupied {{
  color: var(--nyx-ink-secondary);
}}

.nyx-rail-workspace.urgent {{
  border-color: var(--nyx-error);
  color: var(--nyx-error);
}}

.nyx-rail-workspace.disconnected,
.nyx-app-dock-btn.disconnected,
button.nyx-app-dock-btn.disconnected {{
  opacity: 0.48;
}}

.dim {{
  opacity: 0.52;
}}

.nyx-badge-warn {{
  border-color: var(--nyx-warning);
  color: var(--nyx-warning);
}}

.nyx-column-pip {{
  background-color: var(--nyx-ink-muted);
  border-radius: 2px;
  min-width: 4px;
  min-height: 4px;
  opacity: 0.55;
  {motion_fast}
}}

.nyx-column-pip.active {{
  background-color: var(--nyx-accent);
  min-width: 10px;
  min-height: 4px;
  opacity: 1;
}}

button.nyx-icon-btn,
button.nyx-action-btn,
button.nyx-chip {{
  background-image: none;
  background-color: transparent;
  color: var(--nyx-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  padding: 6px;
  min-width: 28px;
  min-height: 28px;
  {motion_fast}
}}

button.nyx-action-btn,
button.nyx-chip {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border-color: var(--nyx-border-subtle);
  box-shadow: {specular_ctrl};
  padding: 6px 10px;
}}

button.nyx-icon-btn:hover,
button.nyx-action-btn:hover,
button.nyx-chip:hover {{
  background-color: var(--nyx-glass-hover);
  color: var(--nyx-ink);
  border-color: var(--nyx-border-strong);
}}

button.nyx-icon-btn.active,
button.nyx-action-btn.active,
button.nyx-chip.active,
.nyx-bento-card.active {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
}}

button.nyx-icon-btn.active:hover,
button.nyx-action-btn.active:hover,
button.nyx-chip.active:hover {{
  background-color: color-mix(in oklab, var(--nyx-accent-container) 86%, var(--nyx-accent));
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent-hover);
}}

button.nyx-action-btn.primary {{
  background-color: var(--nyx-accent);
  color: var(--nyx-on-accent);
  border-color: var(--nyx-accent);
  font-weight: 700;
}}

button.nyx-action-btn.primary:hover {{
  background-color: var(--nyx-accent-hover);
  color: var(--nyx-on-accent);
  border-color: var(--nyx-accent-hover);
}}

button.nyx-action-btn.destructive {{
  background-color: var(--nyx-error);
  color: var(--nyx-on-error);
  border-color: var(--nyx-error);
  font-weight: 700;
}}

button.nyx-action-btn.destructive:hover {{
  background-color: var(--nyx-error-hover);
  color: var(--nyx-on-error);
  border-color: var(--nyx-error-hover);
}}

button.nyx-icon-btn.destructive {{
  color: var(--nyx-error);
  border-color: var(--nyx-error);
}}

button.nyx-icon-btn.destructive:hover {{
  background-color: var(--nyx-error);
  color: var(--nyx-on-error);
  border-color: var(--nyx-error);
}}

button.nyx-menu-row {{
  background-image: none;
  background-color: transparent;
  color: var(--nyx-ink);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  min-height: 28px;
  {motion_fast}
}}

button.nyx-menu-row:hover {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
}}

button.nyx-icon-btn:active,
button.nyx-action-btn:active,
button.nyx-chip:active,
button.nyx-perf-pill:active,
button.nyx-bento-card:active,
.nyx-bento-card:active,
button.nyx-telemetry-cell:active,
.nyx-rail-workspace:active,
button.nyx-rail-workspace:active,
.nyx-app-dock-btn:active,
button.nyx-app-dock-btn:active,
button.nyx-tray-btn:active,
button.nyx-menu-row:active {{
  background-color: var(--nyx-glass-press);
  {press_transform}
}}

button.nyx-action-btn.primary:active,
button.nyx-action-btn.active:active,
button.nyx-chip.active:active {{
  background-color: var(--nyx-accent-active);
  color: var(--nyx-on-accent);
}}

button.nyx-action-btn.destructive:active,
button.nyx-icon-btn.destructive:active {{
  background-color: var(--nyx-error);
  color: var(--nyx-on-error);
}}

button.nyx-icon-btn:focus-visible,
button.nyx-action-btn:focus-visible,
button.nyx-chip:focus-visible,
button.nyx-perf-pill:focus-visible,
button.nyx-bento-card:focus-visible,
.nyx-bento-card:focus-visible,
button.nyx-telemetry-cell:focus-visible,
.nyx-rail-workspace:focus-visible,
button.nyx-rail-workspace:focus-visible,
.nyx-app-dock-btn:focus-visible,
button.nyx-app-dock-btn:focus-visible,
button.nyx-tray-btn:focus-visible,
button.nyx-menu-row:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: -2px;
}}

.nyx-tactile-slider:focus-visible slider,
scale.nyx-tactile-slider:focus-visible slider {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 2px;
}}

button.nyx-icon-btn:disabled,
button.nyx-action-btn:disabled,
button.nyx-chip:disabled,
button.nyx-perf-pill:disabled,
button.nyx-menu-row:disabled,
scale.nyx-tactile-slider:disabled {{
  opacity: 0.45;
}}

.nyx-rail-capsule {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 4px 2px;
}}

.nyx-rail.edge-top .nyx-rail-capsule,
.nyx-rail.edge-bottom .nyx-rail-capsule {{
  padding: 2px 6px;
}}

/* Redesigned Nyx Rail Architectural Dividers & Grouped Pods */
.nyx-rail-divider {{
  background-color: var(--nyx-border-strong);
  min-width: 20px;
  min-height: 1px;
  margin: 2px 0;
  opacity: 0.72;
}}

.nyx-rail.edge-top .nyx-rail-divider,
.nyx-rail.edge-bottom .nyx-rail-divider,
.nyx-rail-island.edge-top .nyx-rail-divider,
.nyx-rail-island.edge-bottom .nyx-rail-divider {{
  min-width: 1px;
  min-height: 18px;
  margin: 0 2px;
}}

.nyx-telemetry-pod {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 3px 2px;
}}

.nyx-rail.edge-top .nyx-telemetry-pod,
.nyx-rail.edge-bottom .nyx-telemetry-pod {{
  padding: 2px 4px;
}}

button.nyx-telemetry-cell {{
  background-image: none;
  background-color: transparent;
  color: var(--nyx-ink);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 28px;
  padding: 3px 2px;
  {motion_fast}
}}

.nyx-rail.edge-top button.nyx-telemetry-cell,
.nyx-rail.edge-bottom button.nyx-telemetry-cell,
.nyx-rail-island.edge-top button.nyx-telemetry-cell,
.nyx-rail-island.edge-bottom button.nyx-telemetry-cell {{
  min-width: 0px;
  min-height: 26px;
  padding: 2px 7px;
}}

button.nyx-telemetry-cell:hover {{
  background-color: var(--nyx-glass-hover);
  border-color: var(--nyx-border-strong);
}}

button.nyx-telemetry-cell.alt-mode {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
}}

button.nyx-telemetry-cell.warn {{
  border-color: var(--nyx-warning);
}}

button.nyx-telemetry-cell.warn .nyx-telemetry-val {{
  color: var(--nyx-warning);
}}

button.nyx-telemetry-cell.hot {{
  border-color: var(--nyx-error);
}}

button.nyx-telemetry-cell.hot .nyx-telemetry-val {{
  color: var(--nyx-error);
}}

.nyx-telemetry-tag {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_tag_px}px;
  font-weight: 700;
  color: var(--nyx-ink-muted);
}}

button.nyx-telemetry-cell.alt-mode .nyx-telemetry-tag {{
  color: var(--nyx-accent);
}}

.nyx-telemetry-val {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_val_px}px;
  font-weight: 700;
  color: var(--nyx-ink);
  {tnum_rule}
}}

.nyx-controls-pod,
.nyx-actions-pod {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {pill_r}px;
  padding: 3px 2px;
}}

.nyx-rail.edge-top .nyx-controls-pod,
.nyx-rail.edge-bottom .nyx-controls-pod,
.nyx-rail.edge-top .nyx-actions-pod,
.nyx-rail.edge-bottom .nyx-actions-pod {{
  padding: 2px 4px;
}}

.nyx-controls-pod button.nyx-icon-btn,
.nyx-actions-pod button.nyx-icon-btn {{
  min-width: 28px;
  min-height: 28px;
  padding: 3px;
}}

.nyx-badge-unread {{
  background-color: var(--nyx-secondary);
  color: var(--nyx-on-secondary);
  border-radius: {pill_r}px;
  padding: 1px 5px;
  font-size: {overline_px}px;
  font-weight: 700;
}}

.nyx-keycap {{
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink-secondary);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {badge_r}px;
  padding: 2px 6px;
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
}}

.nyx-preview-pane {{
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  padding: 12px;
}}

.nyx-code-preview {{
  background-color: var(--nyx-bg);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 10px;
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
}}

.nyx-notif-card {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  padding: 10px 12px;
  {motion_fast}
}}

.nyx-notif-card:hover {{
  border-color: var(--nyx-border-strong);
  background-color: var(--nyx-surface-highest);
}}

.nyx-notif-card.selected {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  {spine_rule}
}}

.nyx-notif-card.critical,
.nyx-toast.critical {{
  border-color: var(--nyx-error);
  border-left: 3px solid var(--nyx-error);
}}

button.nyx-calendar-cell {{
  background-image: none;
  background-color: transparent;
  color: var(--nyx-ink);
  border: 1px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 32px;
  min-height: 28px;
  padding: 2px;
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
  {motion_fast}
}}

button.nyx-calendar-cell:hover {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
}}

button.nyx-calendar-cell:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: -2px;
}}

button.nyx-calendar-cell.muted {{
  color: var(--nyx-ink-muted);
  opacity: 0.62;
}}

button.nyx-calendar-cell.selected {{
  background-color: var(--nyx-surface-highest);
  border-color: var(--nyx-accent);
}}

button.nyx-calendar-cell.today {{
  background-color: var(--nyx-accent);
  color: var(--nyx-on-accent);
  font-weight: 700;
}}

.nyx-power-scrim {{
  background-color: {scrim_bg};
}}

button.nyx-power-card {{
  background-image: none;
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  min-width: 112px;
  min-height: 128px;
  padding: 12px 8px;
  {motion_fast}
}}

button.nyx-power-card:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: -2px;
}}

button.nyx-power-card:hover,
button.nyx-power-card.selected {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
}}

button.nyx-power-card.confirming {{
  background-color: var(--nyx-secondary-container);
  color: var(--nyx-on-secondary-container);
  border-color: var(--nyx-error);
}}

button.nyx-power-card.confirming.nyx-action-danger {{
  background-color: var(--nyx-error);
  color: var(--nyx-on-error);
  border-color: var(--nyx-error);
}}

.nyx-caps-banner {{
  background-color: color-mix(in oklab, var(--nyx-warning) {warn_tint}%, var(--nyx-sunken));
  color: var(--nyx-warning);
  border: 1px solid var(--nyx-warning);
  border-radius: {pill_r}px;
  padding: 3px 10px;
  font-weight: 700;
}}

.nyx-osd-pill.overamp {{
  border-color: var(--nyx-warning);
  border-left-color: var(--nyx-warning);
}}

.nyx-osd-pill.muted {{
  border-color: var(--nyx-border-subtle);
  color: var(--nyx-ink-muted);
}}

levelbar.nyx-osd-level trough {{
  background-color: var(--nyx-sunken);
  border-radius: {pill_r}px;
  min-height: 6px;
  min-width: 120px;
}}

levelbar.nyx-osd-level block.filled {{
  background-color: var(--nyx-accent);
  border-radius: {pill_r}px;
}}

levelbar.nyx-osd-level.overamp block.filled {{
  background-color: var(--nyx-warning);
}}

levelbar.nyx-osd-level.muted block.filled {{
  background-color: var(--nyx-ink-muted);
  opacity: 0.55;
}}

levelbar.nyx-osd-level.muted trough {{
  opacity: 0.65;
}}

levelbar.nyx-osd-level block.empty {{
  background-color: transparent;
}}
"#,
        preset = theme.preset_id,
        mode = theme.mode.as_str(),
        eye_care = theme.eye_care.as_str(),
        sunken = r.surface_sunken,
        bg = r.background,
        low = r.surface_low,
        card = r.surface_card,
        high = r.surface_high,
        highest = r.surface_highest,
        ink = r.ink,
        ink2 = r.ink_secondary,
        muted = r.ink_muted,
        accent = r.accent,
        accent_hover = r.accent_hover,
        accent_active = accent_active,
        on_accent = r.on_accent,
        accent_container = r.accent_container,
        on_accent_container = r.on_accent_container,
        secondary = r.secondary,
        on_secondary = r.on_secondary,
        secondary_container = r.secondary_container,
        on_secondary_container = r.on_secondary_container,
        success = r.success,
        on_success = r.on_success,
        warning = r.warning,
        on_warning = r.on_warning,
        error = r.error,
        error_hover = error_hover,
        on_error = r.on_error,
        hairline = r.hairline,
        hairline_strong = r.hairline_strong,
        border_subtle = border_subtle,
        border_strong = border_strong,
        specular_top = specular_top,
        specular_bottom = specular_bottom,
        glass_sheen = glass_sheen,
        glass_hover = glass_hover,
        glass_press = glass_press,
        floating_rim = floating_rim,
        island_rim = island_rim,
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
        headline_weight = theme.headline_weight,
        title_px = title_px,
        overline_px = overline_px,
        tracking = theme.overline_tracking_px,
        caption_px = caption_px,
        telem_tag_px = telem_tag_px,
        telem_val_px = telem_val_px,
        pill_r = g.pill_radius_px,
        osd_bg = osd_bg,
        win_r = g.window_radius_px,
        badge_r = g.badge_radius_px,
    )
}

fn render_gtk4_app_rules_body(theme: &ResolvedTheme) -> String {
    let r = &theme.roles;
    format!(
        r#":root {{
  --accent-bg-color: {accent};
  --accent-fg-color: {on_accent};
  --accent-color: {accent};
  --window-bg-color: {bg};
  --window-fg-color: {ink};
  --view-bg-color: {sunken};
  --view-fg-color: {ink};
  --headerbar-bg-color: {low};
  --headerbar-fg-color: {ink};
  --headerbar-border-color: {hairline};
  --headerbar-backdrop-color: {bg};
  --headerbar-shade-color: {hairline};
  --sidebar-bg-color: {low};
  --sidebar-fg-color: {ink};
  --sidebar-backdrop-color: {low};
  --sidebar-border-color: {hairline};
  --sidebar-shade-color: {hairline};
  --secondary-sidebar-bg-color: {low};
  --secondary-sidebar-fg-color: {ink};
  --card-bg-color: {card};
  --card-fg-color: {ink};
  --card-shade-color: {hairline};
  --dialog-bg-color: {high};
  --dialog-fg-color: {ink};
  --popover-bg-color: {highest};
  --popover-fg-color: {ink};
  --popover-shade-color: {hairline_strong};
  --destructive-bg-color: {error};
  --destructive-fg-color: {on_error};
  --destructive-color: {error};
  --success-bg-color: {success};
  --success-fg-color: {on_success};
  --success-color: {success};
  --warning-bg-color: {warning};
  --warning-fg-color: {on_warning};
  --warning-color: {warning};
  --error-bg-color: {error};
  --error-fg-color: {on_error};
  --error-color: {error};
  --border-color: {hairline_strong};
}}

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
/// GTK3, GTK4, and Libadwaita 1.10 apps with the active Selandia theme.
pub fn generate_app_gtk_css(theme: &ResolvedTheme, version: GtkVersion) -> String {
    let r = &theme.roles;
    match version {
        GtkVersion::Gtk4 => format!(
            "/* Generated by selandia-design for GTK 4.24 / Libadwaita 1.10 · {preset} ({mode}) */\n{body}\n",
            preset = theme.preset_id,
            mode = theme.mode.as_str(),
            body = render_gtk4_app_rules_body(theme),
        ),
        GtkVersion::Gtk3 => format!(
            r#"/* Generated by selandia-design for GTK 3.0 · {preset} ({mode}) */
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

/// Generate a standalone named GTK3 theme (`~/.local/share/themes/Selandia-{Dark,Light}/gtk-3.0/gtk.css`)
/// importing GTK3's built-in Adwaita dark/light resource plus Selandia's semantic palette.
/// Switching `org.gnome.desktop.interface gtk-theme` between `Selandia-Dark` and `Selandia-Light`
/// triggers immediate live reload inside running GTK3 apps and Chrome's `GtkUi`.
pub fn generate_named_gtk3_theme_css(theme: &ResolvedTheme) -> String {
    let base_import = if theme.mode.is_dark() {
        r#"@import url("resource:///org/gtk/libgtk/theme/Adwaita/gtk-contained-dark.css");"#
    } else {
        r#"@import url("resource:///org/gtk/libgtk/theme/Adwaita/gtk-contained.css");"#
    };
    format!("{base_import}\n{}", generate_app_gtk_css(theme, GtkVersion::Gtk3))
}

/// Generate a standalone named GTK4 theme (`~/.local/share/themes/Selandia-{Dark,Light}/gtk-4.0/gtk.css`).
pub fn generate_named_gtk4_theme_css(theme: &ResolvedTheme) -> String {
    let base_import = if theme.mode.is_dark() {
        r#"@import url("resource:///org/gtk/libgtk/theme/Default/Default-dark.css");"#
    } else {
        r#"@import url("resource:///org/gtk/libgtk/theme/Default/Default-light.css");"#
    };
    format!("{base_import}\n{}", generate_app_gtk_css(theme, GtkVersion::Gtk4))
}

/// Generate an adaptive `~/.config/gtk-4.0/gtk.css` using GTK 4.24's native
/// `@media (prefers-color-scheme: dark/light)` queries so running GTK4 and Libadwaita apps
/// (e.g. Nautilus) switch Dark/Light palettes live in 1 frame without restarting.
pub fn generate_adaptive_gtk4_user_css(
    dark_theme: &ResolvedTheme,
    light_theme: &ResolvedTheme,
) -> String {
    let dark_indented = render_gtk4_app_rules_body(dark_theme)
        .lines()
        .map(|l| if l.is_empty() { String::new() } else { format!("  {l}") })
        .collect::<Vec<_>>()
        .join("\n");
    let light_indented = render_gtk4_app_rules_body(light_theme)
        .lines()
        .map(|l| if l.is_empty() { String::new() } else { format!("  {l}") })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "/* Generated by selandia-design for GTK 4.24 / Libadwaita 1.10 · {preset} (adaptive live dark/light) */\n@media (prefers-color-scheme: dark) {{\n{dark_indented}\n}}\n\n@media (prefers-color-scheme: light) {{\n{light_indented}\n}}\n",
        preset = dark_theme.preset_id,
    )
}

/// Generate a non-pinning `~/.config/gtk-3.0/gtk.css` header so `PRIORITY_USER` never freezes
/// stale dark/light `@define-color` rules over live `Selandia-Dark` / `Selandia-Light` switches.
pub fn generate_clean_gtk3_user_css(theme: &ResolvedTheme) -> String {
    format!(
        "/* Generated by selandia-design · {preset} ({mode}) */\n/* GTK3 colors are served via $XDG_DATA_HOME/themes/Selandia-{{Dark,Light}}/gtk-3.0/gtk.css for live Dark/Light hot-reload. */\n",
        preset = theme.preset_id,
        mode = theme.mode.as_str(),
    )
}
