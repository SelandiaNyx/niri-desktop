//! Unit tests verifying `rail_pods_css` byte-for-byte parity with the pre-split template,
//! compile-time structural invariants, placeholder hygiene, and warning-free GTK 4.12 static
//! flattening across all 19 presets × dark/light × eye-care × motion modes.

use super::{PARTS, RAIL_PODS_AND_TELEM_CSS, calendar, notif_tooltip, power_osd, rail_telemetry};
use crate::css_flatten::find_gtk416_css_tokens;
use crate::gtk_css::generate_shell_gtk4_css;
use crate::presets::all_presets;
use crate::tokens::{ColorMode, EyeCareMode};

type ChunkEntry = (&'static str, &'static str, usize);

const EXPECTED_TEMPLATE_LEN: usize = 12_309;
const EXPECTED_TEMPLATE_FNV1A64: u64 = 0xa3d9_6425_f197_a9c3;

const CANONICAL_BIDI_INVISIBLE: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const C0_DEL_C1_CONTROLS: [char; 65] = [
    '\u{0000}', '\u{0001}', '\u{0002}', '\u{0003}', '\u{0004}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0008}', '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{0014}', '\u{0015}', '\u{0016}', '\u{0017}',
    '\u{0018}', '\u{0019}', '\u{001A}', '\u{001B}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
    '\u{007F}', '\u{0080}', '\u{0081}', '\u{0082}', '\u{0083}', '\u{0084}', '\u{0085}', '\u{0086}',
    '\u{0087}', '\u{0088}', '\u{0089}', '\u{008A}', '\u{008B}', '\u{008C}', '\u{008D}', '\u{008E}',
    '\u{008F}', '\u{0090}', '\u{0091}', '\u{0092}', '\u{0093}', '\u{0094}', '\u{0095}', '\u{0096}',
    '\u{0097}', '\u{0098}', '\u{0099}', '\u{009A}', '\u{009B}', '\u{009C}', '\u{009D}', '\u{009E}',
    '\u{009F}',
];

/// Canonical 18 non-control, non-ASCII Unicode whitespace characters.
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

const fn count_subslice(hay: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || hay.len() < needle.len() {
        return 0;
    }
    let mut count = 0;
    let mut i = 0;
    let limit = hay.len() - needle.len();
    while i <= limit {
        let mut j = 0;
        let mut matched = true;
        while j < needle.len() {
            if hay[i + j] != needle[j] {
                matched = false;
                break;
            }
            j += 1;
        }
        if matched {
            count += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    count
}

const fn count_byte(hay: &[u8], target: u8) -> usize {
    let mut count = 0;
    let mut i = 0;
    while i < hay.len() {
        if hay[i] == target {
            count += 1;
        }
        i += 1;
    }
    count
}

const _: () = {
    assert!(CANONICAL_BIDI_INVISIBLE.len() == 17);
    assert!(C0_DEL_C1_CONTROLS.len() == 65);
    assert!(UNICODE_WS_18.len() == 18);
    assert!(PARTS.len() == 4);
    assert!(!rail_telemetry::RAIL_TELEMETRY_CSS.is_empty());
    assert!(!notif_tooltip::NOTIF_TOOLTIP_CSS.is_empty());
    assert!(!calendar::CALENDAR_CSS.is_empty());
    assert!(!power_osd::POWER_OSD_CSS.is_empty());
    assert!(RAIL_PODS_AND_TELEM_CSS.len() == EXPECTED_TEMPLATE_LEN);
    assert!(fnv1a64(RAIL_PODS_AND_TELEM_CSS.as_bytes()) == EXPECTED_TEMPLATE_FNV1A64);
    assert!(count_subslice(RAIL_PODS_AND_TELEM_CSS.as_bytes(), b"color-mix(") == 1);
    assert!(count_subslice(power_osd::POWER_OSD_CSS.as_bytes(), b"color-mix(") == 1);
    assert!(count_subslice(rail_telemetry::RAIL_TELEMETRY_CSS.as_bytes(), b"color-mix(") == 0);
    assert!(count_subslice(notif_tooltip::NOTIF_TOOLTIP_CSS.as_bytes(), b"color-mix(") == 0);
    assert!(count_subslice(calendar::CALENDAR_CSS.as_bytes(), b"color-mix(") == 0);
    assert!(count_subslice(RAIL_PODS_AND_TELEM_CSS.as_bytes(), b":root") == 0);
    assert!(count_subslice(RAIL_PODS_AND_TELEM_CSS.as_bytes(), b"@media") == 0);
    assert!(
        count_byte(RAIL_PODS_AND_TELEM_CSS.as_bytes(), b'{')
            == count_byte(RAIL_PODS_AND_TELEM_CSS.as_bytes(), b'}')
    );
};

fn find_unresolved_placeholder(css: &str) -> Option<&str> {
    let bytes = css.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'{'
            && idx + 1 < bytes.len()
            && (bytes[idx + 1].is_ascii_alphabetic() || bytes[idx + 1] == b'_')
            && let Some(end_rel) = css[idx + 1..].find('}')
        {
            return Some(&css[idx..=idx + 1 + end_rel]);
        }
    }
    None
}

fn extract_template_placeholders(tpl: &str) -> Result<Vec<&str>, String> {
    let bytes = tpl.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => i += 2,
            b'}' if i + 1 < bytes.len() && bytes[i + 1] == b'}' => i += 2,
            b'{' => {
                let start = i + 1;
                let Some(rel_end) = tpl[start..].find('}') else {
                    return Err(format!("unclosed placeholder at byte {i}"));
                };
                let token = &tpl[start..start + rel_end];
                if token.is_empty()
                    || !token
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                {
                    return Err(format!("invalid placeholder token {token:?} at byte {i}"));
                }
                out.push(token);
                i = start + rel_end + 1;
            }
            b'}' => return Err(format!("stray closing brace at byte {i}")),
            _ => i += 1,
        }
    }
    Ok(out)
}

fn has_disallowed_control_or_bidi(css: &str) -> Option<char> {
    css.chars().find(|&ch| {
        if ch == '\n' {
            return false;
        }
        CANONICAL_BIDI_INVISIBLE.contains(&ch)
            || C0_DEL_C1_CONTROLS.contains(&ch)
            || UNICODE_WS_18.contains(&ch)
    })
}

fn assert_comments_balanced(css: &str, label: &str) {
    let bytes = css.as_bytes();
    let mut in_comment = false;
    let mut i = 0;
    while i < bytes.len() {
        if !in_comment && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            in_comment = true;
            i += 2;
        } else if in_comment && i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
            in_comment = false;
            i += 2;
        } else if !in_comment && i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
            panic!("{label}: stray closing */ comment delimiter at byte {i}");
        } else {
            i += 1;
        }
    }
    assert!(!in_comment, "{label}: unclosed /* comment");
}

fn extract_css_var_refs(css: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = css;
    while let Some(pos) = rest.find("var(--") {
        let after = &rest[pos + 4..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(after.len());
        out.push(&after[..end]);
        rest = &after[end..];
    }
    out
}

#[test]
fn rail_pods_css_matches_presplit_bytes_and_chunk_concat() {
    let mut manual = String::with_capacity(EXPECTED_TEMPLATE_LEN);
    manual.push_str(rail_telemetry::RAIL_TELEMETRY_CSS);
    manual.push_str(notif_tooltip::NOTIF_TOOLTIP_CSS);
    manual.push_str(calendar::CALENDAR_CSS);
    manual.push_str(power_osd::POWER_OSD_CSS);

    assert_eq!(RAIL_PODS_AND_TELEM_CSS, manual);
    assert_eq!(RAIL_PODS_AND_TELEM_CSS.len(), EXPECTED_TEMPLATE_LEN);
    assert_eq!(
        fnv1a64(RAIL_PODS_AND_TELEM_CSS.as_bytes()),
        EXPECTED_TEMPLATE_FNV1A64,
        "RAIL_PODS_AND_TELEM_CSS bytes diverged from pre-split baseline"
    );

    let chunks: [ChunkEntry; 4] = [
        ("rail_telemetry", rail_telemetry::RAIL_TELEMETRY_CSS, 0),
        ("notif_tooltip", notif_tooltip::NOTIF_TOOLTIP_CSS, 0),
        ("calendar", calendar::CALENDAR_CSS, 0),
        ("power_osd", power_osd::POWER_OSD_CSS, 1),
    ];
    for (name, chunk, expected_color_mix) in chunks {
        assert_eq!(
            chunk.matches("color-mix(").count(),
            expected_color_mix,
            "unexpected color-mix() count in {name}"
        );
        assert_eq!(
            has_disallowed_control_or_bidi(chunk),
            None,
            "chunk {name} contained disallowed control/Bidi character"
        );
        let expected_raw_tokens: &[&str] = if expected_color_mix == 0 {
            &["var(--"]
        } else {
            &["var(--", "color-mix("]
        };
        assert_eq!(
            find_gtk416_css_tokens(chunk),
            expected_raw_tokens,
            "chunk {name} had unexpected raw GTK 4.16+/Web tokens"
        );
    }
}

#[test]
fn rail_pods_css_raw_chunks_have_only_allowlisted_placeholders_and_escaped_braces() {
    const ALLOWED_TOKENS: &[&str] = &[
        "badge_r",
        "border_w",
        "card_r",
        "cjk",
        "ctrl_r",
        "mono",
        "motion_fast",
        "overline_px",
        "pill_r",
        "scrim_bg",
        "specular_ctrl",
        "spine_rule",
        "telem_num_px",
        "telem_sub_px",
        "telem_val_px",
        "tnum_rule",
        "tooltip_r",
        "tooltip_shadow",
        "warn_tint",
    ];

    let chunks = [
        ("rail_telemetry", rail_telemetry::RAIL_TELEMETRY_CSS),
        ("notif_tooltip", notif_tooltip::NOTIF_TOOLTIP_CSS),
        ("calendar", calendar::CALENDAR_CSS),
        ("power_osd", power_osd::POWER_OSD_CSS),
    ];

    for (name, chunk) in chunks {
        let tokens = extract_template_placeholders(chunk)
            .unwrap_or_else(|e| panic!("chunk {name} placeholder error: {e}"));
        assert!(!tokens.is_empty(), "chunk {name} unexpectedly had zero placeholders");
        for token in tokens {
            assert!(
                ALLOWED_TOKENS.contains(&token),
                "chunk {name} used unknown placeholder {{{token}}}"
            );
        }
        assert_eq!(
            chunk.matches("{{").count(),
            chunk.matches("}}").count(),
            "chunk {name} has unbalanced escaped braces"
        );
    }
}

#[test]
fn rail_pods_css_flattened_matrix_all_presets_modes_eyecare_and_motion() {
    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    for preset in presets {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for eye_care in EyeCareMode::ALL {
                for reduce_motion in [false, true] {
                    let theme = preset.resolve(mode, eye_care, reduce_motion);
                    let css = generate_shell_gtk4_css(&theme);
                    let ctx = format!(
                        "preset={} mode={mode:?} eye_care={eye_care:?} reduce_motion={reduce_motion}",
                        preset.id
                    );

                    assert!(!css.contains("var(--"), "{ctx} leaked unflattened var(--*)");
                    assert!(!css.contains("color-mix("), "{ctx} leaked unflattened color-mix()");
                    assert!(
                        !css.contains(":root") && !css.contains("@media"),
                        "{ctx} leaked Web-only :root/@media rule"
                    );
                    let forbidden = find_gtk416_css_tokens(&css);
                    assert!(
                        forbidden.is_empty(),
                        "{ctx} leaked GTK 4.16+/Web CSS tokens: {forbidden:?}"
                    );
                    assert!(
                        !css.contains("{{") && !css.contains("}}"),
                        "{ctx} left unescaped double braces"
                    );
                    assert_eq!(
                        find_unresolved_placeholder(&css),
                        None,
                        "{ctx} left unresolved template placeholder"
                    );
                    assert_eq!(
                        css.matches('{').count(),
                        css.matches('}').count(),
                        "{ctx} has unbalanced CSS braces"
                    );
                    assert_eq!(
                        has_disallowed_control_or_bidi(&css),
                        None,
                        "{ctx} leaked disallowed control or Bidi/invisible character"
                    );
                    assert_eq!(
                        css,
                        generate_shell_gtk4_css(&theme),
                        "{ctx} CSS generation was non-deterministic"
                    );
                }
            }
        }
    }
}

#[test]
fn rail_pods_css_sections_present_and_caps_banner_flattened_to_solid_color() {
    let required_selectors = [
        ".nd-rail-divider",
        ".nd-telemetry-pod",
        "button.nd-telemetry-cell.alt-mode",
        "button.nd-telemetry-monitor.sev-hot",
        ".nd-telemetry-num.sev-warn",
        ".nd-telemetry-sub.nominal",
        ".nd-telemetry-arrow.active",
        ".nd-controls-pod",
        ".nd-actions-pod",
        ".nd-badge-unread",
        ".nd-keycap",
        ".nd-code-preview",
        ".nd-notif-stack-wrap.selected > .nd-notif-card",
        ".nd-notif-count-pill.has-unread",
        ".nd-stack-peek-1",
        ".nd-stack-peek-2",
        ".nd-rail-tooltip-pill",
        ".nd-rail-tooltip-tech-id",
        "button.nd-calendar-cell.today.selected",
        ".nd-cal-lunar.solar-term",
        ".nd-cal-dot.pending",
        ".nd-cal-reminder-row.done",
        ".nd-power-scrim",
        "button.nd-power-card.confirming.nd-action-danger",
        ".nd-caps-banner",
        "levelbar.nd-osd-level.overamp block.filled",
        "levelbar.nd-osd-level.muted trough",
    ];

    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let css = generate_shell_gtk4_css(&theme);

            for selector in required_selectors {
                assert!(
                    css.contains(selector),
                    "preset={} mode={mode:?} missing selector {selector}",
                    preset.id
                );
            }

            let banner_start = css.find(".nd-caps-banner {").unwrap_or_else(|| {
                panic!(
                    "preset={} mode={mode:?} missing .nd-caps-banner block",
                    preset.id
                )
            });
            let banner_rel_end = css[banner_start..].find('}').unwrap_or_else(|| {
                panic!(
                    "preset={} mode={mode:?} unterminated .nd-caps-banner block",
                    preset.id
                )
            });
            let banner_block = &css[banner_start..=banner_start + banner_rel_end];
            assert!(
                banner_block.contains("background-color: #")
                    || banner_block.contains("background-color: rgb"),
                "preset={} mode={mode:?} .nd-caps-banner was not flattened to concrete color: {banner_block}",
                preset.id
            );

            for line in css.lines().filter(|l| l.trim_start().starts_with("font-family:")) {
                assert_eq!(
                    line.matches('"').count() % 2,
                    0,
                    "preset={} mode={mode:?} unbalanced quotes in {line}",
                    preset.id
                );
                assert!(
                    !line.contains("{mono}") && !line.contains("{cjk}"),
                    "preset={} mode={mode:?} unexpanded font token in {line}",
                    preset.id
                );
            }
        }
    }
}

#[test]
fn find_unresolved_placeholder_handles_escapes_unicode_and_boundaries() {
    assert_eq!(find_unresolved_placeholder(""), None);
    assert_eq!(find_unresolved_placeholder("a { } b"), None);
    assert_eq!(find_unresolved_placeholder("a {123} b"), None);
    assert_eq!(find_unresolved_placeholder("a {unclosed"), None);
    assert_eq!(find_unresolved_placeholder("a {\u{202E}x} b"), None);
    assert_eq!(find_unresolved_placeholder("a {foo} b"), Some("{foo}"));
    assert_eq!(find_unresolved_placeholder("a {_tok} b"), Some("{_tok}"));
    assert_eq!(find_unresolved_placeholder("{{x}}"), Some("{x}"));
}

#[test]
fn rail_pods_css_sanitizer_rejects_17_bidi_65_controls_and_18_ws() {
    use std::collections::HashSet;

    let bidi_set: HashSet<char> = CANONICAL_BIDI_INVISIBLE.into_iter().collect();
    let ctrl_set: HashSet<char> = C0_DEL_C1_CONTROLS.into_iter().collect();
    let ws_set: HashSet<char> = UNICODE_WS_18.into_iter().collect();
    assert_eq!(bidi_set.len(), 17);
    assert_eq!(ctrl_set.len(), 65);
    assert_eq!(ws_set.len(), 18);
    assert!(ctrl_set.iter().all(|c| c.is_control()));
    assert!(ws_set.iter().all(|c| !c.is_control() && !c.is_ascii() && c.is_whitespace()));
    assert!(bidi_set.iter().all(|&c| crate::tokens::is_bidi_format_char(c)));

    for ch in CANONICAL_BIDI_INVISIBLE {
        let sample = format!(".nd-rail-divider {{ /* {ch} */ }}");
        assert_eq!(has_disallowed_control_or_bidi(&sample), Some(ch));
    }
    for ch in C0_DEL_C1_CONTROLS {
        let sample = format!(".nd-rail-divider {{/*{ch}*/}}");
        if ch == '\n' {
            assert_eq!(has_disallowed_control_or_bidi(&sample), None);
        } else {
            assert_eq!(has_disallowed_control_or_bidi(&sample), Some(ch));
        }
    }
    for ch in UNICODE_WS_18 {
        let sample = format!(".nd-rail-divider{ch}{{}}");
        assert_eq!(has_disallowed_control_or_bidi(&sample), Some(ch));
    }
}

#[test]
fn extract_template_placeholders_covers_escapes_errors_and_control_tokens() {
    assert_eq!(extract_template_placeholders(""), Ok(vec![]));
    assert_eq!(extract_template_placeholders("{{}} {{literal}} a }} b"), Ok(vec![]));
    assert_eq!(
        extract_template_placeholders("{{x}} {a} {_0} {telem_num_px}"),
        Ok(vec!["a", "_0", "telem_num_px"])
    );
    assert!(extract_template_placeholders("{unclosed").unwrap_err().contains("unclosed"));
    assert!(extract_template_placeholders("a } b").unwrap_err().contains("stray closing"));
    for bad in [
        "{}",
        "{Foo}",
        "{foo-bar}",
        "{ foo }",
        "{\u{202E}tok}",
        "{\u{0007}tok}",
        "{\u{00A0}tok}",
    ] {
        let err = extract_template_placeholders(bad).expect_err("expected invalid token error");
        assert!(err.contains("invalid placeholder token"), "unexpected err for {bad:?}: {err}");
    }
}

#[test]
fn rail_pods_css_parts_comments_and_var_refs_are_consistent() {
    use crate::gtk_css::niridesk_css_tokens;
    use std::collections::HashSet;

    assert_eq!(PARTS[0], rail_telemetry::RAIL_TELEMETRY_CSS);
    assert_eq!(PARTS[1], notif_tooltip::NOTIF_TOOLTIP_CSS);
    assert_eq!(PARTS[2], calendar::CALENDAR_CSS);
    assert_eq!(PARTS[3], power_osd::POWER_OSD_CSS);
    for (name, chunk) in [
        ("rail_telemetry", rail_telemetry::RAIL_TELEMETRY_CSS),
        ("notif_tooltip", notif_tooltip::NOTIF_TOOLTIP_CSS),
        ("calendar", calendar::CALENDAR_CSS),
        ("power_osd", power_osd::POWER_OSD_CSS),
    ] {
        assert_comments_balanced(chunk, name);
    }

    let theme = all_presets()[0].resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let known: HashSet<&str> = niridesk_css_tokens(&theme)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let refs = extract_css_var_refs(RAIL_PODS_AND_TELEM_CSS);
    assert!(!refs.is_empty());
    for var_name in refs {
        assert!(
            known.contains(var_name),
            "rail_pods_css references undefined token var({var_name})"
        );
    }
}

#[test]
fn rail_pods_css_theme_flag_branches_and_untrusted_font_and_preset_inputs() {
    use crate::presets::default_preset;

    let mut dark = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    dark.tabular_numerals = false;
    dark.geometry.accent_spine_px = 0;
    dark.reduced_motion = true;
    let css_off = generate_shell_gtk4_css(&dark);
    assert!(css_off.contains("font-feature-settings: normal;"));
    assert!(css_off.contains("transition: none;"));
    assert!(css_off.contains("rgba(4, 7, 11, 0.62)"));

    dark.tabular_numerals = true;
    dark.geometry.accent_spine_px = 4;
    dark.reduced_motion = false;
    let css_on = generate_shell_gtk4_css(&dark);
    assert!(css_on.contains("font-feature-settings: \"tnum\" 1;"));
    assert!(css_on.contains("transition: background-color 140ms ease"));
    let stack_start = css_on.find(".nd-notif-stack-wrap.selected > .nd-notif-card {").unwrap();
    let stack_end = css_on[stack_start..].find('}').unwrap();
    assert!(css_on[stack_start..=stack_start + stack_end].contains("border-left: 4px solid"));

    let light = default_preset().resolve(ColorMode::Light, EyeCareMode::Standard, false);
    let css_light = generate_shell_gtk4_css(&light);
    assert!(css_light.contains("rgba(15, 23, 32, 0.34)"));
    let b_dark = css_on.find(".nd-caps-banner {").unwrap();
    let b_light = css_light.find(".nd-caps-banner {").unwrap();
    let bd = &css_on[b_dark..=b_dark + css_on[b_dark..].find('}').unwrap()];
    let bl = &css_light[b_light..=b_light + css_light[b_light..].find('}').unwrap()];
    assert_ne!(bd, bl, "dark and light .nd-caps-banner should flatten to distinct colors");

    // Probe untrusted theme fields with canonical 17 Bidi + 65 controls + 18 Unicode WS.
    let mut hostile = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    for ch in CANONICAL_BIDI_INVISIBLE.into_iter().chain(C0_DEL_C1_CONTROLS) {
        hostile.preset_id = format!("p{ch}*/bad");
        hostile.mono_family = format!("Jet{ch}Brains");
        hostile.cjk_fallback_family = format!("Noto{ch}CJK");
        let rendered = generate_shell_gtk4_css(&hostile);
        let first_line = rendered.lines().next().unwrap_or("");
        assert_eq!(first_line.matches("*/").count(), 1);
        assert!(!first_line.contains(ch), "header leaked U+{:04X}", ch as u32);
        assert!(rendered.contains("font-family: \"monospace\", \"sans-serif\", monospace;"));
    }
    // NOTE: `sanitize_css_comment_token` (base_tokens.rs:22) strips U+2028/U+2029 and all
    // non-ASCII Unicode whitespace from header comments; `is_safe_token_name` (tokens/schema.rs:31)
    // only rejects U+2028/U+2029 while allowing the other 16 interior non-ASCII WS chars in font names.
    for ch in UNICODE_WS_18 {
        hostile.preset_id = format!("p{ch}*/bad");
        hostile.mono_family = format!("Jet{ch}Brains");
        let rendered = generate_shell_gtk4_css(&hostile);
        let first_line = rendered.lines().next().unwrap_or("");
        assert_eq!(first_line.matches("*/").count(), 1);
        assert!(!first_line.contains(ch), "header leaked U+{:04X}", ch as u32);
        if ch == '\u{2028}' || ch == '\u{2029}' {
            assert!(rendered.contains("font-family: \"monospace\""));
        } else {
            assert!(rendered.contains(&format!("font-family: \"Jet{ch}Brains\"")));
        }
    }
}
