//! GTK 4.12+ zero-warning static flattened stylesheet generator for `niridesk-studio`
//! (`org.niridesk.Studio`).
//!
//! Enforces the GTK 4.12 CSS blacklist (zero Web-only properties and zero GTK 4.16+ `var(--*)` /
//! `color-mix()` / `:root` / `@media` syntax) and layers structural archetype geometry
//! (`ArchitecturalCrisp` / `SoftTactile` / `TechnicalChamfer`) and tabular OpenType numerals
//! (`"tnum" 1`) onto `niridesk_design::generate_shell_gtk4_css`.
//!
//! Also styles the grouped navigation rail (`.nd-nav-group-hdr`, `.nd-nav-icon`), the Home
//! overview (`.nd-quick-tile`, `.nd-launch-card`, `.nd-autofix-banner`, `.nd-home-stat`) and
//! the reusable segmented sub-tab bar (`.nd-subtab-bar` / `.nd-subtab-btn`). Layout spacing is
//! always done with widget `spacing`/`margin`/`padding`, never the forbidden Web `gap:` property.

use niridesk_design::{CornerProfile, ResolvedTheme, flatten_niridesk_css, generate_shell_gtk4_css};
use niridesk_ipc::UiLocale;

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

/// Return the structural CSS class applied to `.nd-studio-window` for a given `CornerProfile`.
pub const fn archetype_css_class(profile: CornerProfile) -> &'static str {
    match profile {
        CornerProfile::ArchitecturalCrisp => "archetype-crisp",
        CornerProfile::SoftTactile => "archetype-soft",
        CornerProfile::TechnicalChamfer => "archetype-chamfer",
    }
}

/// Pure single-language `(title, description, short_badge)` for a `CornerProfile` in `locale`.
/// Density (control heights, row heights, font sizes) stays frozen across all 3 archetypes so
/// switching geometry changes visual character (corners, borders, spine, shadow) without density jitter.
pub const fn archetype_labels(
    profile: CornerProfile,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match (profile, locale) {
        (CornerProfile::ArchitecturalCrisp, UiLocale::ZhCn) => (
            "建筑锐角",
            "48px 悬浮岛栏，8px 精密折角与双色强调脊线",
            "48px 建筑锐角",
        ),
        (CornerProfile::SoftTactile, UiLocale::ZhCn) => (
            "温润触感",
            "52px 悬浮岛栏，14px 柔和圆角与胶囊控件",
            "52px 温润触感",
        ),
        (CornerProfile::TechnicalChamfer, UiLocale::ZhCn) => (
            "工程切角",
            "44px 紧致侧栏，2px 利落切角边框与硬朗轮廓",
            "44px 工程切角",
        ),
        (CornerProfile::ArchitecturalCrisp, UiLocale::EnUs) => (
            "Architectural Crisp",
            "48px crisp island rail, 8px corners, and dual accent spine",
            "48px Crisp",
        ),
        (CornerProfile::SoftTactile, UiLocale::EnUs) => (
            "Soft Tactile",
            "52px floating island rail, 14px soft corners, and pill controls",
            "52px Tactile",
        ),
        (CornerProfile::TechnicalChamfer, UiLocale::EnUs) => (
            "Technical Chamfer",
            "44px compact HUD rail, 2px chamfered frames, and crisp lines",
            "44px Chamfer",
        ),
    }
}

/// Generate the complete GTK 4.12+ static flattened CSS for `niridesk-studio` combining
/// `niridesk-design` base tokens with fixed `240px` rail, 3-tier surface system
/// (`.nd-domain-card` / borderless `.nd-list` > `.nd-row` / `.nd-tile`), GTK content-box
/// calibrated control heights (`28px` compact / `32px` default), unified `.nd-segmented` radio
/// bars, `.nd-disclosure` expanders, and `Ctrl+K` jump overlay.
pub fn generate_studio_css(theme: &ResolvedTheme) -> String {
    let mut css = generate_shell_gtk4_css(theme);
    let g = &theme.geometry;
    let r = &theme.roles;

    // Honor `g.accent_spine_px` faithfully: `0` in `SoftTactile` omits harsh vertical side stripes,
    // while `ArchitecturalCrisp` / `TechnicalChamfer` render crisp `3px` architectural spines.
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
    let card_r = g.card_radius_px;
    let ctrl_r = g.control_radius_px;
    let win_r = g.window_radius_px;
    let border_w = g.border_width_px;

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

    let studio_extra = format!(
        r#"
/* === NiriDesk Studio (`org.niridesk.Studio`) === */
window.nd-studio-window {{
  color: var(--nd-ink);
}}

.nd-studio-headerbar {{
  background-color: var(--nd-surface-low);
  color: var(--nd-ink);
  border-bottom: 1px solid var(--nd-border-subtle);
  min-height: 44px;
}}

.nd-studio-rail {{
  background-color: var(--nd-surface-low);
  border-right: 1px solid var(--nd-border-subtle);
  min-width: 224px;
  padding: 8px 8px;
}}

window.nd-studio-window.archetype-soft .nd-studio-rail {{
  background-color: var(--nd-surface-card);
  border-right: 1px solid var(--nd-border-subtle);
  padding: 8px 8px;
}}

window.nd-studio-window.archetype-soft .nd-domain-card {{
  border-color: var(--nd-border-subtle);
}}

window.nd-studio-window.archetype-chamfer .nd-studio-rail {{
  background-color: var(--nd-sunken);
  border-right: 1px solid var(--nd-border-strong);
  padding: 8px 8px;
}}

window.nd-studio-window.archetype-chamfer .nd-domain-card,
window.nd-studio-window.archetype-chamfer .nd-domain-hero {{
  border-color: var(--nd-border-strong);
}}

.nd-jump-trigger {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px 8px;
  min-height: 22px;
  font-size: {ctrl_sm_px}px;
  {motion}
}}

.nd-jump-trigger:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border-color: var(--nd-accent);
}}

.nd-jump-trigger:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

.nd-jump-trigger:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

.nd-nav-list {{
  background-color: transparent;
}}

.nd-nav-list > row {{
  background-color: transparent;
  border-radius: {nav_radius}px;
  padding: 0;
  margin: 1px 0;
}}

/* Grouped rail section headers: non-selectable rows with no hover/selection chrome */
.nd-nav-list > row.nd-nav-group-row,
.nd-nav-list > row.nd-nav-group-row:hover,
.nd-nav-list > row.nd-nav-group-row:selected {{
  background-color: transparent;
  margin: 10px 0 2px 0;
  padding: 0;
}}

.nd-nav-group-hdr {{
  font-size: {nav_sub_px}px;
  font-weight: 700;
  letter-spacing: 0.06em;
  color: var(--nd-ink-muted);
  padding: 0 10px;
}}

/* Fixed 24x24px rounded-square category badge: 14px icon + 5px padding on all sides */
.nd-nav-badge {{
  min-width: 14px;
  min-height: 14px;
  padding: 5px;
  border-radius: {nav_badge_r}px;
  {motion}
}}

.nd-nav-badge.tone-accent {{
  background-color: var(--nd-accent-container);
}}
.nd-nav-badge.tone-accent .nd-nav-icon {{
  color: var(--nd-accent);
}}

.nd-nav-badge.tone-sky {{
  background-color: {nav_sky_bg};
}}
.nd-nav-badge.tone-sky .nd-nav-icon {{
  color: {nav_sky_fg};
}}

.nd-nav-badge.tone-mint {{
  background-color: {nav_mint_bg};
}}
.nd-nav-badge.tone-mint .nd-nav-icon {{
  color: {nav_mint_fg};
}}

.nd-nav-badge.tone-peach {{
  background-color: {nav_peach_bg};
}}
.nd-nav-badge.tone-peach .nd-nav-icon {{
  color: {nav_peach_fg};
}}

.nd-nav-badge.tone-mauve {{
  background-color: {nav_mauve_bg};
}}
.nd-nav-badge.tone-mauve .nd-nav-icon {{
  color: {nav_mauve_fg};
}}

.nd-nav-icon {{
  color: var(--nd-ink-muted);
  {motion}
}}

.nd-nav-list > row:hover .nd-nav-icon {{
  color: var(--nd-ink);
}}

.nd-nav-list > row:selected .nd-nav-badge {{
  background-color: var(--nd-accent);
}}

.nd-nav-list > row:selected .nd-nav-icon {{
  color: var(--nd-on-accent);
}}

/* 34px outer height nav rows with 24px pastel category icon badge */
.nd-nav-row {{
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: 1px solid transparent;
  border-radius: {nav_radius}px;
  padding: 4px 8px;
  min-height: 24px;
  {motion}
}}

.nd-nav-list > row:hover .nd-nav-row {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border-color: var(--nd-border-subtle);
}}

.nd-nav-list > row:active .nd-nav-row {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

.nd-nav-list > row:focus-visible .nd-nav-row {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-nav-list > row:selected .nd-nav-row,
.nd-nav-row.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {selected_spine_rule}
}}

.nd-nav-title {{
  font-size: {nav_title_px}px;
  font-weight: 500;
  color: var(--nd-ink);
}}

.nd-nav-list > row:selected .nd-nav-title,
.nd-nav-row.active .nd-nav-title {{
  font-weight: 600;
}}

/* Decoupled in-card row/subsection title (calm weight 500 instead of shouting 700 bold) */
.nd-row-title {{
  font-size: {row_title_px}px;
  font-weight: 500;
  color: var(--nd-ink);
}}

.nd-row.selected .nd-row-title,
button.nd-row.selected .nd-row-title {{
  font-weight: 600;
}}

.nd-nav-subtitle {{
  font-size: {nav_sub_px}px;
  color: var(--nd-ink-muted);
}}

.nd-rail-footer-card {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 4px 8px;
}}

.nd-rail-status-line {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 3px 8px;
  min-height: 18px;
}}

.nd-status-dot {{
  background-color: var(--nd-ink-muted);
  border-radius: 999px;
  min-width: 7px;
  min-height: 7px;
}}

.nd-status-dot.ok {{
  background-color: var(--nd-success);
}}

.nd-status-dot.warn {{
  background-color: var(--nd-warning);
}}

.nd-status-dot.err {{
  background-color: var(--nd-error);
}}

/* Compact 28px icon-only HeaderBar actions (Theme Dark/Light & Locale toggle) */
button.nd-header-icon-btn {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px;
  min-width: 18px;
  min-height: 18px;
  {motion}
}}

button.nd-header-icon-btn:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
  color: var(--nd-accent);
}}

button.nd-header-icon-btn:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-header-icon-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

/* Editorial Asymmetric Content Viewport */
.nd-studio-viewport {{
  background-color: transparent;
}}

.nd-domain-page {{
  padding: 12px 20px 24px 20px;
}}

/* Compact single-line Context Bar (32px height: subtab bar on left + live status badge on right) */
.nd-context-bar {{
  min-height: 32px;
  padding: 0;
}}

/* Compact Home Overview top greeting + health status strip (no oversized hero box) */
.nd-home-header {{
  padding: 2px 2px 4px 2px;
  min-height: 36px;
}}

.nd-domain-hero {{
  background-color: var(--nd-surface-card);
  border: {border_w}px solid var(--nd-border-strong);
  {hero_spine_rule}
  border-radius: {card_r}px;
  padding: 10px 14px;
  box-shadow: {hero_shadow};
}}

/* T1 Surface: Domain Section Card (sole bordered elevated section container) */
.nd-domain-card {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  padding: {card_pad}px;
  box-shadow: {card_shadow};
  {motion}
}}

.nd-domain-card:hover {{
  border-color: var(--nd-border-strong);
}}

.nd-domain-card.jump-flash {{
  background-color: color-mix(in oklab, var(--nd-accent) {flash_wash_tint}%, var(--nd-surface-card));
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent);
}}

/* T2a Surface: Borderless Hairline-Separated List & Rows (eliminates Russian-doll boxes) */
.nd-list {{
  background-color: var(--nd-surface-high);
  border: none;
  border-radius: {ctrl_r}px;
  padding: 0;
}}

.nd-list > .nd-row,
.nd-list > button.nd-row {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: none;
  border-radius: 0;
  box-shadow: none;
  padding: 6px 12px;
  min-height: 24px;
  {motion}
}}

.nd-list > .nd-row:first-child,
.nd-list > button.nd-row:first-child {{
  border-top-left-radius: {ctrl_r}px;
  border-top-right-radius: {ctrl_r}px;
}}

.nd-list > .nd-row:last-child,
.nd-list > button.nd-row:last-child {{
  border-bottom-left-radius: {ctrl_r}px;
  border-bottom-right-radius: {ctrl_r}px;
}}

.nd-list > .nd-row:not(:last-child),
.nd-list > button.nd-row:not(:last-child) {{
  border-bottom: 1px solid var(--nd-border-subtle);
}}

.nd-list > .nd-row.compact,
.nd-list > button.nd-row.compact {{
  padding: 4px 10px;
  min-height: 22px;
}}

.nd-list > button.nd-row:hover,
.nd-list > .nd-row.interactive:hover {{
  background-color: var(--nd-glass-hover);
}}

.nd-list > button.nd-row:active {{
  background-color: var(--nd-sunken);
}}

.nd-list > button.nd-row:focus-visible,
.nd-list > .nd-row:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-list > .nd-row.selected,
.nd-list > button.nd-row.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  {selected_spine_rule}
}}

/* Windows-style Grouped Process Tree Rows inside `.nd-list` */
.nd-list > .nd-proc-group {{
  background-color: transparent;
  border: none;
  padding: 0;
}}

.nd-list > .nd-proc-group:not(:last-child) {{
  border-bottom: 1px solid var(--nd-border-subtle);
}}

.nd-proc-group-row {{
  background-color: transparent;
  color: var(--nd-ink);
  padding: 5px 10px;
  min-height: 28px;
  {motion}
}}

.nd-proc-group-row:hover {{
  background-color: var(--nd-glass-hover);
}}

.nd-proc-group-row.expanded {{
  background-color: var(--nd-surface-highest);
}}

button.nd-proc-chevron {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: none;
  border-radius: {ctrl_r}px;
  padding: 2px;
  min-width: 20px;
  min-height: 20px;
  {motion}
}}

button.nd-proc-chevron:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
}}

button.nd-proc-chevron:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

.nd-proc-count-badge {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-radius: {pill_r}px;
  padding: 1px 6px;
  font-size: {badge_px}px;
  font-weight: 600;
}}

.nd-proc-children {{
  background-color: var(--nd-sunken);
  border-top: 1px solid var(--nd-border-subtle);
  padding: 2px 0;
}}

.nd-proc-child-row {{
  background-color: transparent;
  color: var(--nd-ink);
  padding: 3px 10px;
  min-height: 24px;
  {motion}
}}

.nd-proc-child-row:not(:last-child) {{
  border-bottom: 1px solid var(--nd-border-subtle);
}}

.nd-proc-child-row:hover {{
  background-color: var(--nd-glass-hover);
}}

.nd-proc-tree-guide {{
  color: var(--nd-ink-muted);
  font-size: {badge_px}px;
  font-weight: 500;
  min-width: 14px;
}}

.nd-radio-dot {{
  background-color: transparent;
  border: 1px solid var(--nd-ink-muted);
  border-radius: 999px;
  min-width: 8px;
  min-height: 8px;
  {motion}
}}

.nd-radio-dot.active {{
  background-color: var(--nd-accent);
  border-color: var(--nd-accent);
}}

/* T2b Surface: Grid Tiles (ONLY inside FlowBox/Grid, never stacked as full-width banners) */
.nd-tile-grid > flowboxchild {{
  padding: 0;
  margin: 0;
  background-color: transparent;
  border: none;
}}

.nd-tile,
button.nd-tile {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  box-shadow: {subcard_shadow};
  padding: 10px 12px;
  {motion}
}}

button.nd-tile:hover,
.nd-tile:hover {{
  border-color: var(--nd-border-strong);
}}

button.nd-tile:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

button.nd-tile:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-tile:focus-visible,
.nd-tile:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-tile.selected,
button.nd-tile.selected,
.nd-tile.active,
button.nd-tile.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {selected_spine_rule}
}}

/* T2c Surface: Recessed Inset (code editors, log viewers, visual canvases) */
.nd-inset {{
  background-color: var(--nd-sunken);
  border: none;
  border-radius: {ctrl_r}px;
  padding: 8px 10px;
}}

/* In-card Group Label (replaces nested subcards for sectioning inside a card) */
.nd-group-label {{
  font-size: {nav_sub_px}px;
  font-weight: 700;
  letter-spacing: 0.05em;
  color: var(--nd-ink-muted);
  margin-top: 4px;
  margin-bottom: 0;
}}

/* Unified Segmented 1-of-N Radio Control (28px outer height: 16 + 4 + 2 + bar 4 + 2 = 28px)
 * NOTE: GTK4 `GtkToggleButton` has CSS node name `button.toggle` (not `togglebutton`). */
.nd-segmented {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 2px;
}}

button.toggle.nd-seg-btn {{
  background-image: none;
  background-color: transparent;
  color: color-mix(in oklab, var(--nd-ink) 80%, transparent);
  border: 1px solid transparent;
  border-radius: {seg_inner_r}px;
  box-shadow: none;
  padding: 2px 9px;
  min-height: 16px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  {motion}
}}

button.toggle.nd-seg-btn:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.toggle.nd-seg-btn:checked {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 600;
}}

button.toggle.nd-seg-btn:checked:hover {{
  background-color: var(--nd-accent-hover);
  color: var(--nd-on-accent);
}}

button.toggle.nd-seg-btn:disabled {{
  opacity: 0.72;
}}

/* Keep active choice legible even in read-only preview or disabled states */
button.toggle.nd-seg-btn:checked:disabled {{
  opacity: 0.88;
}}

button.toggle.nd-seg-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

/* Progressive Disclosure (`.nd-disclosure`: Revealer-backed ToggleButton + legacy GtkExpander) */
.nd-disclosure,
expander-widget.nd-disclosure {{
  background-color: transparent;
  border: none;
}}

button.toggle.nd-disclosure-toggle {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  box-shadow: none;
  padding: 5px 10px;
  min-height: 20px;
  font-weight: 500;
  {motion}
}}

button.toggle.nd-disclosure-toggle:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-border-strong);
  color: var(--nd-ink);
}}

button.toggle.nd-disclosure-toggle:checked {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-border-strong);
  color: var(--nd-ink);
}}

button.toggle.nd-disclosure-toggle:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-disclosure-arrow {{
  color: var(--nd-ink-muted);
}}

expander-widget.nd-disclosure > box > title {{
  background-color: var(--nd-surface-high);
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  min-height: 20px;
  color: var(--nd-ink-secondary);
  font-weight: 500;
  {motion}
}}

expander-widget.nd-disclosure > box > title:hover {{
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
}}

expander-widget.nd-disclosure > box > title > expander {{
  color: var(--nd-ink-muted);
  min-width: 14px;
  min-height: 14px;
}}

/* Legacy `.nd-subcard` tightened as soft transition alias while domains migrate to `.nd-list`/`.nd-tile` */
.nd-subcard,
button.nd-subcard {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  box-shadow: {subcard_shadow};
  padding: 8px 10px;
  {motion}
}}

button.nd-subcard:hover,
.nd-subcard:hover {{
  border-color: var(--nd-border-strong);
}}

button.nd-subcard:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

button.nd-subcard:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-subcard:focus-visible,
.nd-subcard:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-subcard.selected,
button.nd-subcard.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {selected_spine_rule}
}}

.nd-stream-row {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 8px 11px;
  {motion}
}}

.nd-stream-row:hover {{
  border-color: var(--nd-border-strong);
}}

/* Archetype, Preset & Wallpaper Studio Cards */
.nd-archetype-card,
.nd-preset-card {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 9px 11px;
  {motion}
}}

.nd-archetype-card:hover,
.nd-preset-card:hover {{
  border-color: var(--nd-accent);
  background-color: var(--nd-surface-highest);
}}

.nd-archetype-card.selected,
.nd-preset-card.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-wallpaper-tile {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 5px;
  {motion}
}}

.nd-wallpaper-tile:hover {{
  border-color: var(--nd-accent);
}}

.nd-wallpaper-tile.active {{
  border-color: var(--nd-accent);
  background-color: var(--nd-surface-high);
}}

.nd-wallpaper-tile.selected {{
  border-color: var(--nd-accent);
  background-color: var(--nd-accent-container);
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

/* Tactile Pills, Danger Actions, Swatches, Status Badges & <kbd> Keycaps
 * GTK CSS content-box calibration:
 * - Compact `.nd-pill-btn`: min-height 18 + pad 4*2 + border 1*2 = 28px outer
 * - Default `.nd-action-primary` / `.nd-action-danger`: min-height 22 + pad 4*2 + border 1*2 = 32px outer */
.nd-pill-btn {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 4px 10px;
  min-height: 18px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  {motion}
}}

.nd-pill-btn:hover {{
  border-color: var(--nd-accent);
  color: var(--nd-ink);
}}

.nd-pill-btn.active,
.nd-pill-btn:checked {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 600;
}}

.nd-pill-btn.active:disabled,
.nd-pill-btn:checked:disabled {{
  opacity: 0.85;
}}

.nd-pill-btn.icon-only {{
  padding: 4px;
  min-width: 18px;
  min-height: 18px;
}}

.nd-action-primary {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border: 1px solid var(--nd-accent);
  border-radius: {ctrl_r}px;
  padding: 4px 12px;
  min-height: 22px;
  font-weight: 600;
  {motion}
}}

.nd-action-primary:hover {{
  background-color: var(--nd-accent-hover);
}}

.nd-action-danger {{
  background-color: color-mix(in oklab, var(--nd-error) {danger_tint}%, var(--nd-surface-high));
  color: var(--nd-error);
  border: 1px solid var(--nd-error);
  border-radius: {ctrl_r}px;
  padding: 4px 10px;
  min-height: 18px;
  font-size: {ctrl_sm_px}px;
  font-weight: 600;
  {motion}
}}

.nd-action-danger:hover {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
}}

.nd-pill-btn:active,
.nd-swatch-chip:active,
.nd-preset-card:active,
.nd-archetype-card:active,
.nd-wallpaper-tile:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

.nd-action-primary:active,
.nd-pill-btn.active:active,
.nd-pill-btn:checked:active {{
  background-color: color-mix(in oklab, var(--nd-accent) 82%, black);
  color: var(--nd-on-accent);
  {press_scale}
}}

.nd-action-danger:active {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  {press_scale}
}}

.nd-pill-btn:focus-visible,
.nd-action-primary:focus-visible,
.nd-action-danger:focus-visible,
.nd-swatch-chip:focus-visible,
.nd-preset-card:focus-visible,
.nd-archetype-card:focus-visible,
.nd-wallpaper-tile:focus-visible,
menubutton.nd-cpu-menu > button:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

.nd-pill-btn:disabled,
.nd-action-primary:disabled,
.nd-action-danger:disabled,
.nd-swatch-chip:disabled {{
  opacity: 0.68;
}}

menubutton.nd-cpu-menu > button {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 4px 10px;
  min-height: 18px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  {motion}
}}

menubutton.nd-cpu-menu > button:hover {{
  border-color: var(--nd-accent);
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
}}

menubutton.nd-cpu-menu > button:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

menubutton.nd-cpu-menu.active > button {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

.nd-cpu-popover-body {{
  padding: 6px;
}}

.nd-swatch-chip {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px 6px;
  min-width: 78px;
  min-height: 28px;
}}

.nd-swatch-chip:hover {{
  border-color: var(--nd-accent);
}}

.nd-badge {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {badge_px}px;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nd-sunken);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 1px 6px;
}}

.nd-badge-accent {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

.nd-badge-ok {{
  background-color: color-mix(in oklab, var(--nd-success) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-success);
  border-color: var(--nd-success);
}}

.nd-badge-warn {{
  background-color: color-mix(in oklab, var(--nd-warning) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-warning);
  border-color: var(--nd-warning);
}}

.nd-badge-err {{
  background-color: color-mix(in oklab, var(--nd-error) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-error);
  border-color: var(--nd-error);
}}

/* AA-verified severity pills mixed over `--nd-surface-card` in light mode and `--nd-sunken` in dark mode */
.nd-badge-warn-card {{
  background-color: color-mix(in oklab, var(--nd-warning) {badge_tint}%, {badge_card_bg});
  color: var(--nd-warning);
  border-color: var(--nd-warning);
}}

.nd-badge-err-card {{
  background-color: color-mix(in oklab, var(--nd-error) {badge_tint}%, {badge_card_bg});
  color: var(--nd-error);
  border-color: var(--nd-error);
}}

/* Surface 2B: Deprecated / orphaned package side-by-side comparison row */
.nd-list > .nd-row.nd-migration-row {{
  padding: 10px 12px;
  min-height: 44px;
}}

/* Borderless inline badge variant used inside pill buttons to prevent pill-inside-pill chrome */
.nd-badge.nd-badge-inline {{
  background-color: transparent;
  border-color: transparent;
  padding: 0 2px;
}}

.nd-empty-state {{
  background-color: var(--nd-sunken);
  border: 1px dashed var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 20px 18px;
}}

.nd-kbd {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {kbd_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  box-shadow: 0 2px 0 0 var(--nd-border-strong);
  padding: 2px 7px;
  min-width: 22px;
}}

/* Telemetry Metric Readouts & Progress Bars */
.nd-metric-big {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {metric_big_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nd-ink);
}}

.nd-metric-sm {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {metric_sm_px}px;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nd-ink-secondary);
}}

progressbar.nd-meter trough {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-width: 48px;
  min-height: 8px;
}}

progressbar.nd-meter progress {{
  background-color: var(--nd-accent);
  border-radius: {pill_r}px;
  min-height: 8px;
}}

progressbar.nd-meter.secondary progress {{
  background-color: var(--nd-secondary);
}}

progressbar.nd-meter.warn progress {{
  background-color: var(--nd-warning);
}}

progressbar.nd-meter.err progress {{
  background-color: var(--nd-error);
}}

/* Canvas & Monospace Code / Log Inspector */
.nd-canvas-frame {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 4px;
}}

textview.nd-code-editor,
textview.nd-code-editor text {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {code_px}px;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: {sunken};
  color: {ink};
  caret-color: {accent};
}}

.nd-code-scroll {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
}}

/* Ctrl+K Command & Setting Jump Overlay */
.nd-jump-scrim {{
  background-color: {modal_scrim};
}}

.nd-jump-dialog {{
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
  border: 1px solid var(--nd-accent);
  border-radius: {win_r}px;
  box-shadow: {modal_shadow};
  padding: 14px;
  margin: 44px 24px 24px 24px;
}}

.nd-jump-list {{
  background-color: transparent;
}}

.nd-jump-list > row {{
  background-color: transparent;
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  margin: 2px 0;
  {motion}
}}

.nd-jump-list > row:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

.nd-jump-list > row:selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  {selected_spine_rule}
}}

/* 10-Second Auto-Revert Display Safety Banner / Modal */
.nd-revert-scrim {{
  background-color: {revert_scrim};
}}

.nd-revert-dialog {{
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
  border: 2px solid var(--nd-warning);
  border-radius: {win_r}px;
  box-shadow: {revert_shadow};
  padding: 20px 24px;
  margin: 32px;
}}

/* Home Overview: machine stat tiles & header navigation back button */
.nd-home-stat {{
  padding: 10px 12px;
}}

.nd-home-stat-btn,
button.nd-home-stat-btn {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {subcard_shadow};
  padding: 10px 12px;
  {motion}
}}

.nd-home-stat-btn:hover,
button.nd-home-stat-btn:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

.nd-home-stat-btn:active,
button.nd-home-stat-btn:active {{
  background-color: var(--nd-sunken);
  border-color: var(--nd-accent);
  {press_scale}
}}

.nd-home-stat-btn:focus-visible,
button.nd-home-stat-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

button.nd-nav-back-btn {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px;
  min-width: 18px;
  min-height: 18px;
  {motion}
}}

button.nd-nav-back-btn:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
  color: var(--nd-accent);
}}

button.nd-nav-back-btn:active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-nav-back-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

button.nd-nav-back-btn:disabled {{
  background-color: transparent;
  border-color: var(--nd-border-subtle);
  color: var(--nd-ink-muted);
  opacity: 0.42;
}}

.nd-home-stat-icon,
.nd-launch-icon {{
  color: var(--nd-accent);
}}

/* Home Overview: actionable health / one-click auto-fix strip */
.nd-autofix-banner {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-left: {banner_spine_w}px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 12px 14px;
  {motion}
}}

.nd-autofix-banner.pending {{
  background-color: color-mix(in oklab, var(--nd-accent) 8%, var(--nd-surface-high));
  border-color: var(--nd-border-strong);
  border-left: {banner_spine_w}px solid var(--nd-accent);
}}

.nd-autofix-banner.ok {{
  background-color: color-mix(in oklab, var(--nd-success) {badge_tint}%, var(--nd-surface-high));
  border-color: var(--nd-success);
  border-left: {banner_spine_w}px solid var(--nd-success);
}}

.nd-autofix-banner.warn {{
  background-color: color-mix(in oklab, var(--nd-warning) {badge_tint}%, var(--nd-surface-high));
  border-color: var(--nd-warning);
  border-left: {banner_spine_w}px solid var(--nd-warning);
}}

button.nd-autofix-trigger,
.nd-autofix-trigger {{
  background-image: none;
  background-color: transparent;
  border: none;
  box-shadow: none;
  border-radius: {ctrl_r}px;
  padding: 2px 6px;
  {motion}
}}

.nd-autofix-trigger:hover {{
  background-color: var(--nd-glass-hover);
}}

.nd-autofix-trigger:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
}}

.nd-autofix-banner.jump-flash {{
  background-color: color-mix(in oklab, var(--nd-accent) {flash_wash_tint}%, var(--nd-surface-high));
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent);
}}

.nd-autofix-icon {{
  color: var(--nd-ink-muted);
}}

.nd-autofix-banner.ok .nd-autofix-icon {{
  color: var(--nd-success);
}}

.nd-autofix-banner.warn .nd-autofix-icon {{
  color: var(--nd-warning);
}}

.nd-autofix-row {{
  background-color: var(--nd-surface-card);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 8px 10px;
}}

/* Surface 1: Studio Home Beginner Readiness Strip */
.nd-onboarding-strip {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-left: {banner_spine_w}px solid var(--nd-accent);
  border-radius: {card_r}px;
  padding: 10px 14px;
  {motion}
}}

.nd-onboarding-strip.pending {{
  background-color: var(--nd-sunken);
  border-color: var(--nd-border-strong);
  border-left: {banner_spine_w}px solid var(--nd-border-strong);
}}

.nd-onboarding-strip.ok {{
  background-color: color-mix(in oklab, var(--nd-success) {badge_tint}%, var(--nd-surface-high));
  border-color: var(--nd-success);
  border-left: {banner_spine_w}px solid var(--nd-success);
}}

.nd-onboarding-strip.collapsed {{
  padding: 6px 14px;
  min-height: 22px;
}}

.nd-onboarding-strip.jump-flash {{
  background-color: color-mix(in oklab, var(--nd-accent) {flash_wash_tint}%, var(--nd-surface-high));
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent);
}}

/* Home Overview: tactile quick-control tiles & launchpad cards */
button.nd-quick-tile,
button.nd-launch-card {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {subcard_shadow};
  {motion}
}}

button.nd-quick-tile {{
  padding: 8px 10px;
  min-height: 44px;
}}

button.nd-launch-card {{
  padding: 10px 12px;
  min-height: 44px;
}}

button.nd-quick-tile:hover,
button.nd-launch-card:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

button.nd-quick-tile:active,
button.nd-launch-card:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-quick-tile.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {selected_spine_rule}
}}

button.nd-quick-tile:focus-visible,
button.nd-launch-card:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

button.nd-quick-tile:disabled,
button.nd-launch-card:disabled {{
  opacity: 0.72;
}}

button.nd-quick-tile.active:disabled {{
  opacity: 0.90;
}}

.nd-quick-tile-icon,
.nd-quick-tile-arrow {{
  color: var(--nd-ink-muted);
}}

button.nd-quick-tile.active .nd-quick-tile-icon {{
  color: var(--nd-accent);
}}

/* Reusable in-page segmented sub-tab bar (32px outer height: 2px bar pad + 1px bar border + 26px inner item) */
.nd-subtab-bar {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 2px;
}}

button.nd-subtab-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: 1px solid transparent;
  border-radius: {subtab_inner_r}px;
  box-shadow: none;
  padding: 4px 10px;
  min-height: 16px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  {motion}
}}

button.nd-subtab-btn:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.nd-subtab-btn:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-subtab-btn.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-subtab-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

/* Appearance Dual "Desktop + Lock Screen" Live Miniature Preview Stage */
.nd-preview-stage-wrap {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  padding: 10px;
}}

.nd-preview-pane-chip {{
  background-color: rgba(12, 15, 22, 0.72);
  color: #f3f6fc;
  border: 1px solid rgba(255, 255, 255, 0.14);
  border-radius: {pill_r}px;
  padding: 2px 8px;
  font-size: {badge_px}px;
  font-weight: 600;
}}

.nd-preview-lock-time {{
  color: #f5f8ff;
  font-size: 26px;
  font-weight: 700;
  letter-spacing: -0.02em;
  text-shadow: 0 2px 10px rgba(0, 0, 0, 0.55);
}}

.nd-preview-lock-date {{
  color: rgba(240, 244, 255, 0.90);
  font-size: {badge_px}px;
  font-weight: 500;
  text-shadow: 0 1px 6px rgba(0, 0, 0, 0.55);
}}

.nd-preview-lock-icon {{
  color: rgba(240, 244, 255, 0.85);
}}

button.nd-preview-pill-btn {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 4px 12px;
  min-height: 24px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  box-shadow: none;
  {motion}
}}

button.nd-preview-pill-btn:hover {{
  background-color: var(--nd-surface-high);
  border-color: var(--nd-border-strong);
}}

button.nd-preview-pill-btn:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

/* Surface 4: Recessed Miniature Terminal Preview Container */
.nd-terminal-preview {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 0;
}}

.nd-terminal-preview-bar {{
  background-color: var(--nd-surface-low);
  color: var(--nd-ink-muted);
  border-bottom: 1px solid var(--nd-border-subtle);
  border-top-left-radius: {card_r}px;
  border-top-right-radius: {card_r}px;
  padding: 5px 10px;
  font-size: {badge_px}px;
  font-weight: 600;
}}

.nd-terminal-preview-body {{
  background-color: transparent;
  color: var(--nd-ink);
  padding: 10px 12px;
  font-family: "{mono}", "{cjk}", monospace;
  font-feature-settings: "tnum" 1, "zero" 1;
}}
"#,
        nav_badge_r = nav_badge_r,
        nav_sky_bg = nav_sky_bg,
        nav_sky_fg = nav_sky_fg,
        nav_mint_bg = nav_mint_bg,
        nav_mint_fg = nav_mint_fg,
        nav_peach_bg = nav_peach_bg,
        nav_peach_fg = nav_peach_fg,
        nav_mauve_bg = nav_mauve_bg,
        nav_mauve_fg = nav_mauve_fg,
        row_title_px = row_title_px,
        nav_title_px = nav_title_px,
        ctrl_sm_px = ctrl_sm_px,
        nav_sub_px = nav_sub_px,
        badge_px = badge_px,
        kbd_px = kbd_px,
        metric_big_px = metric_big_px,
        metric_sm_px = metric_sm_px,
        code_px = code_px,
        danger_tint = danger_tint,
        badge_tint = badge_tint,
        badge_card_bg = badge_card_bg,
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
        card_pad = card_pad,
        pill_r = pill_r,
        subtab_inner_r = subtab_inner_r,
        seg_inner_r = seg_inner_r,
        win_r = win_r,
        border_w = border_w,
        motion = motion,
        mono = theme.mono_family,
        cjk = theme.cjk_fallback_family,
        sunken = r.surface_sunken,
        ink = r.ink,
        accent = r.accent,
    );

    css.push_str(&flatten_niridesk_css(&studio_extra, theme));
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
    use niridesk_design::{ColorMode, EyeCareMode, find_preset};

    #[test]
    fn studio_css_defines_on_error_and_preserves_soft_tactile_accent_border() {
        let soft = find_preset("miku_snow")
            .unwrap()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let css = generate_studio_css(&soft);
        assert!(css.contains(&format!("color: {};", soft.roles.on_error)));
        assert!(niridesk_design::find_gtk416_css_tokens(&css).is_empty());
        let active_block = css
            .split(".nd-rail-workspace.active")
            .nth(1)
            .and_then(|s| s.split('}').next())
            .expect("missing .nd-rail-workspace.active block");
        assert!(!active_block.contains("hairline-strong"));
    }

    #[test]
    fn home_rail_and_subtab_styles_exist_and_pass_blacklist_for_all_presets() {
        for preset in niridesk_design::all_presets() {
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
                        ".nd-quick-tile",
                        ".nd-launch-card",
                        ".nd-home-stat-btn",
                        ".nd-nav-back-btn",
                        ".jump-flash",
                        ".nd-autofix-banner",
                        ".nd-autofix-banner.ok",
                        ".nd-autofix-banner.warn",
                        ".nd-nav-group-hdr",
                        ".nd-nav-badge",
                        ".nd-nav-icon",
                        ".nd-preview-stage-wrap",
                        ".nd-preview-pill-btn",
                        ".nd-subtab-bar",
                        ".nd-subtab-btn.active",
                        ".nd-list",
                        ".nd-row",
                        ".nd-row-title",
                        ".nd-tile",
                        ".nd-tile-grid",
                        ".nd-inset",
                        ".nd-group-label",
                        ".nd-context-bar",
                        ".nd-segmented",
                        ".nd-seg-btn",
                        ".nd-disclosure",
                        ".nd-radio-dot",
                        ".nd-home-header",
                        ".nd-rail-status-line",
                        ".nd-header-icon-btn",
                        ".nd-onboarding-strip",
                        ".nd-badge-warn-card",
                        ".nd-badge-err-card",
                        ".nd-terminal-preview",
                        ".nd-terminal-preview-bar",
                        ".nd-terminal-preview-body",
                        ".nd-migration-row",
                    ] {
                        assert!(css.contains(cls), "missing {cls} in {}", preset.id);
                    }
                }
            }
        }
    }
}
