//! Unit tests for `"pkg-deprecated-migration"` filtering, counters, and single-language copy.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DeprecatedPackagesAuditReport, FlaggedPackageAuditItem, ForeignPackageHealthStatus,
    PackageReplacementCandidate,
};

use super::helpers::{
    MigrationFilter, count_flagged_by_status, filter_flagged_items, format_candidate_repo_chip,
    format_filter_pill_label, format_migrate_confirm_copy, format_migration_header_badge,
    format_no_replacement_copy, format_package_version_meta, format_replacement_reason,
    format_scan_toast, format_severity_pill, sanitize_migration_display_text,
    format_candidate_version_line,
};

fn sample_item(name: &str, status: ForeignPackageHealthStatus) -> FlaggedPackageAuditItem {
    FlaggedPackageAuditItem {
        name: name.to_string(),
        installed_version: "1.0.0-1".to_string(),
        installed_desc: "Sample".to_string(),
        status,
        aur_version: None,
        aur_url: format!("https://aur.archlinux.org/packages/{name}"),
        maintainer: None,
        num_votes: 0,
        replacements: Vec::new(),
    }
}

#[test]
fn migration_filter_and_counters_partition_accurately() {
    let items = vec![
        sample_item("a", ForeignPackageHealthStatus::RemovedFromAur),
        sample_item("b", ForeignPackageHealthStatus::Orphaned),
        sample_item("c", ForeignPackageHealthStatus::Orphaned),
        sample_item(
            "d",
            ForeignPackageHealthStatus::OutOfDate {
                flagged_epoch: 123,
            },
        ),
    ];
    assert_eq!(count_flagged_by_status(&items), (4, 1, 2, 1));
    assert_eq!(filter_flagged_items(&items, MigrationFilter::All).len(), 4);
    assert_eq!(
        filter_flagged_items(&items, MigrationFilter::RemovedFromAur).len(),
        1
    );
    assert_eq!(
        filter_flagged_items(&items, MigrationFilter::Orphaned).len(),
        2
    );
    assert_eq!(
        filter_flagged_items(&items, MigrationFilter::OutOfDate).len(),
        1
    );
}

#[test]
fn deprecated_migration_copy_passes_strict_single_language_validation() {
    let clean_rep = DeprecatedPackagesAuditReport {
        total_foreign: 10,
        flagged: Vec::new(),
        healthy_count: 10,
        aur_reachable: true,
        warning: None,
    };
    let offline_rep = DeprecatedPackagesAuditReport {
        total_foreign: 10,
        flagged: Vec::new(),
        healthy_count: 0,
        aur_reachable: false,
        warning: Some("timeout".into()),
    };
    let flagged_rep = DeprecatedPackagesAuditReport {
        total_foreign: 10,
        flagged: vec![sample_item("old-pkg", ForeignPackageHealthStatus::Orphaned)],
        healthy_count: 9,
        aur_reachable: true,
        warning: None,
    };
    let aur_cand = PackageReplacementCandidate {
        repo: "aur".into(),
        name: "new-pkg-bin".into(),
        version: "2.0-1".into(),
        description: "desc".into(),
        maintainer: Some("alice".into()),
        num_votes: 148,
        popularity: 5.0,
        is_official: false,
        is_installed: false,
        out_of_date: None,
        score: 500,
        match_reason_zh: "AUR 同源维护替代".into(),
        match_reason_en: "Maintained AUR matching stem".into(),
    };

    for loc in UiLocale::ALL {
        for (scanning, rep) in [
            (true, None),
            (false, Some(&clean_rep)),
            (false, Some(&offline_rep)),
            (false, Some(&flagged_rep)),
        ] {
            let (txt, _) = format_migration_header_badge(scanning, rep, loc);
            validate_single_language_copy(loc, &txt)
                .unwrap_or_else(|e| panic!("header badge {txt:?} ({loc}) -> {e}"));
        }

        for rep in [&clean_rep, &offline_rep, &flagged_rep] {
            let toast = format_scan_toast(rep, loc);
            validate_single_language_copy(loc, &toast)
                .unwrap_or_else(|e| panic!("toast {toast:?} ({loc}) -> {e}"));
        }

        for f in MigrationFilter::ALL {
            let lbl = format_filter_pill_label(f, 3, loc);
            validate_single_language_copy(loc, &lbl)
                .unwrap_or_else(|e| panic!("filter {lbl:?} ({loc}) -> {e}"));
        }

        for st in [
            ForeignPackageHealthStatus::RemovedFromAur,
            ForeignPackageHealthStatus::Orphaned,
            ForeignPackageHealthStatus::OutOfDate {
                flagged_epoch: 1000,
            },
            ForeignPackageHealthStatus::Healthy,
        ] {
            let (txt, _) = format_severity_pill(&st, loc);
            validate_single_language_copy(loc, txt)
                .unwrap_or_else(|e| panic!("severity {txt:?} ({loc}) -> {e}"));
            let (nr_t, nr_h) = format_no_replacement_copy(&st, loc);
            validate_single_language_copy(loc, nr_t).unwrap();
            validate_single_language_copy(loc, nr_h).unwrap();
        }

        let (aur_chip, _, is_uc) = format_candidate_repo_chip(&aur_cand, loc);
        assert!(!is_uc);
        validate_single_language_copy(loc, &aur_chip)
            .unwrap_or_else(|e| panic!("aur chip {aur_chip:?} ({loc}) -> {e}"));

        for static_copy in [
            super::row_widget::format_open_aur_error_toast(loc),
            tr(
                loc,
                "过期与移出 AUR 软件包迁移",
                "Deprecated & Orphaned Package Migration",
            ),
            tr(
                loc,
                "比对本机外部软件包与 AUR / 官方仓库状态，识别已下架、无维护者或过时包，并提供安全替代方案。",
                "Compare local foreign packages against AUR and official repos to spot dropped, orphaned, or out-of-date packages.",
            ),
            tr(loc, "立即巡检", "Scan Now"),
            tr(
                loc,
                "正在比对本机外部包与 AUR 元数据…",
                "Checking foreign packages against AUR RPC...",
            ),
            tr(
                loc,
                "无法连接 AUR 接口，当前仅展示本地状态",
                "AUR RPC unreachable; cannot verify remote package status",
            ),
            tr(loc, "重试", "Retry"),
            tr(loc, "外部软件包状态全部正常", "All Foreign Packages Healthy"),
            tr(
                loc,
                "未发现需迁移的过期或异常外部包",
                "No deprecated, orphaned, or out-of-date packages detected",
            ),
            tr(loc, "暂无自动推荐替代包", "No automatic replacement found"),
            tr(
                loc,
                "可保留现状或安全卸载此孤立外部包",
                "Keep as-is or safely remove if unused",
            ),
            tr(loc, "一键终端迁移", "Migrate in Terminal"),
            tr(loc, "AUR 页面", "AUR Page"),
            tr(loc, "该包已从 AUR 移除", "Removed from AUR"),
        ] {
            validate_single_language_copy(loc, static_copy)
                .unwrap_or_else(|e| panic!("static {static_copy:?} ({loc}) -> {e}"));
        }
    }
}

#[test]
fn sanitize_migration_display_text_strips_all_bidi_bom_and_collapses_ws_before_control() {
    let all_bidi = [
        '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
        '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    let dirty = "  \u{202E}old-pkg\r\n\t\u{00A0}\u{2066}desc\u{2069}\x00\x07\x1b\u{061C}\u{200E}\u{200F}\u{FEFF}end  ";
    let clean = sanitize_migration_display_text(dirty, 128);
    assert_eq!(clean, "old-pkg descend");
    for ch in all_bidi {
        assert!(!clean.contains(ch), "leaked bidi/bom {ch:?}");
        let wrapped = format!("x{ch}y");
        assert_eq!(sanitize_migration_display_text(&wrapped, 16), "xy");
    }
    assert_eq!(
        sanitize_migration_display_text(" \r\n\t\u{202E}\u{2066}\u{FEFF}\x00\x07 ", 32),
        ""
    );
}

#[test]
fn sanitize_migration_display_text_bounds_multibyte_and_trims_before_ellipsis() {
    assert_eq!(sanitize_migration_display_text("pkg", 0), "");
    assert_eq!(sanitize_migration_display_text("pkg", 1), "…");
    assert_eq!(sanitize_migration_display_text("hello", 5), "hello");
    assert_eq!(
        sanitize_migration_display_text("hello  \u{202E}\x07", 5),
        "hello"
    );
    assert_eq!(sanitize_migration_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_migration_display_text("软件迁移测试", 4), "软件迁…");
}

#[test]
fn format_package_version_meta_and_repo_chip_sanitize_external_strings() {
    assert_eq!(
        format_package_version_meta("1.0.0-1", Some("2.0.0-1")),
        "1.0.0-1 -> 2.0.0-1"
    );
    assert_eq!(
        format_package_version_meta("1.0.0-1", Some("\u{202E}1.0.0-1\x07")),
        "1.0.0-1"
    );
    assert_eq!(
        format_package_version_meta("\u{202E}1.0\r\n0-1", Some(" \u{2066}\x07 ")),
        "1.0 0-1"
    );
    assert_eq!(
        format_package_version_meta(" \u{202E}\x07 ", Some("\u{200F}2.1-1")),
        "2.1-1"
    );

    let official_dirty = PackageReplacementCandidate {
        repo: "extra\r\n\u{202E}\x07".into(),
        name: "new-pkg".into(),
        version: "2.0-1".into(),
        description: "desc".into(),
        maintainer: None,
        num_votes: 0,
        popularity: 0.0,
        is_official: true,
        is_installed: false,
        out_of_date: None,
        score: 900,
        match_reason_zh: "官方".into(),
        match_reason_en: "Official".into(),
    };
    let official_blank = PackageReplacementCandidate {
        repo: " \u{202E}\x07 ".into(),
        ..official_dirty.clone()
    };

    for loc in UiLocale::ALL {
        let (chip, cls, is_uc) = format_candidate_repo_chip(&official_dirty, loc);
        assert_eq!(cls, "nd-badge-ok");
        assert!(is_uc);
        assert_eq!(
            chip,
            match loc {
                UiLocale::ZhCn => "官方 extra",
                UiLocale::EnUs => "Official extra",
            }
        );

        let (blank_chip, _, _) = format_candidate_repo_chip(&official_blank, loc);
        assert_eq!(
            blank_chip,
            match loc {
                UiLocale::ZhCn => "官方",
                UiLocale::EnUs => "Official",
            }
        );
        validate_single_language_copy(loc, &blank_chip)
            .unwrap_or_else(|e| panic!("blank repo chip {blank_chip:?} ({loc}) -> {e}"));
    }
}

#[test]
fn format_replacement_reason_and_confirm_copy_sanitize_without_mutating_inputs() {
    let dirty_cand = PackageReplacementCandidate {
        repo: "aur".into(),
        name: "\u{202E}new\r\npkg\x07".into(),
        version: "2.0-1".into(),
        description: "desc".into(),
        maintainer: Some(" \u{2066}alice\tdev\u{FEFF} ".into()),
        num_votes: 42,
        popularity: 1.0,
        is_official: false,
        is_installed: false,
        out_of_date: None,
        score: 400,
        match_reason_zh: "\u{202E}同源\n维护\x07".into(),
        match_reason_en: "\u{202E}Active\nfork\x07".into(),
    };
    let blank_maint = PackageReplacementCandidate {
        maintainer: Some("\u{202E}\x00\t".into()),
        ..dirty_cand.clone()
    };
    let blank_reason = PackageReplacementCandidate {
        match_reason_zh: " \u{2066}\x07 ".into(),
        match_reason_en: " \u{2066}\x07 ".into(),
        ..dirty_cand.clone()
    };

    assert_eq!(
        format_replacement_reason(&dirty_cand, UiLocale::ZhCn),
        "维护者：alice dev · 同源 维护"
    );
    assert_eq!(
        format_replacement_reason(&dirty_cand, UiLocale::EnUs),
        "Maintainer: alice dev · Active fork"
    );
    assert_eq!(
        format_replacement_reason(&blank_maint, UiLocale::EnUs),
        "Active fork"
    );
    assert_eq!(
        format_replacement_reason(&blank_reason, UiLocale::ZhCn),
        "维护者：alice dev"
    );

    let raw_old = "\u{202E}old\r\npkg\x07";
    let raw_new = "\u{2066}new\tpkg\u{FEFF}";
    for new_is_aur in [false, true] {
        for loc in UiLocale::ALL {
            let (heading, body) = format_migrate_confirm_copy(raw_old, raw_new, new_is_aur, loc);
            assert!(heading.contains("old pkg"));
            assert!(heading.contains("new pkg"));
            assert!(body.contains("old pkg"));
            assert!(body.contains("new pkg"));
            for bad in ['\u{202E}', '\u{2066}', '\u{FEFF}', '\r', '\n', '\t', '\x07'] {
                assert!(!heading.contains(bad), "heading leaked {bad:?}");
                assert!(!body.contains(bad), "body leaked {bad:?}");
            }
        }
    }
    assert_eq!(raw_old, "\u{202E}old\r\npkg\x07");
    assert_eq!(raw_new, "\u{2066}new\tpkg\u{FEFF}");
}

#[test]
fn sanitize_migration_display_text_handles_all_17_bidi_65_controls_and_18_unicode_ws() {
    const ALL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    const ALL_18_NON_CONTROL_WS: [char; 18] = [
        '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}',
        '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}',
        '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}',
    ];
    // Note: U+3000 (ideographic space) is the 19th non-control Unicode WS if including CJK space;
    // test it explicitly alongside the 18 above.
    for ch in ALL_17_BIDI {
        assert_eq!(
            sanitize_migration_display_text(&format!("a{ch}b"), 16),
            "ab",
            "Bidi U+{:04X} leaked or split tokens",
            ch as u32
        );
        assert_eq!(sanitize_migration_display_text(&ch.to_string(), 16), "");
    }

    let controls: Vec<char> = (0x00u8..=0x1Fu8)
        .map(char::from)
        .chain(std::iter::once('\x7F'))
        .chain((0x80u8..=0x9Fu8).map(char::from))
        .collect();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let wrapped = format!("a{ch}b");
        let got = sanitize_migration_display_text(&wrapped, 16);
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(
            got, expected,
            "control U+{:04X} sanitized unexpectedly",
            ch as u32
        );
        assert_eq!(sanitize_migration_display_text(&ch.to_string(), 16), "");
    }

    for ch in ALL_18_NON_CONTROL_WS
        .into_iter()
        .chain(std::iter::once('\u{3000}'))
    {
        assert!(ch.is_whitespace() && !ch.is_control());
        assert_eq!(
            sanitize_migration_display_text(&format!("a{ch}b"), 16),
            "a b",
            "Unicode WS U+{:04X} did not collapse to single ASCII space",
            ch as u32
        );
        assert_eq!(sanitize_migration_display_text(&ch.to_string(), 16), "");
    }
}

#[test]
fn filter_and_counter_edge_cases_empty_order_and_healthy_items() {
    let empty: Vec<FlaggedPackageAuditItem> = Vec::new();
    assert_eq!(count_flagged_by_status(&empty), (0, 0, 0, 0));
    for f in MigrationFilter::ALL {
        assert!(filter_flagged_items(&empty, f).is_empty());
    }

    // NOTE: `count_flagged_by_status` returns `items.len()` as element 0 rather than
    // `removed + orphaned + out_of_date`, so callers must pass pre-filtered flagged items.
    let mixed = vec![
        sample_item("rem-1", ForeignPackageHealthStatus::RemovedFromAur),
        sample_item("ok-1", ForeignPackageHealthStatus::Healthy),
        sample_item("orp-1", ForeignPackageHealthStatus::Orphaned),
        sample_item(
            "ood-1",
            ForeignPackageHealthStatus::OutOfDate { flagged_epoch: 0 },
        ),
        sample_item("rem-2", ForeignPackageHealthStatus::RemovedFromAur),
        sample_item(
            "ood-2",
            ForeignPackageHealthStatus::OutOfDate {
                flagged_epoch: u64::MAX,
            },
        ),
    ];
    assert_eq!(count_flagged_by_status(&mixed), (6, 2, 1, 2));

    let removed_names: Vec<&str> = filter_flagged_items(&mixed, MigrationFilter::RemovedFromAur)
        .into_iter()
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(removed_names, vec!["rem-1", "rem-2"]);

    let ood_names: Vec<&str> = filter_flagged_items(&mixed, MigrationFilter::OutOfDate)
        .into_iter()
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(ood_names, vec!["ood-1", "ood-2"]);
    assert_eq!(filter_flagged_items(&mixed, MigrationFilter::All).len(), 6);
}

#[test]
fn header_badge_toast_and_chip_boundary_states_are_locale_pure() {
    use crate::domains::BadgeKind;

    let clean_empty = DeprecatedPackagesAuditReport {
        total_foreign: 0,
        flagged: Vec::new(),
        healthy_count: 0,
        aur_reachable: true,
        warning: None,
    };
    let clean_max = DeprecatedPackagesAuditReport {
        total_foreign: usize::MAX,
        flagged: Vec::new(),
        healthy_count: usize::MAX,
        aur_reachable: true,
        warning: None,
    };
    let offline_with_flagged = DeprecatedPackagesAuditReport {
        total_foreign: 2,
        flagged: vec![sample_item("a", ForeignPackageHealthStatus::Orphaned)],
        healthy_count: 1,
        aur_reachable: false,
        warning: Some("dns error".into()),
    };
    let flagged_rep = DeprecatedPackagesAuditReport {
        total_foreign: 2,
        flagged: vec![sample_item("a", ForeignPackageHealthStatus::RemovedFromAur)],
        healthy_count: 1,
        aur_reachable: true,
        warning: None,
    };

    for loc in UiLocale::ALL {
        let (pending_txt, pending_kind) = format_migration_header_badge(false, None, loc);
        assert_eq!(pending_kind, BadgeKind::Neutral);
        validate_single_language_copy(loc, &pending_txt).unwrap();

        let (scan_with_rep, scan_kind) =
            format_migration_header_badge(true, Some(&flagged_rep), loc);
        assert_eq!(scan_kind, BadgeKind::Warn);
        assert!(scan_with_rep.contains('1'));
        validate_single_language_copy(loc, &scan_with_rep).unwrap();

        let (off_txt, off_kind) =
            format_migration_header_badge(true, Some(&offline_with_flagged), loc);
        assert_eq!(off_kind, BadgeKind::Warn);
        validate_single_language_copy(loc, &off_txt).unwrap();

        let (ok_txt, ok_kind) = format_migration_header_badge(true, Some(&clean_empty), loc);
        assert_eq!(ok_kind, BadgeKind::Ok);
        validate_single_language_copy(loc, &ok_txt).unwrap();

        for rep in [&clean_empty, &clean_max, &offline_with_flagged, &flagged_rep] {
            let toast = format_scan_toast(rep, loc);
            validate_single_language_copy(loc, &toast).unwrap();
        }
        assert!(format_scan_toast(&clean_max, loc).contains(&usize::MAX.to_string()));
        assert!(
            format_scan_toast(&offline_with_flagged, loc)
                .to_ascii_lowercase()
                .contains("aur")
        );

        for count in [0_usize, usize::MAX] {
            for f in MigrationFilter::ALL {
                let lbl = format_filter_pill_label(f, count, loc);
                assert!(lbl.ends_with(&format!("({count})")));
                validate_single_language_copy(loc, &lbl).unwrap();
            }
        }
    }

    for votes in [0_u64, u64::MAX] {
        let cand = PackageReplacementCandidate {
            repo: "aur".into(),
            name: "pkg".into(),
            version: "1.0-1".into(),
            description: String::new(),
            maintainer: None,
            num_votes: votes,
            popularity: 0.0,
            is_official: false,
            is_installed: false,
            out_of_date: None,
            score: 0,
            match_reason_zh: String::new(),
            match_reason_en: String::new(),
        };
        for loc in UiLocale::ALL {
            let (chip, cls, is_uc) = format_candidate_repo_chip(&cand, loc);
            assert_eq!(cls, "nd-badge-accent");
            assert!(!is_uc);
            assert!(chip.contains(&votes.to_string()));
            validate_single_language_copy(loc, &chip).unwrap();
        }
    }
}

#[test]
fn formatters_bound_oversized_inputs_and_preserve_empty_and_locale_isolation() {
    use super::helpers::{
        MAX_MAINTAINER_CHARS, MAX_MATCH_REASON_CHARS, MAX_PKG_NAME_CHARS, MAX_PKG_VERSION_CHARS,
        MAX_REPO_NAME_CHARS,
    };

    assert_eq!(format_candidate_version_line(" 2.42.0-1\u{202E}\x07 "), "2.42.0-1");
    assert_eq!(format_package_version_meta("", None), "");
    assert_eq!(format_package_version_meta("", Some("")), "");
    assert_eq!(
        format_package_version_meta(" 1.0-1 ", Some("\u{200B}1.0-1\u{2060}")),
        "1.0-1"
    );

    let long_ver = "9".repeat(MAX_PKG_VERSION_CHARS + 20);
    let long_meta = format_package_version_meta(&long_ver, Some("2.0-1"));
    let (lhs, rhs) = long_meta.split_once(" -> ").expect("expected arrow");
    assert_eq!(lhs.chars().count(), MAX_PKG_VERSION_CHARS);
    assert!(lhs.ends_with('…'));
    assert_eq!(rhs, "2.0-1");

    let empty_cand = PackageReplacementCandidate {
        repo: "x".repeat(MAX_REPO_NAME_CHARS + 10),
        name: "n".repeat(MAX_PKG_NAME_CHARS + 10),
        version: "1".into(),
        description: String::new(),
        maintainer: None,
        num_votes: 1,
        popularity: 0.0,
        is_official: true,
        is_installed: false,
        out_of_date: None,
        score: 0,
        match_reason_zh: String::new(),
        match_reason_en: String::new(),
    };
    assert_eq!(format_replacement_reason(&empty_cand, UiLocale::ZhCn), "");
    assert_eq!(format_replacement_reason(&empty_cand, UiLocale::EnUs), "");
    let (repo_chip, _, _) = format_candidate_repo_chip(&empty_cand, UiLocale::EnUs);
    let repo_part = repo_chip.strip_prefix("Official ").expect("official prefix");
    assert_eq!(repo_part.chars().count(), MAX_REPO_NAME_CHARS);
    assert!(repo_part.ends_with('…'));

    let long_cand = PackageReplacementCandidate {
        maintainer: Some("m".repeat(MAX_MAINTAINER_CHARS + 15)),
        match_reason_zh: "中".repeat(MAX_MATCH_REASON_CHARS + 15),
        match_reason_en: "e".repeat(MAX_MATCH_REASON_CHARS + 15),
        ..empty_cand
    };
    let reason_zh = format_replacement_reason(&long_cand, UiLocale::ZhCn);
    let reason_en = format_replacement_reason(&long_cand, UiLocale::EnUs);
    let (m_zh, r_zh) = reason_zh.split_once(" · ").unwrap();
    assert_eq!(
        m_zh.strip_prefix("维护者：").unwrap().chars().count(),
        MAX_MAINTAINER_CHARS
    );
    assert_eq!(r_zh.chars().count(), MAX_MATCH_REASON_CHARS);
    assert!(r_zh.ends_with('…'));
    let (m_en, r_en) = reason_en.split_once(" · ").unwrap();
    assert_eq!(
        m_en.strip_prefix("Maintainer: ").unwrap().chars().count(),
        MAX_MAINTAINER_CHARS
    );
    assert_eq!(r_en.chars().count(), MAX_MATCH_REASON_CHARS);
    assert!(r_en.ends_with('…'));
    assert!(!reason_zh.contains('e'));
    assert!(!reason_en.contains('中'));

    let long_old = "a".repeat(MAX_PKG_NAME_CHARS + 10);
    let long_new = "b".repeat(MAX_PKG_NAME_CHARS + 10);
    for new_is_aur in [false, true] {
        let (heading_en, body_en) =
            format_migrate_confirm_copy(&long_old, &long_new, new_is_aur, UiLocale::EnUs);
        assert!(body_en.contains("separately"));
        assert!(heading_en.contains('…'));
        assert!(body_en.contains("review removal"));
        let (heading_zh, body_zh) =
            format_migrate_confirm_copy("旧包", "新包", new_is_aur, UiLocale::ZhCn);
        validate_single_language_copy(UiLocale::ZhCn, &heading_zh).unwrap();
        validate_single_language_copy(UiLocale::ZhCn, &body_zh).unwrap();
    }
}
