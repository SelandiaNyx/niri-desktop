//! Unit tests verifying byte-for-byte section parity, selector ordering, GTK 4.12
//! static-flattening compliance, height calibration, archetype/motion geometry, and WCAG
//! contrast ratios for `controls_and_inputs` submodules.
//!
//! - **Owns**: Pure-Rust parity, GTK 4.12 blacklist, token/contrast, and Bidi/control hygiene
//!   checks scoped strictly to `controls_and_inputs`.
//! - **Does NOT own**: Full-stylesheet selector coverage (`style::tests`).
//! - **Fault-isolation & safety boundaries**: Pure in-memory theme resolution and CSS parsing;
//!   zero I/O, zero GTK display, zero `env::set_var`, zero hardcoded host paths.

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, FORBIDDEN_GTK416_CSS_TOKENS, Rgb, find_preset,
    flatten_niridesk_css,
};
use niridesk_ipc::UiLocale;

use super::super::tokens::StyleVars;
use super::super::{FORBIDDEN_GTK4_CSS_PROPERTIES, archetype_css_class, archetype_labels};
use super::{actions_and_chips, append_css, process_and_surfaces, selection_and_cards};

type ModePair = (ColorMode, u32);
type ContrastSpec = (&'static str, &'static str, &'static str, &'static str, f64);
type LocalePair = (UiLocale, niridesk_design::UiLocale);

const ALL_MODES: [ColorMode; 2] = [ColorMode::Dark, ColorMode::Light];
const ALL_EYE_MODES: [EyeCareMode; 3] = [
    EyeCareMode::Standard,
    EyeCareMode::Comfort,
    EyeCareMode::NightWarm,
];
const ALL_PROFILES: [CornerProfile; 3] = [
    CornerProfile::ArchitecturalCrisp,
    CornerProfile::SoftTactile,
    CornerProfile::TechnicalChamfer,
];
const ALL_LOCALES: [LocalePair; 2] = [
    (UiLocale::ZhCn, niridesk_design::UiLocale::ZhCn),
    (UiLocale::EnUs, niridesk_design::UiLocale::EnUs),
];
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn check_section_blacklist(css: &str) -> Vec<String> {
    let lower = css.to_ascii_lowercase();
    FORBIDDEN_GTK4_CSS_PROPERTIES
        .iter()
        .filter(|forbidden| lower.contains(**forbidden))
        .map(|forbidden| format!("forbidden GTK 4.12 CSS token found: '{forbidden}'"))
        .collect()
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn assert_css_braces_balanced(css: &str, ctx: &str) {
    let stripped = strip_css_comments(css);
    let mut depth = 0isize;
    for ch in stripped.chars() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                assert!(depth >= 0, "unexpected closing brace in {ctx}");
            }
            _ => {}
        }
    }
    assert_eq!(depth, 0, "unclosed brace (depth={depth}) in {ctx}");
}

/// Extract declaration block matching an exact selector entry inside a rule header.
fn extract_rule_block<'a>(css: &'a str, selector: &str) -> Option<&'a str> {
    let mut pos = 0usize;
    while let Some(open_rel) = css[pos..].find('{') {
        let open = pos + open_rel;
        let close_rel = css[open + 1..].find('}')?;
        let close = open + 1 + close_rel;
        let header = css[pos..open].trim();
        let matched = header
            .split(',')
            .map(str::trim)
            .any(|s| s == selector);
        if matched {
            return Some(&css[open + 1..close]);
        }
        pos = close + 1;
    }
    None
}

fn extract_prop<'a>(block: &'a str, prop: &str) -> Option<&'a str> {
    for line in block.lines() {
        let trimmed = line.trim().trim_end_matches(';').trim();
        if let Some((k, v)) = trimmed.split_once(':')
            && k.trim() == prop
        {
            return Some(v.trim());
        }
    }
    None
}

fn parse_css_color_rgba(value: &str) -> Option<(Rgb, f32)> {
    let s = value.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            return Rgb::from_hex(s).ok().map(|rgb| (rgb, 1.0));
        }
        if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let rgb = Rgb::from_hex(&format!("#{}", &hex[..6])).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            return Some((rgb, f32::from(a) / 255.0));
        }
        return None;
    }
    if let Some(inner) = s.strip_prefix("rgba(").and_then(|v| v.strip_suffix(')')) {
        let mut parts = inner.split(',').map(str::trim);
        let r = parts.next()?.parse::<u8>().ok()?;
        let g = parts.next()?.parse::<u8>().ok()?;
        let b = parts.next()?.parse::<u8>().ok()?;
        let a = parts.next()?.parse::<f32>().ok()?;
        if parts.next().is_some() || !a.is_finite() {
            return None;
        }
        return Some((Rgb { r, g, b }, a.clamp(0.0, 1.0)));
    }
    if let Some(inner) = s.strip_prefix("rgb(").and_then(|v| v.strip_suffix(')')) {
        let mut parts = inner.split(',').map(str::trim);
        let r = parts.next()?.parse::<u8>().ok()?;
        let g = parts.next()?.parse::<u8>().ok()?;
        let b = parts.next()?.parse::<u8>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        return Some((Rgb { r, g, b }, 1.0));
    }
    None
}

fn composite_over(fg: (Rgb, f32), bg: Rgb) -> Rgb {
    let (c, a) = fg;
    let blend = |f: u8, b: u8| -> u8 {
        (f32::from(f) * a + f32::from(b) * (1.0 - a))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Rgb {
        r: blend(c.r, bg.r),
        g: blend(c.g, bg.g),
        b: blend(c.b, bg.b),
    }
}

#[test]
fn compile_time_token_and_blacklist_invariants() {
    const { assert!(FORBIDDEN_GTK4_CSS_PROPERTIES.len() == 19) };
    const { assert!(FORBIDDEN_GTK416_CSS_TOKENS.len() == 4) };
    const { assert!(ALL_MODES.len() == 2) };
    const { assert!(ALL_EYE_MODES.len() == 3) };
    const { assert!(ALL_PROFILES.len() == 3) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };

    for needle in FORBIDDEN_GTK416_CSS_TOKENS {
        assert!(
            FORBIDDEN_GTK4_CSS_PROPERTIES.contains(&needle),
            "Studio blacklist missing GTK 4.16+ token '{needle}'"
        );
    }

    // Archetype CSS classes and labels remain pure single-language in both locales.
    for profile in ALL_PROFILES {
        let cls = archetype_css_class(profile);
        assert!(cls.starts_with("archetype-"));
        assert!(!cls.chars().any(char::is_whitespace));
        for (loc, d_loc) in ALL_LOCALES {
            let (title, desc, badge) = archetype_labels(profile, loc);
            for copy in [title, desc, badge] {
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, copy),
                    Ok(()),
                    "archetype copy failed {profile:?} {loc:?}: {copy}"
                );
            }
        }
    }
}

#[test]
fn submodule_concatenation_is_byte_identical_and_preserves_order() {
    let theme = find_preset("miku_snow")
        .expect("missing miku_snow preset")
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let vars = StyleVars::from_theme(&theme);

    let mut proc_css = String::new();
    let mut sel_css = String::new();
    let mut act_css = String::new();
    process_and_surfaces::append_css(&mut proc_css, &vars);
    selection_and_cards::append_css(&mut sel_css, &vars);
    actions_and_chips::append_css(&mut act_css, &vars);
    assert_css_braces_balanced(&proc_css, "process_and_surfaces");
    assert_css_braces_balanced(&sel_css, "selection_and_cards");
    assert_css_braces_balanced(&act_css, "actions_and_chips");

    let mut via_facade = String::new();
    append_css(&mut via_facade, &vars);
    let manual = format!("{proc_css}{sel_css}{act_css}");
    assert_eq!(via_facade.len(), manual.len());
    assert_eq!(via_facade, manual);
    assert_css_braces_balanced(&via_facade, "controls_and_inputs");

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
        ".nd-app-sheet, .nd-app-sheet headerbar",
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
    let presets = niridesk_design::all_presets();
    assert!(!presets.is_empty());

    for preset in presets {
        for mode in ALL_MODES {
            for profile in ALL_PROFILES {
                for reduced_motion in [false, true] {
                    let theme = preset
                        .resolve(mode, EyeCareMode::Comfort, reduced_motion)
                        .with_corner_profile(profile);
                    let vars = StyleVars::from_theme(&theme);
                    let mut raw = String::new();
                    append_css(&mut raw, &vars);

                    let flat = flatten_niridesk_css(&raw, &theme);
                    let ctx = format!(
                        "{} {mode:?} {profile:?} reduced_motion={reduced_motion}",
                        preset.id
                    );
                    let lower = flat.to_ascii_lowercase();
                    assert!(!lower.contains("var(--"), "unflattened var(-- in {ctx}");
                    assert!(!lower.contains("color-mix("), "unflattened color-mix( in {ctx}");
                    assert!(!lower.contains(":root"), "leaked :root in {ctx}");
                    assert!(!lower.contains("@media"), "leaked @media in {ctx}");
                    assert!(
                        niridesk_design::find_gtk416_css_tokens(&flat).is_empty(),
                        "GTK 4.16+ token leaked in {ctx}"
                    );
                    let hits = check_section_blacklist(&flat);
                    assert!(hits.is_empty(), "{ctx}: {hits:?}");
                    assert_css_braces_balanced(&flat, &ctx);
                    assert!(!flat.contains(";;"), "double semicolon in {ctx}");

                    // Zero hidden Bidi override/invisible or unexpected control characters in CSS.
                    for ch in flat.chars() {
                        assert!(
                            !ALL_17_BIDI_CHARS.contains(&ch),
                            "Bidi char U+{:04X} leaked in {ctx}",
                            ch as u32
                        );
                        if ch.is_control() {
                            assert_eq!(ch, '\n', "unexpected control U+{:04X} in {ctx}", ch as u32);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn flattened_controls_css_stays_gtk412_clean_across_all_eye_care_modes() {
    let preset = find_preset("miku_snow").expect("missing miku_snow preset");
    for mode in ALL_MODES {
        for eye in ALL_EYE_MODES {
            let theme = preset.resolve(mode, eye, false);
            let mut raw = String::new();
            append_css(&mut raw, &StyleVars::from_theme(&theme));
            let flat = flatten_niridesk_css(&raw, &theme);
            let ctx = format!("miku_snow {mode:?} {eye:?}");
            assert!(
                niridesk_design::find_gtk416_css_tokens(&flat).is_empty(),
                "GTK 4.16+ token leaked in {ctx}"
            );
            assert!(check_section_blacklist(&flat).is_empty(), "blacklist hit in {ctx}");
            assert_css_braces_balanced(&flat, &ctx);
        }
    }
}

#[test]
fn calibrated_control_heights_motion_and_archetype_geometry_match_contract() {
    let preset = find_preset("miku_snow").expect("missing miku_snow preset");
    for profile in ALL_PROFILES {
        for reduced_motion in [false, true] {
            let theme = preset
                .resolve(ColorMode::Dark, EyeCareMode::Comfort, reduced_motion)
                .with_corner_profile(profile);
            let vars = StyleVars::from_theme(&theme);
            let mut raw = String::new();
            append_css(&mut raw, &vars);
            let flat = flatten_niridesk_css(&raw, &theme);
            let stripped = strip_css_comments(&flat);

            if reduced_motion {
                assert!(stripped.contains("transition: none;"));
                assert!(!stripped.contains("transform: scale("));
            } else {
                assert!(stripped.contains("140ms cubic-bezier("));
                assert!(stripped.contains("transform: scale(0.985);"));
            }

            // Content-box height calibration: 28px pills/seg/danger, 32px primary action, 24px child row.
            let pill = extract_rule_block(&stripped, ".nd-pill-btn").expect("missing .nd-pill-btn");
            assert_eq!(extract_prop(pill, "min-height"), Some("18px"));
            assert_eq!(extract_prop(pill, "padding"), Some("4px 10px"));
            assert_eq!(
                extract_prop(pill, "border-radius"),
                Some(format!("{}px", vars.pill_r).as_str())
            );

            let primary =
                extract_rule_block(&stripped, ".nd-action-primary").expect("missing .nd-action-primary");
            assert_eq!(extract_prop(primary, "min-height"), Some("22px"));
            assert_eq!(extract_prop(primary, "padding"), Some("4px 12px"));

            let seg = extract_rule_block(&stripped, "button.toggle.nd-seg-btn")
                .expect("missing seg btn");
            assert_eq!(extract_prop(seg, "min-height"), Some("16px"));
            assert_eq!(extract_prop(seg, "padding"), Some("2px 9px"));

            let seg_dis = extract_rule_block(&stripped, "button.toggle.nd-seg-btn:disabled")
                .expect("missing disabled seg btn");
            let seg_chk_dis =
                extract_rule_block(&stripped, "button.toggle.nd-seg-btn:checked:disabled")
                    .expect("missing checked disabled seg btn");
            assert_eq!(extract_prop(seg_dis, "opacity"), Some("0.72"));
            assert_eq!(extract_prop(seg_chk_dis, "opacity"), Some("0.88"));

            let proc_row =
                extract_rule_block(&stripped, ".nd-proc-group-row").expect("missing proc group row");
            assert_eq!(extract_prop(proc_row, "min-height"), Some("28px"));
            let child_row =
                extract_rule_block(&stripped, ".nd-proc-child-row").expect("missing proc child row");
            assert_eq!(extract_prop(child_row, "min-height"), Some("24px"));

            // Archetype spine & shadow contract.
            let tile = extract_rule_block(&stripped, ".nd-tile").expect("missing .nd-tile");
            let tile_sel =
                extract_rule_block(&stripped, ".nd-tile.selected").expect("missing .nd-tile.selected");
            if profile == CornerProfile::TechnicalChamfer {
                assert_eq!(extract_prop(tile, "box-shadow"), Some("none"));
            } else {
                assert_ne!(extract_prop(tile, "box-shadow"), Some("none"));
            }
            if profile == CornerProfile::SoftTactile {
                assert!(extract_prop(tile_sel, "border-left").is_none());
            } else {
                assert!(theme.geometry.accent_spine_px > 0);
                assert_eq!(
                    extract_prop(tile_sel, "border-left"),
                    Some(
                        format!(
                            "{}px solid {}",
                            theme.geometry.accent_spine_px, theme.roles.accent
                        )
                        .as_str()
                    )
                );
            }
        }
    }

    // Polarity-adaptive danger tint differs between Dark (18%) and Light (10%).
    let mode_tints: [ModePair; 2] = [(ColorMode::Dark, 18), (ColorMode::Light, 10)];
    let mut rendered_danger = Vec::new();
    for (mode, expected_tint) in mode_tints {
        let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
        let vars = StyleVars::from_theme(&theme);
        assert_eq!(vars.danger_tint, expected_tint);
        let mut raw = String::new();
        append_css(&mut raw, &vars);
        assert!(
            raw.contains(&format!("var(--nd-error) {expected_tint}%")),
            "expected danger_tint {expected_tint}% in {mode:?}"
        );
        let flat = flatten_niridesk_css(&raw, &theme);
        let stripped = strip_css_comments(&flat);
        let danger =
            extract_rule_block(&stripped, ".nd-action-danger").expect("missing .nd-action-danger");
        rendered_danger.push(extract_prop(danger, "background-color").unwrap_or("").to_string());
    }
    assert_ne!(rendered_danger[0], rendered_danger[1]);
}

#[test]
fn flattened_controls_contrast_meets_wcag_aa_across_all_presets() {
    let pairs: [ContrastSpec; 18] = [
        (".nd-proc-count-badge", "color", ".nd-proc-count-badge", "background-color", 4.5),
        (".nd-tile", "color", ".nd-tile", "background-color", 4.5),
        (".nd-tile.selected", "color", ".nd-tile.selected", "background-color", 4.5),
        ("button.toggle.nd-seg-btn", "color", ".nd-segmented", "background-color", 4.5),
        ("button.toggle.nd-seg-btn:checked", "color", "button.toggle.nd-seg-btn:checked", "background-color", 4.5),
        (".nd-subcard", "color", ".nd-subcard", "background-color", 4.5),
        (".nd-subcard.selected", "color", ".nd-subcard.selected", "background-color", 4.5),
        (".nd-stream-row", "color", ".nd-stream-row", "background-color", 4.5),
        (".nd-archetype-card", "color", ".nd-archetype-card", "background-color", 4.5),
        (".nd-archetype-card.selected", "color", ".nd-archetype-card.selected", "background-color", 4.5),
        (".nd-pill-btn", "color", ".nd-pill-btn", "background-color", 4.5),
        (".nd-pill-btn.active .nd-row-title", "color", ".nd-pill-btn.active", "background-color", 7.0),
        (".nd-pill-btn:checked .nd-caption", "color", ".nd-pill-btn:checked", "background-color", 7.0),
        (".nd-action-primary", "color", ".nd-action-primary", "background-color", 7.0),
        (".nd-action-primary", "color", ".nd-action-primary:hover", "background-color", 7.0),
        (".nd-pill-btn.active .nd-caption", "color", ".nd-pill-btn.active:active", "background-color", 7.0),
        (".nd-action-danger", "color", ".nd-action-danger", "background-color", 4.5),
        (".nd-action-danger:hover", "color", ".nd-action-danger:hover", "background-color", 4.5),
    ];

    for preset in niridesk_design::all_presets() {
        for mode in ALL_MODES {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let mut raw = String::new();
            append_css(&mut raw, &StyleVars::from_theme(&theme));
            let flat = flatten_niridesk_css(&raw, &theme);
            let stripped = strip_css_comments(&flat);

            for (fg_sel, fg_prop, bg_sel, bg_prop, min_ratio) in pairs {
                let fg_block = extract_rule_block(&stripped, fg_sel)
                    .unwrap_or_else(|| panic!("missing fg rule {fg_sel} in {} {mode:?}", preset.id));
                let bg_block = extract_rule_block(&stripped, bg_sel)
                    .unwrap_or_else(|| panic!("missing bg rule {bg_sel} in {} {mode:?}", preset.id));
                let fg_raw = extract_prop(fg_block, fg_prop)
                    .unwrap_or_else(|| panic!("missing {fg_prop} in {fg_sel}"));
                let bg_raw = extract_prop(bg_block, bg_prop)
                    .unwrap_or_else(|| panic!("missing {bg_prop} in {bg_sel}"));
                let (bg_rgb, bg_a) = parse_css_color_rgba(bg_raw)
                    .unwrap_or_else(|| panic!("unparseable bg '{bg_raw}' in {bg_sel} ({} {mode:?})", preset.id));
                let bg_eff = if bg_a < 1.0 {
                    composite_over((bg_rgb, bg_a), theme.roles.surface_card)
                } else {
                    bg_rgb
                };
                let fg_rgba = parse_css_color_rgba(fg_raw)
                    .unwrap_or_else(|| panic!("unparseable fg '{fg_raw}' in {fg_sel} ({} {mode:?})", preset.id));
                let fg_eff = composite_over(fg_rgba, bg_eff);
                let ratio = fg_eff.contrast_ratio(bg_eff);
                assert!(
                    ratio >= min_ratio,
                    "WCAG contrast failure in {} {mode:?}: {fg_sel} ({fg_raw}) on {bg_sel} ({bg_raw}) = {ratio:.2}:1 < {min_ratio:.1}:1",
                    preset.id
                );
            }
        }
    }
}
