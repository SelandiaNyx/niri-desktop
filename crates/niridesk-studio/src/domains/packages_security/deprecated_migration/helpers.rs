//! Pure filtering, counting, and locale-pure badge/chip/toast formatting helpers for
//! `"pkg-deprecated-migration"`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DeprecatedPackagesAuditReport, FlaggedPackageAuditItem, ForeignPackageHealthStatus,
    PackageReplacementCandidate,
};

use crate::domains::BadgeKind;

pub(super) const MAX_PKG_NAME_CHARS: usize = 128;
pub(super) const MAX_PKG_VERSION_CHARS: usize = 96;
pub(super) const MAX_PKG_DESC_CHARS: usize = 240;
pub(super) const MAX_REPO_NAME_CHARS: usize = 64;
pub(super) const MAX_MAINTAINER_CHARS: usize = 96;
pub(super) const MAX_MATCH_REASON_CHARS: usize = 180;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_migration_display_text;

/// Format sanitized installed and optional upstream AUR version strings for comparison display.
pub(super) fn format_package_version_meta(installed: &str, aur: Option<&str>) -> String {
    let inst_clean = sanitize_migration_display_text(installed, MAX_PKG_VERSION_CHARS);
    let aur_clean = aur
        .map(|v| sanitize_migration_display_text(v, MAX_PKG_VERSION_CHARS))
        .filter(|v| !v.is_empty());
    match aur_clean {
        Some(aur_v) if aur_v != inst_clean && !inst_clean.is_empty() => {
            format!("{inst_clean} -> {aur_v}")
        }
        Some(aur_v) if inst_clean.is_empty() => aur_v,
        _ => inst_clean,
    }
}

/// Sanitize a replacement candidate's version string for display beneath its name/selector.
pub(super) fn format_candidate_version_line(version: &str) -> String {
    sanitize_migration_display_text(version, MAX_PKG_VERSION_CHARS)
}

/// Return locale-pure empty-replacement copy tailored to whether a package is merely `OutOfDate`.
pub(super) fn format_no_replacement_copy(
    status: &ForeignPackageHealthStatus,
    loc: UiLocale,
) -> (&'static str, &'static str) {
    match status {
        ForeignPackageHealthStatus::OutOfDate { .. } => (
            tr(
                loc,
                "当前已是较新版本，暂无更优替代",
                "No newer replacement available",
            ),
            tr(
                loc,
                "维护者更新后通过系统更新即可升级，无需迁移",
                "Upgrade normally once the maintainer updates; no migration needed",
            ),
        ),
        _ => (
            tr(loc, "暂无自动推荐替代包", "No automatic replacement found"),
            tr(
                loc,
                "可保留现状或安全卸载此孤立外部包",
                "Keep as-is or safely remove if unused",
            ),
        ),
    }
}

/// Format a replacement candidate's sanitized maintainer and match reason line.
pub(super) fn format_replacement_reason(
    cand: &PackageReplacementCandidate,
    loc: UiLocale,
) -> String {
    let raw_reason = if loc.is_zh() {
        &cand.match_reason_zh
    } else {
        &cand.match_reason_en
    };
    let reason = sanitize_migration_display_text(raw_reason, MAX_MATCH_REASON_CHARS);
    let maintainer = cand
        .maintainer
        .as_deref()
        .map(|m| sanitize_migration_display_text(m, MAX_MAINTAINER_CHARS))
        .filter(|m| !m.is_empty());
    match (maintainer, reason.is_empty()) {
        (Some(m), false) => match loc {
            UiLocale::ZhCn => format!("维护者：{m} · {reason}"),
            UiLocale::EnUs => format!("Maintainer: {m} · {reason}"),
        },
        (Some(m), true) => match loc {
            UiLocale::ZhCn => format!("维护者：{m}"),
            UiLocale::EnUs => format!("Maintainer: {m}"),
        },
        (None, _) => reason,
    }
}

/// Describe the two independent migration steps with sanitized, display-only names.
pub(super) fn format_migrate_confirm_copy(
    old_pkg: &str,
    new_pkg: &str,
    new_is_aur: bool,
    loc: UiLocale,
) -> (String, String) {
    let safe_old = sanitize_migration_display_text(old_pkg, MAX_PKG_NAME_CHARS);
    let safe_new = sanitize_migration_display_text(new_pkg, MAX_PKG_NAME_CHARS);
    let heading = match loc {
        UiLocale::ZhCn => format!("从 {safe_old} 迁移到 {safe_new}"),
        UiLocale::EnUs => format!("Migrate {safe_old} to {safe_new}"),
    };
    let body = match (new_is_aur, loc) {
        (false, UiLocale::ZhCn) => format!("安装 {safe_new} 后，可单独核对并卸载旧包 {safe_old}。"),
        (true, UiLocale::ZhCn) => format!("审阅构建脚本并安装 {safe_new} 后，可单独核对并卸载旧包 {safe_old}。"),
        (false, UiLocale::EnUs) => format!("Install {safe_new}, then review removal of {safe_old} separately."),
        (true, UiLocale::EnUs) => format!("Review the build script and install {safe_new}, then review removal of {safe_old} separately."),
    };
    (heading, body)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MigrationFilter {
    All,
    RemovedFromAur,
    Orphaned,
    OutOfDate,
}

impl MigrationFilter {
    pub(super) const ALL: [Self; 4] = [
        Self::All,
        Self::RemovedFromAur,
        Self::Orphaned,
        Self::OutOfDate,
    ];
}

pub(super) fn count_flagged_by_status(
    items: &[FlaggedPackageAuditItem],
) -> (usize, usize, usize, usize) {
    let mut removed = 0_usize;
    let mut orphaned = 0_usize;
    let mut out_of_date = 0_usize;
    for item in items {
        match item.status {
            ForeignPackageHealthStatus::RemovedFromAur => removed += 1,
            ForeignPackageHealthStatus::Orphaned => orphaned += 1,
            ForeignPackageHealthStatus::OutOfDate { .. } => out_of_date += 1,
            ForeignPackageHealthStatus::Healthy => {}
        }
    }
    (items.len(), removed, orphaned, out_of_date)
}

pub(super) fn filter_flagged_items(
    items: &[FlaggedPackageAuditItem],
    filter: MigrationFilter,
) -> Vec<&FlaggedPackageAuditItem> {
    items
        .iter()
        .filter(|item| match filter {
            MigrationFilter::All => true,
            MigrationFilter::RemovedFromAur => {
                matches!(item.status, ForeignPackageHealthStatus::RemovedFromAur)
            }
            MigrationFilter::Orphaned => matches!(item.status, ForeignPackageHealthStatus::Orphaned),
            MigrationFilter::OutOfDate => {
                matches!(item.status, ForeignPackageHealthStatus::OutOfDate { .. })
            }
        })
        .collect()
}

pub(super) fn format_migration_header_badge(
    scanning: bool,
    report: Option<&DeprecatedPackagesAuditReport>,
    loc: UiLocale,
) -> (String, BadgeKind) {
    if scanning && report.is_none() {
        return (
            tr(loc, "巡检中…", "Scanning…").to_string(),
            BadgeKind::Neutral,
        );
    }
    let Some(rep) = report else {
        return (
            tr(loc, "待巡检", "Pending").to_string(),
            BadgeKind::Neutral,
        );
    };
    if !rep.aur_reachable {
        return (
            tr(loc, "离线", "Offline").to_string(),
            BadgeKind::Warn,
        );
    }
    if rep.healthy_count.saturating_add(rep.flagged.len()) < rep.total_foreign {
        return (tr(loc, "核验不完整", "Incomplete").to_string(), BadgeKind::Warn);
    }
    if rep.flagged.is_empty() {
        return (
            tr(loc, "全部正常", "All Clean").to_string(),
            BadgeKind::Ok,
        );
    }
    let txt = match loc {
        UiLocale::ZhCn => format!("发现 {} 项", rep.flagged.len()),
        UiLocale::EnUs => format!("{} Flagged", rep.flagged.len()),
    };
    (txt, BadgeKind::Warn)
}

pub(super) fn format_filter_pill_label(
    filter: MigrationFilter,
    count: usize,
    loc: UiLocale,
) -> String {
    let base = match filter {
        MigrationFilter::All => tr(loc, "全部", "All"),
        MigrationFilter::RemovedFromAur => tr(loc, "已从 AUR 移除", "Dropped from AUR"),
        MigrationFilter::Orphaned => tr(loc, "无维护者", "Orphaned"),
        MigrationFilter::OutOfDate => tr(loc, "已标记过时", "Out-of-Date"),
    };
    format!("{base} ({count})")
}

pub(super) fn format_severity_pill(
    status: &ForeignPackageHealthStatus,
    loc: UiLocale,
) -> (&'static str, &'static str) {
    match status {
        ForeignPackageHealthStatus::RemovedFromAur => (
            tr(loc, "已从 AUR 移除", "Dropped from AUR"),
            "nd-badge-err-card",
        ),
        ForeignPackageHealthStatus::Orphaned => (
            tr(loc, "无维护者", "Orphaned"),
            "nd-badge-warn-card",
        ),
        ForeignPackageHealthStatus::OutOfDate { .. } => (
            tr(loc, "已标记过时", "Out-of-Date"),
            "nd-badge-accent",
        ),
        ForeignPackageHealthStatus::Healthy => (tr(loc, "正常", "Healthy"), "nd-badge-ok"),
    }
}

pub(super) fn format_candidate_repo_chip(
    cand: &PackageReplacementCandidate,
    loc: UiLocale,
) -> (String, &'static str, bool) {
    if cand.is_official {
        let repo = sanitize_migration_display_text(&cand.repo, MAX_REPO_NAME_CHARS);
        let txt = if repo.is_empty() {
            tr(loc, "官方", "Official").to_string()
        } else {
            match loc {
                UiLocale::ZhCn => format!("官方 {repo}"),
                UiLocale::EnUs => format!("Official {repo}"),
            }
        };
        (txt, "nd-badge-ok", true)
    } else {
        let txt = match loc {
            UiLocale::ZhCn => format!("AUR · {} 票", cand.num_votes),
            UiLocale::EnUs => format!("AUR · {} Votes", cand.num_votes),
        };
        (txt, "nd-badge-accent", false)
    }
}

pub(super) fn format_scan_toast(rep: &DeprecatedPackagesAuditReport, loc: UiLocale) -> String {
    if !rep.aur_reachable {
        return tr(
            loc,
            "无法连接 AUR 服务端，请检查网络后重试。",
            "AUR RPC unreachable; check network connectivity and retry.",
        )
        .to_string();
    }
    if rep.healthy_count.saturating_add(rep.flagged.len()) < rep.total_foreign {
        return tr(loc, "部分软件包未能核验，请稍后重试。", "Some packages could not be checked. Try again later.").to_owned();
    }
    if rep.flagged.is_empty() {
        return match loc {
            UiLocale::ZhCn => format!("巡检完成：{} 个外部包状态全部正常。", rep.total_foreign),
            UiLocale::EnUs => {
                format!("Scan complete: all {} foreign packages are healthy.", rep.total_foreign)
            }
        };
    }
    match loc {
        UiLocale::ZhCn => format!("巡检完成：发现 {} 个需关注外部包。", rep.flagged.len()),
        UiLocale::EnUs => format!("Scan complete: {} flagged foreign packages found.", rep.flagged.len()),
    }
}
