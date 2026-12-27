//! Unit tests validating Studio CSS blacklist compliance, GTK 4.12 static flattening,
//! `StyleVars` geometry/typography/motion derivations, archetype label contracts, and
//! required selector coverage across all 19 presets × dark/light × 3 structural archetypes.

use super::*;
use niridesk_design::{ColorMode, EyeCareMode, find_preset};

type ProfileTuple = (CornerProfile, u32, u32, u32, &'static str);
type FloorCase = (&'static str, f32, f32);

const ALL_PROFILES: [CornerProfile; 3] = [
    CornerProfile::ArchitecturalCrisp,
    CornerProfile::SoftTactile,
    CornerProfile::TechnicalChamfer,
];

fn contains_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c))
}

fn css_block<'a>(css: &'a str, selector: &str) -> &'a str {
    css.split(selector)
        .nth(1)
        .and_then(|s| s.split('}').next())
        .unwrap_or_else(|| panic!("missing CSS block for selector: {selector}"))
}

#[test]
fn studio_css_defines_on_error_and_preserves_soft_tactile_accent_border() {
    let soft = find_preset("miku_snow")
        .unwrap()
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let css = generate_studio_css(&soft);
    assert!(css.contains(&format!("color: {};", soft.roles.on_error)));
    assert!(niridesk_design::find_gtk416_css_tokens(&css).is_empty());
    let active_block = css_block(&css, ".nd-rail-workspace.active");
    assert!(!active_block.contains("hairline-strong"));
}

#[test]
fn home_rail_and_subtab_styles_exist_and_pass_blacklist_for_all_presets() {
    for preset in niridesk_design::all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for profile in ALL_PROFILES {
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

#[test]
fn archetype_css_classes_and_bilingual_labels_are_unique_and_pure() {
    let classes: Vec<&str> = ALL_PROFILES.iter().copied().map(archetype_css_class).collect();
    assert_eq!(
        classes,
        vec!["archetype-crisp", "archetype-soft", "archetype-chamfer"]
    );
    for cls in &classes {
        assert!(!cls.is_empty());
        assert!(!cls.chars().any(char::is_whitespace));
    }

    let mut zh_titles = Vec::new();
    let mut en_titles = Vec::new();
    for profile in ALL_PROFILES {
        let (zh_t, zh_d, zh_b) = archetype_labels(profile, UiLocale::ZhCn);
        let (en_t, en_d, en_b) = archetype_labels(profile, UiLocale::EnUs);
        for text in [zh_t, zh_d, zh_b, en_t, en_d, en_b] {
            assert!(!text.trim().is_empty(), "empty label for {profile:?}");
        }
        assert!(contains_cjk(zh_t) && contains_cjk(zh_d) && contains_cjk(zh_b));
        assert!(
            !contains_cjk(en_t) && !contains_cjk(en_d) && !contains_cjk(en_b),
            "CJK leaked into en_US labels for {profile:?}: {en_t:?} / {en_d:?} / {en_b:?}"
        );
        // ZhCn labels may only contain ASCII letters from the "px" unit token.
        for zh in [zh_t, zh_d, zh_b] {
            let stripped = zh.replace("px", "");
            assert!(
                !stripped.chars().any(|c| c.is_ascii_alphabetic()),
                "English text leaked into zh_CN label for {profile:?}: {zh:?}"
            );
        }
        zh_titles.push(zh_t);
        en_titles.push(en_t);
    }
    zh_titles.sort_unstable();
    zh_titles.dedup();
    en_titles.sort_unstable();
    en_titles.dedup();
    assert_eq!(zh_titles.len(), ALL_PROFILES.len());
    assert_eq!(en_titles.len(), ALL_PROFILES.len());
}

#[test]
fn check_css_blacklist_catches_every_forbidden_token_and_missing_tnum() {
    const {
        assert!(FORBIDDEN_GTK4_CSS_PROPERTIES.len() == 19);
        assert!(!FORBIDDEN_GTK4_CSS_PROPERTIES[0].is_empty());
    }
    let clean = "window { min-width: 10px; min-height: 10px; font-feature-settings: \"tnum\"; }";
    assert!(check_css_blacklist(clean).is_empty());

    let clean_upper = "window { min-width: 10px; font-feature-settings: \"TNUM\"; }";
    assert!(check_css_blacklist(clean_upper).is_empty());

    let no_tnum = "window { min-width: 10px; }";
    let violations = check_css_blacklist(no_tnum);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].contains("tnum"));

    for forbidden in FORBIDDEN_GTK4_CSS_PROPERTIES {
        let lower_sample = format!("a {{ {forbidden} 1px; font-feature-settings: \"tnum\"; }}");
        let hits = check_css_blacklist(&lower_sample);
        assert!(
            hits.iter().any(|h| h.contains(forbidden)),
            "missed forbidden token {forbidden:?}: {hits:?}"
        );
        let upper_sample = format!(
            "a {{ {} 1px; font-feature-settings: \"tnum\"; }}",
            forbidden.to_ascii_uppercase()
        );
        let upper_hits = check_css_blacklist(&upper_sample);
        assert!(
            upper_hits.iter().any(|h| h.contains(forbidden)),
            "missed uppercase forbidden token {forbidden:?}: {upper_hits:?}"
        );
    }

    // Multiple violations are all reported together (no early exit).
    let multi = "a { z-index: 9; @media screen { var(--x); } }";
    let multi_hits = check_css_blacklist(multi);
    assert!(multi_hits.len() >= 4, "expected >=4 violations, got {multi_hits:?}");
}

#[test]
fn style_vars_archetype_geometry_shadows_spines_and_motion() {
    let preset = find_preset("miku_snow").expect("missing miku_snow preset");
    let expected: [ProfileTuple; 3] = [
        (CornerProfile::ArchitecturalCrisp, 16, 6, 6, "crisp"),
        (CornerProfile::SoftTactile, 16, 10, 8, "soft"),
        (CornerProfile::TechnicalChamfer, 14, 2, 3, "chamfer"),
    ];

    for (profile, pad, nav_r, badge_r, tag) in expected {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for reduced_motion in [false, true] {
                let theme = preset
                    .resolve(mode, EyeCareMode::Comfort, reduced_motion)
                    .with_corner_profile(profile);
                let v = tokens::StyleVars::from_theme(&theme);

                assert_eq!(v.card_pad, pad, "{tag} {mode:?} card_pad");
                assert_eq!(v.nav_radius, nav_r, "{tag} {mode:?} nav_radius");
                assert_eq!(v.nav_badge_r, badge_r, "{tag} {mode:?} nav_badge_r");
                assert!(v.banner_spine_w >= 3, "{tag} banner_spine_w");
                assert!(v.seg_inner_r >= 2, "{tag} seg_inner_r");
                if theme.geometry.pill_radius_px >= 999 {
                    assert_eq!(v.subtab_inner_r, 999);
                } else {
                    assert!(v.subtab_inner_r >= 2);
                }

                if theme.geometry.accent_spine_px == 0 {
                    assert!(v.selected_spine_rule.is_empty());
                    assert!(v.hero_spine_rule.is_empty());
                } else {
                    let expected_rule =
                        format!("border-left: {}px solid var(--nd-accent);", theme.geometry.accent_spine_px);
                    assert_eq!(v.selected_spine_rule, expected_rule);
                    assert_eq!(v.hero_spine_rule, expected_rule);
                }

                if profile == CornerProfile::TechnicalChamfer {
                    assert_eq!(v.hero_shadow, "none");
                    assert_eq!(v.card_shadow, "none");
                    assert_eq!(v.subcard_shadow, "none");
                } else {
                    assert_ne!(v.hero_shadow, "none");
                    assert_ne!(v.card_shadow, "none");
                    assert_ne!(v.subcard_shadow, "none");
                }
                assert_ne!(v.modal_shadow, "none");
                assert_ne!(v.revert_shadow, "none");

                if reduced_motion {
                    assert_eq!(v.motion, "transition: none;");
                    assert_eq!(v.press_scale, "");
                } else {
                    assert!(v.motion.contains("cubic-bezier"));
                    assert_eq!(v.press_scale, "transform: scale(0.985);");
                }

                if mode.is_dark() {
                    assert_eq!(v.danger_tint, 18);
                    assert_eq!(v.badge_tint, 16);
                    assert_eq!(v.flash_wash_tint, 14);
                    assert_eq!(v.badge_card_bg, "var(--nd-sunken)");
                } else {
                    assert_eq!(v.danger_tint, 10);
                    assert_eq!(v.badge_tint, 10);
                    assert_eq!(v.flash_wash_tint, 9);
                    assert_eq!(v.badge_card_bg, "var(--nd-surface-card)");
                }
            }
        }
    }

    let dark = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let light = preset.resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    let vd = tokens::StyleVars::from_theme(&dark);
    let vl = tokens::StyleVars::from_theme(&light);
    assert_ne!(vd.nav_sky_bg, vl.nav_sky_bg);
    assert_ne!(vd.nav_sky_fg, vl.nav_sky_fg);
    assert_ne!(vd.nav_mint_fg, vl.nav_mint_fg);
    assert_ne!(vd.nav_peach_fg, vl.nav_peach_fg);
    assert_ne!(vd.nav_mauve_fg, vl.nav_mauve_fg);
    assert_ne!(vd.modal_scrim, vl.modal_scrim);
    assert_ne!(vd.revert_scrim, vl.revert_scrim);
}

#[test]
fn style_vars_typography_scale_floors_rounding_and_monotonicity() {
    let preset = find_preset("miku_snow").expect("missing miku_snow preset");

    for tiny in [0.0_f32, 4.0_f32] {
        let mut theme = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        theme.base_size_px = tiny;
        let v = tokens::StyleVars::from_theme(&theme);
        let floors: [FloorCase; 9] = [
            ("row_title_px", v.row_title_px, 12.5),
            ("nav_title_px", v.nav_title_px, 12.0),
            ("ctrl_sm_px", v.ctrl_sm_px, 11.5),
            ("nav_sub_px", v.nav_sub_px, 10.5),
            ("badge_px", v.badge_px, 10.5),
            ("kbd_px", v.kbd_px, 10.0),
            ("metric_big_px", v.metric_big_px, 16.0),
            ("metric_sm_px", v.metric_sm_px, 11.0),
            ("code_px", v.code_px, 11.0),
        ];
        for (name, actual, expected_floor) in floors {
            assert!(
                (actual - expected_floor).abs() < f32::EPSILON,
                "base={tiny} {name}: expected {expected_floor}, got {actual}"
            );
        }
    }

    for base in [13.5_f32, 16.0_f32, 24.0_f32] {
        let mut theme = preset.resolve(ColorMode::Light, EyeCareMode::Comfort, false);
        theme.base_size_px = base;
        let v = tokens::StyleVars::from_theme(&theme);
        for sz in [
            v.row_title_px,
            v.nav_title_px,
            v.ctrl_sm_px,
            v.nav_sub_px,
            v.badge_px,
            v.kbd_px,
            v.metric_big_px,
            v.metric_sm_px,
            v.code_px,
        ] {
            assert!(sz.is_finite() && sz > 0.0);
            let scaled = sz * 10.0;
            assert!((scaled - scaled.round()).abs() < 1e-4, "not rounded to 0.1px: {sz}");
        }
        assert!(v.metric_big_px > v.row_title_px);
        assert!(v.row_title_px >= v.nav_title_px);
        assert!(v.nav_title_px >= v.ctrl_sm_px);
        assert!(v.ctrl_sm_px >= v.nav_sub_px);
        assert!(v.nav_sub_px >= v.kbd_px);
        assert!((v.metric_sm_px - v.code_px).abs() < f32::EPSILON);
    }

    // Exercise pill_radius_px < 999 branch for subtab_inner_r clamping.
    let mut theme = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    theme.geometry.pill_radius_px = 1;
    theme.geometry.control_radius_px = 0;
    let v = tokens::StyleVars::from_theme(&theme);
    assert_eq!(v.subtab_inner_r, 2);
    assert_eq!(v.seg_inner_r, 2);
    theme.geometry.pill_radius_px = 10;
    let v2 = tokens::StyleVars::from_theme(&theme);
    assert_eq!(v2.subtab_inner_r, 8);
}

#[test]
fn generate_studio_css_is_deterministic_balanced_and_clean_across_eye_care_modes() {
    let preset = find_preset("miku_snow").expect("missing miku_snow preset");
    for eye_care in EyeCareMode::ALL {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for profile in ALL_PROFILES {
                let theme = preset
                    .resolve(mode, eye_care, true)
                    .with_corner_profile(profile);
                let css_a = generate_studio_css(&theme);
                let css_b = generate_studio_css(&theme);
                assert_eq!(css_a, css_b, "non-deterministic CSS for {eye_care:?} {mode:?} {profile:?}");
                assert!(check_css_blacklist(&css_a).is_empty());
                assert!(niridesk_design::find_gtk416_css_tokens(&css_a).is_empty());
                assert!(!css_a.contains("var(--"));
                assert!(!css_a.contains("color-mix("));
                assert_eq!(
                    css_a.matches('{').count(),
                    css_a.matches('}').count(),
                    "unbalanced braces for {eye_care:?} {mode:?} {profile:?}"
                );
                assert!(css_a.contains("transition: none;"));
                assert!(!css_a.contains("transform: scale(0.985);"));
            }
        }
    }
}

#[test]
fn chrome_and_nav_selectors_and_archetype_spine_rules_render_cleanly() {
    let preset = find_preset("miku_snow").expect("missing miku_snow preset");
    let crisp = preset
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .with_corner_profile(CornerProfile::ArchitecturalCrisp);
    let soft = preset
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .with_corner_profile(CornerProfile::SoftTactile);
    let chamfer = preset
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .with_corner_profile(CornerProfile::TechnicalChamfer);

    let crisp_css = generate_studio_css(&crisp);
    let soft_css = generate_studio_css(&soft);
    let chamfer_css = generate_studio_css(&chamfer);

    assert_ne!(crisp_css, soft_css);
    assert_ne!(crisp_css, chamfer_css);
    assert_ne!(soft_css, chamfer_css);

    for selector in [
        "window.nd-studio-window",
        ".nd-studio-headerbar",
        ".nd-studio-rail",
        "window.nd-studio-window.archetype-soft .nd-studio-rail",
        "window.nd-studio-window.archetype-chamfer .nd-studio-rail",
        ".nd-jump-trigger",
        ".nd-nav-badge.tone-accent",
        ".nd-nav-badge.tone-sky",
        ".nd-nav-badge.tone-mint",
        ".nd-nav-badge.tone-peach",
        ".nd-nav-badge.tone-mauve",
        ".nd-status-dot.ok",
        ".nd-status-dot.warn",
        ".nd-status-dot.err",
        ".nd-domain-card.jump-flash",
        ".nd-list > .nd-row:first-child",
        ".nd-list > .nd-row:last-child",
        ".nd-list > .nd-row:not(:last-child)",
    ] {
        assert!(crisp_css.contains(selector), "missing selector {selector}");
    }

    assert!(css_block(&crisp_css, "\n.nd-domain-hero {").contains("border-left:"));
    assert!(!css_block(&soft_css, "\n.nd-domain-hero {").contains("border-left:"));
    assert!(css_block(&chamfer_css, "\n.nd-domain-hero {").contains("box-shadow: none;"));
    assert!(css_block(&crisp_css, "\n.nd-list > button.nd-row.selected {").contains("border-left:"));
    assert!(!css_block(&soft_css, "\n.nd-list > button.nd-row.selected {").contains("border-left:"));

    let jump_flash = css_block(&crisp_css, "\n.nd-domain-card.jump-flash {");
    assert!(jump_flash.contains("background-color:"));
    assert!(jump_flash.contains("box-shadow:"));
    assert!(!jump_flash.contains("color-mix("));
}

#[test]
fn all_presets_pass_reduced_motion_and_brace_balance_in_both_modes() {
    for preset in niridesk_design::all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset
                .resolve(mode, EyeCareMode::NightWarm, true)
                .with_corner_profile(CornerProfile::TechnicalChamfer);
            let css = generate_studio_css(&theme);
            assert!(
                check_css_blacklist(&css).is_empty(),
                "blacklist hit in {} {mode:?}",
                preset.id
            );
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "unbalanced braces in {} {mode:?}",
                preset.id
            );
            assert!(css.contains("transition: none;"));
        }
    }
}

#[test]
fn style_vars_base_size_extremes_and_accent_spine_edges() {
    let preset = find_preset("miku_snow").expect("missing miku_snow preset");

    // Negative base_size_px still enforces all minimum typography floors.
    let mut neg_theme = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    neg_theme.base_size_px = -12.0;
    let v_neg = tokens::StyleVars::from_theme(&neg_theme);
    assert!(v_neg.row_title_px >= 12.5);
    assert!(v_neg.nav_title_px >= 12.0);
    assert!(v_neg.ctrl_sm_px >= 11.5);
    assert!(v_neg.nav_sub_px >= 10.5);
    assert!(v_neg.badge_px >= 10.5);
    assert!(v_neg.kbd_px >= 10.0);
    assert!(v_neg.metric_big_px >= 16.0);
    assert!(v_neg.metric_sm_px >= 11.0);
    assert!(v_neg.code_px >= 11.0);

    // Large base_size_px stays finite, rounded to 0.1px, and strictly monotonic.
    let mut big_theme = preset.resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    big_theme.base_size_px = 48.0;
    let v_big = tokens::StyleVars::from_theme(&big_theme);
    for sz in [
        v_big.row_title_px,
        v_big.nav_title_px,
        v_big.ctrl_sm_px,
        v_big.nav_sub_px,
        v_big.badge_px,
        v_big.kbd_px,
        v_big.metric_big_px,
        v_big.metric_sm_px,
        v_big.code_px,
    ] {
        assert!(sz.is_finite() && sz > 0.0);
        assert!(((sz * 10.0) - (sz * 10.0).round()).abs() < 1e-4);
    }
    assert!(v_big.metric_big_px > v_big.row_title_px);
    assert!(v_big.row_title_px >= v_big.nav_title_px);

    // Zero accent_spine_px produces empty spine rules; positive values format border-left.
    let mut no_spine = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    no_spine.geometry.accent_spine_px = 0;
    let v_no = tokens::StyleVars::from_theme(&no_spine);
    assert!(v_no.selected_spine_rule.is_empty());
    assert!(v_no.hero_spine_rule.is_empty());

    no_spine.geometry.accent_spine_px = 4;
    let v_yes = tokens::StyleVars::from_theme(&no_spine);
    assert_eq!(v_yes.selected_spine_rule, "border-left: 4px solid var(--nd-accent);");
    assert_eq!(v_yes.hero_spine_rule, "border-left: 4px solid var(--nd-accent);");
}

#[test]
fn generate_studio_css_mode_contrast_and_legacy_token_absence() {
    let preset = find_preset("miku_snow").expect("missing miku_snow preset");
    for eye_care in EyeCareMode::ALL {
        let dark = preset.resolve(ColorMode::Dark, eye_care, false);
        let light = preset.resolve(ColorMode::Light, eye_care, false);
        let css_dark = generate_studio_css(&dark);
        let css_light = generate_studio_css(&light);
        assert_ne!(css_dark, css_light, "dark and light CSS must differ for {eye_care:?}");
        for css in [&css_dark, &css_light] {
            assert!(!css.contains(":root"));
            assert!(!css.contains("@media"));
            assert!(!css.contains("color-mix("));
            assert!(!css.contains("var(--"));
            assert!(css.to_ascii_lowercase().contains("tnum"));
        }
    }
}
