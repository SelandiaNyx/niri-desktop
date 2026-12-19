//! GTK 4.12+ zero-warning static flattened stylesheet generator for `selandia-studio`
//! (`com.selandianyx.Studio`).
//!
//! Enforces the GTK 4.12 CSS blacklist (zero Web-only properties and zero GTK 4.16+ `var(--*)` /
//! `color-mix()` / `:root` / `@media` syntax) and layers structural archetype geometry
//! (`ArchitecturalCrisp` / `SoftTactile` / `TechnicalChamfer`) and tabular OpenType numerals
//! (`"tnum" 1`) onto `selandia_design::generate_shell_gtk4_css`.
//!
//! Also styles the grouped navigation rail (`.nyx-nav-group-hdr`, `.nyx-nav-icon`), the Home
//! overview (`.nyx-quick-tile`, `.nyx-launch-card`, `.nyx-autofix-banner`, `.nyx-home-stat`) and
//! the reusable segmented sub-tab bar (`.nyx-subtab-bar` / `.nyx-subtab-btn`). Layout spacing is
//! always done with widget `spacing`/`margin`/`padding`, never the forbidden Web `gap:` property.

use selandia_design::{CornerProfile, ResolvedTheme, flatten_nyx_css, generate_shell_gtk4_css};
use selandia_ipc::UiLocale;

/// Web-only & GTK 4.16+ CSS tokens strictly forbidden in GTK 4.12 (`GtkCssProvider` parsing-error traps).
pub const FORBIDDEN_GTK4_CSS_PROPERTIES: [&str; 19] = [
    "max-width:",
    "max-height:",
    "z-index:",
    "text-overflow:",
    "white-space:",
    "pointer-events:",
    "user-select:",
    "position:",
    "display:",
    "overflow:",
    "cursor:",
    "gap:",
    "\n  width:",
    "\n  height:",
    "{ width:",
    "var(--",
    "color-mix(",
    ":root",
    "@media",
];

/// Return the structural CSS class applied to `.nyx-studio-window` for a given `CornerProfile`.
pub const fn archetype_css_class(profile: CornerProfile) -> &'static str {
    match profile {
        CornerProfile::ArchitecturalCrisp => "archetype-crisp",
        CornerProfile::SoftTactile => "archetype-soft",
        CornerProfile::TechnicalChamfer => "archetype-chamfer",
    }
}

/// Pure single-language `(title, description, short_badge)` for a `CornerProfile` in `locale`.
pub const fn archetype_labels(
    profile: CornerProfile,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match (profile, locale) {
        (CornerProfile::ArchitecturalCrisp, UiLocale::ZhCn) => (
            "建筑锐角",
            "48px 悬浮岛栏，8px 精密折角卡片与双色强调脊线",
            "48px 建筑锐角",
        ),
        (CornerProfile::SoftTactile, UiLocale::ZhCn) => (
            "温润触感",
            "52px 悬浮岛栏，圆润胶囊控件与舒展卡片间距",
            "52px 温润触感",
        ),
        (CornerProfile::TechnicalChamfer, UiLocale::ZhCn) => (
            "工程切角",
            "44px 紧凑侧栏，2px 利落切角边框与高密度排版",
            "44px 工程切角",
        ),
        (CornerProfile::ArchitecturalCrisp, UiLocale::EnUs) => (
            "Architectural Crisp",
            "48px crisp island rail, 8px architectural cards, and dual accent spine",
            "48px Crisp",
        ),
        (CornerProfile::SoftTactile, UiLocale::EnUs) => (
            "Soft Tactile",
            "52px floating island rail, pill controls, and airy spacing",
            "52px Tactile",
        ),
        (CornerProfile::TechnicalChamfer, UiLocale::EnUs) => (
            "Technical Chamfer",
            "44px compact HUD strip, 2px chamfered frames, and tight grid",
            "44px Chamfer",
        ),
    }
}

/// Generate the complete GTK 4.24.2 CSS for `selandia-studio` combining `selandia-design`
/// base tokens with asymmetric 240px rail, domain cards, `<kbd>` badges, and `Ctrl+K` jump bar.
pub fn generate_studio_css(theme: &ResolvedTheme) -> String {
    let mut css = generate_shell_gtk4_css(theme);
    let g = &theme.geometry;
    let r = &theme.roles;

    // Honor `g.accent_spine_px` faithfully: `0` in `SoftTactile` omits harsh vertical side stripes,
    // while `ArchitecturalCrisp` / `TechnicalChamfer` render crisp `3px` architectural spines.
    let spine_w = g.accent_spine_px;
    let nav_pad_v: u32 = match theme.corner_profile {
        CornerProfile::ArchitecturalCrisp => 6,
        CornerProfile::SoftTactile => 7,
        CornerProfile::TechnicalChamfer => 5,
    };
    let card_pad = match theme.corner_profile {
        CornerProfile::ArchitecturalCrisp => 14,
        CornerProfile::SoftTactile => 18,
        CornerProfile::TechnicalChamfer => 10,
    };
    let nav_radius = match theme.corner_profile {
        CornerProfile::ArchitecturalCrisp => 6,
        CornerProfile::SoftTactile => 12,
        CornerProfile::TechnicalChamfer => 2,
    };
    let pill_r = g.pill_radius_px;
    let subtab_inner_r = if pill_r >= 999 {
        999
    } else {
        pill_r.saturating_sub(2).max(2)
    };
    let card_r = g.card_radius_px;
    let ctrl_r = g.control_radius_px;
    let win_r = g.window_radius_px;
    let border_w = g.border_width_px;

    let selected_spine_rule = if spine_w > 0 {
        format!("border-left: {spine_w}px solid var(--nyx-accent);")
    } else {
        String::new()
    };
    let hero_spine_rule = if spine_w > 0 {
        format!("border-left: {spine_w}px solid var(--nyx-accent);")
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
    let hero_shadow = if theme.mode.is_dark() {
        "0 2px 10px rgba(0, 0, 0, 0.22), inset 0 1px 0 var(--nyx-specular-top)"
    } else {
        "0 2px 8px rgba(15, 23, 32, 0.06), inset 0 1px 0 var(--nyx-specular-top)"
    };
    let card_shadow = if theme.mode.is_dark() {
        "0 1px 4px rgba(0, 0, 0, 0.16), inset 0 1px 0 var(--nyx-specular-top)"
    } else {
        "0 1px 3px rgba(15, 23, 32, 0.05), inset 0 1px 0 var(--nyx-specular-top)"
    };
    let subcard_shadow = if theme.mode.is_dark() {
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
        "0 18px 46px 2px rgba(0, 0, 0, 0.56), inset 0 1px 0 var(--nyx-specular-top)"
    } else {
        "0 18px 42px 2px rgba(15, 23, 32, 0.20), inset 0 1px 0 var(--nyx-specular-top)"
    };
    let revert_shadow = if theme.mode.is_dark() {
        "0 20px 52px 4px rgba(0, 0, 0, 0.64), inset 0 1px 0 var(--nyx-specular-top)"
    } else {
        "0 20px 46px 4px rgba(15, 23, 32, 0.20), inset 0 1px 0 var(--nyx-specular-top)"
    };
    let danger_tint = if theme.mode.is_dark() { 18 } else { 10 };
    let badge_tint = if theme.mode.is_dark() { 16 } else { 10 };
    let flash_wash_tint = if theme.mode.is_dark() { 14 } else { 9 };

    // `.nyx-nav-title` serves as both rail item title and sub-card heading across 170+ widgets:
    // keep it at `1.0×` base size (`13.5px` default) so headings always outrank `12px` captions.
    let nav_title_px = ((theme.base_size_px * 1.0).max(12.5) * 10.0).round() / 10.0;
    let nav_sub_px = ((theme.base_size_px * 0.76).max(9.5) * 10.0).round() / 10.0;
    let badge_px = ((theme.base_size_px * 0.76).max(9.5) * 10.0).round() / 10.0;
    let kbd_px = ((theme.base_size_px * 0.79).max(10.0) * 10.0).round() / 10.0;
    let metric_big_px = ((theme.base_size_px * 1.43).max(16.0) * 10.0).round() / 10.0;
    let metric_sm_px = ((theme.base_size_px * 0.86).max(10.5) * 10.0).round() / 10.0;
    let code_px = ((theme.base_size_px * 0.86).max(10.5) * 10.0).round() / 10.0;

    let studio_extra = format!(
        r#"
/* === Selandia Studio (`com.selandianyx.Studio`) === */
window.nyx-studio-window {{
  color: var(--nyx-ink);
}}

.nyx-studio-headerbar {{
  background-color: var(--nyx-surface-low);
  color: var(--nyx-ink);
  border-bottom: 1px solid var(--nyx-border-subtle);
  min-height: 44px;
}}

.nyx-studio-rail {{
  background-color: var(--nyx-surface-low);
  border-right: 1px solid var(--nyx-border-subtle);
  min-width: 240px;
  padding: 10px 10px;
}}

window.nyx-studio-window.archetype-soft .nyx-studio-rail {{
  background-color: var(--nyx-surface-card);
  border-right: 1px solid var(--nyx-border-subtle);
  padding: 12px 12px;
}}

window.nyx-studio-window.archetype-soft .nyx-domain-card {{
  border-color: var(--nyx-border-subtle);
}}

window.nyx-studio-window.archetype-chamfer .nyx-studio-rail {{
  background-color: var(--nyx-sunken);
  border-right: 2px solid var(--nyx-border-strong);
  padding: 8px 8px;
}}

window.nyx-studio-window.archetype-chamfer .nyx-domain-card,
window.nyx-studio-window.archetype-chamfer .nyx-domain-hero {{
  border-color: var(--nyx-border-strong);
}}

.nyx-jump-trigger {{
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink-secondary);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {ctrl_r}px;
  padding: 5px 10px;
  min-height: 30px;
  {motion}
}}

.nyx-jump-trigger:hover {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border-color: var(--nyx-accent);
}}

.nyx-jump-trigger:active {{
  background-color: var(--nyx-sunken);
  {press_scale}
}}

.nyx-jump-trigger:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 1px;
}}

.nyx-nav-list {{
  background-color: transparent;
}}

.nyx-nav-list > row {{
  background-color: transparent;
  border-radius: {nav_radius}px;
  padding: 0;
  margin: 1px 0;
}}

/* Grouped rail section headers: non-selectable rows with no hover/selection chrome */
.nyx-nav-list > row.nyx-nav-group-row,
.nyx-nav-list > row.nyx-nav-group-row:hover,
.nyx-nav-list > row.nyx-nav-group-row:selected {{
  background-color: transparent;
  margin: 8px 0 2px 0;
  padding: 0;
}}

.nyx-nav-group-hdr {{
  font-size: {nav_sub_px}px;
  font-weight: 700;
  letter-spacing: 0.06em;
  color: var(--nyx-ink-muted);
  padding: 0 10px;
}}

.nyx-nav-icon {{
  color: var(--nyx-ink-muted);
  {motion}
}}

.nyx-nav-list > row:hover .nyx-nav-icon {{
  color: var(--nyx-ink);
}}

.nyx-nav-list > row:selected .nyx-nav-icon {{
  color: var(--nyx-accent);
}}

.nyx-nav-row {{
  background-color: transparent;
  color: var(--nyx-ink-secondary);
  border: 1px solid transparent;
  border-radius: {nav_radius}px;
  padding: {nav_row_pad_v}px 10px;
  {motion}
}}

.nyx-nav-list > row:hover .nyx-nav-row {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border-color: var(--nyx-border-subtle);
}}

.nyx-nav-list > row:active .nyx-nav-row {{
  background-color: var(--nyx-sunken);
  {press_scale}
}}

.nyx-nav-list > row:focus-visible .nyx-nav-row {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: -2px;
}}

.nyx-nav-list > row:selected .nyx-nav-row,
.nyx-nav-row.active {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  {selected_spine_rule}
}}

.nyx-nav-title {{
  font-size: {nav_title_px}px;
  font-weight: 700;
  color: var(--nyx-ink);
}}

.nyx-nav-subtitle {{
  font-size: {nav_sub_px}px;
  color: var(--nyx-ink-muted);
}}

.nyx-rail-footer-card {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  padding: 7px 10px;
}}

/* Editorial Asymmetric Content Viewport */
.nyx-studio-viewport {{
  background-color: transparent;
}}

.nyx-domain-page {{
  padding: 16px 20px 26px 20px;
}}

.nyx-domain-hero {{
  background-color: var(--nyx-surface-card);
  border: {border_w}px solid var(--nyx-border-strong);
  {hero_spine_rule}
  border-radius: {card_r}px;
  padding: 14px 18px;
  box-shadow: {hero_shadow};
}}

.nyx-domain-card {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  padding: {card_pad}px;
  box-shadow: {card_shadow};
  {motion}
}}

.nyx-domain-card:hover {{
  border-color: var(--nyx-border-strong);
}}

.nyx-domain-card.jump-flash {{
  background-color: color-mix(in oklab, var(--nyx-accent) {flash_wash_tint}%, var(--nyx-surface-card));
  border-color: var(--nyx-accent);
  outline: 2px solid var(--nyx-accent);
  outline-offset: 2px;
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nyx-accent) 22%, transparent);
}}

.nyx-subcard,
button.nyx-subcard {{
  background-image: none;
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-subtle);
  border-radius: {ctrl_r}px;
  box-shadow: {subcard_shadow};
  padding: 10px 12px;
  {motion}
}}

button.nyx-subcard:hover,
.nyx-subcard:hover {{
  border-color: var(--nyx-border-strong);
}}

button.nyx-subcard:hover {{
  background-color: var(--nyx-surface-highest);
  border-color: var(--nyx-accent);
}}

button.nyx-subcard:active {{
  background-color: var(--nyx-sunken);
  {press_scale}
}}

button.nyx-subcard:focus-visible,
.nyx-subcard:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: -2px;
}}

.nyx-subcard.selected,
button.nyx-subcard.selected {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  {selected_spine_rule}
}}

.nyx-stream-row {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 8px 11px;
  {motion}
}}

.nyx-stream-row:hover {{
  border-color: var(--nyx-border-strong);
}}

/* Archetype, Preset & Wallpaper Studio Cards */
.nyx-archetype-card,
.nyx-preset-card {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {card_r}px;
  padding: 9px 11px;
  {motion}
}}

.nyx-archetype-card:hover,
.nyx-preset-card:hover {{
  border-color: var(--nyx-accent);
  background-color: var(--nyx-surface-highest);
}}

.nyx-archetype-card.selected,
.nyx-preset-card.selected {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  outline: 2px solid var(--nyx-accent);
  outline-offset: -2px;
}}

.nyx-wallpaper-tile {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {ctrl_r}px;
  padding: 5px;
  {motion}
}}

.nyx-wallpaper-tile:hover {{
  border-color: var(--nyx-accent);
}}

.nyx-wallpaper-tile.active {{
  border-color: var(--nyx-accent);
  background-color: var(--nyx-surface-high);
}}

.nyx-wallpaper-tile.selected {{
  border-color: var(--nyx-accent);
  background-color: var(--nyx-accent-container);
  outline: 2px solid var(--nyx-accent);
  outline-offset: -2px;
}}

/* Tactile Pills, Danger Actions, Swatches, Status Badges & <kbd> Keycaps */
.nyx-pill-btn {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  padding: 4px 10px;
  min-height: 28px;
  font-weight: 600;
  {motion}
}}

.nyx-pill-btn:hover {{
  border-color: var(--nyx-accent);
  color: var(--nyx-ink);
}}

.nyx-pill-btn.active,
.nyx-pill-btn:checked {{
  background-color: var(--nyx-accent);
  color: var(--nyx-on-accent);
  border-color: var(--nyx-accent);
  font-weight: 700;
}}

.nyx-action-primary {{
  background-color: var(--nyx-accent);
  color: var(--nyx-on-accent);
  border: 1px solid var(--nyx-accent);
  border-radius: {ctrl_r}px;
  padding: 6px 13px;
  min-height: 30px;
  font-weight: 700;
  {motion}
}}

.nyx-action-primary:hover {{
  background-color: var(--nyx-accent-hover);
}}

.nyx-action-danger {{
  background-color: color-mix(in oklab, var(--nyx-error) {danger_tint}%, var(--nyx-surface-high));
  color: var(--nyx-error);
  border: 1px solid var(--nyx-error);
  border-radius: {ctrl_r}px;
  padding: 5px 11px;
  min-height: 28px;
  font-weight: 700;
  {motion}
}}

.nyx-action-danger:hover {{
  background-color: var(--nyx-error);
  color: var(--nyx-on-error);
}}

.nyx-pill-btn:active,
.nyx-swatch-chip:active,
.nyx-preset-card:active,
.nyx-archetype-card:active,
.nyx-wallpaper-tile:active {{
  background-color: var(--nyx-sunken);
  {press_scale}
}}

.nyx-action-primary:active,
.nyx-pill-btn.active:active,
.nyx-pill-btn:checked:active {{
  background-color: color-mix(in oklab, var(--nyx-accent) 82%, black);
  color: var(--nyx-on-accent);
  {press_scale}
}}

.nyx-action-danger:active {{
  background-color: var(--nyx-error);
  color: var(--nyx-on-error);
  {press_scale}
}}

.nyx-pill-btn:focus-visible,
.nyx-action-primary:focus-visible,
.nyx-action-danger:focus-visible,
.nyx-swatch-chip:focus-visible,
.nyx-preset-card:focus-visible,
.nyx-archetype-card:focus-visible,
.nyx-wallpaper-tile:focus-visible,
menubutton.nyx-cpu-menu > button:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 1px;
}}

.nyx-pill-btn:disabled,
.nyx-action-primary:disabled,
.nyx-action-danger:disabled,
.nyx-swatch-chip:disabled {{
  opacity: 0.45;
}}

menubutton.nyx-cpu-menu > button {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  padding: 4px 10px;
  min-height: 28px;
  font-weight: 600;
  {motion}
}}

menubutton.nyx-cpu-menu > button:hover {{
  border-color: var(--nyx-accent);
  background-color: var(--nyx-surface-highest);
  color: var(--nyx-ink);
}}

menubutton.nyx-cpu-menu > button:active {{
  background-color: var(--nyx-sunken);
  {press_scale}
}}

menubutton.nyx-cpu-menu.active > button {{
  background-color: var(--nyx-accent);
  color: var(--nyx-on-accent);
  border-color: var(--nyx-accent);
  font-weight: 700;
}}

.nyx-cpu-popover-body {{
  padding: 6px;
}}

.nyx-swatch-chip {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px 6px;
  min-width: 78px;
  min-height: 28px;
}}

.nyx-swatch-chip:hover {{
  border-color: var(--nyx-accent);
}}

.nyx-badge {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {badge_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink-secondary);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  padding: 2px 7px;
}}

.nyx-badge-accent {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
}}

.nyx-badge-ok {{
  background-color: color-mix(in oklab, var(--nyx-success) {badge_tint}%, var(--nyx-sunken));
  color: var(--nyx-success);
  border-color: var(--nyx-success);
}}

.nyx-badge-warn {{
  background-color: color-mix(in oklab, var(--nyx-warning) {badge_tint}%, var(--nyx-sunken));
  color: var(--nyx-warning);
  border-color: var(--nyx-warning);
}}

.nyx-badge-err {{
  background-color: color-mix(in oklab, var(--nyx-error) {badge_tint}%, var(--nyx-sunken));
  color: var(--nyx-error);
  border-color: var(--nyx-error);
}}

/* Borderless inline badge variant used inside pill buttons to prevent pill-inside-pill chrome */
.nyx-badge.nyx-badge-inline {{
  background-color: transparent;
  border-color: transparent;
  padding: 0 2px;
}}

.nyx-empty-state {{
  background-color: var(--nyx-sunken);
  border: 1px dashed var(--nyx-border-strong);
  border-radius: {card_r}px;
  padding: 20px 18px;
}}

.nyx-kbd {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {kbd_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {ctrl_r}px;
  box-shadow: 0 2px 0 0 var(--nyx-border-strong);
  padding: 2px 7px;
  min-width: 22px;
}}

/* Telemetry Metric Readouts & Progress Bars */
.nyx-metric-big {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {metric_big_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nyx-ink);
}}

.nyx-metric-sm {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {metric_sm_px}px;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nyx-ink-secondary);
}}

progressbar.nyx-meter trough {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  min-height: 8px;
}}

progressbar.nyx-meter progress {{
  background-color: var(--nyx-accent);
  border-radius: {pill_r}px;
  min-height: 8px;
}}

progressbar.nyx-meter.secondary progress {{
  background-color: var(--nyx-secondary);
}}

progressbar.nyx-meter.warn progress {{
  background-color: var(--nyx-warning);
}}

progressbar.nyx-meter.err progress {{
  background-color: var(--nyx-error);
}}

/* Canvas & Monospace Code / Log Inspector */
.nyx-canvas-frame {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {card_r}px;
  padding: 4px;
}}

textview.nyx-code-editor,
textview.nyx-code-editor text {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {code_px}px;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: {sunken};
  color: {ink};
  caret-color: {accent};
}}

.nyx-code-scroll {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {ctrl_r}px;
}}

/* Ctrl+K Command & Setting Jump Overlay */
.nyx-jump-scrim {{
  background-color: {modal_scrim};
}}

.nyx-jump-dialog {{
  background-color: var(--nyx-surface-highest);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-accent);
  border-radius: {win_r}px;
  box-shadow: {modal_shadow};
  padding: 14px;
  margin: 44px 24px 24px 24px;
}}

.nyx-jump-list {{
  background-color: transparent;
}}

.nyx-jump-list > row {{
  background-color: transparent;
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  margin: 2px 0;
  {motion}
}}

.nyx-jump-list > row:hover {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
}}

.nyx-jump-list > row:selected {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  {selected_spine_rule}
}}

/* 10-Second Auto-Revert Display Safety Banner / Modal */
.nyx-revert-scrim {{
  background-color: {revert_scrim};
}}

.nyx-revert-dialog {{
  background-color: var(--nyx-surface-highest);
  color: var(--nyx-ink);
  border: 2px solid var(--nyx-warning);
  border-radius: {win_r}px;
  box-shadow: {revert_shadow};
  padding: 20px 24px;
  margin: 32px;
}}

/* Home Overview: machine stat tiles & header navigation back button */
.nyx-home-stat {{
  padding: 10px 12px;
}}

.nyx-home-stat-btn,
button.nyx-home-stat-btn {{
  background-image: none;
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {subcard_shadow};
  padding: 10px 12px;
  {motion}
}}

.nyx-home-stat-btn:hover,
button.nyx-home-stat-btn:hover {{
  background-color: var(--nyx-surface-highest);
  border-color: var(--nyx-accent);
}}

.nyx-home-stat-btn:active,
button.nyx-home-stat-btn:active {{
  background-color: var(--nyx-sunken);
  border-color: var(--nyx-accent);
  {press_scale}
}}

.nyx-home-stat-btn:focus-visible,
button.nyx-home-stat-btn:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 1px;
}}

button.nyx-nav-back-btn {{
  background-image: none;
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  padding: 4px 8px;
  min-width: 28px;
  min-height: 28px;
  {motion}
}}

button.nyx-nav-back-btn:hover {{
  background-color: var(--nyx-surface-highest);
  border-color: var(--nyx-accent);
  color: var(--nyx-accent);
}}

button.nyx-nav-back-btn:active {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
}}

button.nyx-nav-back-btn:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 1px;
}}

button.nyx-nav-back-btn:disabled {{
  background-color: transparent;
  border-color: var(--nyx-border-subtle);
  color: var(--nyx-ink-muted);
  opacity: 0.42;
}}

.nyx-home-stat-icon,
.nyx-launch-icon {{
  color: var(--nyx-accent);
}}

/* Home Overview: actionable health / one-click auto-fix strip */
.nyx-autofix-banner {{
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-strong);
  border-left: {banner_spine_w}px solid var(--nyx-border-strong);
  border-radius: {card_r}px;
  padding: 12px 14px;
  {motion}
}}

.nyx-autofix-banner.pending {{
  background-color: color-mix(in oklab, var(--nyx-accent) 8%, var(--nyx-surface-high));
  border-color: var(--nyx-border-strong);
  border-left: {banner_spine_w}px solid var(--nyx-accent);
}}

.nyx-autofix-banner.ok {{
  background-color: color-mix(in oklab, var(--nyx-success) {badge_tint}%, var(--nyx-surface-high));
  border-color: var(--nyx-success);
  border-left: {banner_spine_w}px solid var(--nyx-success);
}}

.nyx-autofix-banner.warn {{
  background-color: color-mix(in oklab, var(--nyx-warning) {badge_tint}%, var(--nyx-surface-high));
  border-color: var(--nyx-warning);
  border-left: {banner_spine_w}px solid var(--nyx-warning);
}}

button.nyx-autofix-trigger,
.nyx-autofix-trigger {{
  background-image: none;
  background-color: transparent;
  border: none;
  box-shadow: none;
  border-radius: {ctrl_r}px;
  padding: 2px 6px;
  {motion}
}}

.nyx-autofix-trigger:hover {{
  background-color: var(--nyx-glass-hover);
}}

.nyx-autofix-trigger:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 2px;
}}

.nyx-autofix-banner.jump-flash {{
  background-color: color-mix(in oklab, var(--nyx-accent) {flash_wash_tint}%, var(--nyx-surface-high));
  border-color: var(--nyx-accent);
  outline: 2px solid var(--nyx-accent);
  outline-offset: 2px;
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nyx-accent) 22%, transparent);
}}

.nyx-autofix-icon {{
  color: var(--nyx-ink-muted);
}}

.nyx-autofix-banner.ok .nyx-autofix-icon {{
  color: var(--nyx-success);
}}

.nyx-autofix-banner.warn .nyx-autofix-icon {{
  color: var(--nyx-warning);
}}

.nyx-autofix-row {{
  background-color: var(--nyx-surface-card);
  border: 1px solid var(--nyx-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 8px 10px;
}}

/* Home Overview: tactile quick-control tiles & launchpad cards */
button.nyx-quick-tile,
button.nyx-launch-card {{
  background-image: none;
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {subcard_shadow};
  {motion}
}}

button.nyx-quick-tile {{
  padding: 12px 12px 11px 12px;
  min-height: 72px;
}}

button.nyx-launch-card {{
  padding: 14px 16px;
  min-height: 64px;
}}

button.nyx-quick-tile:hover,
button.nyx-launch-card:hover {{
  background-color: var(--nyx-surface-highest);
  border-color: var(--nyx-accent);
}}

button.nyx-quick-tile:active,
button.nyx-launch-card:active {{
  background-color: var(--nyx-sunken);
  {press_scale}
}}

button.nyx-quick-tile.active {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  {selected_spine_rule}
}}

button.nyx-quick-tile:focus-visible,
button.nyx-launch-card:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 1px;
}}

button.nyx-quick-tile:disabled,
button.nyx-launch-card:disabled {{
  opacity: 0.5;
}}

.nyx-quick-tile-icon,
.nyx-quick-tile-arrow {{
  color: var(--nyx-ink-muted);
}}

button.nyx-quick-tile.active .nyx-quick-tile-icon {{
  color: var(--nyx-accent);
}}

/* Reusable in-page segmented sub-tab bar (`build_subtab_bar`) with concentric inner radii */
.nyx-subtab-bar {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-border-strong);
  border-radius: {pill_r}px;
  padding: 3px;
}}

button.nyx-subtab-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nyx-ink-secondary);
  border: 1px solid transparent;
  border-radius: {subtab_inner_r}px;
  box-shadow: none;
  padding: 4px 11px;
  min-height: 28px;
  font-weight: 600;
  {motion}
}}

button.nyx-subtab-btn:hover {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
}}

button.nyx-subtab-btn:active {{
  background-color: var(--nyx-sunken);
  {press_scale}
}}

button.nyx-subtab-btn.active {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  font-weight: 700;
}}

button.nyx-subtab-btn:focus-visible {{
  outline: 2px solid var(--nyx-accent);
  outline-offset: 1px;
}}
"#,
        nav_title_px = nav_title_px,
        nav_sub_px = nav_sub_px,
        badge_px = badge_px,
        kbd_px = kbd_px,
        metric_big_px = metric_big_px,
        metric_sm_px = metric_sm_px,
        code_px = code_px,
        danger_tint = danger_tint,
        badge_tint = badge_tint,
        flash_wash_tint = flash_wash_tint,
        modal_scrim = modal_scrim,
        revert_scrim = revert_scrim,
        modal_shadow = modal_shadow,
        revert_shadow = revert_shadow,
        banner_spine_w = banner_spine_w,
        selected_spine_rule = selected_spine_rule,
        hero_spine_rule = hero_spine_rule,
        press_scale = press_scale,
        card_r = card_r,
        ctrl_r = ctrl_r,
        nav_radius = nav_radius,
        nav_row_pad_v = nav_pad_v.saturating_sub(1),
        card_pad = card_pad,
        pill_r = pill_r,
        subtab_inner_r = subtab_inner_r,
        win_r = win_r,
        border_w = border_w,
        motion = motion,
        mono = theme.mono_family,
        cjk = theme.cjk_fallback_family,
        sunken = r.surface_sunken,
        ink = r.ink,
        accent = r.accent,
    );

    css.push_str(&flatten_nyx_css(&studio_extra, theme));
    css
}

/// Verify statically that `css` contains zero forbidden Web-only properties.
pub fn check_css_blacklist(css: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let lower = css.to_ascii_lowercase();
    for forbidden in FORBIDDEN_GTK4_CSS_PROPERTIES {
        if lower.contains(forbidden) {
            violations.push(format!("forbidden Web CSS token found: '{forbidden}'"));
        }
    }
    if !lower.contains("\"tnum\"") {
        violations.push("missing tabular numeral OpenType feature '\"tnum\"'".into());
    }
    violations
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::{ColorMode, EyeCareMode, find_preset};

    #[test]
    fn studio_css_defines_on_error_and_preserves_soft_tactile_accent_border() {
        let soft = find_preset("miku_snow")
            .unwrap()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let css = generate_studio_css(&soft);
        assert!(css.contains(&format!("color: {};", soft.roles.on_error)));
        assert!(selandia_design::find_gtk416_css_tokens(&css).is_empty());
        let active_block = css
            .split(".nyx-rail-workspace.active")
            .nth(1)
            .and_then(|s| s.split('}').next())
            .expect("missing .nyx-rail-workspace.active block");
        assert!(!active_block.contains("hairline-strong"));
    }

    #[test]
    fn home_rail_and_subtab_styles_exist_and_pass_blacklist_for_all_presets() {
        for preset in selandia_design::all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                for profile in [
                    CornerProfile::ArchitecturalCrisp,
                    CornerProfile::SoftTactile,
                    CornerProfile::TechnicalChamfer,
                ] {
                    let theme = preset
                        .resolve(mode, EyeCareMode::Comfort, false)
                        .with_corner_profile(profile);
                    let css = generate_studio_css(&theme);
                    let hits = check_css_blacklist(&css);
                    assert!(hits.is_empty(), "{} {mode:?} {profile:?}: {hits:?}", preset.id);
                    for cls in [
                        ".nyx-quick-tile",
                        ".nyx-launch-card",
                        ".nyx-home-stat-btn",
                        ".nyx-nav-back-btn",
                        ".jump-flash",
                        ".nyx-autofix-banner",
                        ".nyx-autofix-banner.ok",
                        ".nyx-autofix-banner.warn",
                        ".nyx-nav-group-hdr",
                        ".nyx-nav-icon",
                        ".nyx-subtab-bar",
                        ".nyx-subtab-btn.active",
                    ] {
                        assert!(css.contains(cls), "missing {cls} in {}", preset.id);
                    }
                }
            }
        }
    }
}
