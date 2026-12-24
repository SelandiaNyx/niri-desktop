//! Card builder, filter bar, single-flight async probing, and diagnostic report clipboard
//! export for `"perf-device-tree"`.
//!
//! - **Lifecycle invariants**: Uses `glib::WeakRef` for filter pills, search/list/badge/preview
//!   captures, refresh button, and clipboard completion handle to eliminate strong GTK cycles;
//!   guards concurrent refreshes with `probe_busy`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PcieDeviceInfo, UsbDeviceNode, generate_sanitized_diagnostic_report};

use super::rows::{render_pcie_section, render_usb_section};
use super::{
    DeviceTreeFilter, DeviceTreeSnapshot, collect_device_tree_snapshot,
    format_device_tree_count_badge, pcie_matches_filter, usb_matches_filter,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_section_card,
    clear_box_children, make_pill_button, set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Build Card `"perf-device-tree"` for Sub-Tab 2 (`"sensors"`).
pub fn build_device_tree_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "PCIe / IOMMU 与 USB 设备拓扑树", "PCIe / IOMMU & USB Device Tree"),
        Some(tr(
            loc,
            "查看全机 PCIe 设备、链路速率与 IOMMU 分组，检查 USB 速率、接口驱动与供电策略，并一键复制脱敏诊断报告。",
            "Inspect PCIe devices, link speed/width, IOMMU groups, and USB speeds, interface drivers, and power control, or copy a sanitized diagnostic report.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新拓扑", "Refresh"), false);

    let copy_diag_btn = gtk4::Button::with_label(tr(
        loc,
        "复制脱敏诊断报告",
        "Copy Sanitized Report",
    ));
    copy_diag_btn.add_css_class("nd-action-primary");
    copy_diag_btn.set_tooltip_text(Some(tr(
        loc,
        "生成涵盖系统、处理器、显卡、PCIe 与 USB 的脱敏诊断报告并复制到剪贴板，自动隐去用户名、主目录路径、序列号、MAC 与 IP 地址",
        "Generate a sanitized Markdown report covering OS, CPU, GPU, PCIe, and USB with usernames, home paths, serials, MACs, and IPs redacted",
    )));
    set_pointer(&copy_diag_btn);

    actions.append(&count_badge);
    actions.append(&refresh_btn);
    actions.append(&copy_diag_btn);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "按厂商、型号、驱动、类别、PCIe 地址或 IOMMU 组号筛选…",
            "Filter by vendor, model, driver, class, PCIe BDF, or IOMMU group...",
        ))
        .hexpand(true)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "筛选 PCIe 与 USB 设备",
        "Filter PCIe and USB devices",
    ))]);
    body.append(&search_entry);

    let active_filter = Rc::new(Cell::new(DeviceTreeFilter::All));
    let filter_bar = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    let mut built_filters = Vec::with_capacity(DeviceTreeFilter::ALL.len());
    let mut filter_weaks = Vec::with_capacity(DeviceTreeFilter::ALL.len());
    for filt in DeviceTreeFilter::ALL {
        let btn = make_pill_button(filt.label(loc), filt == DeviceTreeFilter::All);
        filter_bar.insert(&btn, -1);
        if let Some(child) = filter_bar.last_child() {
            // Prevent FlowBoxChild double-Tab focus trap.
            child.set_focusable(false);
        }
        filter_weaks.push((filt, btn.downgrade()));
        built_filters.push((filt, btn));
    }
    let filter_btns: Rc<Vec<(DeviceTreeFilter, glib::WeakRef<gtk4::Button>)>> =
        Rc::new(filter_weaks);
    body.append(&filter_bar);

    let preview_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在生成脱敏诊断报告预览…",
        "Generating sanitized diagnostic report preview...",
    )));
    preview_lbl.add_css_class("nd-caption");
    preview_lbl.add_css_class("nd-tabular");
    preview_lbl.add_css_class("nd-user-content");
    preview_lbl.set_halign(gtk4::Align::Start);
    preview_lbl.set_valign(gtk4::Align::Start);
    preview_lbl.set_xalign(0.0);
    preview_lbl.set_wrap(true);
    preview_lbl.set_selectable(true);

    let preview_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(110)
        .max_content_height(240)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&preview_lbl)
        .build();
    preview_scroller.add_css_class("nd-inset");

    let preview_expander = build_disclosure(
        tr(loc, "预览脱敏诊断报告", "Preview Sanitized Diagnostic Report"),
        None,
        false,
        &preview_scroller,
    );
    body.append(&preview_expander);

    let list_box = build_list();
    let loading_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台扫描 PCIe / IOMMU 与 USB 硬件设备树…",
        "Scanning PCIe / IOMMU and USB device tree in the background...",
    )));
    loading_lbl.add_css_class("nd-caption");
    loading_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&loading_lbl);

    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(220)
        .max_content_height(460)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    let cached_snap: Rc<RefCell<Option<DeviceTreeSnapshot>>> = Rc::new(RefCell::new(None));
    let probe_busy = Rc::new(Cell::new(false));

    let render_tree: Rc<dyn Fn()> = {
        let snap_r = Rc::clone(&cached_snap);
        let filt_r = Rc::clone(&active_filter);
        let search_w = search_entry.downgrade();
        let lb_w = list_box.downgrade();
        let cb_w = count_badge.downgrade();
        let pv_w = preview_lbl.downgrade();

        Rc::new(move || {
            let (Some(search_w), Some(lb), Some(cb), Some(pv)) = (
                search_w.upgrade(),
                lb_w.upgrade(),
                cb_w.upgrade(),
                pv_w.upgrade(),
            ) else {
                return;
            };
            clear_box_children(&lb);
            let snap_guard = snap_r.borrow();
            let Some(ref snap) = *snap_guard else {
                cb.set_text(tr(loc, "探测中…", "Probing..."));
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在后台扫描 PCIe / IOMMU 与 USB 硬件设备树…",
                    "Scanning PCIe / IOMMU and USB device tree in the background...",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_halign(gtk4::Align::Start);
                lb.append(&lbl);
                return;
            };

            if !snap.sanitized_report.is_empty() {
                pv.set_text(&snap.sanitized_report);
            }

            let q = search_w.text().trim().to_lowercase();
            let filt = filt_r.get();

            let matched_pcie: Vec<&PcieDeviceInfo> = snap
                .pcie
                .iter()
                .filter(|d| pcie_matches_filter(d, &q, filt))
                .collect();
            let matched_usb: Vec<&UsbDeviceNode> = snap
                .usb
                .iter()
                .filter(|d| usb_matches_filter(d, &q, filt))
                .collect();

            cb.set_text(&format_device_tree_count_badge(
                matched_pcie.len(),
                matched_usb.len(),
                loc,
            ));

            if matched_pcie.is_empty() && matched_usb.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未找到匹配的 PCIe 或 USB 设备。",
                    "No matching PCIe or USB devices found.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            if filt.includes_pcie() && !matched_pcie.is_empty() {
                render_pcie_section(&lb, &matched_pcie, loc);
            }
            if filt.includes_usb() && !matched_usb.is_empty() {
                render_usb_section(&lb, &matched_usb, loc);
            }
        })
    };

    for (target, btn) in built_filters {
        let filt_r = Rc::clone(&active_filter);
        let all_b = Rc::clone(&filter_btns);
        let render_fn = Rc::clone(&render_tree);
        btn.connect_clicked(move |_| {
            filt_r.set(target);
            for (f, b_weak) in all_b.iter() {
                if let Some(b) = b_weak.upgrade() {
                    set_pill_active(&b, *f == target);
                }
            }
            render_fn();
        });
    }

    {
        let render_fn = Rc::clone(&render_tree);
        search_entry.connect_search_changed(move |_| render_fn());
    }

    let run_probe: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let snap_r = Rc::clone(&cached_snap);
        let busy_p = Rc::clone(&probe_busy);
        let render_fn = Rc::clone(&render_tree);
        let btn_rf = refresh_btn.downgrade();
        let badge_rf = count_badge.downgrade();
        Rc::new(move || {
            if busy_p.replace(true) {
                return;
            }
            if let Some(btn) = btn_rf.upgrade() {
                btn.set_sensitive(false);
            }
            let btn_done = btn_rf.clone();
            let badge_done = badge_rf.clone();
            let busy_done = Rc::clone(&busy_p);
            let coord_done = coord_p.clone();
            let snap_done = Rc::clone(&snap_r);
            let render_done = Rc::clone(&render_fn);
            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::task::spawn_blocking(collect_device_tree_snapshot)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    if let Some(btn) = btn_done.upgrade() {
                        btn.set_sensitive(true);
                    }
                    match res {
                        Ok(snap) => {
                            *snap_done.borrow_mut() = Some(snap);
                            render_done();
                        }
                        Err(err) => {
                            if let Some(badge) = badge_done.upgrade() {
                                set_badge_state(
                                    &badge,
                                    BadgeKind::Warn,
                                    tr(loc, "探测失败", "Probe Failed"),
                                );
                                badge.set_tooltip_text(Some(&err));
                            }
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("扫描硬件设备拓扑失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed scanning hardware device tree: {err}")
                                }
                            });
                        }
                    }
                },
            );
        })
    };

    {
        let rp = Rc::clone(&run_probe);
        refresh_btn.connect_clicked(move |_| rp());
    }

    {
        let snap_r = Rc::clone(&cached_snap);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let pv_w = preview_lbl.downgrade();
        copy_diag_btn.connect_clicked(move |btn| {
            let cached_text = snap_r
                .borrow()
                .as_ref()
                .map(|s| s.sanitized_report.clone())
                .filter(|s| !s.is_empty());
            if let Some(report) = cached_text {
                btn.display().clipboard().set_text(&report);
                coord_c.toast(tr(
                    loc,
                    "已复制脱敏诊断报告到剪贴板。",
                    "Copied sanitized diagnostic report to clipboard.",
                ));
                return;
            }
            let btn_fin = btn.downgrade();
            let pv_fin = pv_w.clone();
            let coord_fin = coord_c.clone();
            let snap_fin = Rc::clone(&snap_r);
            btn.set_sensitive(false);
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(generate_sanitized_diagnostic_report)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(b) = btn_fin.upgrade() {
                        b.set_sensitive(true);
                    }
                    match res {
                        Ok(report) if !report.is_empty() => {
                            if let Some(b) = btn_fin.upgrade() {
                                b.display().clipboard().set_text(&report);
                            }
                            if let Some(pv) = pv_fin.upgrade() {
                                pv.set_text(&report);
                            }
                            if let Some(ref mut s) = *snap_fin.borrow_mut() {
                                s.sanitized_report = report;
                            }
                            coord_fin.toast(tr(
                                loc,
                                "已复制脱敏诊断报告到剪贴板。",
                                "Copied sanitized diagnostic report to clipboard.",
                            ));
                        }
                        Ok(_) => {
                            coord_fin.toast(tr(
                                loc,
                                "未能生成脱敏诊断报告（内容为空）。",
                                "Diagnostic report generation returned empty content.",
                            ));
                        }
                        Err(err) => {
                            coord_fin.toast(&match loc {
                                UiLocale::ZhCn => format!("生成脱敏诊断报告失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed generating diagnostic report: {err}")
                                }
                            });
                        }
                    }
                },
            );
        });
    }

    run_probe();
    card
}
