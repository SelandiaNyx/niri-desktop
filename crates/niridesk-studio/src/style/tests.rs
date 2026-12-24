//! Unit tests validating Studio CSS blacklist compliance, GTK 4.12 static flattening, and
//! required selector coverage across all 19 presets × dark/light × 3 structural archetypes.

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
                    ".nd-oobe-dialog",
                    ".nd-oobe-step-dot",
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
