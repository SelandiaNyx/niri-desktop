//! Card `"pkg-deprecated-migration"` scaffold, filter pills, async AUR audit, and hook wiring.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DeprecatedPackagesAuditReport, audit_foreign_packages_and_replacements};

use super::super::shared::{AppControlShared, DomainSyncHooks, set_flow_children_unfocusable};
use super::helpers::{
    MigrationFilter, count_flagged_by_status, filter_flagged_items, format_filter_pill_label,
    format_migration_header_badge, format_scan_toast,
};
use super::row_widget::build_migration_row;
use crate::domains::{
    DomainCoordinator, build_empty_state, build_list, build_section_card, clear_box_children,
    make_pill_button, safe_icon, set_badge_state, set_pill_active,
};
use crate::runtime::StudioRuntime;

/// Build Card `"pkg-deprecated-migration"` for Domain 8 Sub-tab `"repo"`.
pub(in super::super) fn build_deprecated_migration_card(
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
