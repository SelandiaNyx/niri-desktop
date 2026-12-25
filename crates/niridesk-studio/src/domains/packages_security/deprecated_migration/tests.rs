//! Unit tests for `"pkg-deprecated-migration"` filtering, counters, and single-language copy.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DeprecatedPackagesAuditReport, FlaggedPackageAuditItem, ForeignPackageHealthStatus,
    PackageReplacementCandidate,
};

use super::helpers::{
    MigrationFilter, count_flagged_by_status, filter_flagged_items, format_candidate_repo_chip,
    format_filter_pill_label, format_migration_header_badge, format_scan_toast,
    format_severity_pill,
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
