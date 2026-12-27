//! Unit tests for Home Card 1 attention-strip sanitization, display formatters, single-language
//! fallback guards, `.pacnew` report transitions, and health/autofix state transitions.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{AuditSeverity, HealthAuditItem, PacFileEntry, PacFileKind, PacScanReport};

use super::super::classify_and_links::{
    HomeFix, classify_audit_fix, deep_link_destination_label, deep_link_for_audit_item,
    format_pacnew_attention_copy, resolve_health_jump_targets, sanitize_copy,
    summarize_pacnew_report,
};
use super::sanitize::{
    PACNEW_PATH_MAX_CHARS, TOAST_ERROR_MAX_CHARS, WIRELESS_NAME_MAX_CHARS,
    format_pacnew_samples_text, format_wireless_fix_error, format_wireless_perm_devices,
    sanitize_display_text,
};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` scalar values (`char::is_whitespace()`
/// excluding ASCII `' '` and the 6 control whitespace chars `\t`, `\n`, `\x0B`, `\x0C`, `\r`,
/// `\u{0085}`).
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1_controls() -> impl Iterator<Item = char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
}

fn mk_audit_item(layer_index: u8, severity: AuditSeverity, detail_en: &str) -> HealthAuditItem {
    HealthAuditItem {
        layer_index,
        layer_zh: "体检层".into(),
        layer_en: "Audit Layer".into(),
        title_zh: "体检项".into(),
        title_en: "Audit Item".into(),
        severity,
        detail_zh: "详情".into(),
        detail_en: detail_en.into(),
        hint_zh: String::new(),
        hint_en: String::new(),
    }
}

fn mk_pac_entry(kind: PacFileKind, rel: &str, abs: &str) -> PacFileEntry {
    PacFileEntry {
        kind,
        pac_path: PathBuf::from(abs),
        live_path: PathBuf::from("/etc/placeholder.conf"),
        relative_pac_path: rel.into(),
        relative_live_path: rel.into(),
        live_exists: true,
        requires_root_read: false,
        is_binary: false,
        is_sensitive_auth: false,
        identical: false,
        diff_text: None,
    }
}

#[test]
fn sanitize_collapses_whitespace_before_controls_and_trims_before_ellipsis() {
    let raw = " \t\r\n/etc/\u{202E}pacman\u{0007}.conf\u{00A0}\u{2003}\n.pacnew \u{2066}\u{061C} ";
    assert_eq!(sanitize_display_text(raw, 64), "/etc/pacman.conf .pacnew");

    // Truncation must trim any trailing space immediately before `'…'`.
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha  beta", 6), "alpha…");
    assert_eq!(sanitize_display_text("abc", 0), "");
    assert_eq!(sanitize_display_text("\r\n\t\u{202E}\u{001B}", 16), "");
}

#[test]
fn pacnew_samples_and_wireless_formatters_sanitize_and_keep_purity() {
    let paths = vec![
        " \t\u{202E}/etc/pacman.conf.pacnew\n ".to_string(),
        "\r\n\u{0007}".to_string(),
        "/etc/mkinitcpio.conf\u{2069}.pacnew".to_string(),
    ];
    assert_eq!(
        format_pacnew_samples_text(&paths, 2),
        Some("/etc/pacman.conf.pacnew, /etc/mkinitcpio.conf.pacnew (+2)".to_string())
    );
    assert_eq!(format_pacnew_samples_text(&["\t\r\n\u{202E}".into()], 0), None);

    assert_eq!(
        format_wireless_perm_devices(&["\u{202E}Razer\tViper\nV3", " \u{0000} ", "Keychron\u{00A0}K2"]),
        Some("Razer Viper V3, Keychron K2".to_string())
    );
    assert_eq!(format_wireless_perm_devices(&["", "\n\u{2066}"]), None);

    let err_zh = format_wireless_fix_error("", UiLocale::ZhCn);
    let err_en = format_wireless_fix_error("", UiLocale::EnUs);
    validate_single_language_copy(UiLocale::ZhCn, &err_zh).unwrap();
    validate_single_language_copy(UiLocale::EnUs, &err_en).unwrap();
    assert_eq!(
        format_wireless_fix_error("polkit\r\n\u{202E}failed:\tdenied", UiLocale::EnUs),
        "The fix did not complete: polkit failed: denied"
    );
}

#[test]
fn sanitize_display_text_handles_scalar_caps_cjk_emoji_and_control_ws_drop() {
    // Exact fit never appends `'…'`.
    assert_eq!(sanitize_display_text("abcdef", 6), "abcdef");
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("🦀é你", 3), "🦀é你");
    assert_eq!(sanitize_display_text("🦀é你a", 3), "🦀é…");

    // `max_chars == 1` boundary with ASCII, multi-byte emoji, trailing space, and Bidi marks.
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("a ", 1), "a");
    assert_eq!(sanitize_display_text("a\u{200B}", 1), "a");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("a\u{200B}b", 1), "…");
    assert_eq!(sanitize_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀a", 1), "…");

    // This strip intentionally drops control-whitespace other than `\r`/`\n`/`\t`.
    assert_eq!(sanitize_display_text("a\u{0085}b\x0Bc\x0Cd", 16), "abcd");
    assert_eq!(sanitize_display_text("a\rb\nc\td\u{00A0}e\u{3000}f", 16), "a b c d e f");
}

#[test]
fn formatters_bound_long_payloads_and_hide_empty_overflow_states() {
    // Empty or invisible-only lists must suppress orphan `(+N)` suffixes.
    assert_eq!(format_pacnew_samples_text(&[], 0), None);
    assert_eq!(format_pacnew_samples_text(&[], 4), None);
    assert_eq!(
        format_pacnew_samples_text(&["\u{FEFF}\u{202E}\x07\r\n ".to_string()], 3),
        None
    );

    let long_path = format!("/etc/{}.pacnew", "cfg ".repeat(40));
    let sample_txt = format_pacnew_samples_text(&[long_path], 0).expect("bounded sample");
    assert!(!sample_txt.contains("(+"));
    assert!(sample_txt.ends_with('…'));
    assert!(!sample_txt.ends_with(" …"));
    assert!(sample_txt.chars().count() <= PACNEW_PATH_MAX_CHARS);

    assert_eq!(format_wireless_perm_devices(&[]), None);
    let long_dev = format!("Mouse {}", "Pro ".repeat(30));
    let dev_txt = format_wireless_perm_devices(&["\u{200B}", &long_dev, "\x1B"]).expect("device");
    assert!(dev_txt.ends_with('…'));
    assert!(!dev_txt.ends_with(" …"));
    assert!(dev_txt.chars().count() <= WIRELESS_NAME_MAX_CHARS);

    let long_err = "错误 ".repeat(120);
    let zh_err = format_wireless_fix_error(&long_err, UiLocale::ZhCn);
    let zh_payload = zh_err.strip_prefix("修复未能完成：").expect("zh prefix");
    assert!(zh_payload.ends_with('…'));
    assert!(!zh_payload.ends_with(" …"));
    assert!(zh_payload.chars().count() <= TOAST_ERROR_MAX_CHARS);

    let en_err = format_wireless_fix_error(&"failed ".repeat(60), UiLocale::EnUs);
    let en_payload = en_err
        .strip_prefix("The fix did not complete: ")
        .expect("en prefix");
    assert!(en_payload.ends_with('…'));
    assert!(!en_payload.ends_with(" …"));
    assert!(en_payload.chars().count() <= TOAST_ERROR_MAX_CHARS);

    let control_err = "polkit\u{0085}denied\r\n\t\u{202E}reason";
    assert_eq!(
        format_wireless_fix_error(control_err, UiLocale::ZhCn),
        "修复未能完成：polkitdenied reason"
    );
}

#[test]
fn sanitize_copy_trims_valid_text_and_falls_back_on_mixed_or_empty_copy() {
    assert_eq!(
        sanitize_copy("  系统状态良好  ", "回退中文", "Fallback EN", UiLocale::ZhCn),
        "系统状态良好"
    );
    assert_eq!(
        sanitize_copy("  System healthy  ", "回退中文", "Fallback EN", UiLocale::EnUs),
        "System healthy"
    );
    assert_eq!(
        sanitize_copy("   \t\n ", "回退中文", "Fallback EN", UiLocale::ZhCn),
        "回退中文"
    );
    assert_eq!(
        sanitize_copy("", "回退中文", "Fallback EN", UiLocale::EnUs),
        "Fallback EN"
    );
    // Cross-language leaks must be replaced with the safe single-language fallback.
    assert_eq!(
        sanitize_copy("含中文 mixed text", "回退中文", "Fallback EN", UiLocale::EnUs),
        "Fallback EN"
    );
    assert_eq!(
        sanitize_copy(
            "unexpected english sentence here",
            "回退中文",
            "Fallback EN",
            UiLocale::ZhCn
        ),
        "回退中文"
    );
}

#[test]
fn health_autofix_state_transitions_and_token_precedence_guards() {
    // Simulated remediation lifecycle: [firewall, thp] -> fix firewall -> [thp] -> fix thp -> [].
    let fw_warn = mk_audit_item(7, AuditSeverity::Warn, "Polkit: active, Firewall: disabled");
    let thp_err = mk_audit_item(6, AuditSeverity::Error, "ZRAM: active, THP: always");
    let fw_ok = mk_audit_item(7, AuditSeverity::Ok, "Polkit: active, Firewall: disabled");
    let thp_ok = mk_audit_item(6, AuditSeverity::Ok, "ZRAM: active, THP: always");

    assert_eq!(classify_audit_fix(&fw_warn), Some(HomeFix::HostFirewall));
    assert_eq!(classify_audit_fix(&thp_err), Some(HomeFix::ThpMadvise));
    assert_eq!(classify_audit_fix(&fw_ok), None);
    assert_eq!(classify_audit_fix(&thp_ok), None);

    assert_eq!(
        resolve_health_jump_targets(&[&fw_warn, &thp_err]),
        (
            (StudioTab::PackagesSecurity, "pkg-security"),
            (StudioTab::ConfigsAudit, "system-audit"),
        )
    );
    assert_eq!(
        resolve_health_jump_targets(&[&thp_err]),
        (
            (StudioTab::ConfigsAudit, "kernel-tunables"),
            (StudioTab::ConfigsAudit, "kernel-tunables"),
        )
    );
    assert_eq!(
        resolve_health_jump_targets(&[]),
        (
            (StudioTab::ConfigsAudit, "system-audit"),
            (StudioTab::ConfigsAudit, "system-audit"),
        )
    );

    // Layer 6: `pending .pacnew/.pacsave: 0` must not shadow ZRAM or THP findings.
    let l6_zram_and_thp = mk_audit_item(
        6,
        AuditSeverity::Warn,
        "pending .pacnew/.pacsave: 0, ZRAM: inactive, THP: always",
    );
    assert_eq!(classify_audit_fix(&l6_zram_and_thp), Some(HomeFix::ThpMadvise));
    assert_eq!(
        deep_link_for_audit_item(&l6_zram_and_thp),
        (StudioTab::StorageServices, "storage-zram-maint")
    );

    let l6_zero_synthetic = mk_audit_item(6, AuditSeverity::Warn, "0 .pacnew files, THP: always");
    assert_eq!(
        deep_link_for_audit_item(&l6_zero_synthetic),
        (StudioTab::ConfigsAudit, "kernel-tunables")
    );
    let l6_zero_pending = mk_audit_item(6, AuditSeverity::Warn, "0 pending .pacsave");
    assert_eq!(
        deep_link_for_audit_item(&l6_zero_pending),
        (StudioTab::ConfigsAudit, "kernel-tunables")
    );

    // Layer 7: `Session env: not configured` must not falsely trigger on drop-in filenames.
    let l7_not_cfg = mk_audit_item(
        7,
        AuditSeverity::Warn,
        "Firewall: disabled, Session env: not configured, 60-niridesk-proxy.conf noted",
    );
    assert_eq!(
        deep_link_for_audit_item(&l7_not_cfg),
        (StudioTab::PackagesSecurity, "pkg-security")
    );
    let l7_precedence = mk_audit_item(
        7,
        AuditSeverity::Error,
        "custom-window-rules.kdl, custom-binds.kdl, Session env: invalid (60-niridesk-proxy.conf)",
    );
    assert_eq!(
        deep_link_for_audit_item(&l7_precedence),
        (StudioTab::NotificationsKeybinds, "niri-window-rules")
    );

    // Layer 3 & Layer 5 precedence, plus out-of-range layer 0 fallback.
    let l3_both = mk_audit_item(
        3,
        AuditSeverity::Warn,
        "PipeWire: inactive, high-rate USB headroom: low",
    );
    assert_eq!(
        deep_link_for_audit_item(&l3_both),
        (StudioTab::AudioCapture, "audio-input-quantum")
    );
    let l5_both = mk_audit_item(
        5,
        AuditSeverity::Warn,
        "Font directories: missing, Fcitx5: not installed",
    );
    assert_eq!(
        deep_link_for_audit_item(&l5_both),
        (StudioTab::DisplayInput, "input-fcitx5")
    );
    let l0_fallback = mk_audit_item(0, AuditSeverity::Warn, "unexpected");
    assert_eq!(
        deep_link_for_audit_item(&l0_fallback),
        (StudioTab::ConfigsAudit, "system-audit")
    );
    for loc in UiLocale::ALL {
        let lbl = deep_link_destination_label(StudioTab::ConfigsAudit, "system-audit", loc);
        validate_single_language_copy(loc, lbl).expect("destination label purity");
    }
}

#[test]
fn pacnew_report_transitions_between_empty_blank_relpath_and_overflow() {
    let mut report = PacScanReport {
        entries: vec![
            mk_pac_entry(PacFileKind::Pacnew, "  pacman.conf.pacnew  ", "/etc/pacman.conf.pacnew"),
            mk_pac_entry(PacFileKind::Pacsave, "   ", "/etc/ssh/sshd_config.pacsave"),
            mk_pac_entry(PacFileKind::Pacnew, "locale.gen.pacnew", "/etc/locale.gen.pacnew"),
            mk_pac_entry(PacFileKind::Pacnew, "makepkg.conf.pacnew", "/etc/makepkg.conf.pacnew"),
        ],
        skipped_unreadable_dirs: 0,
        scanned_entries: 120,
        truncated_by_limit: false,
    };
    let summary = summarize_pacnew_report(&report).expect("non-empty report");
    assert_eq!(summary.total_count, 4);
    assert_eq!(summary.pacnew_count, 3);
    assert_eq!(summary.pacsave_count, 1);
    assert_eq!(summary.extra_count, 1);
    assert_eq!(
        summary.sample_paths,
        vec![
            "/etc/pacman.conf.pacnew",
            "/etc/ssh/sshd_config.pacsave",
            "/etc/locale.gen.pacnew",
        ]
    );

    // Formatting transitions: exact 3 entries omit `(+0)`, clearing hides the strip (`None`).
    report.entries.pop();
    let exact_three = summarize_pacnew_report(&report).expect("3 entries");
    assert_eq!(exact_three.extra_count, 0);
    let rendered =
        format_pacnew_samples_text(&exact_three.sample_paths, exact_three.extra_count)
            .expect("samples");
    assert!(!rendered.contains("(+"));

    report.entries.clear();
    assert!(summarize_pacnew_report(&report).is_none());

    // Distinct single-language descriptions for pacnew-only, pacsave-only, and mixed states.
    let mk_sum = |n: usize, s: usize| super::super::classify_and_links::PacnewAttentionSummary {
        total_count: n + s,
        pacnew_count: n,
        pacsave_count: s,
        sample_paths: vec!["/etc/pacman.conf.pacnew".into()],
        extra_count: 0,
    };
    for loc in UiLocale::ALL {
        let (_, d_new) = format_pacnew_attention_copy(&mk_sum(2, 0), loc);
        let (_, d_save) = format_pacnew_attention_copy(&mk_sum(0, 2), loc);
        let (_, d_mix) = format_pacnew_attention_copy(&mk_sum(1, 1), loc);
        assert_ne!(d_new, d_save);
        assert_ne!(d_new, d_mix);
        assert_ne!(d_save, d_mix);
        validate_single_language_copy(loc, &d_new).expect("pacnew copy");
        validate_single_language_copy(loc, &d_save).expect("pacsave copy");
        validate_single_language_copy(loc, &d_mix).expect("mixed copy");
    }
}

#[test]
fn sanitize_display_text_canonical_17_bidi_chars_stripped_and_invisible() {
    assert_eq!(ALL_17_BIDI_CHARS.len(), 17);
    let mut joined = String::new();
    for ch in ALL_17_BIDI_CHARS {
        assert!(
            is_bidi_or_invisible_format(ch),
            "expected U+{:04X} to be classified as Bidi/invisible",
            ch as u32
        );
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "");
        let wrapped = format!("A{ch}B");
        assert_eq!(
            sanitize_display_text(&wrapped, 16),
            "AB",
            "Bidi U+{:04X} should be stripped without injecting space",
            ch as u32
        );
        assert_eq!(
            sanitize_display_text(&wrapped, 2),
            "AB",
            "Bidi U+{:04X} must not consume max_chars budget",
            ch as u32
        );
        joined.push(ch);
    }
    assert_eq!(sanitize_display_text(&joined, 64), "");
    assert_eq!(sanitize_display_text(&format!("X{joined}Y"), 2), "XY");
}

#[test]
fn sanitize_display_text_canonical_65_c0_del_c1_controls_contract() {
    let controls: Vec<char> = all_65_c0_del_c1_controls().collect();
    assert_eq!(controls.len(), 65);
    let mut dropped_all = String::new();
    for ch in controls {
        assert!(ch.is_control(), "U+{:04X} must be a control char", ch as u32);
        assert_eq!(
            sanitize_display_text(&ch.to_string(), 16),
            "",
            "standalone control U+{:04X} must yield empty",
            ch as u32
        );
        let wrapped = format!("A{ch}B");
        if matches!(ch, '\r' | '\n' | '\t') {
            assert_eq!(sanitize_display_text(&wrapped, 16), "A B");
        } else {
            // Includes `\x0B`, `\x0C`, and `\u{0085}` which this strip intentionally drops.
            assert_eq!(
                sanitize_display_text(&wrapped, 16),
                "AB",
                "control U+{:04X} should be dropped without space",
                ch as u32
            );
            dropped_all.push(ch);
        }
    }
    assert_eq!(sanitize_display_text(&dropped_all, 64), "");
    assert_eq!(sanitize_display_text(&format!("P{dropped_all}Q"), 2), "PQ");
}

#[test]
fn sanitize_display_text_canonical_18_non_control_unicode_ws_collapse() {
    assert_eq!(ALL_18_NON_CONTROL_UNICODE_WS.len(), 18);
    let mut all_ws = String::new();
    for ch in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(!ch.is_ascii());
        assert!(!ch.is_control());
        assert!(
            ch.is_whitespace(),
            "U+{:04X} must be Unicode whitespace",
            ch as u32
        );
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "");
        assert_eq!(
            sanitize_display_text(&format!("A{ch}B"), 16),
            "A B",
            "Unicode WS U+{:04X} must collapse to ASCII space",
            ch as u32
        );
        all_ws.push(ch);
    }
    assert_eq!(sanitize_display_text(&all_ws, 64), "");
    assert_eq!(
        sanitize_display_text(&format!("{all_ws}left{all_ws}right{all_ws}"), 64),
        "left right"
    );
}

#[test]
fn sanitize_display_text_boundary_idempotence_and_huge_cap() {
    for huge in [usize::MAX / 4 + 1, usize::MAX - 1, usize::MAX] {
        assert_eq!(sanitize_display_text("hello", huge), "hello");
        assert_eq!(sanitize_display_text("", huge), "");
    }
    assert_eq!(sanitize_display_text("a b", 2), "a…");
    assert_eq!(sanitize_display_text("ab c", 2), "a…");
    assert_eq!(sanitize_display_text("你好世界", 2), "你…");

    let samples = [
        "",
        " \t\r\n\u{00A0}\u{3000}",
        "\u{FEFF}\u{202E}/etc/pacman\u{0007}.conf\u{0085}\u{2066}.pacnew",
        "alpha\u{200B} beta\u{2003}gamma\u{0000}delta",
        "你好\u{202E}世界 🦀 test",
    ];
    for sample in samples {
        for cap in [0, 1, 2, 7, 16, 64] {
            let once = sanitize_display_text(sample, cap);
            let twice = sanitize_display_text(&once, cap);
            assert_eq!(once, twice, "not idempotent for cap={cap} sample={sample:?}");
            assert!(once.chars().count() <= cap);
            assert!(!once.ends_with(" …"));
            assert!(!once.chars().any(|c| is_bidi_or_invisible_format(c) || c.is_control()));
        }
    }
}

#[test]
fn formatters_strip_canonical_controls_and_maintain_locale_purity() {
    let mut hostile = String::new();
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.extend(all_65_c0_del_c1_controls());
    hostile.extend(ALL_18_NON_CONTROL_UNICODE_WS);

    assert_eq!(format_pacnew_samples_text(&[hostile.clone()], 5), None);
    assert_eq!(format_wireless_perm_devices(&[&hostile]), None);
    for loc in UiLocale::ALL {
        let fallback = format_wireless_fix_error(&hostile, loc);
        validate_single_language_copy(loc, &fallback).expect("fallback purity");
        let empty = format_wireless_fix_error("", loc);
        assert_eq!(fallback, empty);
    }

    // `sanitize_copy` treats Unicode whitespace as empty and falls back cleanly.
    let unicode_ws: String = ALL_18_NON_CONTROL_UNICODE_WS.iter().collect();
    assert_eq!(
        sanitize_copy(&unicode_ws, "回退", "Fallback", UiLocale::ZhCn),
        "回退"
    );
    assert_eq!(
        sanitize_copy(&unicode_ws, "回退", "Fallback", UiLocale::EnUs),
        "Fallback"
    );

    // Mixed valid + invisible entries retain `extra_count` because at least one path survived.
    let paths = vec![hostile, " /etc/fstab.pacnew ".to_string()];
    assert_eq!(
        format_pacnew_samples_text(&paths, 3),
        Some("/etc/fstab.pacnew (+3)".to_string())
    );
}
