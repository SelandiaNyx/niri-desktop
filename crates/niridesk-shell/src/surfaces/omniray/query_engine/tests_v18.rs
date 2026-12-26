//! End-to-end Omni-Ray query, bare-word anti-hijack, locale purity, and safety tests for Wave 31
//! `omniray_dev` v18 offline IPv6, Adobe Ascii85, and Hamming distance utilities (`ip6`, `b85`,
//! `ham`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v17.rs` to stay within file-size
//! limits. Assertions verify exact `primary_output` values, non-brittle `contains(...)` checks
//! on `subtitle`, and strict `validate_single_language_copy` purity in both `zh_CN` and `en_US`.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;

fn mk_test_desktop_app(id: &str, name: &str, keyword: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: format!("{id}.desktop"),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
        name_en: name.to_string(),
        name_zh: None, generic_name: None, comment_en: None, comment_zh: None,
        icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: id.to_string(), exec_argv: vec![id.to_string()],
        working_dir: None, terminal: false,
        categories: vec!["System".to_string()], keywords: vec![keyword.to_string()],
        startup_wm_class: None, prefers_dgpu: false,
    }
}

fn mk_test_shell_model(apps: Vec<DesktopAppEntry>) -> ShellModel {
    let store = match StateStore::open_in_memory() {
        Ok(store) => store,
        Err(err) => panic!("failed to open in-memory StateStore: {err}"),
    };
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = apps;
    model
}

fn assert_eval_valid(query: &str, eval: &OmniEvalResult) {
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{query}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{query}'");
    assert!(eval.color.is_none(), "offline v18 tool '{query}' must not emit a color swatch");
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(
            !text.chars().any(is_bidi_or_invisible_format),
            "{field} leaked Bidi/invisible char for '{query}'"
        );
    }
}

fn assert_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert_eval_valid(query, eval);
    eval.clone()
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    let Some(OmniItem::Calc(eval)) = eq_hits.first() else {
        panic!("expected Calc for '{eq_q}', got {eq_hits:?}");
    };
    assert_eval_valid(&eq_q, eval);
    eval.clone()
}

fn assert_no_calc_in_apps_or_eq(model: &ShellModel, query: &str, reason: &str) {
    let app_hits = build_omni_items(model, OmniMode::Apps, query);
    assert!(
        !app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
        "{reason} (Apps mode) for '{query:?}': {app_hits:?}"
    );
    let eq_q = format!("={query}");
    let calc_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    assert!(
        !calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
        "{reason} (Calc mode) for '{eq_q:?}': {calc_hits:?}"
    );
}

#[test]
fn omniray_v18_ip6_compresses_expands_and_classifies_scopes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("ip6-app", "IPv6 App", "rfc5952")]);

    for (q, want_out, want_scope, want_full) in [
        (
            "ip6 2001:0db8:0000:0000:0000:0000:0000:0001",
            "2001:db8::1",
            "Documentation (2001:db8::/32)",
            "full 2001:0db8:0000:0000:0000:0000:0000:0001",
        ),
        (
            "ip6 2001:0db8:0000:0001:0001:0001:0001:0001",
            "2001:db8:0:1:1:1:1:1",
            "Documentation (2001:db8::/32)",
            "full 2001:0db8:0000:0001:0001:0001:0001:0001",
        ),
        (
            "ip6 2001:db8:0:0:1:0:0:1",
            "2001:db8::1:0:0:1",
            "Documentation (2001:db8::/32)",
            "full 2001:0db8:0000:0000:0001:0000:0000:0001",
        ),
        ("ip6 ::", "::", "Unspecified", "full 0000:0000:0000:0000:0000:0000:0000:0000"),
        ("ip6 ::1", "::1", "Loopback", "full 0000:0000:0000:0000:0000:0000:0000:0001"),
        (
            "ip6 fe80::1",
            "fe80::1",
            "Link-Local (fe80::/10)",
            "full fe80:0000:0000:0000:0000:0000:0000:0001",
        ),
        (
            "ip6 fd00::1",
            "fd00::1",
            "ULA (fc00::/7)",
            "full fd00:0000:0000:0000:0000:0000:0000:0001",
        ),
        (
            "ip6 ff02::1",
            "ff02::1",
            "Multicast (ff00::/8)",
            "full ff02:0000:0000:0000:0000:0000:0000:0001",
        ),
        (
            "ip6 ::ffff:192.0.2.1",
            "::ffff:192.0.2.1",
            "IPv4-mapped (::ffff:0:0/96)",
            "full 0000:0000:0000:0000:0000:ffff:c000:0201",
        ),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong ip6 output for '{q}'");
            assert!(
                eval.subtitle.contains(want_scope) && eval.subtitle.contains(want_full),
                "expected '{want_scope}' and '{want_full}' in subtitle for '{q}', got {:?}",
                eval.subtitle
            );
        }
    }
}

#[test]
fn omniray_v18_ip6_validates_prefix_zone_and_rejects_bad_or_bidi_inputs() {
    let model = mk_test_shell_model(Vec::new());

    for (q, want_out, want_parts) in [
        (
            "ip6 2001:db8::1/64",
            "2001:db8::1/64",
            &["Documentation (2001:db8::/32)", "host", "net 2001:db8::/64", "last 2001:db8::ffff:ffff:ffff:ffff"][..],
        ),
        (
            "ip6 2001:db8::/64",
            "2001:db8::/64",
            &["Documentation (2001:db8::/32)", "network", "net 2001:db8::/64"][..],
        ),
        ("ip6 ::1/128", "::1/128", &["Loopback", "single host"][..]),
        ("ip6 fe80::1%eth0", "fe80::1%eth0", &["Link-Local (fe80::/10)", "zone %eth0"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong ip6 prefix/zone output for '{q}'");
            for part in want_parts {
                assert!(
                    eval.subtitle.contains(part),
                    "expected '{part}' in subtitle for '{q}', got {:?}",
                    eval.subtitle
                );
            }
        }
    }

    for bad_q in [
        "ip6 2001:db8::1/129", "ip6 ::1/-1", "ip6 ::1/abc", "ip6 ::1/64/32",
        "ip6 ::1%", "ip6 fe80::1%eth0%wlan0", "ip6 192.168.1.1", "ip6 not-an-ip", "ip6 ::1 extra",
        "ip6 fe80::1%eth\u{202E}0", "ip6 2001:db8::1\u{200B}", "ip6 \u{FEFF}::1",
        "ip6 2001:db8::\u{061C}1", "ip6 \u{2066}::1", "ip6 ::1\x1b", "ip6 ::1\x07", "ip6 ::1\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed ip6 query must not emit Calc");
    }
}

#[test]
fn omniray_v18_b85_round_trips_framing_and_preserves_spaces() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("b85-app", "Ascii85 App", "base85")]);

    // `eval_omni_expression` trims outer whitespace, so trailing space on `"b85 enc Man "`
    // is trimmed to `"b85 enc Man"` (3 bytes), while decoding `"9jqo^"` preserves `"Man "`.
    for (q, want_out) in [
        ("b85 enc Man ", "9jqo"),
        ("b85 enc Man", "9jqo"),
        ("b85 enc Man !", "9jqo^+T"),
        ("b85 enc Hello World!", "87cURD]i,\"Ebo80"),
        ("b85 enc Sure.", ";g!+l/c"),
        ("b85 dec 9jqo", "Man"),
        ("b85 dec 9jqo^", "Man "),
        ("b85 dec <~9jqo^~>", "Man "),
        ("b85 dec <~9j qo^~>", "Man "),
        ("b85 dec 87cURD]i,\"Ebo80", "Hello World!"),
        ("b85 dec <~87cURD]i,\"Ebo80~>", "Hello World!"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b85 result for '{q}'");
            assert!(
                eval.subtitle.contains("Ascii85"),
                "expected 'Ascii85' in subtitle for '{q}', got {:?}",
                eval.subtitle
            );
        }
    }
}

#[test]
fn omniray_v18_b85_rejects_zero_shorthand_invalid_overflow_non_utf8_and_bidi() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "b85 enc", "b85 dec", "b85 Hello World!", "b85 foo bar",
        // `"z"` expands to 4 zero bytes (`\x00\x00\x00\x00`); `eval_b85` rejects NUL controls in output.
        "b85 dec z", "b85 dec <~z~>",
        "b85 dec y", "b85 dec 9z", "b85 dec 9",
        "b85 dec v", "b85 dec w", "b85 dec x",
        "b85 dec <~9jqo", "b85 dec 9jqo~>",
        "b85 dec s8W-\"",                                     // u32::MAX + 1 overflow
        "b85 dec s8D", "b85 dec @:EaGrr", "b85 dec J:N0#",    // raw non-UTF-8 payloads
        "b85 dec @H)g?@K", "b85 dec @H)fq@K",                 // encoded "a\u{202E}b", "a\u{200B}b"
        "b85 dec n%6>C", "b85 dec @2iY",                      // encoded "\u{FEFF}a", "a\x1bb"
        "b85 dec 9jqo\u{202E}^", "b85 dec 9jqo\x1b^",
        "b85 enc a\u{202E}b", "b85 enc a\u{200B}b", "b85 enc \u{FEFF}a",
        "b85 enc \u{061C}a", "b85 enc \u{2066}a", "b85 enc a\x1bb", "b85 enc \0\0\0\0",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed b85 query must not emit Calc");
    }
}

#[test]
fn omniray_v18_ham_computes_bitwise_and_unicode_scalar_distances() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("ham-app", "Hamming App", "distance")]);

    for (q, want_out, want_sub) in [
        ("ham 10 15", "2", &["bitwise", "XOR 0x5", "0b101"][..]),
        ("ham 42 42", "0", &["bitwise", "XOR 0x0", "0b0"][..]),
        ("ham 0xff 0x0f", "4", &["bitwise", "XOR 0xf0", "0b11110000"][..]),
        ("ham 0b1010 0b0101", "4", &["bitwise", "XOR 0xf", "0b1111"][..]),
        ("ham 0o77 0o07", "3", &["bitwise", "XOR 0x38"][..]),
        ("ham 0xffffffffffffffff 0", "64", &["bitwise", "64-bit"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong bitwise hamming for '{q}'");
            for part in want_sub {
                assert!(
                    eval.subtitle.contains(part),
                    "expected '{part}' in subtitle for '{q}', got {:?}",
                    eval.subtitle
                );
            }
        }
    }

    for (q, want_out, want_sub, forbidden_echo) in [
        ("ham karolin | kathrin", "3", "3/7 differ", "karolin"),
        ("ham 你好 | 你我", "1", "1/2 differ", "你好"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong scalar hamming for '{q}'");
            assert!(
                eval.subtitle.contains("scalars") && eval.subtitle.contains(want_sub),
                "expected scalar summary '{want_sub}' for '{q}', got {:?}",
                eval.subtitle
            );
            assert!(
                !eval.primary_output.contains(forbidden_echo) && !eval.subtitle.contains(forbidden_echo),
                "ham must not echo raw user text '{forbidden_echo}' for '{q}'"
            );
        }
    }
}

#[test]
fn omniray_v18_ham_rejects_unequal_dangling_pipe_and_bidi() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "ham kitten | sitting", "ham |", "ham | x", "ham x |", "ham a | b | c",
        "ham 10", "ham foo bar",
        "ham a\u{202E}b | ac", "ham 10\u{200B} 15", "ham \u{FEFF}10 15",
        "ham \u{061C}a | b", "ham \u{2066}a | b", "ham 10\x1b 15", "ham 10\u{0000} 15",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed ham query must not emit Calc");
    }
}

#[test]
fn omniray_v18_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("ip6", "ip6", "ipv6"),
        mk_test_desktop_app("b85", "b85", "ascii85"),
        mk_test_desktop_app("ham", "ham", "hamming"),
    ]);

    for bare in ["ip6", "ip6   ", "b85", "b85   ", "ham", "ham   "] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(
            !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "bare keyword '{bare}' must never emit Calc item: {hits:?}"
        );
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected matching app '{expected_name}' ranked #1 for bare '{bare}', got {hits:?}"
        );
    }

    for palette_q in ["ip6", "b85", "ham"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v18_rejects_oversized_inputs_and_isolates_other_modes() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);
    let big_b85 = "9".repeat(OVERSIZED_LEN);

    for q in [
        format!("ip6 {big_text}"),
        format!("b85 enc {big_text}"),
        format!("b85 dec {big_b85}"),
        format!("ham {big_text} | {big_text}"),
    ] {
        assert_no_calc_in_apps_or_eq(&model, &q, "oversized query must not emit Calc");
    }

    for q in [
        "ip6 ::1", "ip6 2001:db8::1/64", "b85 enc Hello World!",
        "b85 dec <~9jqo^~>", "ham 0xff 0x0f", "ham karolin | kathrin",
    ] {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(!clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "clipboard leaked Calc for '{q}'");
        for prefix in [">", ":", ";", ".", "!"] {
            let prefixed = format!("{prefix}{q}");
            let hits = build_omni_items(&model, OmniMode::Apps, &prefixed);
            assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "prefix '{prefix}' leaked Calc for '{prefixed}'");
        }
    }
}

#[test]
fn omniray_v18_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "ip6 ::1", "ip6 fe80::1", "ip6 2001:db8::1/64", "ip6 ::ffff:192.0.2.1",
        "b85 enc Hello World!", "b85 dec <~9jqo^~>",
        "ham 10 15", "ham 0b1010 0b0101", "ham karolin | kathrin", "ham 你好 | 你我",
    ];
    // `omniray_dev` emits locale-independent English technical subtitles with zero raw-text echo,
    // so both `ZhCn` and `EnUs` model snapshots must produce pure ASCII/EnUs output (no leaked CJK).
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        model.snapshot.locale = loc;
        for q in queries {
            let eval = assert_calc_top(&model, q);
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &eval.primary_output), Ok(()),
                "primary_output failed EnUs purity under {loc:?} for '{q}': {:?}", eval.primary_output
            );
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &eval.subtitle), Ok(()),
                "subtitle failed EnUs purity under {loc:?} for '{q}': {:?}", eval.subtitle
            );
        }
    }
}
