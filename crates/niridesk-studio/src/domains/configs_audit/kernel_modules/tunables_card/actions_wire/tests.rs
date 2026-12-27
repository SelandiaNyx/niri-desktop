//! Unit tests for pure copy formatters, Bidi/control/whitespace sanitization, truncation limits,
//! locale purity, and VM preset specs in `tunables_card::actions_wire`.
//!
//! - **What this file owns**: Pure headless Rust tests over `messages.rs` (zero GTK display, zero
//!   `env::set_var`, zero hardcoded host paths).
//! - **Explicitly does NOT touch**: GTK signal wiring (`init_probe.rs`, `thp_vm.rs`, `pacman.rs`)
//!   or `clamp_parallel_downloads` tests (`tunables_card/tests.rs`).

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::{is_bidi_or_invisible_format, sanitize_single_line};

use super::messages::{
    PolkitMutationKind, VM_PRESET_BALANCED, VM_PRESET_GAMING, VmPresetSpec,
    format_pacman_confirm_body, format_polkit_outcome, format_polkit_progress, format_probe_error,
    format_vm_preset_confirm_body, probe_ok_status,
};
use crate::domains::configs_audit::PolkitOpError;

type OutcomeBuilder = fn(String) -> Result<(), PolkitOpError>;
type LocalePair = [UiLocale; 2];

const LOCALES: LocalePair = [UiLocale::ZhCn, UiLocale::EnUs];
const ALL_KINDS: [PolkitMutationKind; 3] = [
    PolkitMutationKind::Thp,
    PolkitMutationKind::VmPreset,
    PolkitMutationKind::Pacman,
];
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];
// Canonical 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) control scalars.
fn all_65_controls() -> Vec<char> {
    (0x00u8..=0x1F)
        .chain(0x7Fu8..=0x9F)
        .map(char::from)
        .collect()
}
// Mirrors private `messages::TUNABLE_ERROR_MAX_CHARS`.
const EXPECTED_DETAIL_MAX_CHARS: usize = 240;

const _: () = {
    assert!(EXPECTED_DETAIL_MAX_CHARS > 0 && EXPECTED_DETAIL_MAX_CHARS <= 512);
    assert!(EXPECTED_DETAIL_MAX_CHARS == 240);

    assert!(VM_PRESET_BALANCED.swappiness == 60);
    assert!(VM_PRESET_BALANCED.max_map_count == 262_144);
    assert!(VM_PRESET_BALANCED.vfs_cache_pressure == 100);

    assert!(VM_PRESET_GAMING.swappiness == VM_PRESET_BALANCED.swappiness);
    assert!(VM_PRESET_GAMING.max_map_count > VM_PRESET_BALANCED.max_map_count);
    assert!(VM_PRESET_GAMING.max_map_count == 1_048_576);
    assert!(VM_PRESET_GAMING.vfs_cache_pressure < VM_PRESET_BALANCED.vfs_cache_pressure);
    assert!(VM_PRESET_GAMING.vfs_cache_pressure == 50);
};

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{303F}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{FF00}'..='\u{FFEF}'
    )
}

fn assert_clean_display_line(msg: &str, context: &str) {
    assert!(!msg.is_empty(), "{context}: output must not be empty");
    for ch in msg.chars() {
        assert!(!ch.is_control(), "{context}: leaked control {ch:?} in {msg:?}");
        assert!(
            !is_bidi_or_invisible_format(ch),
            "{context}: leaked Bidi/format {ch:?} in {msg:?}"
        );
    }
}

fn assert_locale_purity(msg: &str, loc: UiLocale, context: &str) {
    assert_clean_display_line(msg, context);
    match loc {
        UiLocale::EnUs => {
            assert!(
                !msg.chars().any(is_cjk_char),
                "{context}: en_US leaked CJK in {msg:?}"
            );
        }
        UiLocale::ZhCn => {
            assert!(
                msg.chars().any(is_cjk_char),
                "{context}: zh_CN missing CJK in {msg:?}"
            );
            for leaked in [
                "Failed",
                "Requesting",
                "Backing",
                "Polkit",
                "THP",
                "unchanged",
                "untouched",
                "applied",
                "repositories",
                "comments",
                "ParallelDownloads=",
                "Color=",
            ] {
                assert!(
                    !msg.contains(leaked),
                    "{context}: zh_CN leaked English token {leaked:?} in {msg:?}"
                );
            }
        }
    }
}

fn detail_separator(loc: UiLocale) -> &'static str {
    match loc {
        UiLocale::ZhCn => "：",
        UiLocale::EnUs => ": ",
    }
}

fn with_detail_separator(base: &str, loc: UiLocale) -> String {
    format!("{base}{}", detail_separator(loc))
}

fn extract_detail<'a>(full: &'a str, prefix_with_sep: &str) -> &'a str {
    full.strip_prefix(prefix_with_sep)
        .unwrap_or_else(|| panic!("expected {full:?} to start with prefix {prefix_with_sep:?}"))
}

#[test]
fn probe_copy_formats_both_locales() {
    assert!(probe_ok_status(UiLocale::ZhCn).contains("Pacman"));
    assert!(probe_ok_status(UiLocale::EnUs).contains("/etc/pacman.conf"));
    assert_eq!(
        format_probe_error("io boom", UiLocale::ZhCn),
        "读取当前内核调优参数失败：io boom"
    );
    assert_eq!(
        format_probe_error("io boom", UiLocale::EnUs),
        "Failed probing kernel tunables: io boom"
    );
}

#[test]
fn vm_preset_specs_and_confirm_bodies_match_contract() {
    assert_eq!(
        format_vm_preset_confirm_body(VM_PRESET_BALANCED, UiLocale::ZhCn),
        "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness=60，vm.max_map_count=262144，vm.vfs_cache_pressure=100）并立即加载生效。是否继续？"
    );
    assert_eq!(
        format_vm_preset_confirm_body(VM_PRESET_BALANCED, UiLocale::EnUs),
        "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness=60, vm.max_map_count=262144, vm.vfs_cache_pressure=100) and apply live via Polkit?"
    );
    assert_eq!(
        format_vm_preset_confirm_body(VM_PRESET_GAMING, UiLocale::ZhCn),
        "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness=60，vm.max_map_count=1048576，vm.vfs_cache_pressure=50）并立即加载生效。是否继续？"
    );
    assert_eq!(
        format_vm_preset_confirm_body(VM_PRESET_GAMING, UiLocale::EnUs),
        "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness=60, vm.max_map_count=1048576, vm.vfs_cache_pressure=50) and apply live via Polkit?"
    );

    // Extreme integer boundaries format cleanly without overflow or locale leakage.
    let zero_spec = VmPresetSpec {
        swappiness: 0,
        max_map_count: 0,
        vfs_cache_pressure: 0,
    };
    let max_spec = VmPresetSpec {
        swappiness: u32::MAX,
        max_map_count: u64::MAX,
        vfs_cache_pressure: u32::MAX,
    };
    for spec in [zero_spec, max_spec] {
        for loc in LOCALES {
            let body = format_vm_preset_confirm_body(spec, loc);
            assert!(body.contains(&format!("vm.swappiness={}", spec.swappiness)));
            assert!(body.contains(&format!("vm.max_map_count={}", spec.max_map_count)));
            assert!(body.contains(&format!("vm.vfs_cache_pressure={}", spec.vfs_cache_pressure)));
            assert_locale_purity(&body, loc, "vm confirm boundary");
        }
    }
}

#[test]
fn pacman_confirm_body_formats_color_and_count_per_locale() {
    assert_eq!(
        format_pacman_confirm_body(8, true, UiLocale::ZhCn),
        "将修改 /etc/pacman.conf（并行下载设为 8，彩色输出设为开启），原有文件会自动备份并保留全部软件源与注释。是否继续？"
    );
    assert_eq!(
        format_pacman_confirm_body(5, false, UiLocale::ZhCn),
        "将修改 /etc/pacman.conf（并行下载设为 5，彩色输出设为关闭），原有文件会自动备份并保留全部软件源与注释。是否继续？"
    );
    assert_eq!(
        format_pacman_confirm_body(10, true, UiLocale::EnUs),
        "Update /etc/pacman.conf (ParallelDownloads=10, Color=on) via Polkit? A local backup is saved first and all repositories/comments are preserved."
    );
    assert_eq!(
        format_pacman_confirm_body(1, false, UiLocale::EnUs),
        "Update /etc/pacman.conf (ParallelDownloads=1, Color=off) via Polkit? A local backup is saved first and all repositories/comments are preserved."
    );

    // Extreme counts still render cleanly in both locales.
    for pd in [0_u32, 32, u32::MAX] {
        for color in [false, true] {
            for loc in LOCALES {
                let body = format_pacman_confirm_body(pd, color, loc);
                assert!(body.contains(&pd.to_string()));
                assert_locale_purity(&body, loc, "pacman confirm boundary");
            }
        }
    }
}

#[test]
fn polkit_progress_and_outcome_matrix_covers_all_kinds_and_locale_purity() {
    let ok_zh = format_polkit_progress(PolkitMutationKind::Thp, UiLocale::ZhCn);
    let ok_en = format_polkit_progress(PolkitMutationKind::Thp, UiLocale::EnUs);
    assert_ne!(ok_zh, ok_en);

    for loc in LOCALES {
        assert_locale_purity(probe_ok_status(loc), loc, "probe_ok_status");
        assert_locale_purity(&format_probe_error("err", loc), loc, "format_probe_error");
        assert_locale_purity(
            &format_vm_preset_confirm_body(VM_PRESET_BALANCED, loc),
            loc,
            "vm balanced",
        );
        assert_locale_purity(
            &format_vm_preset_confirm_body(VM_PRESET_GAMING, loc),
            loc,
            "vm gaming",
        );
        assert_locale_purity(
            &format_pacman_confirm_body(8, true, loc),
            loc,
            "pacman on",
        );
        assert_locale_purity(
            &format_pacman_confirm_body(8, false, loc),
            loc,
            "pacman off",
        );

        let mut progress_seen = Vec::new();
        for kind in ALL_KINDS {
            let prog = format_polkit_progress(kind, loc);
            assert_locale_purity(prog, loc, "polkit progress");
            assert!(!progress_seen.contains(&prog), "duplicate progress copy for {kind:?}");
            progress_seen.push(prog);

            let (ok_msg, ok_err) = format_polkit_outcome(kind, &Ok(()), loc);
            assert!(!ok_err);
            assert_locale_purity(&ok_msg, loc, "polkit ok");

            let (deny_msg, deny_err) = format_polkit_outcome(
                kind,
                &Err(PolkitOpError::CancelledOrDenied("dismissed".to_string())),
                loc,
            );
            assert!(!deny_err);
            assert!(deny_msg.contains("dismissed"));
            assert_locale_purity(&deny_msg, loc, "polkit denied");

            let (fail_msg, fail_err) = format_polkit_outcome(
                kind,
                &Err(PolkitOpError::Failed("exit 1".to_string())),
                loc,
            );
            assert!(fail_err);
            assert!(fail_msg.contains("exit 1"));
            assert_locale_purity(&fail_msg, loc, "polkit failed");
        }
    }
}

#[test]
fn canonical_strict_single_language_copy_passes_for_all_static_and_ok_formatters() {
    for loc in LOCALES {
        let mut samples = vec![
            (format_probe_error("", loc), "empty probe"),
            (probe_ok_status(loc).to_string(), "probe ok"),
            (
                format_vm_preset_confirm_body(VM_PRESET_BALANCED, loc),
                "vm balanced confirm",
            ),
            (
                format_vm_preset_confirm_body(VM_PRESET_GAMING, loc),
                "vm gaming confirm",
            ),
            (
                format_pacman_confirm_body(8, true, loc),
                "pacman confirm on",
            ),
            (
                format_pacman_confirm_body(5, false, loc),
                "pacman confirm off",
            ),
        ];
        for kind in ALL_KINDS {
            samples.push((format_polkit_progress(kind, loc).to_string(), "progress"));
            samples.push((format_polkit_outcome(kind, &Ok(()), loc).0, "outcome ok"));
            samples.push((
                format_polkit_outcome(kind, &Err(PolkitOpError::CancelledOrDenied(String::new())), loc).0,
                "outcome denied empty",
            ));
            samples.push((
                format_polkit_outcome(kind, &Err(PolkitOpError::Failed(String::new())), loc).0,
                "outcome failed empty",
            ));
        }
        for (text, label) in samples {
            assert_eq!(
                validate_single_language_copy(loc, &text),
                Ok(()),
                "{label}/{loc:?} failed validate_single_language_copy: {text:?}"
            );
        }
    }
}

#[test]
fn sanitizes_all_17_bidi_all_65_controls_and_all_18_unicode_ws_individually() {
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|c| c.is_control()));
    assert!(ALL_17_BIDI_CHARS.iter().all(|&c| is_bidi_or_invisible_format(c)));
    assert!(
        UNICODE_WS_18
            .iter()
            .all(|c| c.is_whitespace() && !c.is_control() && !c.is_ascii())
    );

    // Every single one of the 17 Bidi chars must strip cleanly without fusing or leaking.
    for ch in ALL_17_BIDI_CHARS {
        let raw = format!("ab{ch}cd");
        for loc in LOCALES {
            let prefix = with_detail_separator(&format_probe_error("", loc), loc);
            let out = format_probe_error(&raw, loc);
            assert_clean_display_line(&out, "single bidi");
            assert_eq!(
                extract_detail(&out, &prefix),
                "abcd",
                "bidi U+{:04X} not stripped for {loc:?}",
                ch as u32
            );
        }
    }

    // Every single one of the 18 non-control non-ASCII Unicode whitespace chars must collapse to ' '.
    for ws in UNICODE_WS_18 {
        let raw = format!("{ws}alpha{ws}{ws}beta{ws}");
        for loc in LOCALES {
            let prefix = with_detail_separator(&format_probe_error("", loc), loc);
            let out = format_probe_error(&raw, loc);
            assert_clean_display_line(&out, "single unicode ws");
            assert_eq!(
                extract_detail(&out, &prefix),
                "alpha beta",
                "unicode ws U+{:04X} did not collapse cleanly for {loc:?}",
                ws as u32
            );
        }
    }

    // Every single one of the 65 C0/DEL/C1 controls: whitespace controls collapse to ' ';
    // non-whitespace controls are dropped cleanly without leaking.
    for ctrl in controls {
        let raw = format!("tok1{ctrl}tok2");
        let expected = if ctrl.is_whitespace() {
            "tok1 tok2"
        } else {
            "tok1tok2"
        };
        assert_eq!(sanitize_single_line(&raw, EXPECTED_DETAIL_MAX_CHARS), expected);
        for loc in LOCALES {
            let prefix = with_detail_separator(&format_probe_error("", loc), loc);
            let out = format_probe_error(&raw, loc);
            assert_clean_display_line(&out, "single control");
            assert_eq!(
                extract_detail(&out, &prefix),
                expected,
                "control U+{:04X} mishandled for {loc:?}",
                ctrl as u32
            );
        }
    }
}

#[test]
fn truncates_details_with_leading_control_ws_and_cjk_tail_boundaries() {
    let exact_239 = "a".repeat(EXPECTED_DETAIL_MAX_CHARS - 1);
    let under_with_trailing_ws = format!("{exact_239}\u{3000}\u{00A0}\u{202E}\x07");
    let over_mixed = format!(
        "{}\u{200B}\u{0085}错🦀",
        "x".repeat(EXPECTED_DETAIL_MAX_CHARS - 2)
    );
    let only_controls_and_ws: String = all_65_controls()
        .into_iter()
        .chain(ALL_17_BIDI_CHARS)
        .chain(UNICODE_WS_18)
        .collect();

    for loc in LOCALES {
        let probe_prefix = with_detail_separator(&format_probe_error("", loc), loc);
        let under_out = format_probe_error(&under_with_trailing_ws, loc);
        assert_eq!(extract_detail(&under_out, &probe_prefix), exact_239.as_str());
        assert!(!under_out.ends_with('…'));

        let mixed_out = format_probe_error(&over_mixed, loc);
        let mixed_detail = extract_detail(&mixed_out, &probe_prefix);
        assert_eq!(mixed_detail.chars().count(), EXPECTED_DETAIL_MAX_CHARS - 1);
        assert!(mixed_detail.ends_with('…'));
        assert!(!mixed_detail.ends_with(" …"));
        assert_clean_display_line(&mixed_out, "mixed truncation");

        assert_eq!(
            format_probe_error(&only_controls_and_ws, loc),
            format_probe_error("", loc)
        );
    }
}

#[test]
fn sanitizes_all_17_bidi_controls_and_unicode_whitespace_before_controls() {
    let mut hostile =
        String::from("  \u{202E}alpha\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{2003}\u{2028}\u{2029}\u{3000}beta");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.push_str("\x00\x07\x1b\x7f\u{009B}\u{009F}gamma  ");

    let builders: &[(&str, OutcomeBuilder, bool)] = &[
        ("denied", |s| Err(PolkitOpError::CancelledOrDenied(s)), false),
        ("failed", |s| Err(PolkitOpError::Failed(s)), true),
    ];

    for loc in LOCALES {
        let probe_prefix = with_detail_separator(&format_probe_error("", loc), loc);
        let probe_out = format_probe_error(&hostile, loc);
        assert_clean_display_line(&probe_out, "probe hostile");
        assert_eq!(extract_detail(&probe_out, &probe_prefix), "alpha betagamma");

        for kind in ALL_KINDS {
            for &(label, build_err, expected_err) in builders {
                let empty_res = build_err(String::new());
                let (base, _) = format_polkit_outcome(kind, &empty_res, loc);
                let prefix = with_detail_separator(&base, loc);
                let hostile_res = build_err(hostile.clone());
                let (msg, is_err) = format_polkit_outcome(kind, &hostile_res, loc);
                assert_eq!(is_err, expected_err, "{kind:?}/{label}");
                assert_clean_display_line(&msg, "polkit hostile");
                assert_eq!(
                    extract_detail(&msg, &prefix),
                    "alpha betagamma",
                    "{kind:?}/{label}/{loc:?}"
                );
            }
        }
    }
}

#[test]
fn truncates_details_at_exact_240_unicode_scalar_boundary() {
    let exact_ascii = "a".repeat(EXPECTED_DETAIL_MAX_CHARS);
    let over_ascii = "a".repeat(EXPECTED_DETAIL_MAX_CHARS + 1);
    let exact_cjk = "错".repeat(EXPECTED_DETAIL_MAX_CHARS);
    let over_cjk = "错".repeat(EXPECTED_DETAIL_MAX_CHARS + 1);
    let exact_emoji = "🦀".repeat(EXPECTED_DETAIL_MAX_CHARS);
    let over_emoji = "🦀".repeat(EXPECTED_DETAIL_MAX_CHARS + 1);
    let prefixed_bidi = format!(
        "{}{}{}",
        "\u{202E}\u{200B}\x07",
        "b".repeat(EXPECTED_DETAIL_MAX_CHARS),
        ""
    );
    let space_before_cut = format!("{} tail", "w".repeat(EXPECTED_DETAIL_MAX_CHARS - 1));

    for loc in LOCALES {
        let probe_prefix = with_detail_separator(&format_probe_error("", loc), loc);
        for raw in [&exact_ascii, &exact_cjk, &exact_emoji] {
            let out = format_probe_error(raw, loc);
            let detail = extract_detail(&out, &probe_prefix);
            assert_eq!(detail, raw.as_str());
            assert_eq!(detail.chars().count(), EXPECTED_DETAIL_MAX_CHARS);
            assert!(!detail.ends_with('…'));
        }
        // Leading invisible Bidi/control scalars must not steal budget from the 240 visible chars.
        let bidi_out = format_probe_error(&prefixed_bidi, loc);
        assert_eq!(
            extract_detail(&bidi_out, &probe_prefix),
            "b".repeat(EXPECTED_DETAIL_MAX_CHARS)
        );

        for raw in [&over_ascii, &over_cjk, &over_emoji] {
            let out = format_probe_error(raw, loc);
            let detail = extract_detail(&out, &probe_prefix);
            assert_eq!(detail.chars().count(), EXPECTED_DETAIL_MAX_CHARS);
            assert!(detail.ends_with('…'));
            assert_clean_display_line(&out, "probe truncated");
        }

        let trimmed_out = format_probe_error(&space_before_cut, loc);
        let trimmed_detail = extract_detail(&trimmed_out, &probe_prefix);
        assert!(trimmed_detail.ends_with('…'));
        assert!(!trimmed_detail.ends_with(" …"));
        assert!(trimmed_detail.chars().count() <= EXPECTED_DETAIL_MAX_CHARS);

        // Same cap applies to Polkit outcome details (both denied and failed).
        for kind in ALL_KINDS {
            for build_err in [
                PolkitOpError::CancelledOrDenied as fn(String) -> PolkitOpError,
                PolkitOpError::Failed as fn(String) -> PolkitOpError,
            ] {
                let (base, _) = format_polkit_outcome(kind, &Err(build_err(String::new())), loc);
                let prefix = with_detail_separator(&base, loc);
                let (out, _) = format_polkit_outcome(kind, &Err(build_err(over_cjk.clone())), loc);
                let detail = extract_detail(&out, &prefix);
                assert_eq!(detail.chars().count(), EXPECTED_DETAIL_MAX_CHARS);
                assert!(detail.ends_with('…'));
            }
        }
    }
}

#[test]
fn empty_and_invisible_only_details_never_panic_or_leak_controls() {
    let invisible_only = "  \r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{200B}\u{202E}\u{FEFF}\x00\x07\x1b\x7f  ";

    for loc in LOCALES {
        let sep = detail_separator(loc);
        let empty_probe = format_probe_error("", loc);
        assert_eq!(format_probe_error(invisible_only, loc), empty_probe);
        assert!(!empty_probe.ends_with(sep));
        assert!(!empty_probe.ends_with(':'));
        assert_locale_purity(&empty_probe, loc, "empty probe");
        assert_eq!(
            validate_single_language_copy(loc, &empty_probe),
            Ok(()),
            "empty probe failed strict locale validator for {loc:?}: {empty_probe:?}"
        );

        for kind in ALL_KINDS {
            for (err_ctor, expected_err) in [
                (PolkitOpError::CancelledOrDenied as fn(String) -> PolkitOpError, false),
                (PolkitOpError::Failed as fn(String) -> PolkitOpError, true),
            ] {
                let (empty_msg, empty_flag) =
                    format_polkit_outcome(kind, &Err(err_ctor(String::new())), loc);
                let (inv_msg, inv_flag) =
                    format_polkit_outcome(kind, &Err(err_ctor(invisible_only.to_string())), loc);
                assert_eq!(empty_flag, expected_err);
                assert_eq!(inv_flag, expected_err);
                assert_eq!(inv_msg, empty_msg);
                assert!(!empty_msg.ends_with(sep), "{kind:?}/{loc:?}: trailing separator in {empty_msg:?}");
                assert!(!empty_msg.ends_with(':'), "{kind:?}/{loc:?}: trailing colon in {empty_msg:?}");
                assert_locale_purity(&empty_msg, loc, "empty polkit detail");
                assert_eq!(
                    validate_single_language_copy(loc, &empty_msg),
                    Ok(()),
                    "{kind:?}/{loc:?}: failed strict locale validator: {empty_msg:?}"
                );
            }
        }
    }
}
