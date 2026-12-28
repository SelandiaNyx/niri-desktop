//! GTK 4.12+ zero-warning static flattened stylesheet generator for `niridesk-studio`
//! (`org.niridesk.Studio`).
//!
//! - **Owns**: `FORBIDDEN_GTK4_CSS_PROPERTIES`, `archetype_css_class`, `archetype_labels`,
//!   `generate_studio_css` (delegating raw rule blocks to `chrome_and_nav`, `controls_and_inputs`,
//!   and `domain_widgets` via `tokens::StyleVars`), and `check_css_blacklist`.
//! - **Does NOT own**: Base shell design tokens (`niridesk-design`) or runtime widget builders.
//! - **Fault-isolation & safety boundaries**: Output is statically flattened into GTK 4.12 solid
//!   CSS with zero Web-only properties and zero GTK 4.16+ syntax (`var(--*)`, `color-mix()`,
//!   `:root`, `@media`).

use niridesk_design::{CornerProfile, ResolvedTheme, flatten_niridesk_css, generate_shell_gtk4_css};
use niridesk_ipc::UiLocale;

mod chrome_and_nav;
mod controls_and_inputs;
mod domain_widgets;
mod tokens;

#[cfg(test)]
mod tests;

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

/// Native dialogs and menus are drawn outside the window's styled subtree.
/// Follow the same resolved light/dark mode as Studio, even when a portal is
/// missing or reports a different desktop preference. This is process-local.
pub(crate) fn apply_studio_style(provider: &gtk4::CssProvider, theme: &ResolvedTheme) {
    let manager = libadwaita::StyleManager::default();
    let scheme = if theme.mode.is_dark() {
        libadwaita::ColorScheme::ForceDark
    } else {
        libadwaita::ColorScheme::ForceLight
    };
    if manager.color_scheme() != scheme {
        manager.set_color_scheme(scheme);
    }
    provider.load_from_string(&generate_studio_css(theme));
}

/// Generate the complete GTK 4.12+ static flattened CSS for `niridesk-studio` combining
/// `niridesk-design` base tokens with fixed `240px` rail, 3-tier surface system
/// (`.nd-domain-card` / borderless `.nd-list` > `.nd-row` / `.nd-tile`), GTK content-box
/// calibrated control heights (`28px` compact / `32px` default), unified `.nd-segmented` radio
/// bars, `.nd-disclosure` expanders, and `Ctrl+K` jump overlay.
pub fn generate_studio_css(theme: &ResolvedTheme) -> String {
    let mut css = generate_shell_gtk4_css(theme);
    let vars = tokens::StyleVars::from_theme(theme);
    let mut studio_extra = String::with_capacity(48 * 1024);
    chrome_and_nav::append_css(&mut studio_extra, &vars);
    controls_and_inputs::append_css(&mut studio_extra, &vars);
    domain_widgets::append_css(&mut studio_extra, &vars);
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
