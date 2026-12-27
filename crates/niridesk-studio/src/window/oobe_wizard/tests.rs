//! Unit tests for the OOBE welcome wizard: compile-time structural invariants, curated preset
//! lookup & accent hex round-trips, strict single-language (`ZhCn` / `EnUs`) copy compliance
//! across all wizard chrome, readiness labels, archetype tiles, and shortcut rows, plus pure-Rust
//! boundary/hostile-input hardening for `step_badge_text`, `next_button_label`, and `parse_hex_rgb`.
//!
//! - **What this file owns**: Pure-Rust, headless unit tests (zero GTK display requirement,
//!   zero `env::set_var`, zero hardcoded host paths).
//! - **Explicitly does NOT own**: Interactive widget/overlay tests (`self_test.rs`) or
//!   `oobe.json` persistence tests (`niridesk_sys::oobe`).

use std::collections::HashSet;

use niridesk_design::{CornerProfile, find_preset, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::steps_identity_look::parse_hex_rgb;
use super::steps_readiness_keys::OOBE_SHORTCUTS;
use super::{CURATED_OOBE_PRESETS, OOBE_STEP_COUNT, next_button_label, step_badge_text};
use crate::style::archetype_labels;

/// Normalized `(r, g, b)` color channels in `[0.0, 1.0]`.
type RgbTriple = (f64, f64, f64);

/// Bilingual `(zh_CN, en_US)` copy pair from wizard chrome / readiness rows.
type CopyPair = (&'static str, &'static str);

/// Canonical fallback color returned when `parse_hex_rgb` rejects invalid inputs.
const FALLBACK_RGB: RgbTriple = (0.22, 0.77, 0.73);

/// Exact normalized RGB triple for valid `#39c5bb` (Miku teal) test cases.
const MIKU_TEAL_RGB: RgbTriple = (57.0 / 255.0, 197.0 / 255.0, 187.0 / 255.0);

/// Floating-point tolerance for normalized 8-bit channel comparisons.
const RGB_EPS: f64 = 1e-12;

/// All 17 canonical Bidi / zero-width / BOM invisible formatting characters audited repo-wide.
const CANONICAL_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// ASCII control characters used to probe parser boundary hygiene.
const ASCII_CONTROL_CHARS: [char; 10] = [
    '\0', '\x07', '\x08', '\t', '\n', '\x0B', '\x0C', '\r', '\x1B', '\x7F',
];

/// Unicode whitespace characters beyond plain ASCII `' '`.
const UNICODE_WHITESPACE: [char; 5] = ['\u{0085}', '\u{00A0}', '\u{2003}', '\u{2009}', '\u{3000}'];

const fn eq_bytes(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

// Compile-time invariants over OOBE wizard static configuration.
const _: () = {
    assert!(OOBE_STEP_COUNT == 4);
    assert!(CURATED_OOBE_PRESETS.len() == 6);
    assert!(OOBE_SHORTCUTS.len() == 8);
    assert!(CANONICAL_BIDI_CHARS.len() == 17);

    // Every curated preset ID must be non-empty and pairwise distinct.
    let mut i = 0;
    while i < CURATED_OOBE_PRESETS.len() {
        assert!(!CURATED_OOBE_PRESETS[i].is_empty());
        let mut j = i + 1;
        while j < CURATED_OOBE_PRESETS.len() {
            assert!(!eq_bytes(CURATED_OOBE_PRESETS[i], CURATED_OOBE_PRESETS[j]));
            j += 1;
        }
        i += 1;
    }

    // Every shortcut descriptor must have non-empty fields and unique key chords.
    let mut k = 0;
    while k < OOBE_SHORTCUTS.len() {
        let s = OOBE_SHORTCUTS[k];
        assert!(!s.keys.is_empty());
        assert!(!s.title_zh.is_empty());
        assert!(!s.title_en.is_empty());
        assert!(!s.desc_zh.is_empty());
        assert!(!s.desc_en.is_empty());
        let mut m = k + 1;
        while m < OOBE_SHORTCUTS.len() {
            assert!(!eq_bytes(s.keys, OOBE_SHORTCUTS[m].keys));
            m += 1;
        }
        k += 1;
    }
};

fn assert_rgb_close(actual: RgbTriple, expected: RgbTriple, ctx: &str) {
    assert!(
        actual.0.is_finite() && actual.1.is_finite() && actual.2.is_finite(),
        "non-finite RGB for {ctx}: {actual:?}"
    );
    assert!(
        (0.0..=1.0).contains(&actual.0)
            && (0.0..=1.0).contains(&actual.1)
            && (0.0..=1.0).contains(&actual.2),
        "out-of-range RGB for {ctx}: {actual:?}"
    );
    assert!(
        (actual.0 - expected.0).abs() < RGB_EPS
            && (actual.1 - expected.1).abs() < RGB_EPS
            && (actual.2 - expected.2).abs() < RGB_EPS,
        "RGB mismatch for {ctx}: got {actual:?}, expected {expected:?}"
    );
}

fn has_control_or_bidi(text: &str) -> bool {
    text.chars()
        .any(|ch| ch.is_control() || CANONICAL_BIDI_CHARS.contains(&ch))
}

#[test]
fn curated_oobe_presets_resolve_are_unique_and_parse_accent_hex() {
    let mut seen = HashSet::with_capacity(CURATED_OOBE_PRESETS.len());
    for id in CURATED_OOBE_PRESETS {
        assert!(seen.insert(id), "duplicate OOBE preset '{id}'");
        let preset = match find_preset(id) {
            Some(p) => p,
            None => panic!("missing OOBE preset '{id}'"),
        };
        assert_eq!(preset.id, id);
        assert!(!has_control_or_bidi(preset.label_zh));
        assert!(!has_control_or_bidi(preset.label_en));
        validate_single_language_copy(UiLocale::ZhCn, preset.label_zh)
            .unwrap_or_else(|e| panic!("preset '{id}' zh label failed: {e}"));
        validate_single_language_copy(UiLocale::EnUs, preset.label_en)
            .unwrap_or_else(|e| panic!("preset '{id}' en label failed: {e}"));

        for (mode_name, accent) in [("dark", preset.dark.accent), ("light", preset.light.accent)] {
            let hex = accent.to_hex();
            let parsed = parse_hex_rgb(&hex);
            let expected = (
                f64::from(accent.r) / 255.0,
                f64::from(accent.g) / 255.0,
                f64::from(accent.b) / 255.0,
            );
            assert_rgb_close(parsed, expected, &format!("{id} ({mode_name}: {hex})"));
        }
    }
}

#[test]
fn oobe_chrome_readiness_archetypes_and_shortcuts_pass_single_language_audit() {
    let static_pairs: [CopyPair; 36] = [
        // Overlay chrome & toast
        ("欢迎使用 NiriDesk", "Welcome to NiriDesk"),
        ("跳过引导", "Skip"),
        ("上一步", "Back"),
        ("下一步", "Next"),
        ("开始使用 NiriDesk", "Get Started"),
        (
            "可随时在系统总览重新打开 · 按 Esc 跳过",
            "Reopen anytime from Overview · Press Esc to skip",
        ),
        (
            "欢迎进入 NiriDesk，随时可在系统总览再次打开向导。",
            "Welcome to NiriDesk. You can reopen this guide from Overview anytime.",
        ),
        // Step 1: Language selection
        ("选择你偏好的界面语言", "Choose Your Display Language"),
        (
            "选定后整个桌面、状态栏与控制中心会立即同步切换，之后可随时在右上角一键更改。",
            "Your desktop, status bar, and control center switch immediately. You can change this anytime from the top bar.",
        ),
        ("纯净中文界面与本地化日期", "Pure Chinese interface & dates"),
        ("纯净英文界面与国际排版", "Pure English interface & layout"),
        // Step 2: Appearance preview
        ("实时预览几何风格与配色主题", "Preview Geometry & Theme Live"),
        (
            "点选即可在当前窗口实时生效，全部配色均满足高对比度可读性要求。",
            "Selections apply live to this window. Every preset maintains high-contrast legibility.",
        ),
        ("明暗外观", "Color Mode"),
        ("深色", "Dark"),
        ("浅色", "Light"),
        ("几何原型", "Geometry Archetype"),
        ("精选配色预设", "Curated Color Presets"),
        // Step 3: Hardware & readiness check
        ("硬件概览与关键组件就绪检查", "Hardware & Readiness Check"),
        (
            "已自动识别本机硬件与基础环境。标为待配置的项可随时点击右侧前往处理，或跳过引导稍后再配。",
            "Your hardware and core environment are detected automatically. Optional items can be configured now or later.",
        ),
        ("操作系统", "Operating System"),
        ("桌面合成器", "Compositor"),
        ("处理器", "Processor"),
        ("主显示显卡", "Primary GPU"),
        ("未知处理器", "Unknown CPU"),
        ("自动探测中", "Auto-detected"),
        ("关键组件状态", "Key Components"),
        ("AUR 助手", "AUR Helper"),
        ("检测", "Configure"),
        ("软件源镜像", "Mirrorlist"),
        ("选择镜像", "Configure"),
        ("中文输入法", "Input Method"),
        ("去配好", "Configure"),
        ("默认终端", "Terminal"),
        ("选择终端", "Choose"),
        ("正在检测…", "Checking..."),
        // Note: readiness badge statuses checked below via explicit list.
    ];
    let status_pairs: [CopyPair; 4] = [
        ("检查中", "Checking"),
        ("已就绪", "Ready"),
        ("待配置", "Needs Setup"),
        ("离线未核验", "Offline"),
    ];
    let step4_pairs: [CopyPair; 2] = [
        ("核心空间快捷键速览", "Core Spatial Shortcuts"),
        (
            "记住这 8 个按键即可流畅操控整个桌面，全部快捷键均可在“通知与快捷键”页自定义。",
            "These 8 bindings cover daily navigation. Every shortcut can be customized in Notifications & Keys.",
        ),
    ];

    for loc in UiLocale::ALL {
        let mut samples: Vec<String> = Vec::new();
        for (zh, en) in static_pairs
            .into_iter()
            .chain(status_pairs)
            .chain(step4_pairs)
        {
            samples.push(tr(loc, zh, en).to_string());
        }
        for profile in [
            CornerProfile::ArchitecturalCrisp,
            CornerProfile::SoftTactile,
            CornerProfile::TechnicalChamfer,
        ] {
            let (title, desc, badge) = archetype_labels(profile, loc);
            samples.push(title.to_string());
            samples.push(desc.to_string());
            samples.push(badge.to_string());
        }
        for step in 0..OOBE_STEP_COUNT {
            samples.push(step_badge_text(step, loc));
            samples.push(next_button_label(step, loc).to_string());
        }
        for spec in OOBE_SHORTCUTS {
            assert!(
                spec.keys.is_ascii()
                    && !has_control_or_bidi(spec.keys)
                    && spec.keys.trim() == spec.keys,
                "invalid shortcut key chord: {:?}",
                spec.keys
            );
            samples.push(match loc {
                UiLocale::ZhCn => spec.title_zh.to_string(),
                UiLocale::EnUs => spec.title_en.to_string(),
            });
            samples.push(match loc {
                UiLocale::ZhCn => spec.desc_zh.to_string(),
                UiLocale::EnUs => spec.desc_en.to_string(),
            });
        }
        for s in samples {
            assert!(!s.trim().is_empty(), "empty OOBE copy string ({loc})");
            assert!(
                !has_control_or_bidi(&s),
                "control/bidi char leaked into OOBE copy ({loc}): {s:?}"
            );
            validate_single_language_copy(loc, &s)
                .unwrap_or_else(|e| panic!("OOBE copy violation ({loc}): {s:?} -> {e}"));
        }
    }
}

#[test]
fn step_badge_and_next_label_handle_all_steps_and_out_of_range_clamping() {
    for loc in UiLocale::ALL {
        for step in 0..OOBE_STEP_COUNT {
            let badge = step_badge_text(step, loc);
            let display = step + 1;
            match loc {
                UiLocale::ZhCn => assert_eq!(badge, format!("步骤 {display} / {OOBE_STEP_COUNT}")),
                UiLocale::EnUs => assert_eq!(badge, format!("Step {display} of {OOBE_STEP_COUNT}")),
            }
            let expected_label = if step + 1 >= OOBE_STEP_COUNT {
                tr(loc, "开始使用 NiriDesk", "Get Started")
            } else {
                tr(loc, "下一步", "Next")
            };
            assert_eq!(next_button_label(step, loc), expected_label);
        }

        // Out-of-range steps clamp badge to the final step and show the completion label
        // without overflowing on `usize::MAX`.
        for clamped in [
            OOBE_STEP_COUNT,
            OOBE_STEP_COUNT + 1,
            99,
            usize::MAX - 1,
            usize::MAX,
        ] {
            let badge = step_badge_text(clamped, loc);
            match loc {
                UiLocale::ZhCn => {
                    assert_eq!(badge, format!("步骤 {OOBE_STEP_COUNT} / {OOBE_STEP_COUNT}"));
                }
                UiLocale::EnUs => {
                    assert_eq!(badge, format!("Step {OOBE_STEP_COUNT} of {OOBE_STEP_COUNT}"));
                }
            }
            assert_eq!(
                next_button_label(clamped, loc),
                tr(loc, "开始使用 NiriDesk", "Get Started")
            );
        }
    }
}

#[test]
fn parse_hex_rgb_handles_valid_whitespace_and_case_variants() {
    assert_rgb_close(parse_hex_rgb("#39c5bb"), MIKU_TEAL_RGB, "#39c5bb");
    assert_rgb_close(parse_hex_rgb("#39C5BB"), MIKU_TEAL_RGB, "#39C5BB");
    assert_rgb_close(parse_hex_rgb("39c5bb"), MIKU_TEAL_RGB, "39c5bb");
    assert_rgb_close(parse_hex_rgb("#000000"), (0.0, 0.0, 0.0), "#000000");
    assert_rgb_close(parse_hex_rgb("#ffffff"), (1.0, 1.0, 1.0), "#ffffff");
    assert_rgb_close(parse_hex_rgb("#FFFFFF"), (1.0, 1.0, 1.0), "#FFFFFF");
    assert_rgb_close(
        parse_hex_rgb("#aB12cD"),
        (0xAB as f64 / 255.0, 0x12 as f64 / 255.0, 0xCD as f64 / 255.0),
        "#aB12cD",
    );
    assert_rgb_close(
        parse_hex_rgb("  \t\r\n#ff0080\t  "),
        (1.0, 0.0, 128.0 / 255.0),
        "ascii whitespace",
    );

    // Leading and trailing Unicode whitespace is stripped by `str::trim`.
    for ws in UNICODE_WHITESPACE {
        let wrapped = format!("{ws}#ff0080{ws}");
        assert_rgb_close(
            parse_hex_rgb(&wrapped),
            (1.0, 0.0, 128.0 / 255.0),
            &format!("unicode ws U+{:04X}", ws as u32),
        );
    }
}

#[test]
fn parse_hex_rgb_rejects_malformed_multibyte_control_and_all_17_bidi_inputs() {
    for bad_len in [
        "",
        "#",
        "##",
        "######",
        "#f",
        "#ff",
        "#fff",
        "#ffff",
        "#12345",
        "#1234567",
        "#12345678",
        "   ",
    ] {
        assert_rgb_close(parse_hex_rgb(bad_len), FALLBACK_RGB, bad_len);
    }

    // All 6-byte multi-byte UTF-8 inputs must fall back cleanly without char-boundary panics.
    for hostile in ["#中中", "中中", "ééé", "#3ébbb", "39ébb", "#😀ab", "😀ab"] {
        let trimmed = hostile.trim();
        assert_eq!(trimmed.strip_prefix('#').unwrap_or(trimmed).len(), 6);
        assert_rgb_close(parse_hex_rgb(hostile), FALLBACK_RGB, hostile);
    }

    // All 17 canonical Bidi / zero-width / BOM chars: wrapped, prefixed, and exact-6-byte UTF-8.
    for bidi in CANONICAL_BIDI_CHARS {
        let wrapped = format!("{bidi}#39c5bb{bidi}");
        assert_rgb_close(
            parse_hex_rgb(&wrapped),
            FALLBACK_RGB,
            &format!("wrapped bidi U+{:04X}", bidi as u32),
        );
        let injected = format!("#39{bidi}5bb");
        assert_rgb_close(
            parse_hex_rgb(&injected),
            FALLBACK_RGB,
            &format!("injected bidi U+{:04X}", bidi as u32),
        );
        let six_byte = if bidi.len_utf8() == 3 {
            format!("{bidi}abc")
        } else {
            // U+061C is 2 bytes in UTF-8.
            format!("{bidi}abcd")
        };
        assert_eq!(six_byte.len(), 6);
        assert_rgb_close(
            parse_hex_rgb(&six_byte),
            FALLBACK_RGB,
            &format!("6-byte bidi U+{:04X}", bidi as u32),
        );
    }

    // ASCII control chars inside hex strings must never panic and must fall back safely.
    for ctrl in ASCII_CONTROL_CHARS {
        let inner = format!("#3{ctrl}c5bb");
        let parsed = parse_hex_rgb(&inner);
        assert!(parsed.0.is_finite() && parsed.1.is_finite() && parsed.2.is_finite());
        assert!((0.0..=1.0).contains(&parsed.0));
        assert!((0.0..=1.0).contains(&parsed.1));
        assert!((0.0..=1.0).contains(&parsed.2));
    }
    // Non-whitespace control chars around valid hex alter length and hit full fallback.
    for ctrl in ['\0', '\x07', '\x08', '\x1B', '\x7F'] {
        let wrapped = format!("{ctrl}#ff0080{ctrl}");
        assert_rgb_close(
            parse_hex_rgb(&wrapped),
            FALLBACK_RGB,
            &format!("wrapped ctrl 0x{:02X}", ctrl as u32),
        );
    }

    // Repeated leading `#`, non-hex ASCII, partial-invalid, embedded whitespace, and leading
    // or embedded `+`/`-` signs must all reject uniformly to `FALLBACK_RGB`.
    for invalid in [
        "##ff0080",
        "###ff0080",
        "ZZZZZZ",
        "gggggg",
        "!@#$%^",
        "ZZ00FF",
        "00ZZFF",
        "00FFZZ",
        "00 000",
        "#   fff",
        "+000FF",
        "+12345",
        "#+12345",
        "-12345",
        "#00+00",
    ] {
        assert_rgb_close(parse_hex_rgb(invalid), FALLBACK_RGB, invalid);
    }
}

#[test]
fn parse_hex_rgb_survives_all_65_controls_and_18_unicode_ws() {
    let mut controls = Vec::with_capacity(65);
    controls.extend('\u{0000}'..='\u{001F}');
    controls.push('\u{007F}');
    controls.extend('\u{0080}'..='\u{009F}');
    assert_eq!(controls.len(), 65);

    for ch in controls {
        let embedded = format!("#39{ch}5bb");
        let parsed = parse_hex_rgb(&embedded);
        assert!(parsed.0.is_finite() && parsed.1.is_finite() && parsed.2.is_finite());
        assert!((0.0..=1.0).contains(&parsed.0));
        assert!((0.0..=1.0).contains(&parsed.1));
        assert!((0.0..=1.0).contains(&parsed.2));
        if ch.is_ascii() {
            assert_rgb_close(parsed, FALLBACK_RGB, &format!("ctrl U+{:04X}", ch as u32));
        } else {
            // Non-ASCII C1 controls encode to 2 UTF-8 bytes, altering the 6-byte length.
            assert_rgb_close(
                parsed,
                FALLBACK_RGB,
                &format!("c1 ctrl U+{:04X}", ch as u32),
            );
        }
    }

    const NON_CONTROL_WS: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];
    for ws in NON_CONTROL_WS {
        let wrapped = format!("{ws}#39c5bb{ws}");
        assert_rgb_close(
            parse_hex_rgb(&wrapped),
            MIKU_TEAL_RGB,
            &format!("wrapped ws U+{:04X}", ws as u32),
        );
        let embedded = format!("#39{ws}5bb");
        assert_rgb_close(
            parse_hex_rgb(&embedded),
            FALLBACK_RGB,
            &format!("embedded ws U+{:04X}", ws as u32),
        );
    }
}

#[test]
fn curated_oobe_presets_accent_hex_is_case_insensitive_and_prefix_optional() {
    for id in CURATED_OOBE_PRESETS {
        let preset = match find_preset(id) {
            Some(p) => p,
            None => panic!("missing OOBE preset '{id}'"),
        };
        for accent in [preset.dark.accent, preset.light.accent] {
            let hex = accent.to_hex();
            let lower = hex.to_ascii_lowercase();
            let upper = hex.to_ascii_uppercase();
            let bare = hex.strip_prefix('#').unwrap_or(&hex);
            let expected = parse_hex_rgb(&hex);
            assert_rgb_close(parse_hex_rgb(&lower), expected, &format!("{id} lower"));
            assert_rgb_close(parse_hex_rgb(&upper), expected, &format!("{id} upper"));
            assert_rgb_close(parse_hex_rgb(bare), expected, &format!("{id} bare"));
        }
    }
}

#[test]
fn step_badge_and_next_label_differ_across_locales_and_have_no_bidi_or_controls() {
    for step in [0, 1, 2, 3, OOBE_STEP_COUNT, usize::MAX] {
        let zh_badge = step_badge_text(step, UiLocale::ZhCn);
        let en_badge = step_badge_text(step, UiLocale::EnUs);
        assert_ne!(zh_badge, en_badge, "badge must localize for step {step}");
        assert!(!has_control_or_bidi(&zh_badge));
        assert!(!has_control_or_bidi(&en_badge));

        let zh_next = next_button_label(step, UiLocale::ZhCn);
        let en_next = next_button_label(step, UiLocale::EnUs);
        assert_ne!(zh_next, en_next, "next label must localize for step {step}");
        assert!(!has_control_or_bidi(zh_next));
        assert!(!has_control_or_bidi(en_next));
    }
}
