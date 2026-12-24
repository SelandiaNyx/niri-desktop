//! Home Submodule — Beginner Readiness Strip (`"home-onboarding"`).
//!
//! - **Owns**:
//!   - `"home-onboarding"` readiness card inserted between the Home welcome header and
//!     `"home-overview"`, surfacing 5 first-boot setup checks:
//!     1. AUR Helper (`probe_aur_environment`) -> `(PackagesSecurity, "pkg-aur-onboarding")`
//!     2. Mirrorlist (`probe_pacman_mirrorlist`: `>= 1` enabled HTTPS mirror) -> `(PackagesSecurity, "pkg-mirrorlist")`
//!     3. Input Method (`probe_fcitx5_full_state`: installed + profile IM + daemon running) -> `(DisplayInput, "input-fcitx5")`
//!     4. Terminal (`probe_terminal_studio_state`: installed terminal & valid default) -> `(Appearance, "appearance-terminal")`
//!     5. Foreign / Deprecated Packages (`audit_foreign_packages_and_replacements` with bounded
//!        timeout + offline degradation, or local `pacman -Qm` in `read_only_mode`) -> `(PackagesSecurity, "pkg-deprecated-migration")`
//!   - `gtk4::Revealer` auto-collapse: collapses smoothly to a single 1-line green strip
//!     (`"全部就绪 · 5/5"` / `"All Ready · 5/5"`) when all 5 pass, and expands automatically when
//!     `< 5/5` (keeping a manual `"展开详情"` / `"Show Checks"` toggle at all times).
//!   - Pure evaluators & single-language (`ZhCn` / `EnUs`) copy unit tests.
//! - **Does NOT own**:
//!   - Hardware overview (`hero_overview.rs`), 7-layer audit (`auto_fixes.rs`), or direct config
//!     mutations (`navigate_to` is read-only navigation).
//! - **Fault-isolation & safety boundaries**:
//!   - All probes run off the GTK main thread via `DomainCoordinator::spawn_scoped` +
//!     `coord.on_hydrated_once` with bounded timeouts; slow/offline AUR RPC never blocks Home UI
//!     and degrades item #5 cleanly to neutral `"离线未核验"` / `"Offline"` without failing.
//!   - Every dynamic external string (terminal names, helper names) carries `.nd-user-content`
//!     while all static/formatted copy passes `validate_single_language_copy`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    ArchMirrorlistDocument, AurEnvironmentStatus, BootstrapProfileTier,
    DeprecatedPackagesAuditReport, Fcitx5FullState, TerminalStudioState,
    audit_foreign_packages_and_replacements, load_bootstrap_profile, parse_pacman_qm_output,
    probe_aur_environment, probe_fcitx5_full_state, probe_pacman_mirrorlist,
    probe_terminal_studio_state, state_root_dir,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, clear_box_children,
    make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

const FOREIGN_AUDIT_TIMEOUT: Duration = Duration::from_secs(5);
const LOCAL_QM_TIMEOUT: Duration = Duration::from_secs(2);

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
    let helper = status.active_helper.as_deref().or(if status.paru_installed {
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
            action_label: tr(loc, "一键安装", "Set Up"),
            target,
        }
    }
}

/// Evaluate Check #2: `/etc/pacman.d/mirrorlist` contains `>= 1` enabled HTTPS mirror.
pub fn evaluate_mirrorlist_check(
    doc: &ArchMirrorlistDocument,
    loc: UiLocale,
) -> OnboardingCheckItem {
    let title = tr(loc, "软件源镜像", "Mirrorlist");
    let target = (StudioTab::PackagesSecurity, "pkg-mirrorlist");
    let https_count = doc
        .entries
        .iter()
        .filter(|e| e.enabled && e.url.starts_with("https://"))
        .count();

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
            detail: tr(loc, "缺少可用镜像或未测速", "No active HTTPS mirror").to_string(),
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
    let has_im = !state.diagnostics.profile.configured_ims.is_empty();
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
        OnboardingCheckItem {
            id: OnboardingCheckId::Terminal,
            status: OnboardingCheckStatus::Ready,
            title,
            detail: match loc {
                UiLocale::ZhCn => format!("默认终端：{}", info.display_name),
                UiLocale::EnUs => format!("Default: {}", info.display_name),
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
                    format!("离线未核验（本地 {} 个外部包）", report.total_foreign)
                }
                UiLocale::EnUs => {
                    format!("Offline ({} local foreign package(s))", report.total_foreign)
                }
            }
        } else {
            tr(loc, "离线未核验", "Offline").to_string()
        };
        return OnboardingCheckItem {
            id: OnboardingCheckId::DeprecatedPackages,
            status: OnboardingCheckStatus::Offline,
            title,
            detail,
            detail_is_user_content: false,
            action_label: tr(loc, "迁移处理", "Migrate"),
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

/// Placeholder item shown for Check #5 while AUR RPC is still resolving in the background.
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

    let all_ready = total_count == 5 && ready_count == 5;

    if all_ready {
        return OnboardingSummary {
            ready_count,
            total_count,
            checking_count,
            needs_setup_count,
            offline_count,
            all_ready: true,
            badge_kind: BadgeKind::Ok,
            badge_text: tr(loc, "全部就绪 · 5/5", "All Ready · 5/5").to_string(),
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
                UiLocale::ZhCn => format!("已就绪 {ready_count}/5"),
                UiLocale::EnUs => format!("Ready {ready_count}/5"),
            },
            summary_text: tr(
                loc,
                "本地核心项已就绪，离线跳过外部软件包核验",
                "Local checks ready; foreign package check skipped offline",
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
            UiLocale::ZhCn => format!("待配置 · {ready_count}/5"),
            UiLocale::EnUs => format!("Needs Setup · {ready_count}/5"),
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

fn status_badge_copy(status: OnboardingCheckStatus, loc: UiLocale) -> (BadgeKind, &'static str) {
    match status {
        OnboardingCheckStatus::Checking => (BadgeKind::Neutral, tr(loc, "检查中", "Checking")),
        OnboardingCheckStatus::Ready => (BadgeKind::Ok, tr(loc, "已就绪", "Ready")),
        OnboardingCheckStatus::NeedsSetup => (BadgeKind::Warn, tr(loc, "待配置", "Needs Setup")),
        OnboardingCheckStatus::Offline => (BadgeKind::Neutral, tr(loc, "离线未核验", "Offline")),
    }
}

/// Fast, strictly offline local `pacman -Qm` inspection used in `read_only_mode` (`--self-test`)
/// so automated UI audits never make outbound network calls or stall Home initialization.
async fn probe_local_foreign_packages_offline_safe() -> DeprecatedPackagesAuditReport {
    let qm_res = tokio::time::timeout(
        LOCAL_QM_TIMEOUT,
        tokio::task::spawn_blocking(|| {
            std::process::Command::new("pacman")
                .arg("-Qm")
                .env("LC_ALL", "C")
                .stdin(std::process::Stdio::null())
                .output()
        }),
    )
    .await;

    let total_foreign = match qm_res {
        Ok(Ok(Ok(out))) if out.status.success() => {
            parse_pacman_qm_output(&String::from_utf8_lossy(&out.stdout)).len()
        }
        _ => 0,
    };

    DeprecatedPackagesAuditReport {
        total_foreign,
        flagged: Vec::new(),
        healthy_count: 0,
        aur_reachable: total_foreign == 0,
        warning: (total_foreign > 0).then(|| "skipped network audit in read-only mode".to_string()),
    }
}

/// Bounded async check #5 wrapper that never blocks Home UI if AUR RPC is slow or unreachable.
async fn probe_deprecated_packages_bounded(read_only: bool) -> DeprecatedPackagesAuditReport {
    if read_only {
        return probe_local_foreign_packages_offline_safe().await;
    }
    if let Ok(report) =
        tokio::time::timeout(FOREIGN_AUDIT_TIMEOUT, audit_foreign_packages_and_replacements()).await
    {
        return report;
    }
    let fallback = probe_local_foreign_packages_offline_safe().await;
    DeprecatedPackagesAuditReport {
        total_foreign: fallback.total_foreign,
        flagged: Vec::new(),
        healthy_count: 0,
        aur_reachable: false,
        warning: Some("AUR RPC check timed out".to_string()),
    }
}

#[derive(Clone)]
struct OnboardingStripCtx {
    coord: DomainCoordinator,
    loc: UiLocale,
    card: gtk4::Box,
    header_icon: gtk4::Image,
    header_badge: gtk4::Label,
    summary_lbl: gtk4::Label,
    toggle_btn: gtk4::Button,
    revealer: gtk4::Revealer,
    list_box: gtk4::Box,
    user_toggled: Rc<Cell<bool>>,
    items_state: Rc<RefCell<Vec<OnboardingCheckItem>>>,
}

fn sync_toggle_button_label(btn: &gtk4::Button, revealed: bool, loc: UiLocale) {
    btn.set_label(if revealed {
        tr(loc, "收起详情", "Hide Checks")
    } else {
        tr(loc, "展开详情", "Show Checks")
    });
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

fn render_onboarding_strip(ctx: &OnboardingStripCtx, auto_adjust_collapse: bool) {
    let items = ctx.items_state.borrow();
    let summary = summarize_onboarding(&items, ctx.loc);
    let summary_text = match load_bootstrap_profile(&state_root_dir()) {
        Some(rec) => format!(
            "{}{}",
            summary.summary_text,
            format_bootstrap_tier_suffix(rec.profile, ctx.loc)
        ),
        None => summary.summary_text,
    };

    ctx.card.remove_css_class("ok");
    ctx.card.remove_css_class("pending");
    ctx.card.remove_css_class("collapsed");

    if summary.all_ready {
        ctx.card.add_css_class("ok");
        ctx.header_icon.set_icon_name(Some("emblem-ok-symbolic"));
    } else if summary.needs_setup_count == 0 {
        ctx.card.add_css_class("pending");
        ctx.header_icon
            .set_icon_name(Some("emblem-synchronizing-symbolic"));
    } else {
        ctx.header_icon
            .set_icon_name(Some("dialog-information-symbolic"));
    }

    set_badge_state(&ctx.header_badge, summary.badge_kind, &summary.badge_text);
    ctx.summary_lbl.set_text(&summary_text);

    if items.is_empty() {
        ctx.toggle_btn.set_visible(false);
        ctx.card.add_css_class("collapsed");
        if ctx.revealer.reveals_child() {
            ctx.revealer.set_reveal_child(false);
        }
        return;
    }

    ctx.toggle_btn.set_visible(true);
    clear_box_children(&ctx.list_box);

    for item in items.iter() {
        let row = build_list_row(None, item.title, Some(&item.detail), false);
        row.root.add_css_class("compact");
        if item.detail_is_user_content
            && let Some(ref sub) = row.subtitle
        {
            sub.add_css_class("nd-user-content");
        }

        let (b_kind, b_txt) = status_badge_copy(item.status, ctx.loc);
        let status_lbl = gtk4::Label::new(None);
        set_badge_state(&status_lbl, b_kind, b_txt);
        status_lbl.set_valign(gtk4::Align::Center);
        row.trailing.append(&status_lbl);

        let action_btn = make_pill_button(
            item.action_label,
            item.status == OnboardingCheckStatus::NeedsSetup,
        );
        action_btn.set_valign(gtk4::Align::Center);
        let coord_nav = ctx.coord.clone();
        let (tab, card_id) = item.target;
        action_btn.connect_clicked(move |_| coord_nav.navigate_to(tab, card_id));
        row.trailing.append(&action_btn);

        ctx.list_box.append(&row.root);
    }

    if auto_adjust_collapse && !ctx.user_toggled.get() {
        let should_expand = !summary.all_ready && (summary.needs_setup_count > 0 || summary.checking_count == 0);
        ctx.revealer.set_reveal_child(should_expand);
    }

    let revealed = ctx.revealer.reveals_child();
    if !revealed {
        ctx.card.add_css_class("collapsed");
    }
    sync_toggle_button_label(&ctx.toggle_btn, revealed, ctx.loc);
}

/// Build the `"home-onboarding"` Beginner Readiness Strip card for `StudioTab::Home`.
pub(super) fn build_onboarding_strip_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("nd-autofix-banner");
    card.add_css_class("nd-onboarding-strip");
    card.add_css_class("pending");
    card.add_css_class("collapsed");
    card.set_hexpand(true);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header_row.set_hexpand(true);
    header_row.set_valign(gtk4::Align::Center);

    let header_icon = safe_icon(
        Some("emblem-synchronizing-symbolic"),
        "emblem-system-symbolic",
    );
    header_icon.set_pixel_size(16);
    header_icon.add_css_class("nd-autofix-icon");
    header_icon.set_valign(gtk4::Align::Center);

    let header_badge = gtk4::Label::new(None);
    set_badge_state(&header_badge, BadgeKind::Neutral, tr(loc, "检查中", "Checking"));
    header_badge.add_css_class("nd-tabular");
    header_badge.set_valign(gtk4::Align::Center);

    let summary_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在检测新手就绪项…",
        "Checking readiness…",
    )));
    summary_lbl.add_css_class("nd-caption");
    summary_lbl.set_halign(gtk4::Align::Fill);
    summary_lbl.set_xalign(0.0);
    summary_lbl.set_hexpand(true);
    summary_lbl.set_single_line_mode(true);
    summary_lbl.set_ellipsize(pango::EllipsizeMode::End);
    summary_lbl.set_width_chars(1);

    let welcome_btn = make_pill_button(tr(loc, "欢迎向导", "Welcome Guide"), false);
    welcome_btn.set_valign(gtk4::Align::Center);
    set_pointer(&welcome_btn);
    {
        let coord_w = coord.clone();
        welcome_btn.connect_clicked(move |_| coord_w.open_oobe_wizard());
    }

    let toggle_btn = make_pill_button(tr(loc, "展开详情", "Show Checks"), false);
    toggle_btn.set_valign(gtk4::Align::Center);
    toggle_btn.set_visible(false);
    set_pointer(&toggle_btn);

    header_row.append(&header_icon);
    header_row.append(&header_badge);
    header_row.append(&summary_lbl);
    header_row.append(&welcome_btn);
    header_row.append(&toggle_btn);

    let list_box = build_list();
    list_box.set_margin_top(8);

    let revealer = gtk4::Revealer::builder()
        .transition_type(if coord.reduced_motion.get() {
            gtk4::RevealerTransitionType::None
        } else {
            gtk4::RevealerTransitionType::SlideDown
        })
        .transition_duration(if coord.reduced_motion.get() { 0 } else { 140 })
        .reveal_child(false)
        .hexpand(true)
        .child(&list_box)
        .build();

    card.append(&header_row);
    card.append(&revealer);

    let ctx = OnboardingStripCtx {
        coord: coord.clone(),
        loc,
        card: card.clone(),
        header_icon,
        header_badge,
        summary_lbl,
        toggle_btn: toggle_btn.clone(),
        revealer: revealer.clone(),
        list_box,
        user_toggled: Rc::new(Cell::new(false)),
        items_state: Rc::new(RefCell::new(Vec::new())),
    };

    {
        let ctx_t = ctx.clone();
        toggle_btn.connect_clicked(move |_| {
            ctx_t.user_toggled.set(true);
            let next = !ctx_t.revealer.reveals_child();
            ctx_t.revealer.set_reveal_child(next);
            if next {
                ctx_t.card.remove_css_class("collapsed");
            } else {
                ctx_t.card.add_css_class("collapsed");
            }
            sync_toggle_button_label(&ctx_t.toggle_btn, next, ctx_t.loc);
        });
    }

    // Keep Revealer transition in sync with reduced_motion changes.
    {
        let rev_w = revealer.downgrade();
        coord.on_theme_changed(move |cfg| {
            if let Some(rev) = rev_w.upgrade() {
                rev.set_transition_type(if cfg.reduced_motion {
                    gtk4::RevealerTransitionType::None
                } else {
                    gtk4::RevealerTransitionType::SlideDown
                });
                rev.set_transition_duration(if cfg.reduced_motion { 0 } else { 140 });
            }
        });
    }

    let local_items_state: Rc<RefCell<Option<Vec<OnboardingCheckItem>>>> =
        Rc::new(RefCell::new(None));
    let deprecated_item_state: Rc<RefCell<Option<OnboardingCheckItem>>> =
        Rc::new(RefCell::new(None));

    // Run local fast probes (#1-#4) and bounded check #5 off-thread once hydration finishes.
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let ctx_local = ctx.clone();
        let ctx_pkg = ctx;
        let local_r1 = Rc::clone(&local_items_state);
        let dep_r1 = Rc::clone(&deprecated_item_state);
        let local_r2 = Rc::clone(&local_items_state);
        let dep_r2 = Rc::clone(&deprecated_item_state);
        let read_only = runtime.read_only_mode;
        let merge_and_render = Rc::new(
            move |ctx_target: &OnboardingStripCtx,
                  local_slot: &RefCell<Option<Vec<OnboardingCheckItem>>>,
                  dep_slot: &RefCell<Option<OnboardingCheckItem>>| {
                let Some(mut merged) = local_slot.borrow().clone() else {
                    return;
                };
                let fifth = dep_slot
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| checking_deprecated_packages_item(ctx_target.loc));
                merged.push(fifth);
                *ctx_target.items_state.borrow_mut() = merged;
                render_onboarding_strip(ctx_target, true);
            },
        );
        let merge_local = Rc::clone(&merge_and_render);
        let merge_pkg = merge_and_render;
        coord.on_hydrated_once(move || {
            // Fast local probes (#1-#4) complete in a few milliseconds without network I/O.
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(|| {
                        (
                            probe_aur_environment(),
                            probe_pacman_mirrorlist(),
                            probe_fcitx5_full_state(),
                            probe_terminal_studio_state(),
                        )
                    })
                    .await
                    .ok()
                },
                move |res| {
                    let Some((aur, mirrors, fcitx, term)) = res else {
                        return;
                    };
                    *local_r1.borrow_mut() = Some(vec![
                        evaluate_aur_helper_check(&aur, ctx_local.loc),
                        evaluate_mirrorlist_check(&mirrors, ctx_local.loc),
                        evaluate_fcitx5_check(&fcitx, ctx_local.loc),
                        evaluate_terminal_check(&term, ctx_local.loc),
                    ]);
                    merge_local(&ctx_local, &local_r1, &dep_r1);
                },
            );

            // Check #5 runs in its own bounded task so AUR RPC latency never delays #1-#4.
            coord_c.spawn_scoped(
                &rt_c,
                async move { probe_deprecated_packages_bounded(read_only).await },
                move |report| {
                    *dep_r2.borrow_mut() =
                        Some(evaluate_deprecated_packages_check(&report, ctx_pkg.loc));
                    merge_pkg(&ctx_pkg, &local_r2, &dep_r2);
                },
            );
        });
    }

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;
    use niridesk_sys::{
        ArchMirrorEntry, AurHelperPrefs, Fcitx5CoreConfig, Fcitx5Diagnostics,
        Fcitx5InstalledPackages, Fcitx5PinyinConfig, Fcitx5ProfileSummary, Fcitx5UiConfig,
        FlaggedPackageAuditItem, ForeignPackageHealthStatus, InstalledTerminalInfo,
        MirrorProbeStatus, TerminalKind, TerminalStudioPrefs,
    };
    use std::path::PathBuf;

    fn sample_aur(helper: Option<&str>) -> AurEnvironmentStatus {
        AurEnvironmentStatus {
            paru_installed: helper == Some("paru"),
            yay_installed: helper == Some("yay"),
            active_helper: helper.map(ToOwned::to_owned),
            base_devel_installed: true,
            git_installed: true,
            curl_installed: true,
            reflector_installed: false,
            multilib_enabled: true,
            archlinuxcn_enabled: false,
            helper_prefs: AurHelperPrefs::default(),
            paru_prefs: AurHelperPrefs::default(),
            yay_prefs: AurHelperPrefs::default(),
            paru_conf_exists: false,
            yay_conf_exists: false,
        }
    }

    fn sample_mirrors(https_enabled: bool) -> ArchMirrorlistDocument {
        ArchMirrorlistDocument {
            raw_lines: Vec::new(),
            line_mirror_ids: Vec::new(),
            entries: vec![ArchMirrorEntry {
                id: 0,
                url: if https_enabled {
                    "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch".to_string()
                } else {
                    "http://mirror.example.org/archlinux/$repo/os/$arch".to_string()
                },
                enabled: https_enabled,
                region_header: None,
                comment_header: None,
                rtt_ms: None,
                probe_status: MirrorProbeStatus::Untested,
                probe_detail: None,
            }],
            source_exists: true,
        }
    }

    fn sample_fcitx5(installed: bool, has_im: bool, running: bool) -> Fcitx5FullState {
        Fcitx5FullState {
            diagnostics: Fcitx5Diagnostics {
                binary_installed: installed,
                configtool_installed: installed,
                running_pid: running.then_some(1234),
                profile_path: PathBuf::from("/tmp/profile"),
                profile_exists: has_im,
                profile: Fcitx5ProfileSummary {
                    default_im: has_im.then(|| "pinyin".to_string()),
                    configured_ims: if has_im {
                        vec!["keyboard-us".to_string(), "pinyin".to_string()]
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                },
                env_xmodifiers: Some("@im=fcitx".to_string()),
                env_gtk_im_module: None,
                env_qt_im_module: None,
            },
            installed_packages: Fcitx5InstalledPackages::default(),
            available_ims: Vec::new(),
            core: Fcitx5CoreConfig::default(),
            ui: Fcitx5UiConfig::default(),
            pinyin: Fcitx5PinyinConfig::default(),
            electron_ime_flags_enabled: true,
            wayland_env_ready: true,
        }
    }

    fn sample_terminal(installed_default: Option<TerminalKind>) -> TerminalStudioState {
        TerminalStudioState {
            terminals: vec![InstalledTerminalInfo {
                kind: TerminalKind::Alacritty,
                binary: "alacritty".to_string(),
                display_name: "Alacritty".to_string(),
                installed: installed_default == Some(TerminalKind::Alacritty),
                is_default: installed_default == Some(TerminalKind::Alacritty),
                supports_overrides: true,
                supports_live_reload: true,
                config_path: None,
                override_path: None,
                override_active: false,
            }],
            active_default: installed_default,
            active_default_raw: installed_default.map(|k| k.binary_name().to_string()),
            prefs: TerminalStudioPrefs::default(),
            installed_shells: vec!["/usr/bin/zsh".to_string()],
            current_shell: Some("/usr/bin/zsh".to_string()),
            starship_installed: false,
            starship_config_exists: false,
            starship_config_path: PathBuf::from("/tmp/starship.toml"),
        }
    }

    fn sample_deprecated(
        aur_reachable: bool,
        total_foreign: usize,
        flagged_count: usize,
    ) -> DeprecatedPackagesAuditReport {
        let flagged = (0..flagged_count)
            .map(|i| FlaggedPackageAuditItem {
                name: format!("old-pkg-{i}"),
                installed_version: "1.0-1".to_string(),
                installed_desc: String::new(),
                status: ForeignPackageHealthStatus::Orphaned,
                aur_version: Some("1.0-1".to_string()),
                aur_url: "https://aur.archlinux.org/packages/old-pkg".to_string(),
                maintainer: None,
                num_votes: 0,
                replacements: Vec::new(),
            })
            .collect();
        DeprecatedPackagesAuditReport {
            total_foreign,
            flagged,
            healthy_count: total_foreign.saturating_sub(flagged_count),
            aur_reachable,
            warning: None,
        }
    }

    #[test]
    fn evaluators_classify_all_five_checks_and_offline_degradation() {
        for loc in UiLocale::ALL {
            let ready_items = vec![
                evaluate_aur_helper_check(&sample_aur(Some("paru")), loc),
                evaluate_mirrorlist_check(&sample_mirrors(true), loc),
                evaluate_fcitx5_check(&sample_fcitx5(true, true, true), loc),
                evaluate_terminal_check(&sample_terminal(Some(TerminalKind::Alacritty)), loc),
                evaluate_deprecated_packages_check(&sample_deprecated(true, 4, 0), loc),
            ];
            let summary = summarize_onboarding(&ready_items, loc);
            assert!(summary.all_ready);
            assert_eq!(summary.ready_count, 5);
            assert_eq!(summary.badge_kind, BadgeKind::Ok);
            assert!(
                summary.badge_text == "全部就绪 · 5/5" || summary.badge_text == "All Ready · 5/5"
            );

            // Offline check #5 degrades cleanly to Neutral Offline without failing
            let offline_item = evaluate_deprecated_packages_check(&sample_deprecated(false, 6, 0), loc);
            assert_eq!(offline_item.status, OnboardingCheckStatus::Offline);
            let mut offline_list = ready_items.clone();
            offline_list[4] = offline_item;
            let offline_sum = summarize_onboarding(&offline_list, loc);
            assert!(!offline_sum.all_ready);
            assert_eq!(offline_sum.needs_setup_count, 0);
            assert_eq!(offline_sum.offline_count, 1);
            assert_eq!(offline_sum.badge_kind, BadgeKind::Neutral);

            // Failing checks map cleanly to expected jump routes
            let failed = vec![
                evaluate_aur_helper_check(&sample_aur(None), loc),
                evaluate_mirrorlist_check(&sample_mirrors(false), loc),
                evaluate_fcitx5_check(&sample_fcitx5(false, false, false), loc),
                evaluate_terminal_check(&sample_terminal(None), loc),
                evaluate_deprecated_packages_check(&sample_deprecated(true, 3, 2), loc),
            ];
            assert_eq!(failed[0].target, (StudioTab::PackagesSecurity, "pkg-aur-onboarding"));
            assert_eq!(failed[1].target, (StudioTab::PackagesSecurity, "pkg-mirrorlist"));
            assert_eq!(failed[2].target, (StudioTab::DisplayInput, "input-fcitx5"));
            assert_eq!(failed[3].target, (StudioTab::Appearance, "appearance-terminal"));
            assert_eq!(
                failed[4].target,
                (StudioTab::PackagesSecurity, "pkg-deprecated-migration")
            );
            let fail_sum = summarize_onboarding(&failed, loc);
            assert!(!fail_sum.all_ready);
            assert_eq!(fail_sum.needs_setup_count, 5);
            assert_eq!(fail_sum.badge_kind, BadgeKind::Warn);
        }
    }

    #[test]
    fn all_onboarding_copy_passes_single_language_audit_in_both_locales() {
        for loc in UiLocale::ALL {
            let mut texts: Vec<String> = vec![
                tr(loc, "展开详情", "Show Checks").into(),
                tr(loc, "收起详情", "Hide Checks").into(),
                tr(loc, "检查中", "Checking").into(),
                tr(loc, "已就绪", "Ready").into(),
                tr(loc, "待配置", "Needs Setup").into(),
                tr(loc, "离线未核验", "Offline").into(),
                tr(loc, "正在检测新手就绪项…", "Checking readiness…").into(),
            ];

            let variants = [
                vec![
                    evaluate_aur_helper_check(&sample_aur(Some("paru")), loc),
                    evaluate_mirrorlist_check(&sample_mirrors(true), loc),
                    evaluate_fcitx5_check(&sample_fcitx5(true, true, true), loc),
                    evaluate_terminal_check(&sample_terminal(Some(TerminalKind::Alacritty)), loc),
                    evaluate_deprecated_packages_check(&sample_deprecated(true, 3, 0), loc),
                ],
                vec![
                    evaluate_aur_helper_check(&sample_aur(None), loc),
                    evaluate_mirrorlist_check(&sample_mirrors(false), loc),
                    evaluate_fcitx5_check(&sample_fcitx5(true, false, false), loc),
                    evaluate_terminal_check(&sample_terminal(None), loc),
                    evaluate_deprecated_packages_check(&sample_deprecated(false, 2, 0), loc),
                ],
                vec![
                    evaluate_aur_helper_check(&sample_aur(Some("yay")), loc),
                    evaluate_mirrorlist_check(&sample_mirrors(true), loc),
                    evaluate_fcitx5_check(&sample_fcitx5(true, true, false), loc),
                    evaluate_terminal_check(&sample_terminal(None), loc),
                    evaluate_deprecated_packages_check(&sample_deprecated(true, 5, 2), loc),
                ],
            ];

            for items in &variants {
                let sum = summarize_onboarding(items, loc);
                texts.push(sum.badge_text);
                texts.push(sum.summary_text);
                for it in items {
                    texts.push(it.title.to_string());
                    texts.push(it.detail.clone());
                    texts.push(it.action_label.to_string());
                }
            }
            let loading_sum = summarize_onboarding(&[], loc);
            texts.push(loading_sum.badge_text);
            texts.push(loading_sum.summary_text);
            let item5_checking = checking_deprecated_packages_item(loc);
            texts.push(item5_checking.title.to_string());
            texts.push(item5_checking.detail);

            for tier in [
                BootstrapProfileTier::Lite,
                BootstrapProfileTier::Standard,
                BootstrapProfileTier::Full,
            ] {
                texts.push(format_bootstrap_tier_suffix(tier, loc).to_string());
            }
            for t in texts {
                validate_single_language_copy(loc, &t)
                    .unwrap_or_else(|e| panic!("onboarding copy failed {loc}: {t:?} -> {e}"));
            }
        }
    }

    #[test]
    fn onboarding_strip_widget_auto_collapses_on_5_of_5_and_expands_on_gap() {
        if !crate::init_adw_test_display() {
            return;
        }
        let toast_overlay = libadwaita::ToastOverlay::new();
        let overlay_host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(toast_overlay, overlay_host, StudioTab::Home);
        let (runtime, _initial) = StudioRuntime::initialize_fast(true);

        let card = build_onboarding_strip_card(&runtime, &coord, UiLocale::ZhCn);
        assert!(card.has_css_class("nd-onboarding-strip"));
        assert!(card.has_css_class("pending"));

        // Find the header children and Revealer
        let mut children = Vec::new();
        let mut cur = card.first_child();
        while let Some(c) = cur {
            children.push(c.clone());
            cur = c.next_sibling();
        }
        assert_eq!(children.len(), 2);
        let header_row = children[0].clone().downcast::<gtk4::Box>().unwrap();
        let revealer = children[1].clone().downcast::<gtk4::Revealer>().unwrap();
        let list_box = revealer.child().unwrap().downcast::<gtk4::Box>().unwrap();

        // Extract header badge & toggle button
        let mut hdr_kids = Vec::new();
        let mut hc = header_row.first_child();
        while let Some(c) = hc {
            hdr_kids.push(c.clone());
            hc = c.next_sibling();
        }
        let header_icon = hdr_kids[0].clone().downcast::<gtk4::Image>().unwrap();
        let header_badge = hdr_kids[1].clone().downcast::<gtk4::Label>().unwrap();
        let summary_lbl = hdr_kids[2].clone().downcast::<gtk4::Label>().unwrap();
        let toggle_btn = hdr_kids[3].clone().downcast::<gtk4::Button>().unwrap();

        let items_state = Rc::new(RefCell::new(vec![
            evaluate_aur_helper_check(&sample_aur(Some("paru")), UiLocale::ZhCn),
            evaluate_mirrorlist_check(&sample_mirrors(true), UiLocale::ZhCn),
            evaluate_fcitx5_check(&sample_fcitx5(true, true, true), UiLocale::ZhCn),
            evaluate_terminal_check(&sample_terminal(Some(TerminalKind::Alacritty)), UiLocale::ZhCn),
            evaluate_deprecated_packages_check(&sample_deprecated(true, 2, 0), UiLocale::ZhCn),
        ]));
        let ctx = OnboardingStripCtx {
            coord: coord.clone(),
            loc: UiLocale::ZhCn,
            card: card.clone(),
            header_icon,
            header_badge: header_badge.clone(),
            summary_lbl,
            toggle_btn: toggle_btn.clone(),
            revealer: revealer.clone(),
            list_box: list_box.clone(),
            user_toggled: Rc::new(Cell::new(false)),
            items_state: Rc::clone(&items_state),
        };

        // 1. All 5 ready -> auto-collapsed green 1-line strip
        render_onboarding_strip(&ctx, true);
        assert!(card.has_css_class("ok"));
        assert!(card.has_css_class("collapsed"));
        assert!(!revealer.reveals_child());
        assert_eq!(header_badge.text().as_str(), "全部就绪 · 5/5");
        assert_eq!(toggle_btn.label().as_deref(), Some("展开详情"));

        // 2. Manual toggle expands details smoothly
        toggle_btn.emit_clicked();
        assert!(revealer.reveals_child());
        assert!(!card.has_css_class("collapsed"));
        assert_eq!(toggle_btn.label().as_deref(), Some("收起详情"));

        // 3. Reset user_toggled and test < 5/5 auto-expansion
        ctx.user_toggled.set(false);
        items_state.borrow_mut()[0] = evaluate_aur_helper_check(&sample_aur(None), UiLocale::ZhCn);
        render_onboarding_strip(&ctx, true);
        assert!(!card.has_css_class("ok"));
        assert!(revealer.reveals_child());
        assert_eq!(header_badge.text().as_str(), "待配置 · 4/5");
        assert_eq!(toggle_btn.label().as_deref(), Some("收起详情"));
    }
}
