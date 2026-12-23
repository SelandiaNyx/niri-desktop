//! Sub-tab 2 (`"repo"`) — Deprecated / Orphaned / Out-of-Date Foreign Package Migration
//! Assistant (`"pkg-deprecated-migration"`).
//!
//! - **Owns**:
//!   - `"pkg-deprecated-migration"`: Bounded async cross-reference of local foreign packages
//!     (`pacman -Qm`) against AUR RPC v5 + official Arch repositories
//!     (`audit_foreign_packages_and_replacements`), severity filter pills (`All`, `Dropped from AUR`,
//!     `Orphaned`, `Out-of-Date`), 3-zone side-by-side comparison rows (`.nd-migration-row`),
//!     candidate selector for 2+ replacements, safe terminal migration via
//!     `build_terminal_migrate_package_command`, and safe AUR webpage launch.
//! - **Does NOT own**: Official repo search / system upgrade / mirrorlist (`repo_upgrade.rs`),
//!   AUR helper installation (`aur_onboarding.rs`), or `style.rs` CSS rules.
//! - **Safety & fault isolation**: All audits run off-thread via `coord.spawn_scoped`; offline or
//!   unreachable AUR RPC degrades cleanly into an inline `.nd-autofix-banner.warn` notice with
//!   Retry; per-row busy tracking prevents double-launching the same package while keeping sibling
//!   rows responsive; core OS packages are guarded by `is_protected_core_package`; never runs `-Rns`
//!   or `pacman -Sy <pkg>`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DeprecatedPackagesAuditReport, FlaggedPackageAuditItem, ForeignPackageHealthStatus,
    PackageReplacementCandidate, audit_foreign_packages_and_replacements, aur_package_web_url,
    build_terminal_migrate_package_command, is_protected_core_package,
};

use super::shared::{
    AppControlShared, DomainSyncHooks, set_flow_children_unfocusable,
    spawn_terminal_command_with_refresh,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_empty_state, build_list, build_section_card,
    clear_box_children, confirm_destructive, configure_ellipsize, make_pill_button, safe_icon,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MigrationFilter {
    All,
    RemovedFromAur,
    Orphaned,
    OutOfDate,
}

impl MigrationFilter {
    const ALL: [Self; 4] = [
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

/// Build Card `"pkg-deprecated-migration"` for Domain 8 Sub-tab `"repo"`.
pub(super) fn build_deprecated_migration_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "过期与移出 AUR 软件包迁移",
            "Deprecated & Orphaned Package Migration",
        ),
        Some(tr(
            loc,
            "比对本机外部软件包与 AUR / 官方仓库状态，识别已下架、无维护者或过时包，并提供安全替代方案。",
            "Compare local foreign packages against AUR and official repos to spot dropped, orphaned, or out-of-date packages.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "巡检中…", "Scanning…")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let scan_btn = make_pill_button(tr(loc, "立即巡检", "Scan Now"), true);
    scan_btn.set_tooltip_text(Some(tr(
        loc,
        "比对本机外部包与 AUR RPC 及官方仓库最新元数据",
        "Check local foreign packages against AUR RPC and official repositories",
    )));

    actions.append(&count_badge);
    actions.append(&scan_btn);

    // Severity Filter Bar
    let active_filter = Rc::new(Cell::new(MigrationFilter::All));
    let filter_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(6)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let filter_btns: Rc<RefCell<Vec<(MigrationFilter, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for f in MigrationFilter::ALL {
        let lbl = format_filter_pill_label(f, 0, loc);
        let btn = make_pill_button(&lbl, f == MigrationFilter::All);
        filter_flow.insert(&btn, -1);
        filter_btns.borrow_mut().push((f, btn));
    }
    set_flow_children_unfocusable(&filter_flow);
    body.append(&filter_flow);

    // Loading strip
    let loading_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    loading_box.add_css_class("nd-inset");
    let spinner = gtk4::Spinner::builder().spinning(true).build();
    let loading_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在比对本机外部包与 AUR 元数据…",
        "Checking foreign packages against AUR RPC...",
    )));
    loading_lbl.add_css_class("nd-caption");
    loading_lbl.set_halign(gtk4::Align::Start);
    loading_box.append(&spinner);
    loading_box.append(&loading_lbl);
    body.append(&loading_box);

    // Offline / warning banner
    let offline_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    offline_banner.add_css_class("nd-autofix-banner");
    offline_banner.add_css_class("warn");
    offline_banner.set_visible(false);

    let off_icon = safe_icon(Some("network-offline-symbolic"), "dialog-warning-symbolic");
    off_icon.add_css_class("nd-autofix-icon");
    off_icon.set_pixel_size(18);
    off_icon.set_valign(gtk4::Align::Center);
    offline_banner.append(&off_icon);

    let off_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    off_col.set_hexpand(true);
    let off_title = gtk4::Label::new(Some(tr(
        loc,
        "无法连接 AUR 接口，当前仅展示本地状态",
        "AUR RPC unreachable; cannot verify remote package status",
    )));
    off_title.add_css_class("nd-row-title");
    off_title.set_halign(gtk4::Align::Start);
    off_title.set_wrap(true);
    off_title.set_xalign(0.0);

    let off_detail = gtk4::Label::new(None);
    off_detail.add_css_class("nd-caption");
    off_detail.add_css_class("nd-user-content");
    off_detail.set_halign(gtk4::Align::Start);
    off_detail.set_wrap(true);
    off_detail.set_xalign(0.0);

    off_col.append(&off_title);
    off_col.append(&off_detail);
    offline_banner.append(&off_col);

    let retry_btn = make_pill_button(tr(loc, "重试", "Retry"), false);
    retry_btn.set_valign(gtk4::Align::Center);
    offline_banner.append(&retry_btn);
    body.append(&offline_banner);

    // Healthy / filtered empty state
    let empty_healthy = build_empty_state(
        "emblem-ok-symbolic",
        tr(loc, "外部软件包状态全部正常", "All Foreign Packages Healthy"),
        tr(
            loc,
            "未发现需迁移的过期或异常外部包",
            "No deprecated, orphaned, or out-of-date packages detected",
        ),
    );
    empty_healthy.set_visible(false);
    body.append(&empty_healthy);

    let empty_filtered = build_empty_state(
        "system-search-symbolic",
        tr(loc, "当前分类下暂无软件包", "No Packages in This Filter"),
        tr(
            loc,
            "请切换上方筛选标签查看其余异常外部软件包。",
            "Select another filter chip above to view flagged foreign packages.",
        ),
    );
    empty_filtered.set_visible(false);
    body.append(&empty_filtered);

    // Rows container inside scroller so long lists stay bounded
    let rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let rows_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(120)
        .max_content_height(400)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&rows_box)
        .build();
    rows_scroller.set_visible(false);
    body.append(&rows_scroller);

    let report_state: Rc<RefCell<Option<DeprecatedPackagesAuditReport>>> =
        Rc::new(RefCell::new(None));
    let scanning_flag = Rc::new(Cell::new(false));
    let migrating_pkgs: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));

    type RenderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_slot: RenderSlot = Rc::new(RefCell::new(None));

    let render_fn: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let rep_r = Rc::clone(&report_state);
        let scan_r = Rc::clone(&scanning_flag);
        let filter_r = Rc::clone(&active_filter);
        let fbtns_r = Rc::clone(&filter_btns);
        let mig_r = Rc::clone(&migrating_pkgs);
        let badge_w = count_badge.downgrade();
        let load_w = loading_box.downgrade();
        let off_w = offline_banner.downgrade();
        let off_det_w = off_detail.downgrade();
        let emp_ok_w = empty_healthy.downgrade();
        let emp_flt_w = empty_filtered.downgrade();
        let scr_w = rows_scroller.downgrade();
        let rows_w = rows_box.downgrade();
        let r_slot = Rc::downgrade(&render_slot);

        Rc::new(move || {
            let (
                Some(badge),
                Some(load_b),
                Some(off_b),
                Some(off_det),
                Some(emp_ok),
                Some(emp_flt),
                Some(scr_b),
                Some(rows_b),
            ) = (
                badge_w.upgrade(),
                load_w.upgrade(),
                off_w.upgrade(),
                off_det_w.upgrade(),
                emp_ok_w.upgrade(),
                emp_flt_w.upgrade(),
                scr_w.upgrade(),
                rows_w.upgrade(),
            )
            else {
                return;
            };

            let rep_opt = rep_r.borrow().clone();
            let is_scanning = scan_r.get();
            let (b_txt, b_kind) = format_migration_header_badge(is_scanning, rep_opt.as_ref(), loc);
            set_badge_state(&badge, b_kind, &b_txt);

            load_b.set_visible(is_scanning && rep_opt.is_none());

            let Some(rep) = rep_opt else {
                off_b.set_visible(false);
                emp_ok.set_visible(false);
                emp_flt.set_visible(false);
                scr_b.set_visible(false);
                return;
            };

            let (cnt_all, cnt_rem, cnt_orp, cnt_ood) = count_flagged_by_status(&rep.flagged);
            let cur_filter = filter_r.get();
            for (f, btn) in fbtns_r.borrow().iter() {
                let c = match f {
                    MigrationFilter::All => cnt_all,
                    MigrationFilter::RemovedFromAur => cnt_rem,
                    MigrationFilter::Orphaned => cnt_orp,
                    MigrationFilter::OutOfDate => cnt_ood,
                };
                btn.set_label(&format_filter_pill_label(*f, c, loc));
                set_pill_active(btn, *f == cur_filter);
            }

            if !rep.aur_reachable {
                off_det.set_text(rep.warning.as_deref().unwrap_or(""));
                off_det.set_visible(rep.warning.as_deref().is_some_and(|s| !s.is_empty()));
                off_b.set_visible(true);
                emp_ok.set_visible(false);
                emp_flt.set_visible(false);
                scr_b.set_visible(false);
                return;
            }
            off_b.set_visible(false);

            clear_box_children(&rows_b);
            let visible_items = filter_flagged_items(&rep.flagged, cur_filter);

            if visible_items.is_empty() {
                let all_clean = rep.flagged.is_empty();
                emp_ok.set_visible(all_clean);
                emp_flt.set_visible(!all_clean);
                scr_b.set_visible(false);
                return;
            }

            emp_ok.set_visible(false);
            emp_flt.set_visible(false);
            scr_b.set_visible(true);

            let list = build_list();
            for item in visible_items {
                let row = build_migration_row(
                    item,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    &mig_r,
                    &r_slot,
                    loc,
                );
                list.append(&row);
            }
            rows_b.append(&list);
        })
    };

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));
    {
        let rs_clear = Rc::clone(&render_slot);
        card.connect_destroy(move |_| {
            rs_clear.borrow_mut().take();
        });
    }

    // Wire filter pill clicks
    for (f, btn) in filter_btns.borrow().iter() {
        let f_val = *f;
        let filter_c = Rc::clone(&active_filter);
        let r_c = Rc::clone(&render_fn);
        btn.connect_clicked(move |_| {
            filter_c.set(f_val);
            r_c();
        });
    }

    let trigger_scan: Rc<dyn Fn(bool)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let rep_r = Rc::clone(&report_state);
        let scan_r = Rc::clone(&scanning_flag);
        let r_c = Rc::clone(&render_fn);
        let scan_btn_w = scan_btn.downgrade();
        let retry_btn_w = retry_btn.downgrade();

        Rc::new(move |notify_toast: bool| {
            if scan_r.get() {
                return;
            }
            scan_r.set(true);
            if let Some(b) = scan_btn_w.upgrade() {
                b.set_sensitive(false);
                b.set_label(tr(loc, "巡检中…", "Scanning…"));
            }
            if let Some(rb) = retry_btn_w.upgrade() {
                rb.set_sensitive(false);
            }
            r_c();

            let rep_done = Rc::clone(&rep_r);
            let scan_done = Rc::clone(&scan_r);
            let r_done = Rc::clone(&r_c);
            let scan_btn_done = scan_btn_w.clone();
            let retry_btn_done = retry_btn_w.clone();
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move { audit_foreign_packages_and_replacements().await },
                move |rep| {
                    scan_done.set(false);
                    if let Some(b) = scan_btn_done.upgrade() {
                        b.set_sensitive(true);
                        b.set_label(tr(loc, "立即巡检", "Scan Now"));
                    }
                    if let Some(rb) = retry_btn_done.upgrade() {
                        rb.set_sensitive(true);
                    }
                    let msg = format_scan_toast(&rep, loc);
                    *rep_done.borrow_mut() = Some(rep);
                    r_done();
                    if notify_toast {
                        coord_done.toast(&msg);
                    }
                },
            );
        })
    };

    {
        let ts = Rc::clone(&trigger_scan);
        let mig_c = Rc::clone(&migrating_pkgs);
        scan_btn.connect_clicked(move |_| {
            mig_c.borrow_mut().clear();
            ts(true);
        });
    }
    {
        let ts = Rc::clone(&trigger_scan);
        retry_btn.connect_clicked(move |_| ts(true));
    }

    // Automatically re-scan after any terminal migration finishes or fails to spawn.
    {
        let card_w = card.downgrade();
        let mig_c = Rc::clone(&migrating_pkgs);
        let ts = Rc::clone(&trigger_scan);
        *hooks.refresh_deprecated_migration_ui.borrow_mut() = Some(Rc::new(move || {
            if card_w.upgrade().is_some() && !mig_c.borrow().is_empty() {
                mig_c.borrow_mut().clear();
                ts(false);
            }
        }));
        let hook_slot = Rc::clone(&hooks.refresh_deprecated_migration_ui);
        card.connect_destroy(move |_| {
            let _ = hook_slot.borrow_mut().take();
        });
    }

    trigger_scan(false);
    card
}

type RenderSlotWeak = std::rc::Weak<RefCell<Option<Rc<dyn Fn()>>>>;

#[allow(clippy::too_many_arguments)]
fn build_migration_row(
    item: &FlaggedPackageAuditItem,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    migrating_pkgs: &Rc<RefCell<HashSet<String>>>,
    render_slot: &RenderSlotWeak,
    loc: UiLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.add_css_class("nd-row");
    row.add_css_class("nd-migration-row");
    row.set_hexpand(true);

    // 1. Left Zone — Installed Package
    let left = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    left.set_hexpand(true);
    left.set_size_request(200, -1);

    let left_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let pkg_lbl = gtk4::Label::new(Some(&item.name));
    pkg_lbl.add_css_class("nd-row-title");
    pkg_lbl.add_css_class("nd-tabular");
    pkg_lbl.add_css_class("nd-user-content");
    pkg_lbl.set_halign(gtk4::Align::Start);
    pkg_lbl.set_tooltip_text(Some(&item.name));
    configure_ellipsize(&pkg_lbl, 26);

    let (sev_txt, sev_cls) = format_severity_pill(&item.status, loc);
    let sev_badge = gtk4::Label::new(Some(sev_txt));
    sev_badge.add_css_class("nd-badge");
    sev_badge.add_css_class(sev_cls);
    sev_badge.set_valign(gtk4::Align::Center);

    left_top.append(&pkg_lbl);
    left_top.append(&sev_badge);
    left.append(&left_top);

    let mut meta_txt = item.installed_version.clone();
    if let Some(ref aur_v) = item.aur_version
        && aur_v != &item.installed_version
    {
        meta_txt.push_str(&format!(" -> {aur_v}"));
    }
    let ver_lbl = gtk4::Label::new(Some(&meta_txt));
    ver_lbl.add_css_class("nd-caption");
    ver_lbl.add_css_class("nd-tabular");
    ver_lbl.add_css_class("nd-user-content");
    ver_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&ver_lbl, 34);
    left.append(&ver_lbl);

    if !item.installed_desc.is_empty() {
        let desc_lbl = gtk4::Label::new(Some(&item.installed_desc));
        desc_lbl.add_css_class("nd-caption");
        desc_lbl.add_css_class("nd-user-content");
        desc_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&desc_lbl, 42);
        left.append(&desc_lbl);
    }
    row.append(&left);

    // 2. Center Arrow
    let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
    arrow.set_pixel_size(16);
    arrow.add_css_class("nd-nav-icon");
    arrow.set_valign(gtk4::Align::Center);
    row.append(&arrow);

    // 3. Right Zone — Recommended Replacement
    let right = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    right.set_hexpand(true);
    right.set_size_request(220, -1);

    let selected_idx = Rc::new(Cell::new(0_usize));

    if item.replacements.is_empty() {
        let no_rep = gtk4::Label::new(Some(tr(
            loc,
            "暂无自动推荐替代包",
            "No automatic replacement found",
        )));
        no_rep.add_css_class("nd-caption");
        no_rep.set_halign(gtk4::Align::Start);

        let hint = gtk4::Label::new(Some(tr(
            loc,
            "可保留现状或安全卸载此孤立外部包",
            "Keep as-is or safely remove if unused",
        )));
        hint.add_css_class("nd-caption");
        hint.set_halign(gtk4::Align::Start);
        hint.set_wrap(true);
        hint.set_xalign(0.0);

        right.append(&no_rep);
        right.append(&hint);
    } else {
        let right_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

        let repo_chip = gtk4::Label::new(None);
        repo_chip.add_css_class("nd-badge");
        repo_chip.set_valign(gtk4::Align::Center);

        let reason_lbl = gtk4::Label::new(None);
        reason_lbl.add_css_class("nd-caption");
        reason_lbl.add_css_class("nd-user-content");
        reason_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&reason_lbl, 44);

        let update_cand_display = {
            let cands = item.replacements.clone();
            let chip_w = repo_chip.clone();
            let reas_w = reason_lbl.clone();
            move |idx: usize| {
                let Some(cand) = cands.get(idx) else {
                    return;
                };
                for cls in ["nd-badge-ok", "nd-badge-accent", "nd-user-content"] {
                    chip_w.remove_css_class(cls);
                }
                let (chip_txt, chip_cls, is_user_content) = format_candidate_repo_chip(cand, loc);
                chip_w.add_css_class(chip_cls);
                if is_user_content {
                    chip_w.add_css_class("nd-user-content");
                }
                chip_w.set_text(&chip_txt);

                let reason = if loc.is_zh() {
                    &cand.match_reason_zh
                } else {
                    &cand.match_reason_en
                };
                let full_reason = match cand.maintainer.as_deref() {
                    Some(m) if !m.is_empty() => match loc {
                        UiLocale::ZhCn => format!("维护者：{m} · {reason}"),
                        UiLocale::EnUs => format!("Maintainer: {m} · {reason}"),
                    },
                    _ => reason.clone(),
                };
                reas_w.set_text(&full_reason);
                reas_w.set_tooltip_text(Some(&full_reason));
            }
        };

        if item.replacements.len() == 1 {
            let cand = &item.replacements[0];
            let cand_lbl = gtk4::Label::new(Some(&cand.name));
            cand_lbl.add_css_class("nd-row-title");
            cand_lbl.add_css_class("nd-tabular");
            cand_lbl.add_css_class("nd-user-content");
            cand_lbl.set_halign(gtk4::Align::Start);
            cand_lbl.set_tooltip_text(Some(&cand.name));
            configure_ellipsize(&cand_lbl, 26);
            right_top.append(&cand_lbl);
        } else {
            let names: Vec<&str> = item.replacements.iter().map(|c| c.name.as_str()).collect();
            let model = gtk4::StringList::new(&names);
            let dd = gtk4::DropDown::builder()
                .model(&model)
                .selected(0)
                .build();
            dd.add_css_class("nd-user-content");
            set_pointer(&dd);
            let sel_r = Rc::clone(&selected_idx);
            let upd = update_cand_display.clone();
            dd.connect_selected_notify(move |d| {
                let idx = d.selected() as usize;
                sel_r.set(idx);
                upd(idx);
            });
            right_top.append(&dd);
        }

        right_top.append(&repo_chip);
        right.append(&right_top);
        right.append(&reason_lbl);
        update_cand_display(0);
    }
    row.append(&right);

    // 4. Trailing Action Cluster
    let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    trailing.set_valign(gtk4::Align::Center);

    if !item.replacements.is_empty() {
        let is_busy = migrating_pkgs.borrow().contains(&item.name);
        let protected = is_protected_core_package(&item.name);
        let mig_btn = gtk4::Button::with_label(if is_busy {
            tr(loc, "迁移中…", "Migrating…")
        } else {
            tr(loc, "一键终端迁移", "Migrate in Terminal")
        });
        mig_btn.add_css_class("nd-action-primary");
        set_pointer(&mig_btn);

        if runtime.read_only_mode {
            mig_btn.set_sensitive(false);
            mig_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if protected {
            mig_btn.set_sensitive(false);
            mig_btn.set_tooltip_text(Some(tr(
                loc,
                "核心系统软件包已受保护，不可在此迁移移除。",
                "Protected core system package cannot be migrated here.",
            )));
        } else if is_busy {
            mig_btn.set_sensitive(false);
        } else {
            let old_pkg = item.name.clone();
            let cands = item.replacements.clone();
            let sel_r = Rc::clone(&selected_idx);
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            let mig_r = Rc::clone(migrating_pkgs);
            let r_slot_c = render_slot.clone();

            mig_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                let Some(cand) = cands.get(sel_r.get()) else {
                    return;
                };
                let new_pkg = cand.name.clone();
                let new_is_aur = !cand.is_official;
                if new_is_aur && shared_c.aur_helper.borrow().is_none() {
                    coord_c.toast(tr(
                        loc,
                        "未检测到 paru 或 yay，请先在上方安装 AUR 助手后再迁移此软件。",
                        "No AUR helper (paru/yay) detected; install one above before migrating to an AUR replacement.",
                    ));
                    return;
                }
                let cmd_res =
                    build_terminal_migrate_package_command(&old_pkg, &new_pkg, new_is_aur);
                if let Err(ref err) = cmd_res {
                    let msg = match loc {
                        UiLocale::ZhCn => format!("无法构建迁移命令：{err}"),
                        UiLocale::EnUs => format!("Cannot build migration command: {err}"),
                    };
                    coord_c.toast(&msg);
                    return;
                }

                let heading = match loc {
                    UiLocale::ZhCn => format!("在终端迁移 {old_pkg} 到 {new_pkg}？"),
                    UiLocale::EnUs => format!("Migrate {old_pkg} to {new_pkg} in terminal?"),
                };
                let body = match (new_is_aur, loc) {
                    (false, UiLocale::ZhCn) => format!(
                        "将打开外部终端先从官方仓库同步安装 {new_pkg}，安装成功后再以安全模式卸载旧包 {old_pkg}（绝不级联删除其他软件）。是否继续？"
                    ),
                    (true, UiLocale::ZhCn) => format!(
                        "将打开外部终端通过 AUR 助手构建安装 {new_pkg}，安装成功后再以安全模式卸载旧包 {old_pkg}（绝不级联删除其他软件）。是否继续？"
                    ),
                    (false, UiLocale::EnUs) => format!(
                        "Opens an interactive terminal to install {new_pkg} via pacman -Syu --needed and then safely remove {old_pkg} via pacman -Rn (never -Rns)."
                    ),
                    (true, UiLocale::EnUs) => format!(
                        "Opens an interactive terminal to build {new_pkg} from AUR and then safely remove {old_pkg} via pacman -Rn (never -Rns)."
                    ),
                };

                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let shared_run = shared_c.clone();
                let hooks_run = hooks_c.clone();
                let mig_run = Rc::clone(&mig_r);
                let old_run = old_pkg.clone();
                let slot_run = r_slot_c.clone();

                confirm_destructive(
                    Some(btn),
                    &heading,
                    &body,
                    tr(loc, "打开终端迁移", "Open Terminal"),
                    move || {
                        mig_run.borrow_mut().insert(old_run.clone());
                        if let Some(slot_rc) = slot_run.upgrade()
                            && let Some(ref f) = *slot_rc.borrow()
                        {
                            f();
                        }
                        spawn_terminal_command_with_refresh(
                            cmd_res,
                            tr(
                                loc,
                                "已启动终端迁移会话，完成后将自动重新巡检。",
                                "Launched terminal migration session; will rescan automatically on exit.",
                            ),
                            tr(loc, "启动迁移终端失败", "Failed launching migration terminal"),
                            tr(
                                loc,
                                "未检测到可用终端模拟器或软件包名非法。",
                                "No supported terminal emulator found or invalid package name.",
                            ),
                            None,
                            &rt_run,
                            &coord_run,
                            &shared_run,
                            &hooks_run,
                            loc,
                        );
                    },
                );
            });
        }
        trailing.append(&mig_btn);
    }

    let aur_btn = make_pill_button(tr(loc, "AUR 页面", "AUR Page"), false);
    if matches!(item.status, ForeignPackageHealthStatus::RemovedFromAur) {
        aur_btn.set_sensitive(false);
        aur_btn.set_tooltip_text(Some(tr(
            loc,
            "该包已从 AUR 移除",
            "Removed from AUR",
        )));
    } else {
        let pkg_name = item.name.clone();
        let coord_u = coord.clone();
        aur_btn.set_tooltip_text(Some(tr(
            loc,
            "在默认浏览器打开该软件包的 AUR 页面",
            "Open AUR package page in default browser",
        )));
        aur_btn.connect_clicked(move |_| {
            let Ok(url) = aur_package_web_url(&pkg_name) else {
                return;
            };
            if let Err(err) = gtk4::gio::AppInfo::launch_default_for_uri(
                &url,
                gtk4::gio::AppLaunchContext::NONE,
            ) {
                let msg = match loc {
                    UiLocale::ZhCn => format!("无法打开浏览器：{err}"),
                    UiLocale::EnUs => format!("Failed to open browser: {err}"),
                };
                coord_u.toast(&msg);
            }
        });
    }
    trailing.append(&aur_btn);

    row.append(&trailing);
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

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
}
