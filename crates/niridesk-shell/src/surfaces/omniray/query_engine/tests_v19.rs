//! End-to-end Omni-Ray query, bare-word anti-hijack, locale purity, and safety tests for Wave 32
//! `omniray_dev` v19 offline IPv6 CIDR, ULID, and FNV-1a utilities (`cidr6`, `ulid`, `fnv`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v18.rs` to stay within file-size
//! limits. Assertions verify exact `primary_output` values, non-brittle `contains(...)` checks
//! on `subtitle` (plus exact subtitle match on the canonical `fnv foobar` vector), and strict
//! `validate_single_language_copy` purity in both `zh_CN` and `en_US`.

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
    assert!(eval.color.is_none(), "offline v19 tool '{query}' must not emit a color swatch");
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

fn is_canonical_ulid(s: &str) -> bool {
    s.len() == 26
        && s.as_bytes().first().is_some_and(|b| (b'0'..=b'7').contains(b))
        && s.bytes().all(|b| {
            b.is_ascii_digit()
                || matches!(b, b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z')
        })
}

#[test]
fn omniray_v19_cidr6_computes_rfc5952_network_last_scope_and_counts() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("cidr6-app", "CIDR6 App", "ipv6")]);

    for (q, want_out, want_parts) in [
        ("cidr6 ::/0", "::/0", &["Unspecified", "last ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "2^64 /64 subnets"][..]),
        ("cidr6 2000::1/16", "2000::/16", &["Global Unicast", "last 2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "2^48 /64 subnets"][..]),
        ("cidr6 2001:DB8::1/32", "2001:db8::/32", &["Documentation (2001:db8::/32)", "last 2001:db8:ffff:ffff:ffff:ffff:ffff:ffff", "4294967296 /64 subnets (2^32)"][..]),
        ("cidr6 2001:0db8:0000:0000:0000:0000:0000:0001/64", "2001:db8::/64", &["Documentation (2001:db8::/32)", "last 2001:db8::ffff:ffff:ffff:ffff", "1 /64 subnet"][..]),
        ("cidr6 fd12:3456:789a::1/80", "fd12:3456:789a::/80", &["ULA (fc00::/7)", "last fd12:3456:789a::ffff:ffff:ffff", "2^48 addrs"][..]),
        ("cidr6 2001:db8::1/96", "2001:db8::/96", &["Documentation (2001:db8::/32)", "last 2001:db8::ffff:ffff", "4294967296 addrs (2^32)"][..]),
        ("cidr6 2001:db8:0:0:1:0:0:1/112", "2001:db8:0:0:1::/112", &["Documentation (2001:db8::/32)", "last 2001:db8::1:0:0:ffff", "65536 addrs (2^16)"][..]),
        ("cidr6 fe80::abcd/120", "fe80::ab00/120", &["Link-Local (fe80::/10)", "last fe80::abff", "256 addrs (2^8)"][..]),
        ("cidr6 ff02::1/120", "ff02::/120", &["Multicast (ff00::/8)", "last ff02::ff", "256 addrs (2^8)"][..]),
        ("cidr6 ::ffff:192.0.2.128/120", "::ffff:192.0.2.0/120", &["IPv4-mapped (::ffff:0:0/96)", "last ::ffff:192.0.2.255", "256 addrs (2^8)"][..]),
        ("cidr6 ::1/128", "::1/128", &["Loopback", "last ::1", "1 addr (2^0)"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong cidr6 output for '{q}'");
            for part in want_parts {
                assert!(
                    eval.subtitle.contains(part),
                    "expected '{part}' in subtitle for '{q}', got {:?}",
                    eval.subtitle
                );
            }
        }
    }
}

#[test]
fn omniray_v19_cidr6_rejects_missing_prefix_bounds_zone_and_bidi() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "cidr6 ::1", "cidr6 2001:db8::1", "cidr6 2001:db8::1/129", "cidr6 ::1/-1",
        "cidr6 ::1/abc", "cidr6 ::1/", "cidr6 ::1/64/32", "cidr6 fe80::1%eth0/64",
        "cidr6 fe80::1%eth0", "cidr6 192.168.1.1/24", "cidr6 not-an-ip/64",
        "cidr6 ::1/64 extra", "cidr6 2001:db8::1/\u{202E}64", "cidr6 2001:db8::1/64\u{200B}",
        "cidr6 \u{FEFF}::1/128", "cidr6 \u{061C}::1/64", "cidr6 \u{2066}::1/64",
        "cidr6 ::1/64\x1b", "cidr6 ::1/64\x07", "cidr6 ::1/64\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed cidr6 query must not emit Calc");
    }
}

#[test]
fn omniray_v19_ulid_decodes_known_vectors_and_folds_crockford_aliases() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("ulid-app", "ULID App", "crockford")]);

    for (q, want_iso, want_ms, want_rand, want_canon) in [
        ("ulid 01ARZ3NDEKTSV4RRFFQ69G5FAV", "2016-07-30T23:54:10.259Z", "ms 1469922850259", "rand d6764c61efb99302bd5b", "canonical 01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        ("ulid 01arz3ndektsv4rrffq69g5fav", "2016-07-30T23:54:10.259Z", "ms 1469922850259", "rand d6764c61efb99302bd5b", "canonical 01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        // Crockford alias folding: O/o -> 0, I/i -> 1, L/l -> 1.
        ("ulid OIARZ3NDEKTSV4RRFFQ69G5FAV", "2016-07-30T23:54:10.259Z", "ms 1469922850259", "rand d6764c61efb99302bd5b", "canonical 01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        ("ulid olARZ3NDEKTSV4RRFFQ69G5FAV", "2016-07-30T23:54:10.259Z", "ms 1469922850259", "rand d6764c61efb99302bd5b", "canonical 01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        // 26-char all-zero must decode (not be routed as epoch_ms generator).
        ("ulid 00000000000000000000000000", "1970-01-01T00:00:00.000Z", "ms 0", "rand 00000000000000000000", "canonical 00000000000000000000000000"),
        ("ulid 7ZZZZZZZZZZZZZZZZZZZZZZZZZ", "10889-08-02T05:31:50.655Z", "ms 281474976710655", "rand ffffffffffffffffffff", "canonical 7ZZZZZZZZZZZZZZZZZZZZZZZZZ"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_iso, "wrong ulid decode output for '{q}'");
            for part in ["ULID decoded", want_ms, want_rand, want_canon] {
                assert!(
                    eval.subtitle.contains(part),
                    "expected '{part}' in subtitle for '{q}', got {:?}",
                    eval.subtitle
                );
            }
        }
    }
}

#[test]
fn omniray_v19_ulid_generates_and_rejects_bad_overflow_and_bidi() {
    let model = mk_test_shell_model(Vec::new());

    let gen_a = assert_calc_top(&model, "ulid new");
    let gen_b = assert_eq_mode_calc_top(&model, "ulid new");
    for generated in [&gen_a, &gen_b] {
        assert!(is_canonical_ulid(&generated.primary_output), "invalid generated ULID: {:?}", generated.primary_output);
        for part in ["ULID generated", "ms ", "rand "] {
            assert!(generated.subtitle.contains(part), "missing '{part}' in generated subtitle: {:?}", generated.subtitle);
        }
    }
    assert_ne!(gen_a.primary_output, gen_b.primary_output, "two CSPRNG ULIDs must differ");

    for (q, want_iso, want_ms) in [
        ("ulid 1700000000000", "2023-11-14T22:13:20.000Z", "ms 1700000000000"),
        ("ulid 0", "1970-01-01T00:00:00.000Z", "ms 0"),
        ("ulid 281474976710655", "10889-08-02T05:31:50.655Z", "ms 281474976710655"),
    ] {
        let generated = assert_calc_top(&model, q);
        assert!(is_canonical_ulid(&generated.primary_output), "invalid ULID for '{q}': {:?}", generated.primary_output);
        for part in ["ULID generated", want_iso, want_ms, "rand "] {
            assert!(generated.subtitle.contains(part), "expected '{part}' for '{q}', got {:?}", generated.subtitle);
        }
        let dec = assert_calc_top(&model, &format!("ulid {}", generated.primary_output));
        assert_eq!(dec.primary_output, want_iso, "round-trip decode failed for '{q}'");
        assert!(dec.subtitle.contains(want_ms) && dec.subtitle.contains(&format!("canonical {}", generated.primary_output)));
    }

    for bad_q in [
        "ulid 01ARZ3NDEKTSV4RRFFQ69G5FA",    // 25 chars
        "ulid 01ARZ3NDEKTSV4RRFFQ69G5FAVA",  // 27 chars
        "ulid 01ARZ3NDEKTSV4RRFFQ69G5FAU",   // disallowed 'U'
        "ulid 01ARZ3NDEKTSV4RRFFQ69G5FAu",   // disallowed 'u'
        "ulid 80000000000000000000000000",   // 130-bit overflow
        "ulid ZZZZZZZZZZZZZZZZZZZZZZZZZZ",   // max Base32 overflow
        "ulid 01ARZ3NDEKTSV4RRFFQ69G5FA!",   // invalid symbol
        "ulid 01ARZ3NDEKTSV4RRFFQ69G5FAV x", // trailing token
        "ulid 281474976710656",              // u48::MAX + 1 ms overflow
        "ulid -1", "ulid foo", "ulid new extra",
        "ulid 01ARZ3NDEKTSV4RRFFQ69G5F\u{202E}AV", "ulid 01ARZ3NDEKTSV4RRFFQ69G5FA\u{200B}",
        "ulid \u{FEFF}01ARZ3NDEKTSV4RRFFQ69G5FAV", "ulid \u{061C}new", "ulid \u{2066}new",
        "ulid new\x1b", "ulid 1700000000000\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed ulid query must not emit Calc");
    }
}

#[test]
fn omniray_v19_fnv_matches_known_vectors_without_raw_echo_and_rejects_bad_inputs() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("fnv-app", "FNV App", "hash")]);

    let foobar = assert_calc_top(&model, "fnv foobar");
    let foobar_eq = assert_eq_mode_calc_top(&model, "fnv foobar");
    let want_foobar_sub = "FNV-1a 64-bit dec 9625390261332436968 · 32-bit 0xbf9cf968 (dec 3214735720) · 6 B";
    for eval in [&foobar, &foobar_eq] {
        assert_eq!(eval.primary_output, "0x85944171f73967e8");
        assert_eq!(eval.subtitle, want_foobar_sub);
        assert!(!eval.primary_output.contains("foobar") && !eval.subtitle.contains("foobar"));
    }

    for (q, want_out, want_parts, forbidden_echo) in [
        ("fnv foo", "0xdcb27518fed9d577", &["15902901984413996407", "0xa9f37ed7", "2851307223", "3 B"][..], Some("foo")),
        ("fnv a", "0xaf63dc4c8601ec8c", &["12638187200555641996", "0xe40c292c", "3826002220", "1 B"][..], None),
        ("fnv hello world", "0x779a65e7023cd2e7", &["8618312879776256743", "0xd58b3fa7", "3582672807", "11 B"][..], Some("hello world")),
        ("fnv 你好", "0x3d262481d7d5eaa3", &["4406249425519110819", "0x86938da3", "2257816995", "6 B"][..], Some("你好")),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong fnv digest for '{q}'");
            for part in want_parts {
                assert!(eval.subtitle.contains(part), "expected '{part}' for '{q}', got {:?}", eval.subtitle);
            }
            if let Some(raw) = forbidden_echo {
                assert!(
                    !eval.primary_output.contains(raw) && !eval.subtitle.contains(raw),
                    "fnv must not echo raw user text '{raw}' for '{q}'"
                );
            }
        }
    }

    for bad_q in [
        "fnv", "fnv   ", "fnv \t ",
        "fnv foo\u{202E}bar", "fnv foo\u{200B}bar", "fnv \u{FEFF}foobar",
        "fnv \u{061C}foobar", "fnv \u{2066}foobar",
        "fnv foo\x1bbar", "fnv foo\x07bar", "fnv foo\u{0000}bar", "fnv foo\nbar",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed fnv query must not emit Calc");
    }
}

#[test]
fn omniray_v19_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("cidr6", "cidr6", "ipv6"),
        mk_test_desktop_app("ulid", "ulid", "crockford"),
        mk_test_desktop_app("fnv", "fnv", "hash"),
    ]);

    for bare in ["cidr6", "cidr6   ", "ulid", "ulid   ", "fnv", "fnv   "] {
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

    for palette_q in ["cidr6", "ulid", "fnv"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }

    let big_text = "a".repeat(OVERSIZED_LEN);
    for q in [format!("cidr6 {big_text}"), format!("ulid {big_text}"), format!("fnv {big_text}")] {
        assert_no_calc_in_apps_or_eq(&model, &q, "oversized query must not emit Calc");
    }

    for q in ["cidr6 2001:db8::1/64", "ulid 01ARZ3NDEKTSV4RRFFQ69G5FAV", "ulid new", "fnv foobar"] {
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
fn omniray_v19_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "cidr6 ::/0", "cidr6 2001:db8::1/64", "cidr6 ::1/128", "cidr6 fe80::abcd/120",
        "ulid 01ARZ3NDEKTSV4RRFFQ69G5FAV", "ulid new", "ulid 1700000000000",
        "fnv foobar", "fnv hello world", "fnv 你好",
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
