//! Pure view-models, evaluators, summary aggregation, and badge/tier copy helpers for
//! the Home `"home-onboarding"` beginner readiness strip.

use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    ArchMirrorlistDocument, AurEnvironmentStatus, BootstrapProfileTier,
    DeprecatedPackagesAuditReport, Fcitx5FullState, TerminalStudioState,
};

use crate::domains::BadgeKind;
use crate::domains::sanitize::sanitize_single_line;

/// Stable identifier for each of the 5 beginner readiness checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnboardingCheckId {
    AurHelper,
    Mirrorlist,
    InputMethod,
    Terminal,
    DeprecatedPackages,
}

/// Evaluation state for a single readiness check row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingCheckStatus {
    Checking,
    Ready,
    NeedsSetup,
    Offline,
}

/// Pure view-model for one readiness check row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingCheckItem {
    pub id: OnboardingCheckId,
    pub status: OnboardingCheckStatus,
    pub title: &'static str,
    pub detail: String,
    pub detail_is_user_content: bool,
    pub action_label: &'static str,
    pub target: (StudioTab, &'static str),
}

/// Aggregated header summary derived from all 5 [`OnboardingCheckItem`]s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingSummary {
    pub ready_count: usize,
    pub total_count: usize,
    pub checking_count: usize,
    pub needs_setup_count: usize,
    pub offline_count: usize,
    pub all_ready: bool,
    pub badge_kind: BadgeKind,
    pub badge_text: String,
    pub summary_text: String,
}

/// Evaluate Check #1: AUR helper (`paru` or `yay` installed).
pub fn evaluate_aur_helper_check(
    status: &AurEnvironmentStatus,
    loc: UiLocale,
) -> OnboardingCheckItem {
    let title = tr(loc, "AUR 助手", "AUR Helper");
    let target = (StudioTab::PackagesSecurity, "pkg-aur-onboarding");
    let installed_active = status
        .active_helper
        .as_deref()
        .map(str::trim)
        .filter(|h| match *h {
            "paru" => status.paru_installed,
            "yay" => status.yay_installed,
            _ => false,
        });
    let helper = installed_active.or(if status.paru_installed {
        Some("paru")
    } else if status.yay_installed {
        Some("yay")
    } else {
        None
    });
    if let Some(bin) = helper {
        OnboardingCheckItem {
            id: OnboardingCheckId::AurHelper,
            status: OnboardingCheckStatus::Ready,
            title,
            detail: match loc {
                UiLocale::ZhCn => format!("已安装 {bin}"),
                UiLocale::EnUs => format!("{bin} installed"),
            },
            detail_is_user_content: true,
            action_label: tr(loc, "前往设置", "Manage"),
            target,
        }
    } else {
        OnboardingCheckItem {
            id: OnboardingCheckId::AurHelper,
            status: OnboardingCheckStatus::NeedsSetup,
            title,
            detail: tr(loc, "未安装 paru / yay（可选）", "Optional · no paru or yay").to_string(),
            detail_is_user_content: false,
            action_label: tr(loc, "查看选项", "View Options"),
            target,
        }
    }
}

/// Ready means a trusted configuration directly references active HTTPS rows.
/// No connection or package lookup occurs in this onboarding check.
pub fn evaluate_mirrorlist_check(
    doc: &ArchMirrorlistDocument,
    loc: UiLocale,
) -> OnboardingCheckItem {
    let title = tr(loc, "软件源镜像", "Mirrorlist");
    let target = (StudioTab::PackagesSecurity, "pkg-mirrorlist");
    let https_count = if doc.issue.is_none() && !doc.repositories.is_empty() {
        doc.entries
            .iter()
            .filter(|e| {
                if !e.enabled {
                    return false;
                }
                let trimmed = e.url.trim();
                let Some(rest) = trimmed
                    .get(..8)
                    .filter(|p| p.eq_ignore_ascii_case("https://"))
                    .and_then(|_| trimmed.get(8..))
                else {
                    return false;
                };
                // Require a non-empty host before any path/query/fragment delimiter.
                let host = rest.split(['/', '?', '#']).next().unwrap_or("");
                !host.trim().is_empty()
            })
            .count()
    } else {
        0
    };

    if https_count >= 1 {
        OnboardingCheckItem {
            id: OnboardingCheckId::Mirrorlist,
            status: OnboardingCheckStatus::Ready,
            title,
            detail: match loc {
                UiLocale::ZhCn => format!("已启用 {https_count} 个 HTTPS 镜像源"),
                UiLocale::EnUs => format!("{https_count} active HTTPS mirror(s)"),
            },
            detail_is_user_content: false,
            action_label: tr(loc, "选择镜像", "Configure"),
            target,
        }
    } else {
        OnboardingCheckItem {
            id: OnboardingCheckId::Mirrorlist,
            status: OnboardingCheckStatus::NeedsSetup,
            title,
            detail: tr(loc, "未能确认软件仓库直接使用已启用的加密镜像。", "Could not verify a repository with an active HTTPS mirror.").to_string(),
            detail_is_user_content: false,
            action_label: tr(loc, "选择镜像", "Configure"),
            target,
        }
    }
}

/// Evaluate Check #3: Fcitx5 installed + profile has `>= 1` IM + daemon running.
pub fn evaluate_fcitx5_check(state: &Fcitx5FullState, loc: UiLocale) -> OnboardingCheckItem {
    let title = tr(loc, "中文输入法", "Input Method");
    let target = (StudioTab::DisplayInput, "input-fcitx5");
    let installed = state.diagnostics.binary_installed;
    let has_im = state
        .diagnostics
        .profile
        .configured_ims
        .iter()
        .any(|im| !im.trim().is_empty());
    let running = state.diagnostics.running_pid.is_some();

    if installed && has_im && running {
        OnboardingCheckItem {
            id: OnboardingCheckId::InputMethod,
            status: OnboardingCheckStatus::Ready,
            title,
            detail: tr(
                loc,
                "Fcitx5 已安装、已配置方案且运行中",
                "Fcitx5 installed, configured, and running",
            )
            .to_string(),
            detail_is_user_content: false,
            action_label: tr(loc, "去配好", "Configure"),
            target,
        }
    } else {
        let detail = if !installed {
            tr(loc, "未安装或未配置 Fcitx5", "Fcitx5 not installed")
        } else if !has_im {
            tr(loc, "Fcitx5 尚未添加输入法方案", "Fcitx5 not configured")
        } else {
            tr(loc, "Fcitx5 后台服务未运行", "Fcitx5 daemon not running")
        };
        OnboardingCheckItem {
            id: OnboardingCheckId::InputMethod,
            status: OnboardingCheckStatus::NeedsSetup,
            title,
            detail: detail.to_string(),
            detail_is_user_content: false,
            action_label: tr(loc, "去配好", "Configure"),
            target,
        }
    }
}

/// Evaluate Check #4: at least one supported terminal installed AND default target resolves cleanly.
pub fn evaluate_terminal_check(state: &TerminalStudioState, loc: UiLocale) -> OnboardingCheckItem {
    let title = tr(loc, "默认终端", "Terminal");
    let target = (StudioTab::Appearance, "appearance-terminal");
    let active_installed = state.active_default.and_then(|def| {
        state
            .terminals
            .iter()
            .find(|t| t.kind == def && t.installed)
    });

    if let Some(info) = active_installed {
        let safe_name = sanitize_single_line(&info.display_name, 64);
        let display = if safe_name.is_empty() {
            info.kind.binary_name()
        } else {
            safe_name.as_str()
        };
        OnboardingCheckItem {
            id: OnboardingCheckId::Terminal,
            status: OnboardingCheckStatus::Ready,
            title,
            detail: match loc {
                UiLocale::ZhCn => format!("默认终端：{display}"),
                UiLocale::EnUs => format!("Default: {display}"),
            },
            detail_is_user_content: true,
            action_label: tr(loc, "选择终端", "Choose"),
            target,
        }
    } else {
        OnboardingCheckItem {
            id: OnboardingCheckId::Terminal,
            status: OnboardingCheckStatus::NeedsSetup,
            title,
            detail: tr(loc, "未设置或缺失默认终端", "Default terminal missing").to_string(),
            detail_is_user_content: false,
            action_label: tr(loc, "选择终端", "Choose"),
            target,
        }
    }
}

/// Evaluate Check #5: foreign / deprecated AUR packages with graceful offline degradation.
pub fn evaluate_deprecated_packages_check(
    report: &DeprecatedPackagesAuditReport,
    loc: UiLocale,
) -> OnboardingCheckItem {
    let title = tr(loc, "过期软件包", "Deprecated Packages");
    let target = (StudioTab::PackagesSecurity, "pkg-deprecated-migration");

    if !report.aur_reachable {
        let detail = if report.total_foreign > 0 {
            match loc {
                UiLocale::ZhCn => {
                    format!("本机有 {} 个外部包，可选择在线核验", report.total_foreign)
                }
                UiLocale::EnUs => {
                    format!("{} local foreign packages, online review optional", report.total_foreign)
                }
            }
        } else {
            tr(loc, "未核验", "Unchecked").to_string()
        };
        return OnboardingCheckItem {
            id: OnboardingCheckId::DeprecatedPackages,
            status: OnboardingCheckStatus::Offline,
            title,
            detail,
            detail_is_user_content: false,
            action_label: tr(loc, "选择核验", "Review"),
            target,
        };
    }

    if report.flagged.is_empty() {
        let detail = if report.total_foreign == 0 {
            tr(loc, "未安装外部软件包", "No foreign packages installed").to_string()
        } else {
            match loc {
                UiLocale::ZhCn => format!("已核验 {} 个外部包，全部正常", report.total_foreign),
                UiLocale::EnUs => {
                    format!("{} foreign package(s) verified clean", report.total_foreign)
                }
            }
        };
        OnboardingCheckItem {
            id: OnboardingCheckId::DeprecatedPackages,
            status: OnboardingCheckStatus::Ready,
            title,
            detail,
            detail_is_user_content: false,
            action_label: tr(loc, "迁移处理", "Migrate"),
            target,
        }
    } else {
        let n = report.flagged.len();
        OnboardingCheckItem {
            id: OnboardingCheckId::DeprecatedPackages,
            status: OnboardingCheckStatus::NeedsSetup,
            title,
            detail: match loc {
                UiLocale::ZhCn => format!("发现 {n} 个过期或移出 AUR 的包"),
                UiLocale::EnUs => format!("{n} flagged foreign package(s)"),
            },
            detail_is_user_content: false,
            action_label: tr(loc, "迁移处理", "Migrate"),
            target,
        }
    }
}

/// Placeholder item shown for Check #5 while reading the local package database.
pub fn checking_deprecated_packages_item(loc: UiLocale) -> OnboardingCheckItem {
    OnboardingCheckItem {
        id: OnboardingCheckId::DeprecatedPackages,
        status: OnboardingCheckStatus::Checking,
        title: tr(loc, "过期软件包", "Deprecated Packages"),
        detail: tr(loc, "正在检测外部软件包…", "Checking foreign packages…").to_string(),
        detail_is_user_content: false,
        action_label: tr(loc, "迁移处理", "Migrate"),
        target: (StudioTab::PackagesSecurity, "pkg-deprecated-migration"),
    }
}

/// Compute header badge, summary text, and collapse decision from the 5 readiness items.
pub fn summarize_onboarding(items: &[OnboardingCheckItem], loc: UiLocale) -> OnboardingSummary {
    let total_count = items.len();
    let ready_count = items
        .iter()
        .filter(|i| i.status == OnboardingCheckStatus::Ready)
        .count();
    let checking_count = items
        .iter()
        .filter(|i| i.status == OnboardingCheckStatus::Checking)
        .count();
    let needs_setup_count = items
        .iter()
        .filter(|i| i.status == OnboardingCheckStatus::NeedsSetup)
        .count();
    let offline_count = items
        .iter()
        .filter(|i| i.status == OnboardingCheckStatus::Offline)
        .count();

    let all_ready = total_count > 0 && ready_count == total_count;

    if all_ready {
        return OnboardingSummary {
            ready_count,
            total_count,
            checking_count,
            needs_setup_count,
            offline_count,
            all_ready: true,
            badge_kind: BadgeKind::Ok,
            badge_text: match loc {
                UiLocale::ZhCn => format!("全部就绪 · {ready_count}/{total_count}"),
                UiLocale::EnUs => format!("All Ready · {ready_count}/{total_count}"),
            },
            summary_text: tr(
                loc,
                "AUR、镜像源、输入法、终端与软件包检查全部通过",
                "AUR, mirrorlist, IME, terminal, and package checks passed",
            )
            .to_string(),
        };
    }

    if total_count == 0 || (checking_count == total_count) {
        return OnboardingSummary {
            ready_count,
            total_count,
            checking_count,
            needs_setup_count,
            offline_count,
            all_ready: false,
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "检查中", "Checking").to_string(),
            summary_text: tr(loc, "正在检测新手就绪项…", "Checking readiness…").to_string(),
        };
    }

    if needs_setup_count == 0 && offline_count > 0 && checking_count == 0 {
        return OnboardingSummary {
            ready_count,
            total_count,
            checking_count,
            needs_setup_count,
            offline_count,
            all_ready: false,
            badge_kind: BadgeKind::Neutral,
            badge_text: match loc {
                UiLocale::ZhCn => format!("已就绪 {ready_count}/{total_count}"),
                UiLocale::EnUs => format!("Ready {ready_count}/{total_count}"),
            },
            summary_text: tr(
                loc,
                "本地核心项已就绪，外部软件包可按需在线核验",
                "Local checks ready. Review foreign packages online if needed.",
            )
            .to_string(),
        };
    }

    let badge_kind = if needs_setup_count > 0 {
        BadgeKind::Warn
    } else {
        BadgeKind::Neutral
    };
    let badge_text = if needs_setup_count > 0 {
        match loc {
            UiLocale::ZhCn => format!("待配置 · {ready_count}/{total_count}"),
            UiLocale::EnUs => format!("Needs Setup · {ready_count}/{total_count}"),
        }
    } else {
        tr(loc, "检查中", "Checking").to_string()
    };
    let summary_text = if needs_setup_count > 0 {
        match loc {
            UiLocale::ZhCn => {
                format!("检测到 {needs_setup_count} 项初始配置尚未完成，点击右侧按钮直达设置")
            }
            UiLocale::EnUs => {
                format!("{needs_setup_count} setup item(s) need attention. Jump directly below.")
            }
        }
    } else {
        tr(loc, "正在完成外部软件包核验…", "Finishing foreign package check…").to_string()
    };

    OnboardingSummary {
        ready_count,
        total_count,
        checking_count,
        needs_setup_count,
        offline_count,
        all_ready: false,
        badge_kind,
        badge_text,
        summary_text,
    }
}

pub(super) fn status_badge_copy(status: OnboardingCheckStatus, loc: UiLocale) -> (BadgeKind, &'static str) {
    match status {
        OnboardingCheckStatus::Checking => (BadgeKind::Neutral, tr(loc, "检查中", "Checking")),
        OnboardingCheckStatus::Ready => (BadgeKind::Ok, tr(loc, "已就绪", "Ready")),
        OnboardingCheckStatus::NeedsSetup => (BadgeKind::Warn, tr(loc, "待配置", "Needs Setup")),
        OnboardingCheckStatus::Offline => (BadgeKind::Neutral, tr(loc, "未核验", "Unchecked")),
    }
}

/// Format the optional bootstrap deployment tier suffix for the onboarding summary strip.
pub fn format_bootstrap_tier_suffix(tier: BootstrapProfileTier, loc: UiLocale) -> &'static str {
    match (tier, loc) {
        (BootstrapProfileTier::Lite, UiLocale::ZhCn) => " · 轻量完备档",
        (BootstrapProfileTier::Standard, UiLocale::ZhCn) => " · 标准主力档",
        (BootstrapProfileTier::Full, UiLocale::ZhCn) => " · 全量旗舰档",
        (BootstrapProfileTier::Lite, UiLocale::EnUs) => " · Lite Tier",
        (BootstrapProfileTier::Standard, UiLocale::EnUs) => " · Standard Tier",
        (BootstrapProfileTier::Full, UiLocale::EnUs) => " · Full Tier",
    }
}
