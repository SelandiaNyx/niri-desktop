//! Unit tests verifying byte-for-byte section parity, selector ordering, and GTK 4.12
//! static-flattening compliance for `controls_and_inputs` submodules.
//!
//! - **Owns**: Parity and GTK 4.12 blacklist checks scoped strictly to `controls_and_inputs`.
//! - **Does NOT own**: Full-stylesheet selector coverage (`style::tests`).
//! - **Fault-isolation & safety boundaries**: Pure in-memory theme resolution; zero I/O or GTK calls.

use niridesk_design::{ColorMode, CornerProfile, EyeCareMode, find_preset, flatten_niridesk_css};

use super::super::FORBIDDEN_GTK4_CSS_PROPERTIES;
use super::super::tokens::StyleVars;
use super::{actions_and_chips, append_css, process_and_surfaces, selection_and_cards};

fn check_section_blacklist(css: &str) -> Vec<String> {
    let lower = css.to_ascii_lowercase();
    FORBIDDEN_GTK4_CSS_PROPERTIES
        .iter()
        .filter(|forbidden| lower.contains(**forbidden))
        .map(|forbidden| format!("forbidden GTK 4.12 CSS token found: '{forbidden}'"))
        .collect()
}

#[test]
fn submodule_concatenation_is_byte_identical_and_preserves_order() {
    let theme = find_preset("miku_snow")
        .expect("missing miku_snow preset")
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let vars = StyleVars::from_theme(&theme);

    let mut via_facade = String::new();
    append_css(&mut via_facade, &vars);

    let mut manual = String::new();
    process_and_surfaces::append_css(&mut manual, &vars);
    selection_and_cards::append_css(&mut manual, &vars);
    actions_and_chips::append_css(&mut manual, &vars);

    assert_eq!(via_facade.len(), manual.len());
    assert_eq!(via_facade, manual);

    // Confirm exact single-blank-line boundaries between submodules and trailing newline.
    assert!(via_facade.starts_with("\n/* Windows-style Grouped Process Tree Rows"));
    assert!(via_facade.contains("margin-bottom: 0;\n}\n\n/* Unified Segmented 1-of-N Radio Control"));
    assert!(via_facade.contains("outline-offset: -2px;\n}\n\n/* Tactile Pills, Danger Actions"));
    assert!(via_facade.ends_with(".nd-swatch-chip:hover {\n  border-color: var(--nd-accent);\n}\n"));
    assert!(!via_facade.contains("\n\n\n"));

    // Confirm key selector order matches the pre-split stylesheet from top to bottom.
    let ordered_markers = [
        ".nd-list > .nd-proc-group",
        "button.nd-proc-chevron",
        ".nd-radio-dot.active",
        ".nd-tile-grid > flowboxchild",
        ".nd-inset",
        ".nd-group-label",
        ".nd-segmented",
        "button.toggle.nd-seg-btn:checked:disabled",
        "button.toggle.nd-disclosure-toggle",
        "expander-widget.nd-disclosure > box > title > expander",
        "button.nd-subcard.selected",
        ".nd-stream-row:hover",
        ".nd-archetype-card.selected",
        ".nd-wallpaper-tile.selected",
        ".nd-pill-btn.icon-only",
        ".nd-action-primary:hover",
        ".nd-action-danger:hover",
        "menubutton.nd-cpu-menu.active > button",
        ".nd-cpu-popover-body",
        ".nd-swatch-chip:hover",
    ];
    let mut cursor = 0;
    for marker in ordered_markers {
        let offset = via_facade[cursor..]
            .find(marker)
            .unwrap_or_else(|| panic!("missing or out-of-order marker: {marker}"));
        cursor += offset + marker.len();
    }
}

#[test]
fn flattened_controls_css_satisfies_gtk412_rules_across_all_presets() {
    for preset in niridesk_design::all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for profile in [
                CornerProfile::ArchitecturalCrisp,
                CornerProfile::SoftTactile,
                CornerProfile::TechnicalChamfer,
            ] {
                for reduced_motion in [false, true] {
                    let theme = preset
                        .resolve(mode, EyeCareMode::Comfort, reduced_motion)
                        .with_corner_profile(profile);
                    let vars = StyleVars::from_theme(&theme);
                    let mut raw = String::new();
                    append_css(&mut raw, &vars);

                    let flat = flatten_niridesk_css(&raw, &theme);
                    assert!(
                        !flat.contains("var(--"),
                        "unflattened var(-- in {} {mode:?} {profile:?}",
                        preset.id
                    );
                    assert!(
                        !flat.contains("color-mix("),
                        "unflattened color-mix( in {} {mode:?} {profile:?}",
                        preset.id
                    );
                    assert!(
                        niridesk_design::find_gtk416_css_tokens(&flat).is_empty(),
                        "GTK 4.16+ token leaked in {} {mode:?} {profile:?}",
                        preset.id
                    );
                    let hits = check_section_blacklist(&flat);
                    assert!(
                        hits.is_empty(),
                        "{} {mode:?} {profile:?} reduced_motion={reduced_motion}: {hits:?}",
                        preset.id
                    );
                }
            }
        }
    }
}
