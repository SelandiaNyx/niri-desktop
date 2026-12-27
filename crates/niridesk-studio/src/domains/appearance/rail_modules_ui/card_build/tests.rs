//! Headless unit tests for `card_build::capsule_form` validation, Bidi/control/whitespace
//! sanitization, capacity limits, ID deduplication, and single-language error copy purity.
//!
//! - **Owns**: Display-free, deterministic pure-Rust edge-case tests with zero GTK display,
//!   zero `env::set_var`, and zero hardcoded host paths.
//! - **Does NOT own**: Production edits or live GTK widget wiring tests.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_CAPSULE_INTERVAL_SECS,
    MAX_DECLARATIVE_CAPSULES, MIN_CAPSULE_INTERVAL_SECS, RailLayoutConfig,
};

use super::super::helpers::CapsuleKindChoice;
use super::capsule_form::{build_capsule_from_inputs, sanitize_capsule_text};

type CapsuleResult = Result<DeclarativeStatusCapsule, &'static str>;
type ProbeInputCase = (CapsuleKindChoice, &'static str, &'static str);
type SanitizeCapCase = (&'static str, usize, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const UNICODE_WHITESPACE: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}',
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const _: () = {
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(UNICODE_WHITESPACE.len() == 25);
    assert!(MAX_DECLARATIVE_CAPSULES == 4);
    assert!(MIN_CAPSULE_INTERVAL_SECS < MAX_CAPSULE_INTERVAL_SECS);
    assert!(UiLocale::ALL.len() == 2);
};

fn c0_del_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn dummy_capsule(id: &str, label: &str) -> DeclarativeStatusCapsule {
    DeclarativeStatusCapsule {
        id: id.to_string(),
        label: label.to_string(),
        enabled: true,
        interval_secs: 15,
        hide_when_inactive: false,
        probe: DeclarativeProbeKind::LocalTcpPort { port: 8080 },
    }
}

fn assert_err_pure(res: CapsuleResult, loc: UiLocale) -> &'static str {
    match res {
        Err(msg) => {
            assert_eq!(
                validate_single_language_copy(loc, msg),
                Ok(()),
                "capsule error failed ({loc:?}): {msg:?}"
            );
            msg
        }
        Ok(cap) => panic!("expected validation error, got {cap:?}"),
    }
}

#[test]
fn canonical_character_tables_match_expected_cardinalities() {
    let controls = c0_del_c1_controls();
    assert_eq!(controls.len(), 65);
    for &ch in &controls {
        assert!(ch.is_control(), "expected control char: {ch:?}");
    }
    for &ws in &UNICODE_WHITESPACE {
        assert!(ws.is_whitespace(), "expected Unicode whitespace: {ws:?}");
    }
    for (i, &a) in ALL_17_BIDI_CHARS.iter().enumerate() {
        assert!(!a.is_whitespace(), "bidi char must not be whitespace: {a:?}");
        assert!(!a.is_control(), "bidi char must not be control: {a:?}");
        assert!(
            !ALL_17_BIDI_CHARS[i + 1..].contains(&a),
            "duplicate bidi char: {a:?}"
        );
    }
}

#[test]
fn sanitize_capsule_text_strips_canonical_17_bidi_and_65_controls() {
    let controls = c0_del_c1_controls();
    assert_eq!(controls.len(), 65);

    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("A{ch}B");
        assert_eq!(sanitize_capsule_text(&wrapped, usize::MAX), "AB", "bidi {ch:?}");
        assert_eq!(sanitize_capsule_text(&ch.to_string(), usize::MAX), "", "only {ch:?}");
    }

    for ch in controls {
        let wrapped = format!("A{ch}B");
        let expected = if ch.is_whitespace() { "A B" } else { "AB" };
        assert_eq!(
            sanitize_capsule_text(&wrapped, usize::MAX),
            expected,
            "control {ch:?}"
        );
    }

    let mut hostile = String::from("  \u{202E}CPU");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.extend(c0_del_c1_controls());
    hostile.push_str("90°C  ");
    // Controls include whitespace (\t, \n, \x0B, \x0C, \r, U+0085), which collapse to a single ' '.
    assert_eq!(sanitize_capsule_text(&hostile, usize::MAX), "CPU 90°C");
}

#[test]
fn sanitize_capsule_text_collapses_unicode_whitespace_and_handles_caps() {
    for ws in UNICODE_WHITESPACE {
        let wrapped = format!("{ws}alpha{ws}{ws}beta{ws}");
        assert_eq!(
            sanitize_capsule_text(&wrapped, usize::MAX),
            "alpha beta",
            "whitespace {ws:?}"
        );
        assert_eq!(sanitize_capsule_text(&ws.to_string(), usize::MAX), "");
    }

    // NOTE: `sanitize_capsule_text` truncates WITHOUT appending `'…'` (unlike
    // `sanitize_error_text`), while trimming any trailing space exposed at the cut boundary.
    let cap_cases: [SanitizeCapCase; 10] = [
        ("", 10, ""),
        ("abc", 0, ""),
        ("abc", 1, "a"),
        ("abc", 3, "abc"),
        ("alpha beta", 6, "alpha"),
        ("alpha beta", 7, "alpha b"),
        ("你好世界", 2, "你好"),
        ("🦀é你", 2, "🦀é"),
        (" \u{202E}\x07\t ", 10, ""),
        ("a\u{200B}b\nc", 180, "ab c"),
    ];
    for (raw, cap, expected) in cap_cases {
        assert_eq!(sanitize_capsule_text(raw, cap), expected, "raw={raw:?} cap={cap}");
    }
}

#[test]
fn build_capsule_sanitizes_bidi_and_controls_and_dedupes_id() {
    let existing = vec![dummy_capsule("api", "API")];
    let res = build_capsule_from_inputs(
        CapsuleKindChoice::LocalPort,
        "  \u{202E}\u{061C}A\u{200B}P\u{FEFF}I\x07\t\n",
        "\u{2066}\u{2060}8443\u{2069}\x00",
        &existing,
        UiLocale::EnUs,
    );
    match res {
        Ok(cap) => {
            assert_eq!(cap.id, "api_2");
            assert_eq!(cap.label, "API");
            assert!(cap.enabled);
            assert_eq!(cap.interval_secs, 15);
            assert!(!cap.hide_when_inactive);
            assert_eq!(cap.probe, DeclarativeProbeKind::LocalTcpPort { port: 8443 });
        }
        Err(msg) => panic!("expected sanitized capsule, got error: {msg}"),
    }
}

#[test]
fn build_capsule_validates_local_port_matrix_with_pure_copy() {
    for loc in UiLocale::ALL {
        let valid_ports: [(&str, u16); 6] = [
            ("1", 1),
            ("80", 80),
            ("65535", 65535),
            ("  8080\u{202E}\x07 ", 8080),
            ("8\u{200B}0\x008\u{FEFF}0", 8080),
            // Leading zeros remain accepted; non-digit prefixes like `'+'` are rejected below.
            ("00080", 80),
        ];
        for (raw, expected) in valid_ports {
            assert_eq!(
                build_capsule_from_inputs(CapsuleKindChoice::LocalPort, "P", raw, &[], loc)
                    .map(|c| c.probe),
                Ok(DeclarativeProbeKind::LocalTcpPort { port: expected }),
                "port={raw:?} loc={loc:?}"
            );
        }

        let bad_ports = [
            "",
            "   ",
            "\u{202E}\x07\t\n",
            "0",
            "0000",
            "65536",
            "99999999999",
            "-1",
            "+443",
            "abc",
            "80a",
            "80 80",
            "80\n80",
            "80\u{00A0}80",
            "８０",
            "1.0",
        ];
        for bad_port in bad_ports {
            assert_err_pure(
                build_capsule_from_inputs(CapsuleKindChoice::LocalPort, "P", bad_port, &[], loc),
                loc,
            );
        }
    }
}

#[test]
fn build_capsule_validates_systemd_unit_matrix_with_pure_copy() {
    let max_unit = "u".repeat(128);
    let too_long_unit = "u".repeat(129);
    for loc in UiLocale::ALL {
        let valid_units = [
            "docker.service",
            "user@1000.service",
            "dev-disk:by_label.mount",
            max_unit.as_str(),
            "dock\x07\u{202E}er.service",
        ];
        for unit in valid_units {
            let expected = unit.replace(['\x07', '\u{202E}'], "");
            assert_eq!(
                build_capsule_from_inputs(CapsuleKindChoice::SystemdUnit, "U", unit, &[], loc)
                    .map(|c| c.probe),
                Ok(DeclarativeProbeKind::SystemdUnit {
                    unit: expected,
                    user_bus: false,
                }),
                "unit={unit:?} loc={loc:?}"
            );
        }

        let bad_units = [
            "",
            "   ",
            "\u{202E}\x07\n",
            // Lone `"."` and `".."` are rejected by `niridesk_sys::os_convergence::is_valid_systemd_unit`.
            ".",
            "..",
            "../bad",
            "a..b.service",
            "-flag.service",
            "a/b.service",
            "a\\b.service",
            "my unit.service",
            "dock\ner.service",
            "dock\u{3000}er.service",
            "中文.service",
            "unit;id",
            too_long_unit.as_str(),
        ];
        for bad_unit in bad_units {
            assert_err_pure(
                build_capsule_from_inputs(CapsuleKindChoice::SystemdUnit, "U", bad_unit, &[], loc),
                loc,
            );
        }
    }
}

#[test]
fn build_capsule_validates_thermal_zone_matrix_with_pure_copy() {
    let max_zone = "x".repeat(48);
    let too_long_zone = "x".repeat(49);
    for loc in UiLocale::ALL {
        let valid_zones: [(&str, &str); 6] = [
            ("", ""),
            ("  \u{202E}\x07\t ", ""),
            ("x86_pkg_temp", "x86_pkg_temp"),
            ("zone\n1", "zone 1"),
            ("k10temp-pci-00c3", "k10temp-pci-00c3"),
            (max_zone.as_str(), max_zone.as_str()),
        ];
        for (raw, expected) in valid_zones {
            assert_eq!(
                build_capsule_from_inputs(CapsuleKindChoice::Thermal, "CPU", raw, &[], loc)
                    .map(|c| c.probe),
                Ok(DeclarativeProbeKind::SysfsThermal {
                    zone_name: expected.to_string(),
                    warn_c: 85,
                }),
                "zone={raw:?} loc={loc:?}"
            );
        }

        let bad_zones = [
            "/",
            "..",
            "../secret",
            "a/b",
            "a\\b",
            "a..b",
            "cpu@0",
            "温度",
            "zone;rm",
            too_long_zone.as_str(),
        ];
        for bad_zone in bad_zones {
            assert_err_pure(
                build_capsule_from_inputs(CapsuleKindChoice::Thermal, "T", bad_zone, &[], loc),
                loc,
            );
        }
    }
}

#[test]
fn build_capsule_enforces_limit_precedence_empty_label_and_id_collisions() {
    let full: Vec<DeclarativeStatusCapsule> = (0..MAX_DECLARATIVE_CAPSULES)
        .map(|i| dummy_capsule(&format!("c{i}"), &format!("C{i}")))
        .collect();
    let overfull: Vec<DeclarativeStatusCapsule> = (0..=MAX_DECLARATIVE_CAPSULES)
        .map(|i| dummy_capsule(&format!("c{i}"), &format!("C{i}")))
        .collect();

    for loc in UiLocale::ALL {
        let cap_err = assert_err_pure(
            build_capsule_from_inputs(CapsuleKindChoice::LocalPort, "", "not-a-port", &full, loc),
            loc,
        );
        let over_err = assert_err_pure(
            build_capsule_from_inputs(CapsuleKindChoice::LocalPort, "Ok", "8080", &overfull, loc),
            loc,
        );
        assert_eq!(cap_err, over_err, "limit check must precede label/target validation");

        for blank_label in ["", "   ", "\u{00A0}\u{3000}", " \u{202E}\x07\t\n\u{FEFF} "] {
            let empty_err = assert_err_pure(
                build_capsule_from_inputs(
                    CapsuleKindChoice::LocalPort,
                    blank_label,
                    "8080",
                    &[],
                    loc,
                ),
                loc,
            );
            assert_ne!(empty_err, cap_err);
        }
    }

    let gap_existing = vec![dummy_capsule("api", "API"), dummy_capsule("api_3", "API 3")];
    let gap_cap = build_capsule_from_inputs(
        CapsuleKindChoice::LocalPort,
        "API",
        "8080",
        &gap_existing,
        UiLocale::EnUs,
    )
    .expect("gap dedupe should succeed");
    assert_eq!(gap_cap.id, "api_2");

    let non_ascii_existing = vec![dummy_capsule("cap", "温度"), dummy_capsule("cap_2", "🚀")];
    let fallback_cap = build_capsule_from_inputs(
        CapsuleKindChoice::Thermal,
        "显卡🦀",
        "",
        &non_ascii_existing,
        UiLocale::ZhCn,
    )
    .expect("non-ASCII label should fall back to cap_N");
    assert_eq!(fallback_cap.id, "cap_3");
    assert_eq!(fallback_cap.label, "显卡🦀");

    let long_label = "AbCdEfGhIjKlMnOpQrStUvWx";
    let long_cap = build_capsule_from_inputs(
        CapsuleKindChoice::LocalPort,
        long_label,
        "9000",
        &[],
        UiLocale::EnUs,
    )
    .expect("long ASCII label should construct");
    assert_eq!(long_cap.id.len(), 18);
    assert_eq!(long_cap.id, "abcdefghijklmnopqr");
}

#[test]
fn build_capsule_label_cap_drifts_on_rail_layout_sanitize() {
    // NOTE: Real mismatch between `build_capsule_from_inputs` (calls `sanitize_capsule_text`
    // with `usize::MAX`) and `RailLayoutConfig::sanitized()` (delegates to
    // `passkey::sanitize_label_text(raw, 8)`, which hard-truncates to 8 chars and trims trailing
    // spaces without `'…'`). Users see a long label accepted, `id` derived from the first 18 ASCII
    // chars, and then persistence silently rewrites `label` to `"My Long"` while keeping `id`.
    let built = build_capsule_from_inputs(
        CapsuleKindChoice::LocalPort,
        "My Long API",
        "8080",
        &[],
        UiLocale::EnUs,
    )
    .expect("long label currently passes build_capsule_from_inputs");
    assert_eq!(built.id, "my_long_api");
    assert_eq!(built.label, "My Long API");

    let cfg = RailLayoutConfig {
        capsules: vec![built],
        ..RailLayoutConfig::default()
    };
    let sanitized = cfg.sanitized();
    assert_eq!(sanitized.capsules.len(), 1);
    assert_eq!(sanitized.capsules[0].id, "my_long_api");
    assert_eq!(sanitized.capsules[0].label, "My Long");
}

#[test]
fn build_capsule_all_error_variants_are_distinct_across_locales() {
    let full: Vec<DeclarativeStatusCapsule> = (0..MAX_DECLARATIVE_CAPSULES)
        .map(|i| dummy_capsule(&format!("c{i}"), &format!("C{i}")))
        .collect();
    let cases: [(ProbeInputCase, &[DeclarativeStatusCapsule]); 5] = [
        ((CapsuleKindChoice::LocalPort, "Ok", "8080"), full.as_slice()),
        ((CapsuleKindChoice::LocalPort, "", "8080"), &[]),
        ((CapsuleKindChoice::LocalPort, "P", "0"), &[]),
        ((CapsuleKindChoice::SystemdUnit, "U", "../bad"), &[]),
        ((CapsuleKindChoice::Thermal, "T", "../bad"), &[]),
    ];

    for ((kind, label, target), existing) in cases {
        let zh = assert_err_pure(
            build_capsule_from_inputs(kind, label, target, existing, UiLocale::ZhCn),
            UiLocale::ZhCn,
        );
        let en = assert_err_pure(
            build_capsule_from_inputs(kind, label, target, existing, UiLocale::EnUs),
            UiLocale::EnUs,
        );
        assert_ne!(zh, en, "localized error copy should differ for {kind:?}");
    }
}

#[test]
fn build_capsule_id_slug_handles_exact_18_char_boundary_and_punctuation() {
    // Only `api_2` exists: base slug `api` is still free and must be reused.
    let existing = vec![dummy_capsule("api_2", "API 2")];
    let reused = build_capsule_from_inputs(
        CapsuleKindChoice::LocalPort,
        "API",
        "8080",
        &existing,
        UiLocale::EnUs,
    )
    .expect("base slug should be selected when only _2 exists");
    assert_eq!(reused.id, "api");

    // 17, 18, and 19 ASCII character labels cap the derived ID at 18 chars.
    for (len, expected_len) in [(17, 17), (18, 18), (19, 18)] {
        let label = "a".repeat(len);
        let cap = build_capsule_from_inputs(
            CapsuleKindChoice::LocalPort,
            &label,
            "9001",
            &[],
            UiLocale::EnUs,
        )
        .expect("ASCII label should succeed");
        assert_eq!(cap.id.len(), expected_len, "label len={len}");
        assert_eq!(cap.id, "a".repeat(expected_len));
    }

    // Punctuation collapses cleanly without leading/trailing underscores.
    let punct = build_capsule_from_inputs(
        CapsuleKindChoice::LocalPort,
        "  My--API__v2!!  ",
        "9002",
        &[],
        UiLocale::EnUs,
    )
    .expect("punctuated label should succeed");
    assert!(!punct.id.starts_with('_'));
    assert!(!punct.id.ends_with('_'));
    assert_eq!(punct.label, "My--API__v2!!");
}

#[test]
fn sanitize_capsule_text_handles_combining_marks_and_tight_trailing_space_trim() {
    // Combining acute accent is preserved; truncation counts Unicode scalar values.
    assert_eq!(sanitize_capsule_text("e\u{0301}你", 1), "e");
    assert_eq!(sanitize_capsule_text("e\u{0301}你", 2), "e\u{0301}");
    assert_eq!(sanitize_capsule_text("e\u{0301}你", 3), "e\u{0301}你");

    // Repeated Unicode whitespace collapses to a single space, and trailing space
    // exposed right at the truncation boundary is trimmed.
    let messy = "  \u{202E}one\u{00A0}\u{3000}\u{200B}two\u{FEFF}\r\nthree  ";
    assert_eq!(sanitize_capsule_text(messy, usize::MAX), "one two three");
    assert_eq!(sanitize_capsule_text(messy, 4), "one");
    assert_eq!(sanitize_capsule_text(messy, 5), "one t");
    assert_eq!(sanitize_capsule_text(messy, 8), "one two");
}
