//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 29 `omniray_dev`
//! v16 offline color, IPv4 subnetting, and IDN utilities (`contrast`, `subnet`, `puny`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v15.rs` to stay within file-size
//! limits. Assertions verify exact `primary_output` values and non-brittle `contains(...)` checks
//! on `subtitle` so minor formatting adjustments do not cause false failures.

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

fn is_canonical_bidi_or_invisible(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

fn assert_eval_valid(query: &str, eval: &OmniEvalResult, expect_no_color: bool) {
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{query}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{query}'");
    if expect_no_color {
        assert!(eval.color.is_none(), "offline v16 tool '{query}' must not emit a color swatch");
    }
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(
            !text.chars().any(is_canonical_bidi_or_invisible),
            "{field} leaked Bidi/invisible char for '{query}'"
        );
    }
}

fn assert_calc_top(model: &ShellModel, query: &str, expect_no_color: bool) -> OmniEvalResult {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert_eval_valid(query, eval, expect_no_color);
    eval.clone()
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str, expect_no_color: bool) -> OmniEvalResult {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    let Some(OmniItem::Calc(eval)) = eq_hits.first() else {
        panic!("expected Calc for '{eq_q}', got {eq_hits:?}");
    };
    assert_eval_valid(&eq_q, eval, expect_no_color);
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

fn subtitle_mentions_host_count(subtitle: &str, count: u64) -> bool {
    let low = subtitle.to_ascii_lowercase();
    let n = count.to_string();
    [
        format!("{n} host"), format!("{n} usable"), format!("{n}/subnet"),
        format!("hosts {n}"), format!("hosts: {n}"), format!("hosts={n}"),
        format!("hosts/subnet: {n}"), format!("hosts/subnet {n}"),
        format!("usable {n}"), format!("usable: {n}"), format!("usable={n}"),
    ]
    .iter()
    .any(|pat| low.contains(pat.as_str()))
}

#[test]
fn omniray_v16_contrast_computes_ratios_grades_and_hex_variants() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("contrast-app", "Contrast App", "wcag")]);

    for (q, want_ratio, want_grade, want_hex_a, want_hex_b) in [
        ("contrast #000 #fff", "21.00:1", "AAA", "#000000", "#FFFFFF"),
        ("contrast 000 fff", "21.00:1", "AAA", "#000000", "#FFFFFF"),
        ("contrast #000000 #ffffff", "21.00:1", "AAA", "#000000", "#FFFFFF"),
        ("contrast 000000 FFFFFF", "21.00:1", "AAA", "#000000", "#FFFFFF"),
        ("contrast #777 #fff", "4.48:1", "AA-Large", "#777777", "#FFFFFF"),
        ("contrast fff 777", "4.48:1", "AA-Large", "#FFFFFF", "#777777"),
    ] {
        for eval in [assert_calc_top(&model, q, false), assert_eq_mode_calc_top(&model, q, false)] {
            assert_eq!(eval.primary_output, want_ratio, "wrong contrast ratio for '{q}'");
            let sub_up = eval.subtitle.to_ascii_uppercase();
            assert!(
                eval.subtitle.contains(want_grade)
                    && sub_up.contains(want_hex_a)
                    && sub_up.contains(want_hex_b),
                "expected grade '{want_grade}' and normalized '{want_hex_a}'/'{want_hex_b}' in subtitle for '{q}', got {:?}",
                eval.subtitle
            );
        }
    }
}

#[test]
fn omniray_v16_contrast_rejects_invalid_and_single_arg() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "contrast #000", "contrast #fff", "contrast 000000",
        "contrast #12 #fff", "contrast #12345 #fff", "contrast #1234567 #fff",
        "contrast #ggg #fff", "contrast red blue", "contrast #000 #fff #111",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid contrast query must not emit Calc");
    }
}

#[test]
fn omniray_v16_subnet_splits_by_prefix_count_and_point_to_point_hosts() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("subnet-app", "Subnet App", "cidr")]);

    for (q, want_out, want_hosts, want_first) in [
        ("subnet 10.0.0.0/24 /26", "4 x /26", 62, "10.0.0.0/26"),
        ("subnet 192.168.1.0/24 4", "4 x /26", 62, "192.168.1.0/26"),
        ("subnet 10.0.0.0/30 /31", "2 x /31", 2, "10.0.0.0/31"),
        ("subnet 10.0.0.0/31 /32", "2 x /32", 1, "10.0.0.0/32"),
        ("subnet 10.0.0.0/30 4", "4 x /32", 1, "10.0.0.0/32"),
    ] {
        for eval in [assert_calc_top(&model, q, true), assert_eq_mode_calc_top(&model, q, true)] {
            assert_eq!(eval.primary_output, want_out, "wrong subnet split for '{q}'");
            assert!(
                eval.subtitle.contains(want_first)
                    && subtitle_mentions_host_count(&eval.subtitle, want_hosts),
                "expected first subnet '{want_first}' and host count '{want_hosts}' in subtitle for '{q}', got {:?}",
                eval.subtitle
            );
        }
    }
}

#[test]
fn omniray_v16_subnet_rejects_non_power_of_two_and_out_of_range() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "subnet 10.0.0.0/24", "subnet 10.0.0.0/24 0", "subnet 10.0.0.0/24 1",
        "subnet 10.0.0.0/24 3", "subnet 10.0.0.0/24 5", "subnet 10.0.0.0/24 /24",
        "subnet 10.0.0.0/24 /20", "subnet 10.0.0.0/24 /33", "subnet 10.0.0.0/24 512",
        "subnet 10.0.0.0/24 65536", "subnet 10.0.0.0/8 131072", "subnet 10.0.0.0/32 /32",
        "subnet 10.0.0.0/33 /34", "subnet 999.0.0.0/24 /26", "subnet 10.0.0.0/24 /26 extra",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid subnet query must not emit Calc");
    }
}

#[test]
fn omniray_v16_puny_round_trips_idn_and_ascii_labels() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("puny-app", "Puny App", "idn")]);

    for (q, want_out) in [
        ("puny bücher.example", "xn--bcher-kva.example"),
        ("puny xn--bcher-kva.example", "bücher.example"),
    ] {
        for eval in [assert_calc_top(&model, q, true), assert_eq_mode_calc_top(&model, q, true)] {
            assert_eq!(eval.primary_output, want_out, "wrong punycode result for '{q}'");
        }
    }
}

#[test]
fn omniray_v16_puny_rejects_bidi_controls_and_invalid_labels() {
    let model = mk_test_shell_model(Vec::new());
    let long_label = "a".repeat(64);
    let long_domain = format!("{}.{}.{}.{}.com", "a".repeat(62), "b".repeat(62), "c".repeat(62), "d".repeat(62));

    for bad_q in [
        "puny b\u{202E}ücher.example".to_string(),
        "puny bücher\u{200B}.example".to_string(),
        "puny \u{FEFF}bücher.example".to_string(),
        "puny \u{061C}test.example".to_string(),
        "puny \u{2066}test.example".to_string(),
        "puny bücher\x1b.example".to_string(),
        "puny bücher\x07.example".to_string(),
        "puny test\u{0000}.example".to_string(),
        "puny xn--".to_string(), "puny xn--!!!".to_string(),
        format!("puny {long_label}.example"),
        format!("puny {long_domain}"),
    ] {
        assert_no_calc_in_apps_or_eq(&model, &bad_q, "disallowed/invalid puny query must not emit Calc");
    }
}

#[test]
fn omniray_v16_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("contrast", "contrast", "wcag"),
        mk_test_desktop_app("subnet", "subnet", "cidr"),
        mk_test_desktop_app("puny", "puny", "idn"),
    ]);

    for bare in ["contrast", "contrast   ", "subnet", "subnet   ", "puny", "puny   "] {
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

    for palette_q in ["contrast", "subnet", "puny"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v16_rejects_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);

    for q in [
        format!("contrast #{big_text} #fff"),
        format!("subnet 10.0.0.0/24 {big_text}"),
        format!("puny {big_text}.example"),
    ] {
        assert_no_calc_in_apps_or_eq(&model, &q, "oversized query must not emit Calc");
    }
}

#[test]
fn omniray_v16_clipboard_and_command_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "contrast #000 #fff",
        "subnet 10.0.0.0/24 /26",
        "subnet 192.168.1.0/24 4",
        "puny bücher.example",
        "puny xn--bcher-kva.example",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode leaked Calc for '{q}'"
        );
        for prefix in [">", ":", ";", ".", "!"] {
            let prefixed = format!("{prefix}{q}");
            let hits = build_omni_items(&model, OmniMode::Apps, &prefixed);
            assert!(
                !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
                "power prefix '{prefix}' leaked Calc for '{prefixed}'"
            );
        }
    }
}
