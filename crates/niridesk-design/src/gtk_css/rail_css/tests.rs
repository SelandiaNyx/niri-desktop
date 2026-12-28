//! Unit tests verifying `rail_css` the reviewed template baseline,
//! cohesive chunk assembly, per-fragment cleanliness (zero Bidi/control/Unicode-whitespace
//! artifacts), edge/state selectors, and warning-free GTK 4.12 static flattening across all
//! 19 presets × dark/light × eye-care × high-contrast modes.

use super::{
    SHELL_BASE_AND_RAIL_CSS, base_and_spine, deck_island_ai, floating_islands, tray_and_dock,
};
use crate::css_flatten::find_gtk416_css_tokens;
use crate::gtk_css::generate_shell_gtk4_css;
use crate::presets::all_presets;
use crate::tokens::{ColorMode, EyeCareMode};

const EXPECTED_TEMPLATE_LEN: usize = 11_677;
const EXPECTED_TEMPLATE_FNV1A64: u64 = 0x2321_7a4c_43d0_d441;

/// Canonical 17 Unicode Bidi/invisible formatting code points.
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-control, non-ASCII Unicode whitespace characters.
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const _: () = {
    assert!(BIDI_CHARS.len() == 17);
    assert!(UNICODE_WS_18.len() == 18);
};

/// All 65 C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`) control characters.
fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00_u8..=0x1F_u8 {
        out.push(b as char);
    }
    out.push('\x7F');
    for b in 0x80_u8..=0x9F_u8 {
        out.push(b as char);
    }
    assert_eq!(out.len(), 65);
    out
}

fn is_disallowed_control_char(ch: char) -> bool {
    // Allow LF ('\n') only; reject all other 64 C0/DEL/C1 control chars.
    ch != '\n' && ch.is_control()
}

fn assert_clean_css_chars(text: &str, label: &str) {
    for (idx, ch) in text.char_indices() {
        assert!(
            !BIDI_CHARS.contains(&ch),
            "{label} contains Bidi char U+{:04X} at byte {idx}",
            ch as u32
        );
        assert!(
            !is_disallowed_control_char(ch),
            "{label} contains control char U+{:04X} at byte {idx}",
            ch as u32
        );
        assert!(
            !UNICODE_WS_18.contains(&ch),
            "{label} contains non-ASCII whitespace U+{:04X} at byte {idx}",
            ch as u32
        );
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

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

fn extract_balanced_block<'a>(css: &'a str, marker: &str) -> Option<&'a str> {
    let start = css.find(marker)?;
    let open_rel = css[start..].find('{')?;
    let mut depth: usize = 0;
    for (offset, ch) in css[start + open_rel..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&css[start..=start + open_rel + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Verify template fragment literal braces (`{{` / `}}`) are balanced when placeholders
/// (`{token}`) are skipped.
fn assert_template_braces_balanced(fragment: &str, name: &str) {
    let bytes = fragment.as_bytes();
    let mut i = 0usize;
    let mut depth: isize = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => {
                depth += 1;
                i += 2;
            }
            b'}' if i + 1 < bytes.len() && bytes[i + 1] == b'}' => {
                depth -= 1;
                assert!(depth >= 0, "{name}: unmatched '}}}}' at byte {i}");
                i += 2;
            }
            b'{' => {
                let rest = &fragment[i + 1..];
                let end = rest
                    .find('}')
                    .unwrap_or_else(|| panic!("{name}: unclosed placeholder at byte {i}"));
                let token = &rest[..end];
                assert!(
                    !token.is_empty()
                        && token
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
                    "{name}: invalid placeholder '{{{token}}}' at byte {i}"
                );
                i += end + 2;
            }
            b'}' => panic!("{name}: stray single '}}' at byte {i}"),
            _ => i += 1,
        }
    }
    assert_eq!(depth, 0, "{name}: unclosed '{{{{' block (depth={depth})");
}

#[test]
fn rail_css_matches_reviewed_bytes_and_chunk_concat() {
    let mut manual = String::with_capacity(EXPECTED_TEMPLATE_LEN);
    manual.push_str(base_and_spine::BASE_AND_SPINE_CSS);
    manual.push_str(floating_islands::FLOATING_ISLANDS_CSS);
    manual.push_str(tray_and_dock::TRAY_AND_DOCK_CSS);
    manual.push_str(deck_island_ai::DECK_ISLAND_AI_CSS);

    assert_eq!(SHELL_BASE_AND_RAIL_CSS, manual);
    assert_eq!(SHELL_BASE_AND_RAIL_CSS.len(), EXPECTED_TEMPLATE_LEN);
    assert_eq!(
        fnv1a64(SHELL_BASE_AND_RAIL_CSS.as_bytes()),
        EXPECTED_TEMPLATE_FNV1A64,
        "SHELL_BASE_AND_RAIL_CSS bytes diverged from reviewed baseline"
    );
    assert_eq!(
        SHELL_BASE_AND_RAIL_CSS.matches("color-mix(").count(),
        3,
        "expected exactly 3 raw color-mix() declarations (@keyframes nd-record-pulse) in template"
    );
}

#[test]
fn rail_css_fragments_individually_valid_and_free_of_control_bidi_ws() {
    let fragments = [
        ("base_and_spine", base_and_spine::BASE_AND_SPINE_CSS, 3usize),
        ("floating_islands", floating_islands::FLOATING_ISLANDS_CSS, 0usize),
        ("tray_and_dock", tray_and_dock::TRAY_AND_DOCK_CSS, 0usize),
        ("deck_island_ai", deck_island_ai::DECK_ISLAND_AI_CSS, 0usize),
    ];

    for (name, css, expected_color_mix) in fragments {
        assert!(!css.is_empty(), "{name} must not be empty");
        assert!(css.ends_with('\n'), "{name} should terminate cleanly with LF");
        assert_eq!(
            css.matches("color-mix(").count(),
            expected_color_mix,
            "{name} unexpected color-mix() count"
        );
        assert_template_braces_balanced(css, name);
        assert_clean_css_chars(css, name);
    }
}

#[test]
fn rail_css_flattened_across_full_matrix_has_no_web_or_gtk416_tokens() {
    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    for preset in presets {
        for mode in ColorMode::ALL {
            for eye_care in EyeCareMode::ALL {
                for high_contrast in [false, true] {
                    let theme = preset.resolve(mode, eye_care, high_contrast);
                    let css = generate_shell_gtk4_css(&theme);

                    let expected_banner = format!(
                        "/* Generated by niridesk-design (GTK 4.12 flattened) · {} ({}, {}) */",
                        preset.id,
                        mode.as_str(),
                        eye_care.as_str()
                    );
                    assert!(
                        css.starts_with(&expected_banner),
                        "unexpected banner for {} {:?} {:?} hc={high_contrast}",
                        preset.id,
                        mode,
                        eye_care
                    );
                    assert!(
                        !css.contains("var(--"),
                        "preset={} mode={:?} eye={:?} hc={high_contrast} leaked var(--*)",
                        preset.id,
                        mode,
                        eye_care
                    );
                    assert!(
                        !css.contains("color-mix("),
                        "preset={} mode={:?} eye={:?} hc={high_contrast} leaked color-mix()",
                        preset.id,
                        mode,
                        eye_care
                    );
                    assert!(
                        !css.contains(":root") && !css.contains("@media"),
                        "preset={} mode={:?} leaked Web-only :root/@media rule",
                        preset.id,
                        mode
                    );
                    let forbidden = find_gtk416_css_tokens(&css);
                    assert!(
                        forbidden.is_empty(),
                        "preset={} mode={:?} eye={:?} hc={high_contrast} leaked GTK 4.16+/Web tokens: {forbidden:?}",
                        preset.id,
                        mode,
                        eye_care
                    );
                    assert!(
                        !css.contains("{{") && !css.contains("}}"),
                        "preset={} mode={:?} left unescaped double braces",
                        preset.id,
                        mode
                    );
                    assert_eq!(
                        find_unresolved_placeholder(&css),
                        None,
                        "preset={} mode={:?} left unresolved template placeholder",
                        preset.id,
                        mode
                    );
                    assert_eq!(
                        css.matches('{').count(),
                        css.matches('}').count(),
                        "preset={} mode={:?} has unbalanced CSS braces",
                        preset.id,
                        mode
                    );
                    assert!(
                        !css.contains("{}"),
                        "preset={} mode={:?} emitted empty CSS block",
                        preset.id,
                        mode
                    );
                    assert_clean_css_chars(&css, preset.id);
                }
            }
        }
    }
}

#[test]
fn rail_css_sections_edges_states_and_record_pulse_present() {
    let required_selectors = [
        "/* Generated by niridesk-design (GTK 4.12 flattened)",
        "window.nd-layer-transparent",
        "window.nd-layer-transparent scrolledwindow > overshoot",
        "@keyframes nd-record-pulse",
        ".nd-rail.edge-left",
        ".nd-rail.edge-right",
        ".nd-rail.edge-top",
        ".nd-rail.edge-bottom",
        ".nd-rail-island.edge-left",
        ".nd-rail-island.edge-right",
        ".nd-rail-island.edge-top",
        ".nd-rail-island.edge-bottom",
        ".nd-rail-island-center",
        ".nd-rail-workspace.active",
        ".nd-rail-workspace.empty",
        ".nd-rail-island.edge-top .nd-rail-workspace.active",
        ".nd-rail-island.edge-bottom .nd-rail-workspace.active",
        ".nd-ws-dot",
        ".nd-tray-pod",
        ".nd-tray-btn.attention",
        ".nd-app-dock-btn.focused",
        ".nd-rail-island.edge-top .nd-app-dock-btn.focused",
        ".nd-rail-island.edge-bottom .nd-app-dock-btn.focused",
        "button.nd-record-pill.pulsing",
        ".nd-quick-deck",
        ".nd-dynamic-island",
        ".nd-island-status-dot.playing",
        "button.nd-island-transport-btn:hover",
        "button.nd-island-transport-btn:active",
        "button.nd-island-transport-btn:focus-visible",
        "button.nd-island-transport-btn:disabled",
        "button.nd-island-play-btn",
        "button.nd-island-play-btn:hover",
        "button.nd-island-play-btn:active",
        "button.nd-island-play-btn:focus-visible",
        "button.nd-island-play-btn:disabled",
        "scale.nd-island-scrubber trough",
        "scale.nd-island-scrubber slider",
        "button.nd-rail-media-pill.active",
        ".nd-ai-bubble",
        ".nd-ai-bubble.user",
        ".nd-ai-status-strip",
        ".nd-ai-drawer textview.nd-omniray-entry",
        ".nd-ai-drawer .nd-code-preview",
        ".nd-bento-card:hover",
    ];

    for preset in all_presets() {
        for mode in ColorMode::ALL {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let css = generate_shell_gtk4_css(&theme);

            for selector in required_selectors {
                assert!(
                    css.contains(selector),
                    "preset={} mode={:?} missing selector {selector}",
                    preset.id,
                    mode
                );
            }

            // A light GTK theme must not paint white over a dark workspace button
            // or below unselected Omni-Ray rows. Both widgets own their background.
            for selector in ["\n.nd-rail-workspace {", "\nlist.nd-omniray-results {"] {
                let block = extract_balanced_block(&css, selector)
                    .expect("cross-theme background reset");
                assert!(block.contains("background-image: none;"), "{selector}");
                assert!(block.contains("background-color:"), "{selector}");
            }

            let edge = "window.nd-layer-transparent scrolledwindow > overshoot";
            assert_eq!(css.matches(edge).count(), 1);
            let block = extract_balanced_block(&css, edge).expect("edge rule present");
            assert!(block.contains("background-image: none;"));
            assert!(block.contains("background-color:"));
            assert!(!block.contains("gradient("));

            // Zero double-boxing reset inside floating islands.
            let reset_block = extract_balanced_block(&css, ".nd-rail-island .nd-telemetry-pod")
                .expect("zero double-boxing block present");
            for prop in [
                "background-color: transparent;",
                "background-image: none;",
                "border: none;",
                "box-shadow: none;",
                "padding: 0;",
            ] {
                assert!(reset_block.contains(prop), "missing {prop} in double-boxing reset");
            }

            let pulse_block = extract_balanced_block(&css, "@keyframes nd-record-pulse")
                .unwrap_or_else(|| {
                    panic!(
                        "preset={} mode={:?} missing balanced @keyframes nd-record-pulse block",
                        preset.id, mode
                    )
                });
            assert!(
                !pulse_block.contains("color-mix("),
                "preset={} mode={:?} @keyframes nd-record-pulse left color-mix(): {pulse_block}",
                preset.id,
                mode
            );
            assert!(
                pulse_block.contains("rgba("),
                "preset={} mode={:?} @keyframes nd-record-pulse missing flattened rgba() shadow: {pulse_block}",
                preset.id,
                mode
            );
        }
    }
}

#[test]
fn test_helpers_handle_nested_blocks_missing_markers_and_placeholders() {
    assert_eq!(find_unresolved_placeholder("a { background: red; }"), None);
    assert_eq!(find_unresolved_placeholder("a { color: {ink}; }"), Some("{ink}"));
    assert_eq!(find_unresolved_placeholder("a { _foo: 1; }"), None);
    assert_eq!(find_unresolved_placeholder("{_token}"), Some("{_token}"));

    let nested = "@keyframes demo { 0% { opacity: 0; } 100% { opacity: 1; } } .tail {}";
    assert_eq!(
        extract_balanced_block(nested, "@keyframes demo"),
        Some("@keyframes demo { 0% { opacity: 0; } 100% { opacity: 1; } }")
    );
    assert_eq!(extract_balanced_block(nested, ".missing"), None);
    assert_eq!(extract_balanced_block("a { color: red;", "a"), None);

    assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
}

fn assert_comments_balanced(css: &str, label: &str) {
    let bytes = css.as_bytes();
    let mut i = 0usize;
    let mut in_comment = false;
    while i < bytes.len() {
        if !in_comment && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            in_comment = true;
            i += 2;
        } else if in_comment && i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
            in_comment = false;
            i += 2;
        } else {
            i += 1;
        }
    }
    assert!(!in_comment, "{label}: unclosed /* comment");
}

#[test]
fn rail_css_char_sanitizer_catches_all_17_bidi_65_controls_and_18_ws() {
    let controls = c0_del_c1_chars();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|c| c.is_control()));
    assert!(!is_disallowed_control_char('\n'));
    assert!(
        UNICODE_WS_18.iter().all(|c| !c.is_control() && !c.is_ascii() && c.is_whitespace()),
        "UNICODE_WS_18 must contain only non-control non-ASCII Unicode whitespace"
    );

    // Every single one of the 17 Bidi, 64 non-LF controls, and 18 WS chars must be rejected.
    for ch in BIDI_CHARS {
        let sample = format!(".nd-rail {{ color: red; }} /* {ch} */");
        let caught = std::panic::catch_unwind(|| assert_clean_css_chars(&sample, "bidi"));
        assert!(caught.is_err(), "expected Bidi char U+{:04X} to be rejected", ch as u32);
    }
    for ch in controls {
        let sample = format!(".nd-rail {{/*{ch}*/}}");
        let caught = std::panic::catch_unwind(|| assert_clean_css_chars(&sample, "ctrl"));
        if ch == '\n' {
            assert!(caught.is_ok(), "LF must remain allowed");
        } else {
            assert!(caught.is_err(), "expected control char U+{:04X} to be rejected", ch as u32);
        }
    }
    for ch in UNICODE_WS_18 {
        let sample = format!(".nd-rail{ch}{{}}");
        let caught = std::panic::catch_unwind(|| assert_clean_css_chars(&sample, "ws"));
        assert!(caught.is_err(), "expected Unicode WS U+{:04X} to be rejected", ch as u32);
    }
}

#[test]
fn rail_css_comments_keyframes_uniqueness_and_determinism() {
    // Verify each fragment has balanced /* ... */ comments and valid brace escaping.
    for (name, css) in [
        ("base_and_spine", base_and_spine::BASE_AND_SPINE_CSS),
        ("floating_islands", floating_islands::FLOATING_ISLANDS_CSS),
        ("tray_and_dock", tray_and_dock::TRAY_AND_DOCK_CSS),
        ("deck_island_ai", deck_island_ai::DECK_ISLAND_AI_CSS),
    ] {
        assert_comments_balanced(css, name);
    }

    // All 19 preset IDs must be unique.
    let presets = all_presets();
    let mut ids = std::collections::BTreeSet::new();
    for preset in presets {
        assert!(ids.insert(preset.id), "duplicate preset id {}", preset.id);
    }
    assert_eq!(ids.len(), 19);

    // Deterministic output and no numeric/template corruption across presets.
    // NOTE (prod observation): in `base_and_spine.rs`, `.nd-rail` sets `border-right` and
    // `.nd-rail.edge-left` repeats it; in `floating_islands.rs`/`tray_and_dock.rs`, horizontal
    // `.active`/`.focused` rules set `border-left` immediately before `{h_spine_rule}` (valid
    // GTK CSS, though `{h_spine_rule}` may shadow the explicit `border-left`).
    for preset in presets {
        let theme = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let first = generate_shell_gtk4_css(&theme);
        let second = generate_shell_gtk4_css(&theme);
        assert_eq!(first, second, "non-deterministic CSS for preset {}", preset.id);
        assert_comments_balanced(&first, preset.id);
        for bad in ["NaN", "Infinity", "undefined", "null"] {
            assert!(
                !first.contains(bad),
                "preset {} leaked invalid CSS literal {bad:?}",
                preset.id
            );
        }

        let pulse = extract_balanced_block(&first, "@keyframes nd-record-pulse")
            .expect("balanced @keyframes nd-record-pulse");
        for stop in ["0%", "55%", "100%"] {
            assert!(pulse.contains(stop), "missing keyframe stop {stop} for {}", preset.id);
        }
        assert_eq!(
            pulse.matches("rgba(").count(),
            3,
            "expected 3 flattened rgba() shadows in @keyframes nd-record-pulse for {}",
            preset.id
        );

        // Edge geometry invariants.
        for marker in [
            ".nd-rail-island.edge-top",
            ".nd-rail-island.edge-bottom",
            ".nd-rail-island.edge-top .nd-rail-workspace.empty",
            ".nd-rail-island.edge-bottom .nd-rail-workspace.empty",
            ".nd-rail-island .nd-clock-hour",
            ".nd-rail-island .nd-clock-minute",
            ".nd-tray-menu-card",
        ] {
            assert!(first.contains(marker), "preset {} missing {marker}", preset.id);
        }
        let tray_menu = extract_balanced_block(&first, "\n.nd-tray-menu-card {\n  padding: 6px;")
            .expect("standalone .nd-tray-menu-card block");
        assert!(tray_menu.contains("min-width: 184px;"));
    }
}
