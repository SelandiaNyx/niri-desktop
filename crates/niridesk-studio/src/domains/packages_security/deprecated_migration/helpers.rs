//! Pure filtering, counting, and locale-pure badge/chip/toast formatting helpers for
//! `"pkg-deprecated-migration"`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DeprecatedPackagesAuditReport, FlaggedPackageAuditItem, ForeignPackageHealthStatus,
    PackageReplacementCandidate,
};

use crate::domains::BadgeKind;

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
        let txt = match loc {
            UiLocale::ZhCn => format!("官方 {}", cand.repo),
            UiLocale::EnUs => format!("Official {}", cand.repo),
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
