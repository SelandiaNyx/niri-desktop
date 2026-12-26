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
pub(super) const MAX_ERROR_TOAST_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi/invisible format controls and BOM that can reorder or hide glyphs.
const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted AUR/pacman metadata strictly for UI display.
///
/// Collapses whitespace (including `\r`, `\n`, `\t`, NBSP) into a single ASCII `' '` *before*
/// filtering `char::is_control()` so line breaks separate tokens instead of fusing them, strips
/// Unicode Bidi format controls and BOM, trims edges, and performs scalar-safe truncation
/// reserving one slot for `'…'` when visible text exceeds `max_chars`.
///
/// **Never** pass the returned string to `pacman`, `paru`/`yay`, or AUR URL builders.
pub(super) fn sanitize_migration_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut count = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace BEFORE char::is_control() so CR/LF/TAB separate adjacent tokens.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }

    if truncated {
        // Reserve one scalar slot for the trailing ellipsis so output never exceeds `max_chars`.
        while count >= max_chars && out.pop().is_some() {
            count -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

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

/// Format the destructive-confirmation heading and body using sanitized display package names.
pub(super) fn format_migrate_confirm_copy(
    old_pkg: &str,
    new_pkg: &str,
    new_is_aur: bool,
    loc: UiLocale,
) -> (String, String) {
    let safe_old = sanitize_migration_display_text(old_pkg, MAX_PKG_NAME_CHARS);
    let safe_new = sanitize_migration_display_text(new_pkg, MAX_PKG_NAME_CHARS);
    let heading = match loc {
        UiLocale::ZhCn => format!("在终端迁移 {safe_old} 到 {safe_new}？"),
        UiLocale::EnUs => format!("Migrate {safe_old} to {safe_new} in terminal?"),
    };
    let body = match (new_is_aur, loc) {
        (false, UiLocale::ZhCn) => format!(
            "将打开外部终端先从官方仓库同步安装 {safe_new}，安装成功后再以安全模式卸载旧包 {safe_old}（绝不级联删除其他软件）。是否继续？"
        ),
        (true, UiLocale::ZhCn) => format!(
            "将打开外部终端通过 AUR 助手构建安装 {safe_new}，安装成功后再以安全模式卸载旧包 {safe_old}（绝不级联删除其他软件）。是否继续？"
        ),
        (false, UiLocale::EnUs) => format!(
            "Opens an interactive terminal to install {safe_new} via pacman -Syu --needed and then safely remove {safe_old} via pacman -Rn (never -Rns)."
        ),
        (true, UiLocale::EnUs) => format!(
            "Opens an interactive terminal to build {safe_new} from AUR and then safely remove {safe_old} via pacman -Rn (never -Rns)."
        ),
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
