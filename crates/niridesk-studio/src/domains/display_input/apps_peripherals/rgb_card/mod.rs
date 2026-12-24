//! Card `"hardware-rgb-peripherals"`: ENE MS-ARGB motherboard lighting, Razer wireless mouse
//! controls, Polkit udev rule installer, and read-only rescan loop.
//!
//! Decomposed into cohesive submodules under `apps_peripherals/rgb_card/`:
//! - `ene_section`: motherboard ARGB subsection with weak-ref-broken mutual button cycles.
//! - `probe_and_udev`: `apply_probe_to_ui`, Polkit udev rule installer, and rescan wiring using
//!   `glib::WeakRef` to eliminate strong closure cycles.

mod ene_section;
mod probe_and_udev;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::AccessStatus;

use super::rgb_helpers::{
    format_rgb_summary_badge, select_ene_argb_device, select_razer_control_device,
};
use super::rgb_razer_section::{RazerSectionHandles, build_razer_subsection};
use ene_section::build_ene_subsection;
use probe_and_udev::{ProbeUiHandles, needs_udev_rule, wire_probe_and_udev_controls};
use crate::domains::{DomainCoordinator, build_list, build_section_card, safe_icon, set_badge_state, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::display_input) fn build_hardware_rgb_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (rgb_card, rgb_actions, rgb_body) = build_section_card(
        tr(loc, "硬件灯效与外设", "Hardware Lighting & Peripherals"),
        Some(tr(
            loc,
            "通过 niridesk-rgb 直连控制主板 ARGB 灯光并与当前 NiriDesk 主题强调色同步，配置 Razer 无线鼠标 DPI、回报率与无线休眠。",
            "Direct Linux hidraw control via niridesk-rgb for ENE MS-ARGB motherboard lighting (0cf2:7750) with theme sync and Razer DeathAdder V3 HyperSpeed (1532:00c5) settings.",
        )),
    );

    let (sum_kind, sum_txt) = format_rgb_summary_badge(initial.hidraw_devices.as_deref(), loc);
    let summary_badge = gtk4::Label::new(None);
    set_badge_state(&summary_badge, sum_kind, &sum_txt);
    rgb_actions.append(&summary_badge);

    let init_ene = initial
        .hidraw_devices
        .as_deref()
        .and_then(select_ene_argb_device);
    let init_razer = initial
        .hidraw_devices
        .as_deref()
        .and_then(select_razer_control_device);

    let install_udev_btn =
        gtk4::Button::with_label(tr(loc, "安装权限规则", "Install udev Rule"));
    install_udev_btn.add_css_class("nd-action-primary");
    install_udev_btn.set_tooltip_text(Some(tr(
        loc,
        "通过 Polkit 一键安装 /etc/udev/rules.d/65-niridesk-rgb.rules 并重新加载 udev",
        "Install /etc/udev/rules.d/65-niridesk-rgb.rules and reload udev via Polkit",
    )));
    install_udev_btn.set_visible(needs_udev_rule(
        init_ene.map(|d| d.permissions.status),
        init_razer.map(|d| d.permissions.status),
    ));
    install_udev_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&install_udev_btn);
    rgb_actions.append(&install_udev_btn);

    let rescan_btn = gtk4::Button::with_label(tr(loc, "重新扫描", "Rescan"));
    rescan_btn.add_css_class("nd-pill-btn");
    rescan_btn.set_tooltip_text(Some(tr(
        loc,
        "只读重新探测 /sys/class/hidraw 外设与权限状态（不向硬件写入任何数据）",
        "Read-only rescan of /sys/class/hidraw devices and udev permissions (zero hardware writes)",
    )));
    set_pointer(&rescan_btn);
    rgb_actions.append(&rescan_btn);

    let ene_dev_path: Rc<RefCell<Option<PathBuf>>> =
        Rc::new(RefCell::new(init_ene.map(|d| d.dev_path.clone())));
    let ene_access: Rc<Cell<Option<AccessStatus>>> =
        Rc::new(Cell::new(init_ene.map(|d| d.permissions.status)));
    let razer_dev_path: Rc<RefCell<Option<PathBuf>>> =
        Rc::new(RefCell::new(init_razer.map(|d| d.dev_path.clone())));
    let razer_access: Rc<Cell<Option<AccessStatus>>> =
        Rc::new(Cell::new(init_razer.map(|d| d.permissions.status)));

    // Graceful empty-hardware notice shown when neither ENE ARGB nor Razer mouse is attached
    let empty_hw_box = build_list();
    let empty_hw_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    empty_hw_row.add_css_class("nd-row");
    let empty_hw_icon = safe_icon(
        Some("preferences-desktop-peripherals-symbolic"),
        "emblem-system-symbolic",
    );
    empty_hw_icon.set_pixel_size(16);
    empty_hw_icon.add_css_class("nd-nav-icon");
    let empty_hw_lbl = gtk4::Label::new(Some(tr(
        loc,
        "当前主机未检测到受支持的直连主板 ARGB 控制器或 Razer 无线鼠标；连接对应设备后点击「重新扫描」即可显示专属控制面板。",
        "No supported direct-HID motherboard ARGB controller or Razer wireless mouse detected on this host; click Rescan after connecting compatible hardware.",
    )));
    empty_hw_lbl.add_css_class("nd-caption");
    empty_hw_lbl.set_halign(gtk4::Align::Start);
    empty_hw_lbl.set_wrap(true);
    empty_hw_lbl.set_xalign(0.0);
    empty_hw_row.append(&empty_hw_icon);
    empty_hw_row.append(&empty_hw_lbl);
    empty_hw_box.append(&empty_hw_row);
    empty_hw_box.set_visible(init_ene.is_none() && init_razer.is_none());
    rgb_body.append(&empty_hw_box);

    let ene = build_ene_subsection(
        runtime,
        coord,
        &rgb_body,
        init_ene,
        &ene_dev_path,
        &ene_access,
        loc,
    );

    let RazerSectionHandles {
        razer_box,
        razer_batt_badge,
        razer_status_badge,
        razer_udev_hint,
        read_razer_btn,
        apply_razer_btn,
        trigger_razer_read,
    } = build_razer_subsection(
        runtime,
        coord,
        &rgb_body,
        init_razer,
        &razer_dev_path,
        &razer_access,
        loc,
    );

    wire_probe_and_udev_controls(
        runtime,
        initial,
        coord,
        ProbeUiHandles {
            summary_badge,
            ene_status_badge: ene.ene_status_badge,
            razer_status_badge,
            razer_batt_badge,
            razer_udev_hint,
            ene_box: ene.ene_box,
            razer_box,
            empty_hw_box,
            sync_theme_btn: ene.sync_theme_btn,
            apply_ene_btn: ene.apply_ene_btn,
            read_razer_btn,
            apply_razer_btn,
            install_udev_btn,
            rescan_btn,
            ene_dev_path,
            ene_access,
            razer_dev_path,
            razer_access,
            trigger_razer_read,
        },
        loc,
    );

    rgb_card
}
