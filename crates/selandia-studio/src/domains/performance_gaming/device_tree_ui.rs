//! Domain 6 Submodule — PCIe / IOMMU & USB Hardware Device Tree Card (`perf-device-tree`)
//! and One-Click Sanitized Diagnostic Report Export.
//!
//! - **What this file owns**:
//!   1. Card `"perf-device-tree"` (sub-tab `"sensors"`):
//!      - Live searchable PCIe device list (`probe_pcie_devices`) displaying vendor/device model,
//!        PCI class, BDF slot, kernel driver, PCIe link summary (`GenX xY`), runtime power status,
//!        and `IOMMU` group badge for passthrough / VFIO diagnostics.
//!      - Live searchable USB topology & speed tree (`probe_usb_tree`) displaying bus path,
//!        VID:PID, manufacturer/product, speed badge (`Mbps`), bound child interface drivers, and
//!        `power/control` state.
//!      - **Copy Sanitized Diagnostic Report** button + collapsible preview generating a redacted
//!        Markdown report (`generate_sanitized_diagnostic_report`) safe for forums and bug reports.
//! - **Explicitly does NOT touch**: Never invokes `lspci`, `lsusb`, or `pkexec`, never mutates
//!   `/sys` or `/etc`, never performs blocking sysfs scans on the GTK main thread, and never
//!   exposes unredacted usernames, `$HOME` paths, serial numbers, MACs, or IP addresses.
//! - **Fault-isolation & safety boundaries**: Uses `coord.spawn_scoped` for async background
//!   probing; all raw hardware vendor/model/driver/BDF strings carry `"nyx-user-content"` so
//!   strict single-language UI copy auditing remains 100% pure across `zh_CN` and `en_US`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    PcieDeviceInfo, UsbDeviceNode, generate_sanitized_diagnostic_report, probe_pcie_devices,
    probe_usb_tree,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    make_pill_button, score_search_match, set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Scope filter for `"perf-device-tree"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceTreeFilter {
    All,
    Pcie,
    IommuGrouped,
    Usb,
}

impl DeviceTreeFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Pcie, Self::IommuGrouped, Self::Usb];

    pub fn label(self, loc: UiLocale) -> &'static str {
        match self {
            Self::All => tr(loc, "全部设备", "All"),
            Self::Pcie => tr(loc, "仅 PCIe", "PCIe"),
            Self::IommuGrouped => tr(loc, "IOMMU 分组", "IOMMU Groups"),
            Self::Usb => tr(loc, "仅 USB", "USB"),
        }
    }

    pub fn includes_pcie(self) -> bool {
        matches!(self, Self::All | Self::Pcie | Self::IommuGrouped)
    }

    pub fn includes_usb(self) -> bool {
        matches!(self, Self::All | Self::Usb)
    }
}

#[derive(Debug, Clone, Default)]
struct DeviceTreeSnapshot {
    pcie: Vec<PcieDeviceInfo>,
    usb: Vec<UsbDeviceNode>,
    sanitized_report: String,
}

fn collect_device_tree_snapshot() -> DeviceTreeSnapshot {
    DeviceTreeSnapshot {
        pcie: probe_pcie_devices(),
        usb: probe_usb_tree(),
        sanitized_report: generate_sanitized_diagnostic_report(),
    }
}

/// Pure matcher determining whether a PCIe device passes the active search query & filter pill.
pub fn pcie_matches_filter(dev: &PcieDeviceInfo, query: &str, filter: DeviceTreeFilter) -> bool {
    if !filter.includes_pcie() {
        return false;
    }
    if filter == DeviceTreeFilter::IommuGrouped && dev.iommu_group.is_none() {
        return false;
    }
    let vid_did = format!("{}:{}", dev.vendor_id, dev.device_id);
    let drv = dev.driver.as_deref().unwrap_or("");
    let iommu_str = dev
        .iommu_group
        .map_or_else(String::new, |g| format!("iommu {g} #{g}"));
    let link_str = dev.link_summary().unwrap_or_default();
    score_search_match(
        query,
        &[&dev.device_name, &dev.vendor_name, &dev.bdf, &vid_did],
        &[&dev.class_name, &dev.class_code, drv, &iommu_str, &link_str],
    )
    .is_some()
}

/// Pure matcher determining whether a USB device passes the active search query & filter pill.
pub fn usb_matches_filter(dev: &UsbDeviceNode, query: &str, filter: DeviceTreeFilter) -> bool {
    if !filter.includes_usb() {
        return false;
    }
    let vid_pid = format!("{}:{}", dev.vendor_id, dev.product_id);
    let drivers_joined = dev.interface_drivers.join(" ");
    let speed_str = dev
        .speed_mbps
        .as_deref()
        .map_or_else(String::new, |s| format!("{s} mbps"));
    score_search_match(
        query,
        &[&dev.product_name, &dev.manufacturer, &dev.sysfs_id, &vid_pid],
        &[&drivers_joined, &speed_str, &dev.power_control],
    )
    .is_some()
}

fn format_device_tree_count_badge(pcie_n: usize, usb_n: usize, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("{pcie_n} 项 PCIe · {usb_n} 项 USB"),
        UiLocale::EnUs => format!("{pcie_n} PCIe · {usb_n} USB"),
    }
}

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
    count_badge.add_css_class("nyx-badge");
    count_badge.add_css_class("nyx-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新拓扑", "Refresh"), false);

    let copy_diag_btn = gtk4::Button::with_label(tr(
        loc,
        "复制脱敏诊断报告",
        "Copy Sanitized Report",
    ));
    copy_diag_btn.add_css_class("nyx-action-primary");
    copy_diag_btn.set_tooltip_text(Some(tr(
        loc,
        "生成涵盖系统、处理器、显卡、PCIe 与 USB 的脱敏诊断报告并复制到剪贴板，自动隐去用户名、主目录路径、序列号、MAC 与 IP 地址",
        "Generate a sanitized Markdown report covering OS, CPU, GPU, PCIe, and USB with usernames, home paths, serials, MACs, and IPs redacted",
    )));
    set_pointer(&copy_diag_btn);

    actions.append(&count_badge);
    actions.append(&refresh_btn);
    actions.append(&copy_diag_btn);

    // Search + filter bar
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
    let filter_btns: Rc<RefCell<Vec<(DeviceTreeFilter, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for filt in DeviceTreeFilter::ALL {
        let btn = make_pill_button(filt.label(loc), filt == DeviceTreeFilter::All);
        filter_bar.insert(&btn, -1);
        if let Some(child) = filter_bar.last_child() {
            // Prevent FlowBoxChild double-Tab focus trap.
            child.set_focusable(false);
        }
        filter_btns.borrow_mut().push((filt, btn));
    }
    body.append(&filter_bar);

    // Collapsible sanitized report preview
    let preview_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在生成脱敏诊断报告预览…",
        "Generating sanitized diagnostic report preview...",
    )));
    preview_lbl.add_css_class("nyx-caption");
    preview_lbl.add_css_class("nyx-tabular");
    preview_lbl.add_css_class("nyx-user-content");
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
    preview_scroller.add_css_class("nyx-subcard");

    let preview_expander = gtk4::Expander::builder()
        .label(tr(
            loc,
            "预览脱敏诊断报告",
            "Preview Sanitized Diagnostic Report",
        ))
        .expanded(false)
        .child(&preview_scroller)
        .build();
    set_pointer(&preview_expander);
    body.append(&preview_expander);

    // Scrollable device tree list
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let loading_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台扫描 PCIe / IOMMU 与 USB 硬件设备树…",
        "Scanning PCIe / IOMMU and USB device tree in the background...",
    )));
    loading_lbl.add_css_class("nyx-caption");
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

    let render_tree: Rc<dyn Fn()> = {
        let snap_r = Rc::clone(&cached_snap);
        let filt_r = Rc::clone(&active_filter);
        let search_w = search_entry.clone();
        let lb = list_box;
        let cb = count_badge.clone();
        let pv = preview_lbl;

        Rc::new(move || {
            clear_box_children(&lb);
            let snap_guard = snap_r.borrow();
            let Some(ref snap) = *snap_guard else {
                cb.set_text(tr(loc, "探测中…", "Probing..."));
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在后台扫描 PCIe / IOMMU 与 USB 硬件设备树…",
                    "Scanning PCIe / IOMMU and USB device tree in the background...",
                )));
                lbl.add_css_class("nyx-caption");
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
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            if filt.includes_pcie() && !matched_pcie.is_empty() {
                let pcie_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                pcie_hdr.set_margin_top(2);
                let h_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "PCIe 与 IOMMU 设备",
                    "PCIe & IOMMU Devices",
                )));
                h_lbl.add_css_class("nyx-nav-title");
                h_lbl.set_halign(gtk4::Align::Start);
                h_lbl.set_hexpand(true);

                let h_cnt = gtk4::Label::new(Some(&match loc {
                    UiLocale::ZhCn => format!("{} 项", matched_pcie.len()),
                    UiLocale::EnUs => format!("{} devices", matched_pcie.len()),
                }));
                h_cnt.add_css_class("nyx-badge");
                h_cnt.add_css_class("nyx-tabular");
                pcie_hdr.append(&h_lbl);
                pcie_hdr.append(&h_cnt);
                lb.append(&pcie_hdr);

                for dev in matched_pcie {
                    let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                    row.add_css_class("nyx-stream-row");

                    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    let dev_lbl = gtk4::Label::new(Some(&dev.device_name));
                    dev_lbl.add_css_class("nyx-nav-title");
                    dev_lbl.add_css_class("nyx-user-content");
                    dev_lbl.set_halign(gtk4::Align::Start);
                    dev_lbl.set_hexpand(true);
                    configure_ellipsize(&dev_lbl, 42);

                    let bdf_badge = gtk4::Label::new(Some(&dev.bdf));
                    bdf_badge.add_css_class("nyx-badge");
                    bdf_badge.add_css_class("nyx-tabular");
                    bdf_badge.add_css_class("nyx-user-content");

                    let id_badge =
                        gtk4::Label::new(Some(&format!("{}:{}", dev.vendor_id, dev.device_id)));
                    id_badge.add_css_class("nyx-badge");
                    id_badge.add_css_class("nyx-tabular");
                    id_badge.add_css_class("nyx-user-content");

                    top.append(&dev_lbl);
                    top.append(&bdf_badge);
                    top.append(&id_badge);

                    if let Some(group_id) = dev.iommu_group {
                        let iommu_badge = gtk4::Label::new(None);
                        set_badge_state(
                            &iommu_badge,
                            BadgeKind::Accent,
                            &format!("IOMMU #{group_id}"),
                        );
                        iommu_badge.add_css_class("nyx-tabular");
                        top.append(&iommu_badge);
                    }
                    row.append(&top);

                    let bot = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    let sub_lbl = gtk4::Label::new(Some(&format!(
                        "{} · {}",
                        dev.vendor_name, dev.class_name
                    )));
                    sub_lbl.add_css_class("nyx-caption");
                    sub_lbl.add_css_class("nyx-user-content");
                    sub_lbl.set_halign(gtk4::Align::Start);
                    sub_lbl.set_hexpand(true);
                    configure_ellipsize(&sub_lbl, 48);
                    bot.append(&sub_lbl);

                    let drv_badge = gtk4::Label::new(None);
                    if let Some(ref drv) = dev.driver {
                        set_badge_state(&drv_badge, BadgeKind::Ok, drv);
                        drv_badge.add_css_class("nyx-user-content");
                    } else {
                        set_badge_state(
                            &drv_badge,
                            BadgeKind::Neutral,
                            tr(loc, "未绑定驱动", "Unbound"),
                        );
                    }
                    bot.append(&drv_badge);

                    if let Some(link) = dev.link_summary() {
                        let link_badge = gtk4::Label::new(Some(&link));
                        link_badge.add_css_class("nyx-badge");
                        link_badge.add_css_class("nyx-tabular");
                        link_badge.add_css_class("nyx-user-content");
                        bot.append(&link_badge);
                    }
                    if let Some(ref pwr) = dev.runtime_status {
                        let pwr_badge = gtk4::Label::new(Some(pwr));
                        pwr_badge.add_css_class("nyx-badge");
                        pwr_badge.add_css_class("nyx-user-content");
                        bot.append(&pwr_badge);
                    }
                    row.append(&bot);
                    lb.append(&row);
                }
            }

            if filt.includes_usb() && !matched_usb.is_empty() {
                let usb_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                usb_hdr.set_margin_top(6);
                let h_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "USB 拓扑与传输速率",
                    "USB Topology & Bus Speeds",
                )));
                h_lbl.add_css_class("nyx-nav-title");
                h_lbl.set_halign(gtk4::Align::Start);
                h_lbl.set_hexpand(true);

                let h_cnt = gtk4::Label::new(Some(&match loc {
                    UiLocale::ZhCn => format!("{} 项", matched_usb.len()),
                    UiLocale::EnUs => format!("{} devices", matched_usb.len()),
                }));
                h_cnt.add_css_class("nyx-badge");
                h_cnt.add_css_class("nyx-tabular");
                usb_hdr.append(&h_lbl);
                usb_hdr.append(&h_cnt);
                lb.append(&usb_hdr);

                for usb in matched_usb {
                    let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                    row.add_css_class("nyx-stream-row");

                    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    let title_lbl = gtk4::Label::new(Some(&format!(
                        "{} · {}",
                        usb.manufacturer, usb.product_name
                    )));
                    title_lbl.add_css_class("nyx-nav-title");
                    title_lbl.add_css_class("nyx-user-content");
                    title_lbl.set_halign(gtk4::Align::Start);
                    title_lbl.set_hexpand(true);
                    configure_ellipsize(&title_lbl, 40);

                    let bus_badge = gtk4::Label::new(Some(&usb.sysfs_id));
                    bus_badge.add_css_class("nyx-badge");
                    bus_badge.add_css_class("nyx-tabular");
                    bus_badge.add_css_class("nyx-user-content");

                    let vid_pid_badge =
                        gtk4::Label::new(Some(&format!("{}:{}", usb.vendor_id, usb.product_id)));
                    vid_pid_badge.add_css_class("nyx-badge");
                    vid_pid_badge.add_css_class("nyx-tabular");
                    vid_pid_badge.add_css_class("nyx-user-content");

                    top.append(&title_lbl);
                    top.append(&bus_badge);
                    top.append(&vid_pid_badge);

                    if usb.is_root_hub {
                        let hub_badge =
                            gtk4::Label::new(Some(tr(loc, "根集线器", "Root Hub")));
                        hub_badge.add_css_class("nyx-badge");
                        top.append(&hub_badge);
                    }

                    if let Some(ref spd) = usb.speed_mbps {
                        let speed_val = spd.parse::<f64>().unwrap_or(0.0);
                        let kind = if speed_val >= 5000.0 {
                            BadgeKind::Accent
                        } else if speed_val >= 480.0 {
                            BadgeKind::Ok
                        } else {
                            BadgeKind::Neutral
                        };
                        let spd_badge = gtk4::Label::new(None);
                        set_badge_state(&spd_badge, kind, &format!("{spd} Mbps"));
                        spd_badge.add_css_class("nyx-tabular");
                        top.append(&spd_badge);
                    }
                    row.append(&top);

                    let bot = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    if usb.interface_drivers.is_empty() {
                        let no_drv = gtk4::Label::new(Some(tr(
                            loc,
                            "无绑定接口驱动",
                            "No Interface Driver",
                        )));
                        no_drv.add_css_class("nyx-caption");
                        no_drv.set_halign(gtk4::Align::Start);
                        bot.append(&no_drv);
                    } else {
                        const MAX_USB_DRIVERS: usize = 4;
                        for drv in usb.interface_drivers.iter().take(MAX_USB_DRIVERS) {
                            let drv_b = gtk4::Label::new(None);
                            set_badge_state(&drv_b, BadgeKind::Ok, drv);
                            drv_b.add_css_class("nyx-user-content");
                            bot.append(&drv_b);
                        }
                        if usb.interface_drivers.len() > MAX_USB_DRIVERS {
                            let extra = usb.interface_drivers.len() - MAX_USB_DRIVERS;
                            let more_b = gtk4::Label::new(Some(&format!("+{extra}")));
                            more_b.add_css_class("nyx-badge");
                            more_b.add_css_class("nyx-tabular");
                            bot.append(&more_b);
                        }
                    }

                    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                    spacer.set_hexpand(true);
                    bot.append(&spacer);

                    let pwr_k = gtk4::Label::new(Some(tr(loc, "电源：", "Power:")));
                    pwr_k.add_css_class("nyx-caption");
                    let pwr_v = gtk4::Label::new(Some(&usb.power_control));
                    pwr_v.add_css_class("nyx-badge");
                    pwr_v.add_css_class("nyx-user-content");
                    bot.append(&pwr_k);
                    bot.append(&pwr_v);

                    row.append(&bot);
                    lb.append(&row);
                }
            }
        })
    };

    for (filt, btn) in filter_btns.borrow().iter() {
        let target = *filt;
        let filt_r = Rc::clone(&active_filter);
        let all_b = Rc::clone(&filter_btns);
        let render_fn = Rc::clone(&render_tree);
        btn.connect_clicked(move |_| {
            filt_r.set(target);
            for (f, b) in all_b.borrow().iter() {
                set_pill_active(b, *f == target);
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
        let render_fn = Rc::clone(&render_tree);
        let btn_rf = refresh_btn.clone();
        let badge_rf = count_badge;
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let badge_done = badge_rf.clone();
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
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(snap) => {
                            *snap_done.borrow_mut() = Some(snap);
                            render_done();
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Warn,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("扫描硬件设备拓扑失败：{err}"),
                                UiLocale::EnUs => format!("Failed scanning hardware device tree: {err}"),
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
            let btn_fin = btn.clone();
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
                    btn_fin.set_sensitive(true);
                    match res {
                        Ok(report) if !report.is_empty() => {
                            btn_fin.display().clipboard().set_text(&report);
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

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn device_tree_filter_labels_and_badges_obey_single_language_copy() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for f in DeviceTreeFilter::ALL {
                let lbl = f.label(loc);
                assert!(
                    validate_single_language_copy(loc, lbl).is_ok(),
                    "filter label violation ({loc:?}): {lbl:?}"
                );
            }
            let badge = format_device_tree_count_badge(18, 6, loc);
            assert!(
                validate_single_language_copy(loc, &badge).is_ok(),
                "count badge violation ({loc:?}): {badge:?}"
            );
            let iommu = "IOMMU #14";
            assert!(
                validate_single_language_copy(loc, iommu).is_ok(),
                "IOMMU badge violation ({loc:?}): {iommu:?}"
            );
            let spd = "5000 Mbps";
            assert!(
                validate_single_language_copy(loc, spd).is_ok(),
                "Mbps badge violation ({loc:?}): {spd:?}"
            );
        }
    }

    #[test]
    fn pcie_and_usb_filter_matchers_filter_by_iommu_driver_and_query() {
        let pcie_gpu = PcieDeviceInfo {
            bdf: "0000:03:00.0".into(),
            vendor_id: "8086".into(),
            device_id: "e20b".into(),
            class_code: "0x030000".into(),
            class_name: "VGA compatible controller".into(),
            vendor_name: "Intel Corporation".into(),
            device_name: "Arc B580".into(),
            driver: Some("xe".into()),
            current_link_speed: Some("16.0 GT/s PCIe".into()),
            current_link_width: Some(8),
            runtime_status: Some("active".into()),
            iommu_group: Some(14),
        };
        let pcie_ungrouped = PcieDeviceInfo {
            bdf: "0000:00:00.0".into(),
            vendor_id: "8086".into(),
            device_id: "7d00".into(),
            class_code: "0x060000".into(),
            class_name: "Host bridge".into(),
            vendor_name: "Intel Corporation".into(),
            device_name: "Host Bridge".into(),
            driver: None,
            current_link_speed: None,
            current_link_width: None,
            runtime_status: None,
            iommu_group: None,
        };
        assert!(pcie_matches_filter(&pcie_gpu, "14", DeviceTreeFilter::IommuGrouped));
        assert!(pcie_matches_filter(&pcie_gpu, "xe", DeviceTreeFilter::Pcie));
        assert!(!pcie_matches_filter(
            &pcie_ungrouped,
            "",
            DeviceTreeFilter::IommuGrouped
        ));
        assert!(!pcie_matches_filter(&pcie_gpu, "", DeviceTreeFilter::Usb));

        let usb = UsbDeviceNode {
            sysfs_id: "3-10.4".into(),
            vendor_id: "1532".into(),
            product_id: "00c5".into(),
            manufacturer: "Razer".into(),
            product_name: "DeathAdder V3".into(),
            speed_mbps: Some("1000".into()),
            power_control: "on".into(),
            interface_drivers: vec!["usbhid".into()],
            is_root_hub: false,
        };
        assert!(usb_matches_filter(&usb, "usbhid", DeviceTreeFilter::Usb));
        assert!(usb_matches_filter(&usb, "1532:00c5", DeviceTreeFilter::All));
        assert!(!usb_matches_filter(&usb, "", DeviceTreeFilter::Pcie));
    }
}
