//! Unit tests verifying byte/content parity across the `domain_widgets` submodules,
//! archetype/mode/motion CSS invariants, typography clamping, and strict GTK 4.12 static
//! flattening compliance (`0 var(--*)`, `0 color-mix()`, `0 :root`, `0 @media`) across all
//! 19 presets × dark/light × 3 structural archetypes × reduced-motion states.
//!
//! - **Owns**: Unit tests scoped strictly to `style::domain_widgets`.
//! - **Does NOT own**: Full Studio stylesheet tests (`style::tests`).
//! - **Fault-isolation & safety boundaries**: Pure in-memory tests with zero I/O or GTK init.

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, find_gtk416_css_tokens, find_preset,
    flatten_niridesk_css, validate_single_language_copy,
};
use niridesk_ipc::UiLocale;

use super::super::{
    FORBIDDEN_GTK4_CSS_PROPERTIES, archetype_css_class, archetype_labels, check_css_blacklist,
};
use super::super::tokens::StyleVars;
use super::{
    append_css, badges_and_telemetry, home_overview, overlays_and_modals, subtabs_and_previews,
};

type ArchetypeCase = (CornerProfile, Option<&'static str>, bool);
type SubmoduleFn = fn(&mut String, &StyleVars<'_>);

const ALL_PROFILES: [CornerProfile; 3] = [
    CornerProfile::ArchitecturalCrisp,
    CornerProfile::SoftTactile,
    CornerProfile::TechnicalChamfer,
];

const ARCHETYPE_CASES: [ArchetypeCase; 3] = [
    (
        CornerProfile::ArchitecturalCrisp,
        Some("border-left: 2px solid"),
        false,
    ),
    (CornerProfile::SoftTactile, None, false),
    (
        CornerProfile::TechnicalChamfer,
        Some("border-left: 3px solid"),
        true,
    ),
];

const SUBMODULES: [(&str, SubmoduleFn); 4] = [
    ("badges_and_telemetry", badges_and_telemetry::append_css),
    ("overlays_and_modals", overlays_and_modals::append_css),
    ("home_overview", home_overview::append_css),
    ("subtabs_and_previews", subtabs_and_previews::append_css),
];

const _: () = {
    assert!(FORBIDDEN_GTK4_CSS_PROPERTIES.len() == 19);
    assert!(ALL_PROFILES.len() == 3);
    assert!(ARCHETYPE_CASES.len() == 3);
    assert!(SUBMODULES.len() == 4);
    assert!(UiLocale::ALL.len() == 2);
};

fn render_raw(theme: &ResolvedTheme) -> String {
    let vars = StyleVars::from_theme(theme);
    let mut raw = String::with_capacity(24 * 1024);
    append_css(&mut raw, &vars);
    raw
}

fn render_flattened(theme: &ResolvedTheme) -> String {
    let raw = render_raw(theme);
    flatten_niridesk_css(&raw, theme)
}

fn miku_theme(mode: ColorMode, profile: CornerProfile, reduced_motion: bool) -> ResolvedTheme {
    let Some(preset) = find_preset("miku_snow") else {
        panic!("built-in preset miku_snow missing");
    };
    preset
        .resolve(mode, EyeCareMode::Comfort, reduced_motion)
        .with_corner_profile(profile)
}

fn rule_body<'a>(css: &'a str, selector: &str) -> &'a str {
    css.split(selector)
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .unwrap_or_default()
}

fn extract_px_value(css: &str, selector: &str, property: &str) -> Option<f32> {
    let body = rule_body(css, selector);
    let line = body.lines().find(|l| l.trim_start().starts_with(property))?;
    let raw = line.split(':').nth(1)?.trim().strip_suffix("px;")?;
    raw.parse::<f32>().ok()
}

#[test]
fn domain_widgets_flattened_css_has_zero_gtk416_or_web_only_tokens() {
    for preset in niridesk_design::all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for profile in ALL_PROFILES {
                for reduced_motion in [false, true] {
                    let theme = preset
                        .resolve(mode, EyeCareMode::Comfort, reduced_motion)
                        .with_corner_profile(profile);
                    let flat = render_flattened(&theme);
                    assert!(
                        !flat.is_empty(),
                        "empty CSS for {} {mode:?} {profile:?} rm={reduced_motion}",
                        preset.id
                    );
                    let lower = flat.to_ascii_lowercase();
                    assert!(
                        !lower.contains("var(--"),
                        "var(-- leaked in {} {mode:?} {profile:?} rm={reduced_motion}",
                        preset.id
                    );
                    assert!(
                        !lower.contains("color-mix("),
                        "color-mix( leaked in {} {mode:?} {profile:?} rm={reduced_motion}",
                        preset.id
                    );
                    assert!(
                        find_gtk416_css_tokens(&flat).is_empty(),
                        "GTK 4.16+ token leaked in {} {mode:?} {profile:?} rm={reduced_motion}",
                        preset.id
                    );
                    let blacklist = check_css_blacklist(&flat);
                    assert!(
                        blacklist.is_empty(),
                        "{} {mode:?} {profile:?} rm={reduced_motion}: {blacklist:?}",
                        preset.id
                    );
                    assert_eq!(
                        flat.matches('{').count(),
                        flat.matches('}').count(),
                        "unbalanced braces in {} {mode:?} {profile:?}",
                        preset.id
                    );
                    assert_eq!(
                        flat.matches("/*").count(),
                        flat.matches("*/").count(),
                        "unbalanced block comments in {} {mode:?} {profile:?}",
                        preset.id
                    );
                }
            }
        }
    }
}

#[test]
fn domain_widgets_append_css_matches_submodule_concatenation_and_order() {
    let theme = miku_theme(ColorMode::Dark, CornerProfile::ArchitecturalCrisp, false);
    let vars = StyleVars::from_theme(&theme);

    let mut combined = String::new();
    append_css(&mut combined, &vars);

    let mut manual = String::new();
    let mut prev_len = 0;
    for (name, emitter) in SUBMODULES {
        let mut slice = String::new();
        emitter(&mut slice, &vars);
        assert!(!slice.is_empty(), "submodule {name} emitted empty CSS");
        assert_eq!(
            slice.matches('{').count(),
            slice.matches('}').count(),
            "submodule {name} has unbalanced braces"
        );
        assert_eq!(
            slice.matches("/*").count(),
            slice.matches("*/").count(),
            "submodule {name} has unbalanced comments"
        );
        assert!(
            !slice.contains("\n\n\n"),
            "submodule {name} emitted triple newline"
        );
        manual.push_str(&slice);
        assert!(manual.len() > prev_len);
        prev_len = manual.len();
    }

    assert_eq!(
        combined, manual,
        "facade output drifted from submodule concatenation"
    );
    assert!(
        !combined.contains("\n\n\n"),
        "extra blank separator line in domain_widgets CSS"
    );

    let anchors = [
        ".nd-badge {",
        ".nd-badge-warn-card {",
        ".nd-badge-err-card {",
        ".nd-migration-row {",
        ".nd-empty-state {",
        ".nd-kbd {",
        ".nd-metric-big {",
        ".nd-metric-sm {",
        "progressbar.nd-meter trough {",
        "textview.nd-code-editor,",
        ".nd-code-scroll {",
        ".nd-jump-scrim {",
        ".nd-jump-list > row:selected {",
        ".nd-revert-dialog {",
        ".nd-oobe-dialog {",
        ".nd-oobe-step-dot.done {",
        ".nd-home-stat-btn,",
        "button.nd-nav-back-btn {",
        ".nd-autofix-banner.jump-flash {",
        ".nd-onboarding-strip.collapsed {",
        "button.nd-quick-tile.active {",
        ".nd-subtab-bar {",
        ".nd-preview-stage-wrap {",
        ".nd-terminal-preview-bar {",
        ".nd-terminal-preview-body {",
    ];
    let mut prev_pos = 0;
    for anchor in anchors {
        let Some(pos) = combined.find(anchor) else {
            panic!("missing CSS anchor: {anchor}");
        };
        assert!(
            pos >= prev_pos,
            "CSS anchor out of original cascade order: {anchor} ({pos} < {prev_pos})"
        );
        prev_pos = pos;
    }
}

#[test]
fn domain_widgets_matrix_respects_archetype_spine_shadow_and_reduced_motion() {
    for (profile, expected_spine, chamfer_flat_shadow) in ARCHETYPE_CASES {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for reduced_motion in [false, true] {
                let theme = miku_theme(mode, profile, reduced_motion);
                let flat = render_flattened(&theme);

                let quick_active = rule_body(&flat, "button.nd-quick-tile.active {");
                let jump_selected = rule_body(&flat, ".nd-jump-list > row:selected {");
                match expected_spine {
                    Some(spine) => {
                        assert!(
                            quick_active.contains(spine),
                            "{profile:?} {mode:?} missing '{spine}' on active quick tile"
                        );
                        assert!(
                            jump_selected.contains(spine),
                            "{profile:?} {mode:?} missing '{spine}' on selected jump row"
                        );
                    }
                    None => {
                        assert!(
                            !quick_active.contains("border-left:"),
                            "{profile:?} must omit vertical side spine on active quick tiles"
                        );
                        assert!(
                            !jump_selected.contains("border-left:"),
                            "{profile:?} must omit vertical side spine on selected jump rows"
                        );
                    }
                }

                // Banner spine always remains >= 3px regardless of archetype.
                let autofix = rule_body(&flat, ".nd-autofix-banner {");
                assert!(
                    autofix.contains("border-left: 3px solid"),
                    "{profile:?} {mode:?} lost 3px autofix banner spine"
                );

                // TechnicalChamfer flattens subcard shadows to `none`.
                let stat_btn = rule_body(&flat, "button.nd-home-stat-btn {");
                if chamfer_flat_shadow {
                    assert!(
                        stat_btn.contains("box-shadow: none;"),
                        "TechnicalChamfer must flatten home stat tile shadow"
                    );
                } else {
                    assert!(
                        !stat_btn.contains("box-shadow: none;"),
                        "{profile:?} {mode:?} should keep elevated subcard shadow"
                    );
                }

                if reduced_motion {
                    assert!(flat.contains("transition: none;"));
                    assert!(!flat.contains("transform: scale(0.985);"));
                } else {
                    assert!(flat.contains("transition: background-color 140ms"));
                    assert!(flat.contains("transform: scale(0.985);"));
                }
            }
        }
    }

    let dark_raw = render_raw(&miku_theme(
        ColorMode::Dark,
        CornerProfile::ArchitecturalCrisp,
        false,
    ));
    let light_raw = render_raw(&miku_theme(
        ColorMode::Light,
        CornerProfile::ArchitecturalCrisp,
        false,
    ));
    assert!(dark_raw.contains("16%, var(--nd-sunken)"));
    assert!(light_raw.contains("10%, var(--nd-surface-card)"));
    assert!(dark_raw.contains("rgba(4, 7, 11, 0.62)"));
    assert!(light_raw.contains("rgba(15, 23, 32, 0.34)"));
    assert_ne!(dark_raw, light_raw);
}

#[test]
fn domain_widgets_typography_clamps_extremes_and_scales_monotonically() {
    let mut tiny = miku_theme(ColorMode::Dark, CornerProfile::ArchitecturalCrisp, false);
    tiny.base_size_px = 4.0;
    let mut normal = tiny.clone();
    normal.base_size_px = 13.5;
    let mut large = tiny.clone();
    large.base_size_px = 22.0;

    let tiny_css = render_flattened(&tiny);
    let normal_css = render_flattened(&normal);
    let large_css = render_flattened(&large);

    let checks = [
        (".nd-badge {", "font-size:", 10.5_f32),
        (".nd-kbd {", "font-size:", 10.0_f32),
        (".nd-metric-big {", "font-size:", 16.0_f32),
        (".nd-metric-sm {", "font-size:", 11.0_f32),
        ("textview.nd-code-editor text {", "font-size:", 11.0_f32),
        ("button.nd-subtab-btn {", "font-size:", 11.5_f32),
    ];

    for (selector, prop, floor_px) in checks {
        let Some(px_tiny) = extract_px_value(&tiny_css, selector, prop) else {
            panic!("missing {prop} in {selector} (tiny)");
        };
        let Some(px_norm) = extract_px_value(&normal_css, selector, prop) else {
            panic!("missing {prop} in {selector} (normal)");
        };
        let Some(px_large) = extract_px_value(&large_css, selector, prop) else {
            panic!("missing {prop} in {selector} (large)");
        };
        assert!(
            (px_tiny - floor_px).abs() < 0.05,
            "{selector} floor clamp mismatch: got {px_tiny}, expected {floor_px}"
        );
        assert!(
            px_tiny <= px_norm && px_norm < px_large,
            "{selector} did not scale monotonically: {px_tiny} <= {px_norm} < {px_large}"
        );
    }
}

#[test]
fn domain_widgets_subtab_radius_and_utf8_font_names_preserve_valid_css() {
    let mut theme = miku_theme(ColorMode::Dark, CornerProfile::SoftTactile, false);
    theme.mono_family = "Sarasa Mono SC 简体".into();
    theme.cjk_fallback_family = "Noto Sans CJK SC 繁體".into();
    let soft_css = render_flattened(&theme);
    assert!(
        rule_body(&soft_css, "button.nd-subtab-btn {").contains("border-radius: 999px;"),
        "SoftTactile pill subtab inner radius must stay capped at 999px"
    );
    assert!(soft_css.contains("\"Sarasa Mono SC 简体\", \"Noto Sans CJK SC 繁體\", monospace"));
    assert_eq!(soft_css.matches('{').count(), soft_css.matches('}').count());
    assert!(check_css_blacklist(&soft_css).is_empty());

    let chamfer = miku_theme(ColorMode::Dark, CornerProfile::TechnicalChamfer, false);
    let chamfer_css = render_flattened(&chamfer);
    let subtab_r = extract_px_value(&chamfer_css, "button.nd-subtab-btn {", "border-radius:")
        .unwrap_or_default();
    assert!(
        (2.0..999.0).contains(&subtab_r),
        "TechnicalChamfer subtab radius out of expected range: {subtab_r}"
    );
}

#[test]
fn domain_widgets_tabular_numerals_and_archetype_copy_audit_pass() {
    let raw = render_raw(&miku_theme(
        ColorMode::Dark,
        CornerProfile::ArchitecturalCrisp,
        false,
    ));
    for selector in [
        ".nd-badge {",
        ".nd-kbd {",
        ".nd-metric-big {",
        ".nd-metric-sm {",
        "textview.nd-code-editor text {",
        ".nd-terminal-preview-body {",
    ] {
        assert!(
            rule_body(&raw, selector).contains("\"tnum\" 1, \"zero\" 1"),
            "{selector} missing tabular numeral OpenType feature"
        );
    }

    for profile in ALL_PROFILES {
        let cls = archetype_css_class(profile);
        assert!(cls.starts_with("archetype-"));
        for loc in UiLocale::ALL {
            let (title, desc, badge) = archetype_labels(profile, loc);
            for s in [title, desc, badge] {
                assert!(!s.is_empty());
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "archetype label violation for {profile:?} {loc:?}: {s:?}"
                );
            }
        }
    }

    // Negative check: `check_css_blacklist` catches forbidden tokens and missing `"tnum"`.
    let bad_var = ".nd-x { color: var(--nd-ink); font-feature-settings: \"tnum\" 1; }";
    assert!(!check_css_blacklist(bad_var).is_empty());
    let bad_no_tnum = ".nd-x { color: #112233; }";
    assert!(!check_css_blacklist(bad_no_tnum).is_empty());
}

#[test]
fn domain_widgets_append_css_preserves_prefix_and_unique_archetype_classes() {
    let theme = miku_theme(ColorMode::Dark, CornerProfile::ArchitecturalCrisp, false);
    let vars = StyleVars::from_theme(&theme);

    let prefix = "/* existing-prefix */\n.sentinel { color: #112233; }\n";
    let mut with_prefix = String::from(prefix);
    append_css(&mut with_prefix, &vars);
    assert!(with_prefix.starts_with(prefix));

    let mut standalone = String::new();
    append_css(&mut standalone, &vars);
    assert_eq!(&with_prefix[prefix.len()..], standalone.as_str());

    let classes: Vec<&str> = ALL_PROFILES.iter().map(|&p| archetype_css_class(p)).collect();
    for (i, a) in classes.iter().enumerate() {
        assert!(!a.is_empty());
        assert!(a.is_ascii(), "archetype CSS class must be ASCII: {a:?}");
        for b in &classes[i + 1..] {
            assert_ne!(a, b, "duplicate archetype CSS class: {a}");
        }
    }
}

#[test]
fn domain_widgets_extreme_font_sizes_and_negative_blacklist_tokens() {
    for base in [0.0_f32, 64.0_f32] {
        let mut theme = miku_theme(ColorMode::Light, CornerProfile::TechnicalChamfer, true);
        theme.base_size_px = base;
        let flat = render_flattened(&theme);
        assert!(!flat.is_empty(), "empty CSS for base_size_px={base}");
        assert_eq!(flat.matches('{').count(), flat.matches('}').count());
        assert!(check_css_blacklist(&flat).is_empty());
        let Some(badge_px) = extract_px_value(&flat, ".nd-badge {", "font-size:") else {
            panic!("missing .nd-badge font-size for base_size_px={base}");
        };
        assert!(badge_px.is_finite() && badge_px >= 10.5, "got {badge_px}");
    }

    for sample in [
        ".nd-a { color: color-mix(in srgb, #000 50%, #fff); font-feature-settings: \"tnum\" 1; }",
        ":root { --nd-x: #112233; font-feature-settings: \"tnum\" 1; }",
        "@media (prefers-color-scheme: dark) { .nd-a { color: #000; font-feature-settings: \"tnum\" 1; } }",
    ] {
        assert!(
            !check_css_blacklist(sample).is_empty(),
            "expected blacklist hit for: {sample}"
        );
    }
}

#[test]
fn domain_widgets_unicode_and_bidi_font_names_keep_balanced_css() {
    let mut theme = miku_theme(ColorMode::Dark, CornerProfile::SoftTactile, false);
    theme.mono_family = "Fira Code \u{200E}Mono".into();
    theme.cjk_fallback_family = "Noto Sans CJK\u{00A0}SC".into();
    let flat = render_flattened(&theme);
    assert!(flat.contains("\"Fira Code \u{200E}Mono\""));
    assert!(flat.contains("\"Noto Sans CJK\u{00A0}SC\""));
    assert_eq!(flat.matches('{').count(), flat.matches('}').count());
    assert_eq!(flat.matches("/*").count(), flat.matches("*/").count());
    assert!(find_gtk416_css_tokens(&flat).is_empty());
    assert!(check_css_blacklist(&flat).is_empty());
}
