//! Domain 6 Submodule — Full-System `hwmon` Thermal & Fan Matrix, USB Peripheral
//! Anti-Autosuspend (`udev`), Laptop Battery Charge Thresholds, and `logind` Power/Lid Policy.
//!
//! - **What this file owns**:
//!   1. Card `"perf-hwmon-matrix"` (sub-tab `"sensors"`):
//!      - Live full-system `hwmon` thermal & fan RPM matrix (`probe_all_hwmon_sensors`) with
//!        category filter pills (`All` / `CPU` / `GPU` / `Storage` / `Fans & Board`), Refresh
//!        button, color-coded thermal severity badges/level bars, and graceful empty-state.
//!   2. Card `"perf-usb-power"` (sub-tab `"power-usb"`):
//!      - USB peripheral anti-disconnect manager (`probe_usb_peripherals` +
//!        `set_usb_no_autosuspend_via_polkit`) with per-device `"Prevent Autosuspend"` switches.
//!      - Laptop battery charge limit (`60%` / `80%` / `100%` + boot persistence via
//!        `set_battery_charge_threshold_via_polkit`) with clean desktop graceful degradation.
//!      - Hardware power button & laptop lid `logind` policy dropdowns + Polkit Apply
//!        (`apply_logind_power_policy_via_polkit`).
//! - **Explicitly does NOT touch**: Never writes `/etc` or invokes `pkexec` inside unit tests or
//!   `read_only_mode`, never runs blocking `systemctl` probes on the GTK main thread, and never
//!   handles wireless peripheral battery telemetry, BlueZ experimental config, or
//!   `65-selandia-rgb.rules` (`wireless_battery.rs`).
//! - **Fault-isolation & safety boundaries**: Every probe and Polkit invocation runs asynchronously
//!   via `coord.spawn_scoped`; raw device/chip/sensor strings carry `"nyx-user-content"`; switches
//!   revert atomically when Polkit is cancelled or rejected. (`format_polkit_err` is shared with
//!   sibling Domain 6 submodules via `pub(super)`.)

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    BATTERY_THRESHOLD_TMPFILES_PATH, HwmonSensorReading, PowerHardwareStatus, PowerKeyAction,
    SensorCategory, SystemOpsError, UsbPeripheralInfo, apply_logind_power_policy_via_polkit,
    probe_all_hwmon_sensors, probe_power_hardware_status, probe_usb_peripherals,
    set_battery_charge_threshold_via_polkit, set_usb_no_autosuspend_via_polkit,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    make_pill_button, set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
type RefreshWeakSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

/// UI filter category for `"perf-hwmon-matrix"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwmonFilter {
    All,
    Cpu,
    Gpu,
    Storage,
    FansAndBoard,
}

impl HwmonFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Cpu,
        Self::Gpu,
        Self::Storage,
        Self::FansAndBoard,
    ];

    pub fn label(self, loc: UiLocale) -> &'static str {
        match self {
            Self::All => tr(loc, "全部", "All"),
            Self::Cpu => tr(loc, "CPU", "CPU"),
            Self::Gpu => tr(loc, "GPU", "GPU"),
            Self::Storage => tr(loc, "存储", "Storage"),
            Self::FansAndBoard => tr(loc, "风扇与主板", "Fans & Board"),
        }
    }

    pub fn matches(self, sensor: &HwmonSensorReading) -> bool {
        match self {
            Self::All => true,
            Self::Cpu => sensor.category == SensorCategory::Cpu,
            Self::Gpu => sensor.category == SensorCategory::Gpu,
            Self::Storage => sensor.category == SensorCategory::Storage,
            Self::FansAndBoard => {
                matches!(
                    sensor.category,
                    SensorCategory::Motherboard | SensorCategory::Other
                ) || sensor.fan_rpm.is_some()
            }
        }
    }
}

/// Thermal severity classification for a temperature reading (`°C`).
pub fn classify_temp_severity(
    temp_c: f32,
    category: SensorCategory,
    loc: UiLocale,
) -> (BadgeKind, &'static str, f64) {
    let (warn_c, crit_c) = if category == SensorCategory::Storage {
        (70.0_f32, 82.0_f32)
    } else {
        (75.0_f32, 90.0_f32)
    };
    let frac = f64::from((temp_c / 105.0).clamp(0.0, 1.0));
    if temp_c >= crit_c {
        (BadgeKind::Err, tr(loc, "高温告警", "Critical"), frac)
    } else if temp_c >= warn_c {
        (BadgeKind::Warn, tr(loc, "温升注意", "Warm"), frac)
    } else {
        (BadgeKind::Ok, tr(loc, "正常", "Normal"), frac)
    }
}

#[derive(Debug, Clone)]
struct UsbPowerSnapshot {
    usb_devices: Vec<UsbPeripheralInfo>,
    power_hw: PowerHardwareStatus,
    battery_persisted_conf: bool,
}

fn probe_usb_power_snapshot() -> UsbPowerSnapshot {
    UsbPowerSnapshot {
        usb_devices: probe_usb_peripherals(),
        power_hw: probe_power_hardware_status(),
        battery_persisted_conf: Path::new(BATTERY_THRESHOLD_TMPFILES_PATH).is_file(),
    }
}

pub(super) fn format_polkit_err(
    err: &SystemOpsError,
    cancel_zh: &'static str,
    cancel_en: &'static str,
    fail_zh: &'static str,
    fail_en: &'static str,
    loc: UiLocale,
) -> String {
    match err {
        SystemOpsError::PermissionDenied(_) => tr(loc, cancel_zh, cancel_en).to_string(),
        other => match loc {
            UiLocale::ZhCn => format!("{fail_zh}：{other}"),
            UiLocale::EnUs => format!("{fail_en}: {other}"),
        },
    }
}

// ============================================================================
// Card "perf-hwmon-matrix" (Sub-tab "sensors")
// ============================================================================

/// Build Card `"perf-hwmon-matrix"` for Sub-Tab 2 (`"sensors"`).
pub fn build_hwmon_matrix_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "全系统 hwmon 温度与风扇矩阵",
            "Full-System hwmon Thermal & Fan Matrix",
        ),
        Some(tr(
            loc,
            "实时读取处理器、显卡、固态存储与主板芯片传感器温度与风扇转速。",
            "Inspect live CPU, GPU, NVMe storage, and motherboard thermal and fan RPM telemetry from hwmon.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    count_badge.add_css_class("nyx-badge");
    count_badge.add_css_class("nyx-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新传感器", "Refresh"), false);
    actions.append(&count_badge);
    actions.append(&refresh_btn);

    // Filter pills row
    let active_filter = Rc::new(Cell::new(HwmonFilter::All));
    let filter_bar = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    let filter_btns: Rc<RefCell<Vec<(HwmonFilter, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for f in HwmonFilter::ALL {
        let btn = make_pill_button(f.label(loc), f == HwmonFilter::All);
        filter_bar.insert(&btn, -1);
        if let Some(child) = filter_bar.last_child() {
            child.set_focusable(false);
        }
        filter_btns.borrow_mut().push((f, btn));
    }
    body.append(&filter_bar);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台采集全系统 hwmon 传感器数据…",
        "Collecting full-system hwmon sensor telemetry in the background...",
    )));
    init_lbl.add_css_class("nyx-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&init_lbl);

    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(180)
        .max_content_height(380)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    let cached_sensors: Rc<RefCell<Vec<HwmonSensorReading>>> = Rc::new(RefCell::new(Vec::new()));
    let probed_once = Rc::new(Cell::new(false));

    let render_sensors: Rc<dyn Fn()> = {
        let data_r = Rc::clone(&cached_sensors);
        let probed_r = Rc::clone(&probed_once);
        let filt_r = Rc::clone(&active_filter);
        let lb = list_box.clone();
        let cb = count_badge.clone();

        Rc::new(move || {
            clear_box_children(&lb);
            if !probed_r.get() {
                cb.set_text(tr(loc, "探测中…", "Probing..."));
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在后台采集全系统 hwmon 传感器数据…",
                    "Collecting full-system hwmon sensor telemetry in the background...",
                )));
                lbl.add_css_class("nyx-caption");
                lbl.set_halign(gtk4::Align::Start);
                lb.append(&lbl);
                return;
            }

            let all = data_r.borrow();
            let filt = filt_r.get();
            let visible: Vec<&HwmonSensorReading> =
                all.iter().filter(|s| filt.matches(s)).collect();

            cb.set_text(&match loc {
                UiLocale::ZhCn => format!("{} / {} 项传感器", visible.len(), all.len()),
                UiLocale::EnUs => format!("{} / {} Sensors", visible.len(), all.len()),
            });

            if all.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前环境未读取到可读的 hwmon 温度或风扇传感器（常见于虚拟机或受限驱动）。",
                    "No readable hwmon temperature or fan sensors were found on this machine.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                empty.set_xalign(0.0);
                empty.set_wrap(true);
                lb.append(&empty);
                return;
            }

            if visible.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前筛选分类下暂无传感器读数，可切换至「全部」查看。",
                    "No sensors match this category; switch to All to view every detected sensor.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                empty.set_xalign(0.0);
                empty.set_wrap(true);
                lb.append(&empty);
                return;
            }

            for sensor in visible {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-subcard");

                let cat_badge = gtk4::Label::new(Some(sensor.category.label(loc.is_zh())));
                cat_badge.add_css_class("nyx-badge");
                cat_badge.set_valign(gtk4::Align::Center);
                row.append(&cat_badge);

                let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                info_col.set_hexpand(true);
                let lbl = gtk4::Label::new(Some(&sensor.label));
                lbl.add_css_class("nyx-nav-title");
                lbl.add_css_class("nyx-user-content");
                lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&lbl, 34);

                let chip = gtk4::Label::new(Some(&sensor.chip_name));
                chip.add_css_class("nyx-caption");
                chip.add_css_class("nyx-user-content");
                chip.set_halign(gtk4::Align::Start);
                configure_ellipsize(&chip, 30);

                info_col.append(&lbl);
                info_col.append(&chip);
                row.append(&info_col);

                if let Some(temp_c) = sensor.temp_c {
                    let (kind, sev_txt, frac) =
                        classify_temp_severity(temp_c, sensor.category, loc);

                    let bar = gtk4::ProgressBar::new();
                    bar.add_css_class("nyx-meter");
                    match kind {
                        BadgeKind::Warn => bar.add_css_class("warn"),
                        BadgeKind::Err => bar.add_css_class("err"),
                        _ => {}
                    }
                    bar.set_fraction(frac);
                    bar.set_size_request(96, -1);
                    bar.set_valign(gtk4::Align::Center);
                    bar.update_property(&[gtk4::accessible::Property::Label(&sensor.label)]);

                    let val_badge = gtk4::Label::new(None);
                    set_badge_state(&val_badge, kind, &format!("{temp_c:.1}°C"));
                    val_badge.add_css_class("nyx-tabular");

                    let sev_badge = gtk4::Label::new(None);
                    set_badge_state(&sev_badge, kind, sev_txt);

                    row.append(&bar);
                    row.append(&val_badge);
                    row.append(&sev_badge);
                } else if let Some(rpm) = sensor.fan_rpm {
                    let bar = gtk4::ProgressBar::new();
                    bar.add_css_class("nyx-meter");
                    bar.add_css_class("secondary");
                    bar.set_fraction((f64::from(rpm) / 3500.0).clamp(0.0, 1.0));
                    bar.set_size_request(96, -1);
                    bar.set_valign(gtk4::Align::Center);
                    bar.update_property(&[gtk4::accessible::Property::Label(&sensor.label)]);

                    let rpm_badge = gtk4::Label::new(None);
                    let rpm_txt = match loc {
                        UiLocale::ZhCn => format!("{rpm} 转/分"),
                        UiLocale::EnUs => format!("{rpm} RPM"),
                    };
                    set_badge_state(&rpm_badge, BadgeKind::Accent, &rpm_txt);
                    rpm_badge.add_css_class("nyx-tabular");

                    row.append(&bar);
                    row.append(&rpm_badge);
                }

                lb.append(&row);
            }
        })
    };

    for (filt, btn) in filter_btns.borrow().iter() {
        let target = *filt;
        let filt_r = Rc::clone(&active_filter);
        let all_b = Rc::clone(&filter_btns);
        let render_fn = Rc::clone(&render_sensors);
        btn.connect_clicked(move |_| {
            filt_r.set(target);
            for (f, b) in all_b.borrow().iter() {
                set_pill_active(b, *f == target);
            }
            render_fn();
        });
    }

    let run_probe: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let cache_r = Rc::clone(&cached_sensors);
        let probed_r = Rc::clone(&probed_once);
        let render_fn = Rc::clone(&render_sensors);
        let btn_w = refresh_btn.clone();
        let cb_w = count_badge;
        let lb_w = list_box;
        Rc::new(move || {
            btn_w.set_sensitive(false);
            let cache_done = Rc::clone(&cache_r);
            let probed_done = Rc::clone(&probed_r);
            let render_done = Rc::clone(&render_fn);
            let btn_fin = btn_w.clone();
            let cb_fin = cb_w.clone();
            let lb_fin = lb_w.clone();
            let coord_fin = coord_p.clone();
            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::task::spawn_blocking(probe_all_hwmon_sensors)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_fin.set_sensitive(true);
                    match res {
                        Ok(sensors) => {
                            *cache_done.borrow_mut() = sensors;
                            probed_done.set(true);
                            render_done();
                        }
                        Err(err) => {
                            set_badge_state(
                                &cb_fin,
                                BadgeKind::Err,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            let msg = match loc {
                                UiLocale::ZhCn => format!("采集 hwmon 传感器失败：{err}"),
                                UiLocale::EnUs => format!("Failed probing hwmon sensors: {err}"),
                            };
                            if !probed_done.get() {
                                clear_box_children(&lb_fin);
                                let err_lbl = gtk4::Label::new(Some(&msg));
                                err_lbl.add_css_class("nyx-caption");
                                err_lbl.add_css_class("nyx-user-content");
                                err_lbl.set_halign(gtk4::Align::Start);
                                err_lbl.set_xalign(0.0);
                                err_lbl.set_wrap(true);
                                lb_fin.append(&err_lbl);
                            }
                            coord_fin.toast(&msg);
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

    run_probe();
    card
}

// ============================================================================
// Card "perf-usb-power" (Sub-tab "power-usb")
// ============================================================================

/// Build Card `"perf-usb-power"` for Sub-Tab 5 (`"power-usb"`).
pub fn build_usb_power_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "USB 外设防断连、电池限充与电源键策略",
            "USB Anti-Autosuspend, Battery Limit & Power Policy",
        ),
        Some(tr(
            loc,
            "锁定 USB 外设免受内核自动休眠影响，管理笔记本电池充电上限及 logind 电源键与合盖行为。",
            "Lock USB peripherals against autosuspend via udev, limit laptop battery charging, and configure logind power/lid policies.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新硬件", "Refresh"), false);
    actions.append(&refresh_btn);

    // ------------------------------------------------------------------------
    // Section 1: USB Peripheral Anti-Disconnect Manager
    // ------------------------------------------------------------------------
    let usb_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    usb_box.add_css_class("nyx-subcard");

    let usb_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let usb_title = gtk4::Label::new(Some(tr(
        loc,
        "USB 外设防休眠断连 (udev 持久规则)",
        "USB Peripheral Anti-Autosuspend (udev Rules)",
    )));
    usb_title.add_css_class("nyx-nav-title");
    usb_title.set_halign(gtk4::Align::Start);
    usb_title.set_hexpand(true);

    let usb_count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    usb_count_badge.add_css_class("nyx-badge");
    usb_count_badge.add_css_class("nyx-tabular");
    usb_hdr.append(&usb_title);
    usb_hdr.append(&usb_count_badge);
    usb_box.append(&usb_hdr);

    let usb_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let usb_loading = gtk4::Label::new(Some(tr(
        loc,
        "正在枚举物理 USB 外设与电源控制状态…",
        "Enumerating physical USB peripherals and autosuspend state...",
    )));
    usb_loading.add_css_class("nyx-caption");
    usb_loading.set_halign(gtk4::Align::Start);
    usb_list_box.append(&usb_loading);

    let usb_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(260)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&usb_list_box)
        .build();
    usb_box.append(&usb_scroller);
    body.append(&usb_box);

    // ------------------------------------------------------------------------
    // Section 2: Laptop Battery Charge Limit (graceful fallback on desktop)
    // ------------------------------------------------------------------------
    let bat_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    bat_box.add_css_class("nyx-subcard");

    let bat_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let bat_title = gtk4::Label::new(Some(tr(
        loc,
        "笔记本电池充电上限保护",
        "Laptop Battery Charge Limit",
    )));
    bat_title.add_css_class("nyx-nav-title");
    bat_title.set_halign(gtk4::Align::Start);
    bat_title.set_hexpand(true);

    let bat_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    bat_badge.add_css_class("nyx-badge");
    bat_badge.add_css_class("nyx-tabular");
    bat_hdr.append(&bat_title);
    bat_hdr.append(&bat_badge);
    bat_box.append(&bat_hdr);

    let bat_content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let bat_init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在检测电源供给与电池充电上限接口…",
        "Probing power supply and battery charge threshold support...",
    )));
    bat_init_lbl.add_css_class("nyx-caption");
    bat_init_lbl.set_halign(gtk4::Align::Start);
    bat_content.append(&bat_init_lbl);
    bat_box.append(&bat_content);
    body.append(&bat_box);

    // ------------------------------------------------------------------------
    // Section 3: Hardware Power Button & Lid Policy (`logind`)
    // ------------------------------------------------------------------------
    let logind_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    logind_box.add_css_class("nyx-subcard");

    let logind_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let logind_title = gtk4::Label::new(Some(tr(
        loc,
        "电源键与笔记本合盖策略 (logind)",
        "Hardware Power Button & Lid Policy (logind)",
    )));
    logind_title.add_css_class("nyx-nav-title");
    logind_title.set_halign(gtk4::Align::Start);
    logind_title.set_hexpand(true);

    let logind_file_badge = gtk4::Label::new(Some(tr(loc, "电源策略", "Power Policy")));
    logind_file_badge.add_css_class("nyx-badge");
    logind_file_badge.set_tooltip_text(Some("50-selandia-power.conf"));
    logind_hdr.append(&logind_title);
    logind_hdr.append(&logind_file_badge);
    logind_box.append(&logind_hdr);

    let action_labels: Vec<&'static str> = PowerKeyAction::ALL
        .iter()
        .map(|a| a.label(loc.is_zh()))
        .collect();

    let logind_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .hexpand(true)
        .build();

    let pk_lbl = gtk4::Label::new(Some(tr(loc, "电源键按下动作：", "Power Button Action:")));
    pk_lbl.add_css_class("nyx-caption");
    pk_lbl.set_halign(gtk4::Align::Start);
    let pk_dd = gtk4::DropDown::from_strings(&action_labels);
    pk_dd.set_hexpand(true);
    pk_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "电源键按下动作",
        "Power Button Action",
    ))]);
    set_pointer(&pk_dd);

    let lid_lbl = gtk4::Label::new(Some(tr(loc, "笔记本合盖动作：", "Laptop Lid Close Action:")));
    lid_lbl.add_css_class("nyx-caption");
    lid_lbl.set_halign(gtk4::Align::Start);
    let lid_dd = gtk4::DropDown::from_strings(&action_labels);
    lid_dd.set_hexpand(true);
    lid_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "笔记本合盖动作",
        "Laptop Lid Close Action",
    ))]);
    set_pointer(&lid_dd);

    let apply_logind_btn = gtk4::Button::with_label(tr(loc, "应用电源策略", "Apply Power Policy"));
    apply_logind_btn.add_css_class("nyx-action-primary");
    apply_logind_btn.set_valign(gtk4::Align::Center);
    set_pointer(&apply_logind_btn);
    if runtime.read_only_mode {
        pk_dd.set_sensitive(false);
        lid_dd.set_sensitive(false);
        apply_logind_btn.set_sensitive(false);
        apply_logind_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    logind_grid.attach(&pk_lbl, 0, 0, 1, 1);
    logind_grid.attach(&pk_dd, 1, 0, 1, 1);
    logind_grid.attach(&lid_lbl, 0, 1, 1, 1);
    logind_grid.attach(&lid_dd, 1, 1, 1, 1);

    let logind_action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let logind_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    logind_spacer.set_hexpand(true);
    logind_action_row.append(&logind_spacer);
    logind_action_row.append(&apply_logind_btn);
    logind_box.append(&logind_grid);
    logind_box.append(&logind_action_row);

    let logind_note = gtk4::Label::new(Some(tr(
        loc,
        "通过 Polkit 写入独立配置 50-selandia-power.conf 并平滑重载 logind，不会中断当前桌面会话。",
        "Writes isolated drop-in 50-selandia-power.conf via Polkit and reloads logind without terminating your session.",
    )));
    logind_note.add_css_class("nyx-caption");
    logind_note.set_halign(gtk4::Align::Start);
    logind_note.set_xalign(0.0);
    logind_note.set_wrap(true);
    logind_box.append(&logind_note);
    body.append(&logind_box);

    // ------------------------------------------------------------------------
    // Async state hydration & Polkit wiring
    // ------------------------------------------------------------------------
    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let refresh_weak: RefreshWeakSlot = Rc::downgrade(&refresh_slot);
    let busy_usb = Rc::new(Cell::new(false));
    let busy_bat = Rc::new(Cell::new(false));
    let busy_logind = Rc::new(Cell::new(false));
    // Track whether `logind` dropdowns should be hydrated from the next probe snapshot so
    // background USB/battery refreshes never clobber unsaved dropdown selections.
    let should_sync_logind = Rc::new(Cell::new(true));

    let apply_snapshot: Rc<dyn Fn(&UsbPowerSnapshot)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let usb_lb = usb_list_box;
        let usb_cb = usb_count_badge.clone();
        let bat_box_w = bat_content;
        let bat_b = bat_badge;
        let pk_w = pk_dd.clone();
        let lid_w = lid_dd.clone();
        let b_usb = Rc::clone(&busy_usb);
        let b_bat = Rc::clone(&busy_bat);
        let sync_logind_r = Rc::clone(&should_sync_logind);
        let ref_slot = refresh_weak.clone();

        Rc::new(move |snap: &UsbPowerSnapshot| {
            // 1. USB Peripherals
            clear_box_children(&usb_lb);
            usb_cb.set_text(&match loc {
                UiLocale::ZhCn => format!("{} 台外设", snap.usb_devices.len()),
                UiLocale::EnUs => format!("{} Devices", snap.usb_devices.len()),
            });

            if snap.usb_devices.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到物理 USB 外设。",
                    "No physical USB peripherals detected.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                usb_lb.append(&empty);
            } else {
                for dev in &snap.usb_devices {
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    row.add_css_class("nyx-stream-row");

                    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                    info_col.set_hexpand(true);

                    let title_txt = if dev.manufacturer.trim().is_empty() {
                        dev.product_name.trim().to_string()
                    } else {
                        format!("{} · {}", dev.manufacturer.trim(), dev.product_name.trim())
                    };
                    let title_lbl = gtk4::Label::new(Some(&title_txt));
                    title_lbl.add_css_class("nyx-nav-title");
                    title_lbl.add_css_class("nyx-user-content");
                    title_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&title_lbl, 34);

                    let sub_txt = if dev.speed_mbps.trim().is_empty() {
                        format!(
                            "{}:{} · {}",
                            dev.vendor_id, dev.product_id, dev.power_control
                        )
                    } else {
                        format!(
                            "{}:{} · {} Mbps · {}",
                            dev.vendor_id,
                            dev.product_id,
                            dev.speed_mbps.trim(),
                            dev.power_control
                        )
                    };
                    let sub_lbl = gtk4::Label::new(Some(&sub_txt));
                    sub_lbl.add_css_class("nyx-caption");
                    sub_lbl.add_css_class("nyx-tabular");
                    sub_lbl.add_css_class("nyx-user-content");
                    sub_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&sub_lbl, 42);

                    info_col.append(&title_lbl);
                    info_col.append(&sub_lbl);
                    row.append(&info_col);

                    let state_badge = gtk4::Label::new(None);
                    if dev.persisted_udev_rule {
                        set_badge_state(
                            &state_badge,
                            BadgeKind::Ok,
                            tr(loc, "udev 已锁定", "udev Locked"),
                        );
                    } else if dev.autosuspend_locked_on {
                        set_badge_state(
                            &state_badge,
                            BadgeKind::Accent,
                            tr(loc, "常供电", "Power On"),
                        );
                    } else {
                        set_badge_state(
                            &state_badge,
                            BadgeKind::Neutral,
                            tr(loc, "自动休眠", "Autosuspend"),
                        );
                    }
                    row.append(&state_badge);

                    let sw_lbl = gtk4::Label::new(Some(tr(
                        loc,
                        "防休眠断连",
                        "Prevent Autosuspend",
                    )));
                    sw_lbl.add_css_class("nyx-caption");
                    let locked = dev.autosuspend_locked_on || dev.persisted_udev_rule;
                    let sw = gtk4::Switch::builder()
                        .active(locked)
                        .state(locked)
                        .valign(gtk4::Align::Center)
                        .build();
                    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                        sw_lbl.upcast_ref(),
                    ])]);
                    set_pointer(&sw);

                    if rt_c.read_only_mode {
                        sw.set_sensitive(false);
                        sw.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    } else {
                        let vid = dev.vendor_id.clone();
                        let pid = dev.product_id.clone();
                        let prod = dev.product_name.clone();
                        let rt_run = rt_c.clone();
                        let coord_run = coord_c.clone();
                        let b_flag = Rc::clone(&b_usb);
                        let slot_c = ref_slot.clone();
                        let syncing = Rc::new(Cell::new(false));

                        sw.connect_state_set(move |switch, desired| {
                            if syncing.get() {
                                return glib::Propagation::Proceed;
                            }
                            if rt_run.read_only_mode || b_flag.get() {
                                return glib::Propagation::Stop;
                            }

                            let revert_sw = switch.clone();
                            let revert_sync = Rc::clone(&syncing);
                            let cancel_fn = move || {
                                revert_sync.set(true);
                                revert_sw.set_active(!desired);
                                revert_sw.set_state(!desired);
                                revert_sync.set(false);
                            };

                            let sw_run = switch.clone();
                            let sync_run = Rc::clone(&syncing);
                            let vid_run = vid.clone();
                            let pid_run = pid.clone();
                            let prod_run = prod.clone();
                            let rt_exec = rt_run.clone();
                            let coord_exec = coord_run.clone();
                            let b_exec = Rc::clone(&b_flag);
                            let slot_exec = slot_c.clone();

                            let exec_fn = move || {
                                if b_exec.replace(true) {
                                    return;
                                }
                                sw_run.set_sensitive(false);

                                let vid_bg = vid_run.clone();
                                let pid_bg = pid_run.clone();
                                let prod_fin = prod_run.clone();
                                let sw_fin = sw_run.clone();
                                let sync_fin = sync_run;
                                let b_fin = Rc::clone(&b_exec);
                                let coord_fin = coord_exec.clone();
                                let slot_fin = slot_exec;

                                coord_exec.spawn_scoped(
                                    &rt_exec,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            set_usb_no_autosuspend_via_polkit(
                                                &vid_bg, &pid_bg, desired,
                                            )
                                        })
                                        .await
                                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                                    },
                                    move |res| {
                                        b_fin.set(false);
                                        sw_fin.set_sensitive(true);
                                        match res {
                                            Ok(()) => {
                                                sync_fin.set(true);
                                                sw_fin.set_active(desired);
                                                sw_fin.set_state(desired);
                                                sync_fin.set(false);
                                                let msg = match (desired, loc) {
                                                    (true, UiLocale::ZhCn) => format!(
                                                        "已锁定 {prod_fin} 防休眠断连（已写入 udev 规则）。"
                                                    ),
                                                    (false, UiLocale::ZhCn) => format!(
                                                        "已恢复 {prod_fin} 自动休眠节能策略。"
                                                    ),
                                                    (true, UiLocale::EnUs) => format!(
                                                        "Locked {prod_fin} against USB autosuspend via udev."
                                                    ),
                                                    (false, UiLocale::EnUs) => format!(
                                                        "Restored USB autosuspend for {prod_fin}."
                                                    ),
                                                };
                                                coord_fin.toast(&msg);
                                            }
                                            Err(ref err) => {
                                                sync_fin.set(true);
                                                sw_fin.set_active(!desired);
                                                sw_fin.set_state(!desired);
                                                sync_fin.set(false);
                                                let msg = format_polkit_err(
                                                    err,
                                                    "已取消 Polkit 授权，USB 电源策略未变更。",
                                                    "Polkit authentication cancelled; USB power unchanged.",
                                                    "更新 USB 防休眠规则失败",
                                                    "Failed updating USB autosuspend rule",
                                                    loc,
                                                );
                                                coord_fin.toast(&msg);
                                            }
                                        }
                                        if let Some(rc) = slot_fin.upgrade()
                                            && let Some(ref f) = *rc.borrow()
                                        {
                                            f();
                                        }
                                    },
                                );
                            };

                            if desired {
                                let heading = match loc {
                                    UiLocale::ZhCn => {
                                        format!("锁定 {prod} 防止自动休眠？")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Prevent USB autosuspend for {prod}?")
                                    }
                                };
                                let body = tr(
                                    loc,
                                    "将通过 Polkit 写入持久 udev 规则并保持该外设常供电，可随时在此处撤销。",
                                    "Writes a persistent udev rule via Polkit to keep this device powered on. Reversible at any time.",
                                );
                                super::confirm_suggested(
                                    Some(switch),
                                    &heading,
                                    body,
                                    tr(loc, "授权锁定", "Authorize & Lock"),
                                    loc,
                                    exec_fn,
                                    cancel_fn,
                                );
                            } else {
                                let heading = match loc {
                                    UiLocale::ZhCn => {
                                        format!("恢复 {prod} 自动休眠节能策略？")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Restore USB autosuspend for {prod}?")
                                    }
                                };
                                let body = tr(
                                    loc,
                                    "将通过 Polkit 移除该外设的防休眠规则。无线接收器或音频外设可能出现短暂断连。",
                                    "Removes the udev lock via Polkit. Wireless receivers or audio interfaces may briefly disconnect when idle.",
                                );
                                super::confirm_destructive_with_cancel(
                                    Some(switch),
                                    &heading,
                                    body,
                                    tr(loc, "授权恢复", "Authorize & Restore"),
                                    loc,
                                    exec_fn,
                                    cancel_fn,
                                );
                            }
                            glib::Propagation::Stop
                        });
                    }

                    row.append(&sw_lbl);
                    row.append(&sw);
                    usb_lb.append(&row);
                }
            }

            // 2. Laptop Battery Charge Limit
            clear_box_children(&bat_box_w);
            let pwr = &snap.power_hw;
            match pwr.battery_name.as_deref() {
                None => {
                    set_badge_state(
                        &bat_b,
                        BadgeKind::Neutral,
                        tr(loc, "无内建电池", "No Battery"),
                    );
                    let note = gtk4::Label::new(Some(tr(
                        loc,
                        "当前未检测到内建电池（台式机环境已自动跳过电池充电上限配置）。",
                        "No built-in battery detected (battery charge limit skipped on desktop hardware).",
                    )));
                    note.add_css_class("nyx-caption");
                    note.set_halign(gtk4::Align::Start);
                    note.set_xalign(0.0);
                    note.set_wrap(true);
                    bat_box_w.append(&note);
                }
                Some(bat_name) => {
                    let pct_txt = pwr
                        .battery_percent
                        .map_or_else(|| "—".to_string(), |p| format!("{p}%"));
                    let bat_status_raw = pwr.battery_status.as_deref().unwrap_or("");
                    let badge_txt = if let Some(limit) = pwr.charge_threshold_end {
                        match loc {
                            UiLocale::ZhCn => format!("{bat_name} · {pct_txt} · 上限 {limit}%"),
                            UiLocale::EnUs => format!("{bat_name} · {pct_txt} · Limit {limit}%"),
                        }
                    } else {
                        format!("{bat_name} · {pct_txt}")
                    };
                    bat_b.set_text(&badge_txt);
                    bat_b.add_css_class("nyx-user-content");

                    if !pwr.charge_threshold_supported {
                        let status_line = gtk4::Label::new(Some(tr(
                            loc,
                            "当前笔记本电池固件未提供充电上限调节接口。",
                            "Battery firmware does not expose charge stop threshold sysfs controls.",
                        )));
                        status_line.add_css_class("nyx-caption");
                        status_line.set_halign(gtk4::Align::Start);
                        status_line.set_xalign(0.0);
                        status_line.set_wrap(true);
                        bat_box_w.append(&status_line);
                    } else {
                        let info_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        let name_badge = gtk4::Label::new(Some(bat_name));
                        name_badge.add_css_class("nyx-badge");
                        name_badge.add_css_class("nyx-user-content");
                        info_row.append(&name_badge);

                        if !bat_status_raw.is_empty() {
                            let st_badge = gtk4::Label::new(Some(bat_status_raw));
                            st_badge.add_css_class("nyx-badge");
                            st_badge.add_css_class("nyx-user-content");
                            info_row.append(&st_badge);
                        }

                        let persist_badge = gtk4::Label::new(None);
                        if snap.battery_persisted_conf {
                            set_badge_state(
                                &persist_badge,
                                BadgeKind::Ok,
                                tr(loc, "开机持久化已启用", "Boot Persistence Active"),
                            );
                        } else {
                            set_badge_state(
                                &persist_badge,
                                BadgeKind::Neutral,
                                tr(
                                    loc,
                                    "应用时自动写入开机持久化规则",
                                    "Auto-Persists on Boot",
                                ),
                            );
                        }
                        persist_badge.set_tooltip_text(Some(tr(
                            loc,
                            "每次应用充电上限均通过 98-selandia-battery-threshold.conf 在开机时自动生效",
                            "Threshold updates always install 98-selandia-battery-threshold.conf for boot persistence",
                        )));
                        info_row.append(&persist_badge);
                        bat_box_w.append(&info_row);

                        let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        let cur_limit = pwr.charge_threshold_end;
                        for (pct, zh_lbl, en_lbl) in [
                            (60_u8, "60% 护电", "60% Preserve"),
                            (80_u8, "80% 均衡", "80% Balanced"),
                            (100_u8, "100% 充满", "100% Full"),
                        ] {
                            let btn = make_pill_button(
                                tr(loc, zh_lbl, en_lbl),
                                cur_limit == Some(pct),
                            );
                            if rt_c.read_only_mode {
                                btn.set_sensitive(false);
                                btn.set_tooltip_text(Some(tr(
                                    loc,
                                    "只读预览模式",
                                    "Read-only preview",
                                )));
                            } else {
                                let bat_owned = bat_name.to_string();
                                let rt_run = rt_c.clone();
                                let coord_run = coord_c.clone();
                                let b_flag = Rc::clone(&b_bat);
                                let slot_c = ref_slot.clone();
                                btn.connect_clicked(move |clicked| {
                                    if rt_run.read_only_mode || b_flag.get() {
                                        return;
                                    }
                                    let heading = match loc {
                                        UiLocale::ZhCn => {
                                            format!("将 {bat_owned} 充电上限设为 {pct}%？")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Set {bat_owned} charge limit to {pct}%?")
                                        }
                                    };
                                    let body = tr(
                                        loc,
                                        "将通过 Polkit 写入 sysfs 阈值及 98-selandia-battery-threshold.conf 开机持久化规则，可随时改回 100%。",
                                        "Writes the sysfs threshold and 98-selandia-battery-threshold.conf via Polkit for boot persistence. Change back to 100% at any time.",
                                    );
                                    let bat_bg = bat_owned.clone();
                                    let rt_exec = rt_run.clone();
                                    let coord_exec = coord_run.clone();
                                    let b_exec = Rc::clone(&b_flag);
                                    let slot_exec = slot_c.clone();
                                    super::confirm_suggested(
                                        Some(clicked),
                                        &heading,
                                        body,
                                        tr(loc, "授权并应用", "Authorize & Apply"),
                                        loc,
                                        move || {
                                            if b_exec.replace(true) {
                                                return;
                                            }
                                            let coord_fin = coord_exec.clone();
                                            let b_fin = Rc::clone(&b_exec);
                                            let slot_fin = slot_exec;
                                            coord_exec.spawn_scoped(
                                                &rt_exec,
                                                async move {
                                                    tokio::task::spawn_blocking(move || {
                                                        set_battery_charge_threshold_via_polkit(
                                                            &bat_bg, pct,
                                                        )
                                                    })
                                                    .await
                                                    .map_err(|e| {
                                                        SystemOpsError::CommandFailed(e.to_string())
                                                    })?
                                                },
                                                move |res| {
                                                    b_fin.set(false);
                                                    match res {
                                                        Ok(()) => {
                                                            let msg = match loc {
                                                                UiLocale::ZhCn => format!(
                                                                    "已设置电池充电上限为 {pct}% 并写入开机持久化配置。"
                                                                ),
                                                                UiLocale::EnUs => format!(
                                                                    "Set battery charge limit to {pct}% and persisted across boots."
                                                                ),
                                                            };
                                                            coord_fin.toast(&msg);
                                                        }
                                                        Err(ref err) => {
                                                            let msg = format_polkit_err(
                                                                err,
                                                                "已取消 Polkit 授权，电池充电上限未变更。",
                                                                "Polkit authentication cancelled; charge limit unchanged.",
                                                                "设置电池充电上限失败",
                                                                "Failed setting battery charge limit",
                                                                loc,
                                                            );
                                                            coord_fin.toast(&msg);
                                                        }
                                                    }
                                                    if let Some(rc) = slot_fin.upgrade()
                                                        && let Some(ref f) = *rc.borrow()
                                                    {
                                                        f();
                                                    }
                                                },
                                            );
                                        },
                                        || {},
                                    );
                                });
                            }
                            ctrl_row.append(&btn);
                        }
                        bat_box_w.append(&ctrl_row);
                    }
                }
            }

            // 3. Sync `logind` Dropdowns only on initial load or after an explicit save so
            // unrelated USB/battery refreshes do not clobber unsaved selections.
            if sync_logind_r.replace(false) {
                if let Some(idx) = PowerKeyAction::ALL
                    .iter()
                    .position(|a| *a == pwr.handle_power_key)
                {
                    pk_w.set_selected(idx as u32);
                }
                if let Some(idx) = PowerKeyAction::ALL
                    .iter()
                    .position(|a| *a == pwr.handle_lid_switch)
                {
                    lid_w.set_selected(idx as u32);
                }
            }
        })
    };

    let run_refresh: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let apply_fn = Rc::clone(&apply_snapshot);
        let btn_r = refresh_btn.clone();
        let usb_cb_r = usb_count_badge;
        Rc::new(move || {
            btn_r.set_sensitive(false);
            let apply_done = Rc::clone(&apply_fn);
            let btn_fin = btn_r.clone();
            let usb_cb_fin = usb_cb_r.clone();
            let coord_fin = coord_r.clone();
            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(probe_usb_power_snapshot)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_fin.set_sensitive(true);
                    match res {
                        Ok(ref snap) => apply_done(snap),
                        Err(err) => {
                            set_badge_state(
                                &usb_cb_fin,
                                BadgeKind::Err,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            coord_fin.toast(&match loc {
                                UiLocale::ZhCn => format!("刷新 USB 与电源状态失败：{err}"),
                                UiLocale::EnUs => format!("Failed probing USB & power state: {err}"),
                            });
                        }
                    }
                },
            );
        })
    };
    *refresh_slot.borrow_mut() = Some(Rc::clone(&run_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    {
        let rf = Rc::clone(&run_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }

    // Wire Apply `logind` Power Policy button
    {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let pk_w = pk_dd;
        let lid_w = lid_dd;
        let b_flag = Rc::clone(&busy_logind);
        let sync_logind_w = should_sync_logind;
        let slot_c = refresh_weak;

        apply_logind_btn.connect_clicked(move |btn| {
            if rt_run.read_only_mode || b_flag.get() {
                return;
            }
            let pk_action = PowerKeyAction::ALL
                .get(pk_w.selected() as usize)
                .copied()
                .unwrap_or(PowerKeyAction::Poweroff);
            let lid_action = PowerKeyAction::ALL
                .get(lid_w.selected() as usize)
                .copied()
                .unwrap_or(PowerKeyAction::Suspend);

            let heading = match loc {
                UiLocale::ZhCn => "应用新的电源键与合盖策略？".to_string(),
                UiLocale::EnUs => "Apply new power button & lid policy?".to_string(),
            };
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "电源键将设为「{}」，合盖动作将设为「{}」。将通过 Polkit 写入 50-selandia-power.conf 并平滑重载 logind。",
                    pk_action.label(true),
                    lid_action.label(true)
                ),
                UiLocale::EnUs => format!(
                    "Power button: {}, Lid close: {}. Writes 50-selandia-power.conf via Polkit and reloads logind without ending your session.",
                    pk_action.label(false),
                    lid_action.label(false)
                ),
            };
            let btn_exec = btn.clone();
            let rt_exec = rt_run.clone();
            let coord_exec = coord_run.clone();
            let b_exec = Rc::clone(&b_flag);
            let sync_exec = Rc::clone(&sync_logind_w);
            let slot_exec = slot_c.clone();

            super::confirm_suggested(
                Some(btn),
                &heading,
                &body,
                tr(loc, "授权并应用", "Authorize & Apply"),
                loc,
                move || {
                    if b_exec.replace(true) {
                        return;
                    }
                    btn_exec.set_sensitive(false);
                    let btn_fin = btn_exec.clone();
                    let b_fin = Rc::clone(&b_exec);
                    let coord_fin = coord_exec.clone();
                    let sync_fin = sync_exec;
                    let slot_fin = slot_exec;

                    coord_exec.spawn_scoped(
                        &rt_exec,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                apply_logind_power_policy_via_polkit(pk_action, lid_action)
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            b_fin.set(false);
                            btn_fin.set_sensitive(true);
                            match res {
                                Ok(()) => {
                                    sync_fin.set(true);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已应用 logind 电源策略：电源键「{}」，合盖「{}」。",
                                            pk_action.label(true),
                                            lid_action.label(true)
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Applied logind policy: Power Key = {}, Lid Close = {}.",
                                            pk_action.label(false),
                                            lid_action.label(false)
                                        ),
                                    };
                                    coord_fin.toast(&msg);
                                }
                                Err(ref err) => {
                                    let msg = format_polkit_err(
                                        err,
                                        "已取消 Polkit 授权，logind 电源策略未变更。",
                                        "Polkit authentication cancelled; logind power policy unchanged.",
                                        "应用 logind 电源策略失败",
                                        "Failed applying logind power policy",
                                        loc,
                                    );
                                    coord_fin.toast(&msg);
                                }
                            }
                            if let Some(rc) = slot_fin.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        },
                    );
                },
                || {},
            );
        });
    }

    run_refresh();
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn hwmon_usb_power_static_copy_obeys_strict_single_language_rules() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for f in HwmonFilter::ALL {
                assert_eq!(
                    validate_single_language_copy(loc, f.label(loc)),
                    Ok(()),
                    "filter label failed ({loc:?}): {:?}",
                    f.label(loc)
                );
            }
            for cat in [
                SensorCategory::Cpu,
                SensorCategory::Gpu,
                SensorCategory::Storage,
                SensorCategory::Motherboard,
                SensorCategory::Other,
            ] {
                let lbl = cat.label(loc.is_zh());
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
                for temp in [40.0_f32, 76.0, 92.0] {
                    let (_, sev, _) = classify_temp_severity(temp, cat, loc);
                    assert_eq!(validate_single_language_copy(loc, sev), Ok(()));
                }
            }
            for act in PowerKeyAction::ALL {
                let lbl = act.label(loc.is_zh());
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            }

            let strings = [
                tr(
                    loc,
                    "全系统 hwmon 温度与风扇矩阵",
                    "Full-System hwmon Thermal & Fan Matrix",
                ),
                tr(
                    loc,
                    "实时读取处理器、显卡、固态存储与主板芯片传感器温度与风扇转速。",
                    "Inspect live CPU, GPU, NVMe storage, and motherboard thermal and fan RPM telemetry from hwmon.",
                ),
                tr(
                    loc,
                    "USB 外设防断连、电池限充与电源键策略",
                    "USB Anti-Autosuspend, Battery Limit & Power Policy",
                ),
                tr(
                    loc,
                    "锁定 USB 外设免受内核自动休眠影响，管理笔记本电池充电上限及 logind 电源键与合盖行为。",
                    "Lock USB peripherals against autosuspend via udev, limit laptop battery charging, and configure logind power/lid policies.",
                ),
                tr(
                    loc,
                    "USB 外设防休眠断连 (udev 持久规则)",
                    "USB Peripheral Anti-Autosuspend (udev Rules)",
                ),
                tr(loc, "防休眠断连", "Prevent Autosuspend"),
                tr(loc, "udev 已锁定", "udev Locked"),
                tr(loc, "常供电", "Power On"),
                tr(loc, "自动休眠", "Autosuspend"),
                tr(loc, "笔记本电池充电上限保护", "Laptop Battery Charge Limit"),
                tr(
                    loc,
                    "当前未检测到内建电池（台式机环境已自动跳过电池充电上限配置）。",
                    "No built-in battery detected (battery charge limit skipped on desktop hardware).",
                ),
                tr(loc, "开机持久化已启用", "Boot Persistence Active"),
                tr(
                    loc,
                    "电源键与笔记本合盖策略 (logind)",
                    "Hardware Power Button & Lid Policy (logind)",
                ),
                tr(loc, "电源键按下动作：", "Power Button Action:"),
                tr(loc, "笔记本合盖动作：", "Laptop Lid Close Action:"),
                tr(loc, "应用电源策略", "Apply Power Policy"),
                tr(
                    loc,
                    "通过 Polkit 写入独立配置 50-selandia-power.conf 并平滑重载 logind，不会中断当前桌面会话。",
                    "Writes isolated drop-in 50-selandia-power.conf via Polkit and reloads logind without terminating your session.",
                ),
            ];
            for s in strings {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy failed ({loc:?}): {s:?}"
                );
            }
        }
    }

    #[test]
    fn hwmon_filter_and_severity_thresholds_work_as_expected() {
        let nvme = HwmonSensorReading {
            chip_name: "nvme".into(),
            label: "Composite".into(),
            temp_c: Some(72.0),
            fan_rpm: None,
            category: SensorCategory::Storage,
        };
        let cpu = HwmonSensorReading {
            chip_name: "coretemp".into(),
            label: "Package id 0".into(),
            temp_c: Some(72.0),
            fan_rpm: None,
            category: SensorCategory::Cpu,
        };
        let gpu_fan = HwmonSensorReading {
            chip_name: "amdgpu".into(),
            label: "fan1".into(),
            temp_c: None,
            fan_rpm: Some(1850),
            category: SensorCategory::Gpu,
        };

        assert_eq!(
            classify_temp_severity(72.0, SensorCategory::Storage, UiLocale::EnUs).0,
            BadgeKind::Warn
        );
        assert_eq!(
            classify_temp_severity(72.0, SensorCategory::Cpu, UiLocale::EnUs).0,
            BadgeKind::Ok
        );
        assert!(HwmonFilter::All.matches(&nvme));
        assert!(HwmonFilter::Storage.matches(&nvme));
        assert!(!HwmonFilter::Cpu.matches(&nvme));
        assert!(HwmonFilter::Cpu.matches(&cpu));
        assert!(HwmonFilter::Gpu.matches(&gpu_fan));
        // Fans are also shown under Fans & Board even when mounted on a GPU/CPU hwmon chip.
        assert!(HwmonFilter::FansAndBoard.matches(&gpu_fan));
    }
}
