//! GTK 4.24.2 zero-warning stylesheet generator for `selandia-studio` (`com.selandianyx.Studio`).
//!
//! Enforces the GTK4 4.24.2 CSS blacklist (zero Web-only properties) and layers
//! structural archetype geometry (`ArchitecturalCrisp` / `SoftTactile` / `TechnicalChamfer`)
//! and tabular OpenType numerals (`"tnum" 1`) onto `selandia_design::generate_shell_gtk4_css`.

use selandia_design::{CornerProfile, ResolvedTheme, generate_shell_gtk4_css};
use selandia_ipc::UiLocale;

/// Web-only CSS properties strictly forbidden in GTK 4.24.2 (`GtkCssProvider` parsing-error traps).
pub const FORBIDDEN_GTK4_CSS_PROPERTIES: [&str; 15] = [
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
            "48px 齐边侧栏，6px 精密折角卡片与双色强调脊线",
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
            "48px docked rail, 6px crisp cards, and dual accent spine",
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

    let spine_w = g.accent_spine_px.max(2);
    let nav_pad_v = match theme.corner_profile {
        CornerProfile::ArchitecturalCrisp => 4,
        CornerProfile::SoftTactile => 5,
        CornerProfile::TechnicalChamfer => 3,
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
    let card_r = g.card_radius_px;
    let ctrl_r = g.control_radius_px;
    let win_r = g.window_radius_px;
    let border_w = g.border_width_px;

    let motion = if theme.reduced_motion {
        "transition: none;"
    } else {
        "transition: background-color 140ms cubic-bezier(0.22, 1, 0.36, 1), border-color 140ms cubic-bezier(0.22, 1, 0.36, 1), color 120ms ease-out;"
    };

    let studio_extra = format!(
        r#"
/* === Selandia Studio (`com.selandianyx.Studio`) === */
window.nyx-studio-window {{
  background-color: var(--nyx-bg);
  color: var(--nyx-ink);
}}

.nyx-studio-headerbar {{
  background-color: var(--nyx-surface-low);
  color: var(--nyx-ink);
  border-bottom: 1px solid var(--nyx-hairline-strong);
  min-height: 44px;
}}

.nyx-studio-rail {{
  background-color: var(--nyx-surface-low);
  border-right: 1px solid var(--nyx-hairline-strong);
  min-width: 240px;
  padding: 10px 10px;
}}

window.nyx-studio-window.archetype-soft .nyx-studio-rail {{
  background-color: var(--nyx-surface-card);
  padding: 12px 12px;
}}

window.nyx-studio-window.archetype-chamfer .nyx-studio-rail {{
  background-color: var(--nyx-sunken);
  border-right: 2px solid var(--nyx-hairline-strong);
  padding: 8px 8px;
}}

.nyx-rail-brand-box {{
  background-color: var(--nyx-surface-card);
  border: 1px solid var(--nyx-hairline);
  border-left: {spine_w}px solid var(--nyx-accent);
  border-radius: {card_r}px;
  padding: 9px 11px;
}}

.nyx-jump-trigger {{
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink-secondary);
  border: 1px solid var(--nyx-hairline-strong);
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  min-height: 32px;
  {motion}
}}

.nyx-jump-trigger:hover {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border-color: var(--nyx-accent);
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

.nyx-nav-row {{
  background-color: transparent;
  color: var(--nyx-ink-secondary);
  border: 1px solid transparent;
  border-radius: {nav_radius}px;
  padding: {nav_pad_v}px 9px;
  {motion}
}}

.nyx-nav-list > row:hover .nyx-nav-row {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border-color: var(--nyx-hairline);
}}

.nyx-nav-list > row:selected .nyx-nav-row,
.nyx-nav-row.active {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  border-left: {spine_w}px solid var(--nyx-accent);
}}

.nyx-nav-index {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: 10.5px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  color: var(--nyx-ink-muted);
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-hairline);
  border-radius: {ctrl_r}px;
  padding: 2px 5px;
  min-width: 22px;
}}

.nyx-nav-list > row:selected .nyx-nav-index {{
  background-color: var(--nyx-accent);
  color: var(--nyx-on-accent);
  border-color: var(--nyx-accent);
}}

.nyx-nav-title {{
  font-size: 12.5px;
  font-weight: 700;
  color: var(--nyx-ink);
}}

.nyx-nav-subtitle {{
  font-size: 10.5px;
  color: var(--nyx-ink-muted);
}}

.nyx-rail-footer-card {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-hairline-strong);
  border-radius: {card_r}px;
  padding: 8px 10px;
}}

/* Editorial Asymmetric Content Viewport */
.nyx-studio-viewport {{
  background-color: var(--nyx-bg);
}}

.nyx-domain-page {{
  padding: 16px 20px 26px 20px;
}}

.nyx-domain-hero {{
  background-color: var(--nyx-surface-card);
  border: {border_w}px solid var(--nyx-hairline-strong);
  border-left: {spine_w}px solid var(--nyx-accent);
  border-radius: {card_r}px;
  padding: 14px 18px;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.05);
}}

.nyx-domain-card {{
  background-color: var(--nyx-surface-card);
  color: var(--nyx-ink);
  border: {border_w}px solid var(--nyx-hairline);
  border-radius: {card_r}px;
  padding: {card_pad}px;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.04);
  {motion}
}}

.nyx-domain-card:hover {{
  border-color: var(--nyx-hairline-strong);
}}

.nyx-domain-card.jump-flash {{
  border-color: var(--nyx-accent);
  outline: 2px solid var(--nyx-accent);
  outline-offset: 1px;
}}

.nyx-subcard {{
  background-color: var(--nyx-surface-high);
  border: 1px solid var(--nyx-hairline);
  border-radius: {ctrl_r}px;
  padding: 9px 11px;
  {motion}
}}

.nyx-subcard.selected {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
  border-left: {spine_w}px solid var(--nyx-accent);
}}

/* Archetype, Preset & Wallpaper Studio Cards */
.nyx-archetype-card,
.nyx-preset-card {{
  background-color: var(--nyx-surface-high);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-hairline-strong);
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
  border: 1px solid var(--nyx-hairline-strong);
  border-radius: {ctrl_r}px;
  padding: 5px;
  {motion}
}}

.nyx-wallpaper-tile:hover {{
  border-color: var(--nyx-accent);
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
  border: 1px solid var(--nyx-hairline-strong);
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
  background-color: color-mix(in oklab, var(--nyx-error) 20%, var(--nyx-surface-high));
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

.nyx-swatch-chip {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-hairline-strong);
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
  font-size: 10.5px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink-secondary);
  border: 1px solid var(--nyx-hairline-strong);
  border-radius: {pill_r}px;
  padding: 2px 7px;
}}

.nyx-badge-accent {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-color: var(--nyx-accent);
}}

.nyx-badge-ok {{
  background-color: color-mix(in oklab, var(--nyx-success) 18%, var(--nyx-sunken));
  color: var(--nyx-success);
  border-color: var(--nyx-success);
}}

.nyx-badge-warn {{
  background-color: color-mix(in oklab, var(--nyx-warning) 18%, var(--nyx-sunken));
  color: var(--nyx-warning);
  border-color: var(--nyx-warning);
}}

.nyx-badge-err {{
  background-color: color-mix(in oklab, var(--nyx-error) 18%, var(--nyx-sunken));
  color: var(--nyx-error);
  border-color: var(--nyx-error);
}}

.nyx-kbd {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: 11px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nyx-sunken);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-hairline-strong);
  border-radius: {ctrl_r}px;
  box-shadow: 0 2px 0 0 var(--nyx-hairline-strong);
  padding: 2px 7px;
  min-width: 22px;
}}

/* Telemetry Metric Readouts & Progress Bars */
.nyx-metric-big {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: 20px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nyx-ink);
}}

.nyx-metric-sm {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: 12px;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nyx-ink-secondary);
}}

progressbar.nyx-meter trough {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-hairline-strong);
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

/* Canvas & Monospace Code / Log Inspector */
.nyx-canvas-frame {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-hairline-strong);
  border-radius: {card_r}px;
  padding: 4px;
}}

textview.nyx-code-editor,
textview.nyx-code-editor text {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: 12px;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: {sunken};
  color: {ink};
  caret-color: {accent};
}}

.nyx-code-scroll {{
  background-color: var(--nyx-sunken);
  border: 1px solid var(--nyx-hairline-strong);
  border-radius: {ctrl_r}px;
}}

/* Ctrl+K Command & Setting Jump Overlay */
.nyx-jump-scrim {{
  background-color: rgba(4, 7, 11, 0.62);
}}

.nyx-jump-dialog {{
  background-color: var(--nyx-surface-highest);
  color: var(--nyx-ink);
  border: 1px solid var(--nyx-accent);
  border-radius: {win_r}px;
  box-shadow: 0 18px 46px 2px rgba(0, 0, 0, 0.56);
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
}}

.nyx-jump-list > row:selected {{
  background-color: var(--nyx-accent-container);
  color: var(--nyx-on-accent-container);
  border-left: {spine_w}px solid var(--nyx-accent);
}}

/* 10-Second Auto-Revert Display Safety Banner / Modal */
.nyx-revert-scrim {{
  background-color: rgba(5, 8, 13, 0.72);
}}

.nyx-revert-dialog {{
  background-color: var(--nyx-surface-highest);
  color: var(--nyx-ink);
  border: 2px solid var(--nyx-warning);
  border-radius: {win_r}px;
  box-shadow: 0 20px 52px 4px rgba(0, 0, 0, 0.64);
  padding: 20px 24px;
  margin: 32px;
}}
"#,
        spine_w = spine_w,
        card_r = card_r,
        ctrl_r = ctrl_r,
        nav_radius = nav_radius,
        nav_pad_v = nav_pad_v,
        card_pad = card_pad,
        pill_r = pill_r,
        win_r = win_r,
        border_w = border_w,
        motion = motion,
        mono = theme.mono_family,
        cjk = theme.cjk_fallback_family,
        sunken = r.surface_sunken,
        ink = r.ink,
        accent = r.accent,
    );

    css.push_str(&studio_extra);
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
