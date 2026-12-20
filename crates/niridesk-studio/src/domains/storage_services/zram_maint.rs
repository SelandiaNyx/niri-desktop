//! Domain 7 Submodule — Visual ZRAM Compression Configurator & Background Maintenance Guards
//! (`storage-zram-maint` inside `"disks-zram"` sub-tab):
//!
//! - **Owns**:
//!   1. Visual ZRAM memory compression configurator powered by
//!      `niridesk_sys::{probe_power_hardware_status, apply_zram_config_via_polkit}`:
//!      live `/dev/zram*` activation badge (dynamically probed from `/proc/swaps`), current `zram-size` expression & compression algorithm,
//!      4 capacity presets (`min(ram / 2, 4096)`, `min(ram / 2, 8192)`, `ram / 2`, `ram`),
//!      3 compression algorithm selectors (`zstd`, `lz4`, `lzo-rle`), and graceful explanation
//!      when `zram-generator` is not yet installed.
//!   2. Background maintenance unit guards powered by
//!      `niridesk_sys::toggle_system_maintenance_unit_via_polkit`: live status & Polkit toggle for
//!      `systemd-oomd.service` (OOM Freeze Protection) and `fstrim.timer` (Weekly SSD TRIM).
//! - **Does NOT own**: disk partition mounts / NVMe thermals (`storage-mounts`), thumbnail/trash
//!   cleaning (`storage-cleaner`), or any Polkit/sysfs write logic (delegated to `niridesk-sys`).
//! - **Fault-isolation & safety boundaries**: Probing runs asynchronously via `coord.spawn_scoped`
//!   + `tokio::task::spawn_blocking`; missing `zram-generator` or inactive units degrade cleanly
//!     without erroring or blocking other Domain 7 cards; Polkit writes execute ONLY on explicit
//!     user click/toggle and never during `read_only_mode` or unit tests.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    PowerHardwareStatus, SystemOpsError, apply_zram_config_via_polkit, probe_power_hardware_status,
    toggle_system_maintenance_unit_via_polkit,
};

use super::{confirm_destructive_with_cancel, confirm_suggested};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, configure_ellipsize,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

type ZramStatusApplier = Rc<dyn Fn(&PowerHardwareStatus, bool, &[String])>;

/// Dynamically discover active `/dev/zram*` swap devices from `/proc/swaps` instead of
/// hardcoding `/dev/zram0` (Rule 1: handles multi-zram or custom device numbering).
fn detect_active_zram_devices_from_swaps(raw: &str) -> Vec<String> {
    raw.lines()
        .skip(1)
        .filter_map(|line| {
            let dev = line.split_whitespace().next()?;
            if dev.starts_with("/dev/zram") {
                Some(dev.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn probe_active_zram_devices() -> Vec<String> {
    fs::read_to_string("/proc/swaps")
        .map(|s| detect_active_zram_devices_from_swaps(&s))
        .unwrap_or_default()
}

const ZRAM_SIZE_PRESETS: &[(&str, &str, &str)] = &[
    ("min(ram / 2, 4096)", "轻量化 (上限 4GiB)", "Balanced (max 4 GiB)"),
    ("min(ram / 2, 8192)", "标准上限 (上限 8GiB)", "Standard (max 8 GiB)"),
    ("ram / 2", "半数内存 (50%)", "Half RAM (50%)"),
    ("ram", "全量内存 (100%)", "Full RAM (100%)"),
];

const ZRAM_ALGO_PRESETS: &[(&str, &str, &str)] = &[
    ("zstd", "高压缩比均衡", "High compression"),
    ("lz4", "极速低延迟", "Low latency"),
    ("lzo-rle", "轻量低开销", "Low overhead"),
];

fn is_zram_generator_installed() -> bool {
    [
        "/usr/lib/systemd/system-generators/zram-generator",
        "/lib/systemd/system-generators/zram-generator",
        "/usr/local/lib/systemd/system-generators/zram-generator",
        "/usr/lib/systemd/system/systemd-zram-setup@.service",
    ]
    .iter()
    .any(|p| Path::new(p).exists())
}

fn normalize_zram_size_preset(raw: &str) -> &'static str {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    match compact.as_str() {
        "min(ram/2,4096)" => "min(ram / 2, 4096)",
        "min(ram/2,8192)" => "min(ram / 2, 8192)",
        "ram/2" => "ram / 2",
        "ram" => "ram",
        _ => "min(ram / 2, 4096)",
    }
}

fn normalize_zram_algo(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lz4" => "lz4",
        "lzo-rle" => "lzo-rle",
        _ => "zstd",
    }
}

fn make_two_line_pill(top_txt: &str, sub_txt: &str, top_user_content: bool, sub_user_content: bool, active: bool) -> gtk4::Button {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_halign(gtk4::Align::Start);

    let top = gtk4::Label::new(Some(top_txt));
    top.add_css_class("nd-row-title");
    if top_user_content {
        top.add_css_class("nd-user-content");
    }
    top.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(sub_txt));
    sub.add_css_class("nd-caption");
    if sub_user_content {
        sub.add_css_class("nd-user-content");
    }
    sub.set_halign(gtk4::Align::Start);

    col.append(&top);
    col.append(&sub);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nd-pill-btn");
    if active {
        btn.add_css_class("active");
    }
    set_pointer(&btn);
    btn
}

/// Build the `"storage-zram-maint"` section card for ZRAM compression and maintenance guards.
pub(super) fn build_zram_maint_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "ZRAM 内存压缩与后台维护保护",
            "ZRAM Memory Compression & Maintenance Guards",
        ),
        Some(tr(
            loc,
            "配置基于内存压缩的高效交换空间，并管理防止内存耗尽卡死与维持固态硬盘性能的后台守护服务。",
            "Configure compressed ZRAM swap capacity and algorithm, and toggle OOM freeze protection and weekly SSD TRIM.",
        )),
    );

    let zram_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    zram_badge.add_css_class("nd-badge");
    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新状态", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&zram_badge);
    actions.append(&refresh_btn);

    // Live ZRAM readout row
    let readout_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_stat_cell = |cap_txt: &str, init_val: &str| -> (gtk4::Box, gtk4::Label) {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        cell.add_css_class("nd-tile");
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nd-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some(init_val));
        val.add_css_class("nd-metric-sm");
        val.add_css_class("nd-user-content");
        val.set_halign(gtk4::Align::Start);
        configure_ellipsize(&val, 28);
        cell.append(&cap);
        cell.append(&val);
        (cell, val)
    };

    let (dev_cell, dev_val_lbl) = make_stat_cell(
        tr(loc, "当前 ZRAM 状态", "ZRAM Device Status"),
        tr(loc, "检测中…", "Probing..."),
    );
    let (expr_cell, expr_val_lbl) = make_stat_cell(
        tr(loc, "当前容量规则", "Current Size Rule"),
        "—",
    );
    let (algo_cell, algo_val_lbl) = make_stat_cell(
        tr(loc, "当前压缩算法", "Compression Algorithm"),
        "—",
    );
    readout_grid.attach(&dev_cell, 0, 0, 1, 1);
    readout_grid.attach(&expr_cell, 1, 0, 1, 1);
    readout_grid.attach(&algo_cell, 2, 0, 1, 1);
    body.append(&readout_grid);

    // Optional missing `zram-generator` notice banner (revealed if missing)
    let missing_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    missing_banner.add_css_class("nd-inset");
    missing_banner.set_visible(false);
    let missing_badge = gtk4::Label::new(None);
    set_badge_state(
        &missing_badge,
        BadgeKind::Warn,
        tr(loc, "未安装组件", "Not Installed"),
    );
    let missing_lbl = gtk4::Label::new(Some(tr(
        loc,
        "未检测到 ZRAM 生成器组件。您仍可预先保存配置至 /etc/systemd/zram-generator.conf，安装对应软件包后重启即可生效。",
        "zram-generator is not currently installed. You can save /etc/systemd/zram-generator.conf now or open Repo Search to install zram-generator.",
    )));
    missing_lbl.add_css_class("nd-caption");
    missing_lbl.set_halign(gtk4::Align::Start);
    missing_lbl.set_xalign(0.0);
    missing_lbl.set_wrap(true);
    missing_lbl.set_hexpand(true);
    let install_zram_btn = gtk4::Button::with_label(tr(loc, "前往安装", "Find Package"));
    install_zram_btn.add_css_class("nd-pill-btn");
    install_zram_btn.set_valign(gtk4::Align::Center);
    install_zram_btn.set_tooltip_text(Some(tr(
        loc,
        "前往软件仓库搜索安装 ZRAM 生成器软件包",
        "Open Package Repo Search to install zram-generator",
    )));
    set_pointer(&install_zram_btn);
    {
        let coord_jump = coord.clone();
        install_zram_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
        });
    }
    missing_banner.append(&missing_badge);
    missing_banner.append(&missing_lbl);
    missing_banner.append(&install_zram_btn);
    body.append(&missing_banner);

    // Visual ZRAM Configurator Pane
    let cfg_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    cfg_pane.add_css_class("nd-inset");

    let selected_size = Rc::new(RefCell::new("min(ram / 2, 4096)".to_string()));
    let selected_algo = Rc::new(RefCell::new("zstd".to_string()));

    let size_hdr = gtk4::Label::new(Some(tr(
        loc,
        "ZRAM 容量上限预设",
        "ZRAM Capacity Preset",
    )));
    size_hdr.add_css_class("nd-caption");
    size_hdr.set_halign(gtk4::Align::Start);
    cfg_pane.append(&size_hdr);

    let size_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(true)
        .hexpand(true)
        .build();
    let size_buttons: Rc<RefCell<Vec<(&'static str, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for &(expr, zh_lbl, en_lbl) in ZRAM_SIZE_PRESETS {
        let btn = make_two_line_pill(
            tr(loc, zh_lbl, en_lbl),
            expr,
            false,
            true,
            expr == "min(ram / 2, 4096)",
        );
        size_flow.insert(&btn, -1);
        size_buttons.borrow_mut().push((expr, btn));
    }
    let mut s_idx = 0;
    while let Some(child) = size_flow.child_at_index(s_idx) {
        child.set_focusable(false);
        s_idx += 1;
    }
    cfg_pane.append(&size_flow);

    let algo_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    algo_row.set_hexpand(true);

    let algo_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    algo_col.set_hexpand(true);
    let algo_hdr = gtk4::Label::new(Some(tr(
        loc,
        "压缩算法选择",
        "Compression Algorithm",
    )));
    algo_hdr.add_css_class("nd-caption");
    algo_hdr.set_halign(gtk4::Align::Start);
    algo_col.append(&algo_hdr);

    let algo_box = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let algo_buttons: Rc<RefCell<Vec<(&'static str, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for &(algo, zh_desc, en_desc) in ZRAM_ALGO_PRESETS {
        let btn = make_two_line_pill(
            algo,
            tr(loc, zh_desc, en_desc),
            algo == "lzo-rle",
            false,
            algo == "zstd",
        );
        algo_box.insert(&btn, -1);
        if let Some(child) = algo_box.last_child() {
            child.set_focusable(false);
        }
        algo_buttons.borrow_mut().push((algo, btn));
    }
    algo_col.append(&algo_box);

    let apply_zram_btn =
        gtk4::Button::with_label(tr(loc, "应用 ZRAM 配置", "Apply ZRAM Config"));
    apply_zram_btn.add_css_class("nd-action-primary");
    apply_zram_btn.set_valign(gtk4::Align::End);
    set_pointer(&apply_zram_btn);
    if runtime.read_only_mode {
        apply_zram_btn.set_sensitive(false);
        apply_zram_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        apply_zram_btn.set_tooltip_text(Some(tr(
            loc,
            "通过 Polkit 将配置写入 /etc/systemd/zram-generator.conf 并尝试立即重载",
            "Write /etc/systemd/zram-generator.conf via Polkit and reload systemd ZRAM setup",
        )));
    }

    algo_row.append(&algo_col);
    algo_row.append(&apply_zram_btn);
    cfg_pane.append(&algo_row);
    body.append(&cfg_pane);

    // Background Maintenance Guards (`systemd-oomd.service` & `fstrim.timer`)
    let maint_hdr = gtk4::Label::new(Some(tr(
        loc,
        "系统后台维护与防卡死保护",
        "Background Maintenance Guards",
    )));
    maint_hdr.add_css_class("nd-overline");
    maint_hdr.set_halign(gtk4::Align::Start);
    body.append(&maint_hdr);

    let make_maint_row = |title_txt: &str, desc_txt: &str, unit: &'static str| {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);
        let t_lbl = gtk4::Label::new(Some(title_txt));
        t_lbl.add_css_class("nd-row-title");
        t_lbl.set_halign(gtk4::Align::Start);
        let d_lbl = gtk4::Label::new(Some(desc_txt));
        d_lbl.add_css_class("nd-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        d_lbl.set_xalign(0.0);
        d_lbl.set_wrap(true);
        col.append(&t_lbl);
        col.append(&d_lbl);

        let badge = gtk4::Label::new(Some(tr(loc, "检测中", "Probing")));
        badge.add_css_class("nd-badge");
        badge.set_valign(gtk4::Align::Center);

        let sw = gtk4::Switch::builder()
            .active(false)
            .sensitive(false)
            .valign(gtk4::Align::Center)
            .build();
        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[t_lbl.upcast_ref()])]);
        sw.set_tooltip_text(Some(if runtime.read_only_mode {
            tr(loc, "只读预览模式", "Read-only preview")
        } else {
            tr(
                loc,
                "通过 Polkit 立即启用或停用该系统守护单元并设置开机自启",
                "Enable or disable this system maintenance unit immediately via Polkit",
            )
        }));
        set_pointer(&sw);

        row.append(&col);
        row.append(&badge);
        row.append(&sw);
        (row, badge, sw, unit)
    };

    let (oomd_row, oomd_badge, oomd_switch, _) = make_maint_row(
        tr(loc, "内存溢出防卡死保护", "OOM Freeze Protection"),
        tr(
            loc,
            "通过 systemd-oomd.service 在内存耗尽触发整机卡死前温和释放压力",
            "Use systemd-oomd.service to relieve memory pressure before system OOM freezes",
        ),
        "systemd-oomd.service",
    );
    let (fstrim_row, fstrim_badge, fstrim_switch, _) = make_maint_row(
        tr(loc, "固态硬盘每周自动 TRIM", "Weekly SSD TRIM"),
        tr(
            loc,
            "通过 fstrim.timer 每周自动整理空闲闪存块以维持 SSD / NVMe 写入性能",
            "Run fstrim.timer weekly to discard unused flash blocks and sustain SSD performance",
        ),
        "fstrim.timer",
    );
    let maint_list = build_list();
    maint_list.append(&oomd_row);
    maint_list.append(&fstrim_row);
    body.append(&maint_list);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改 ZRAM 配置或切换后台维护服务将弹出 Polkit 管理员鉴权窗口。",
        "Applying ZRAM config or toggling maintenance guards requests Polkit authentication.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    // Preset pill handlers
    for &(expr, _, _) in ZRAM_SIZE_PRESETS {
        if let Some((_, btn)) = size_buttons.borrow().iter().find(|(k, _)| *k == expr).cloned() {
            let sel = Rc::clone(&selected_size);
            let btns = Rc::clone(&size_buttons);
            btn.connect_clicked(move |_| {
                *sel.borrow_mut() = expr.to_string();
                for (k, b) in btns.borrow().iter() {
                    set_pill_active(b, *k == expr);
                }
            });
        }
    }
    for &(algo, _, _) in ZRAM_ALGO_PRESETS {
        if let Some((_, btn)) = algo_buttons.borrow().iter().find(|(k, _)| *k == algo).cloned() {
            let sel = Rc::clone(&selected_algo);
            let btns = Rc::clone(&algo_buttons);
            btn.connect_clicked(move |_| {
                *sel.borrow_mut() = algo.to_string();
                for (k, b) in btns.borrow().iter() {
                    set_pill_active(b, *k == algo);
                }
            });
        }
    }

    let updating_switches = Rc::new(Cell::new(false));
    let generator_installed = Rc::new(Cell::new(true));

    let apply_status: ZramStatusApplier = {
        let z_badge = zram_badge.clone();
        let d_lbl = dev_val_lbl;
        let e_lbl = expr_val_lbl;
        let a_lbl = algo_val_lbl;
        let miss_box = missing_banner;
        let gen_flag = Rc::clone(&generator_installed);
        let sel_sz = Rc::clone(&selected_size);
        let sel_al = Rc::clone(&selected_algo);
        let sz_btns = Rc::clone(&size_buttons);
        let al_btns = Rc::clone(&algo_buttons);
        let oom_b = oomd_badge.clone();
        let oom_sw = oomd_switch.clone();
        let trim_b = fstrim_badge.clone();
        let trim_sw = fstrim_switch.clone();
        let guard = Rc::clone(&updating_switches);
        let ro = runtime.read_only_mode;

        Rc::new(move |st: &PowerHardwareStatus, gen_ok: bool, zram_devs: &[String]| {
            gen_flag.set(gen_ok);
            miss_box.set_visible(!gen_ok);

            if !gen_ok && !st.zram_active {
                set_badge_state(
                    &z_badge,
                    BadgeKind::Warn,
                    tr(loc, "未安装生成器", "Generator Missing"),
                );
            } else if st.zram_active {
                set_badge_state(&z_badge, BadgeKind::Ok, tr(loc, "已激活", "Active"));
            } else {
                set_badge_state(
                    &z_badge,
                    BadgeKind::Neutral,
                    tr(loc, "未激活", "Inactive"),
                );
            }

            let dev_text = if st.zram_active {
                if zram_devs.is_empty() {
                    tr(loc, "已激活压缩交换", "Active (ZRAM swap)").to_string()
                } else {
                    match loc {
                        UiLocale::ZhCn => format!("已挂载 {}", zram_devs.join(", ")),
                        UiLocale::EnUs => format!("Active ({})", zram_devs.join(", ")),
                    }
                }
            } else {
                tr(loc, "未运行", "Inactive").to_string()
            };
            d_lbl.set_text(&dev_text);
            e_lbl.set_text(if st.zram_size_expr.trim().is_empty() {
                tr(loc, "未配置", "Not configured")
            } else {
                st.zram_size_expr.as_str()
            });
            a_lbl.set_text(if st.zram_algo.trim().is_empty() {
                tr(loc, "未配置", "Not configured")
            } else {
                st.zram_algo.as_str()
            });

            if !st.zram_size_expr.trim().is_empty() {
                let norm = normalize_zram_size_preset(&st.zram_size_expr);
                *sel_sz.borrow_mut() = norm.to_string();
                for (k, b) in sz_btns.borrow().iter() {
                    set_pill_active(b, *k == norm);
                }
            }
            if !st.zram_algo.trim().is_empty() {
                let norm_a = normalize_zram_algo(&st.zram_algo);
                *sel_al.borrow_mut() = norm_a.to_string();
                for (k, b) in al_btns.borrow().iter() {
                    set_pill_active(b, *k == norm_a);
                }
            }

            guard.set(true);
            set_badge_state(
                &oom_b,
                if st.oomd_active { BadgeKind::Ok } else { BadgeKind::Neutral },
                if st.oomd_active {
                    tr(loc, "运行中", "Active")
                } else {
                    tr(loc, "未启用", "Inactive")
                },
            );
            oom_sw.set_active(st.oomd_active);
            oom_sw.set_state(st.oomd_active);
            oom_sw.set_sensitive(!ro);

            set_badge_state(
                &trim_b,
                if st.fstrim_timer_active { BadgeKind::Ok } else { BadgeKind::Neutral },
                if st.fstrim_timer_active {
                    tr(loc, "已启用", "Active")
                } else {
                    tr(loc, "未启用", "Inactive")
                },
            );
            trim_sw.set_active(st.fstrim_timer_active);
            trim_sw.set_state(st.fstrim_timer_active);
            trim_sw.set_sensitive(!ro);
            guard.set(false);
        })
    };

    let refresh_status: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let applier = Rc::clone(&apply_status);
        let btn_rf = refresh_btn.clone();
        let st_rf = status_lbl.clone();
        let z_badge_rf = zram_badge;
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let st_done = st_rf.clone();
            let badge_done = z_badge_rf.clone();
            let applier_done = Rc::clone(&applier);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| {
                        (
                            probe_power_hardware_status(),
                            is_zram_generator_installed(),
                            probe_active_zram_devices(),
                        )
                    })
                    .await
                    .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((st, gen_ok, devs)) => applier_done(&st, gen_ok, &devs),
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Warn,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("探测 ZRAM 与维护服务状态失败：{err}"),
                                UiLocale::EnUs => format!("Failed probing ZRAM & maintenance status: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };
    refresh_status();
    {
        let ref_fn = Rc::clone(&refresh_status);
        refresh_btn.connect_clicked(move |_| ref_fn());
    }

    // Wire Apply ZRAM Config button (with confirmation dialog and no Tokio-worker blocking fallback)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let sel_sz = Rc::clone(&selected_size);
        let sel_al = Rc::clone(&selected_algo);
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(&apply_status);

        apply_zram_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let expr = sel_sz.borrow().clone();
            let algo = sel_al.borrow().clone();
            let heading = tr(loc, "应用 ZRAM 内存压缩配置？", "Apply ZRAM Configuration?");
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "将通过 Polkit 授权写入 /etc/systemd/zram-generator.conf（容量：{expr}，算法：{algo}），并自动备份原配置。是否继续？"
                ),
                UiLocale::EnUs => format!(
                    "Requests Polkit authorization to update /etc/systemd/zram-generator.conf (size: {expr}, algorithm: {algo}) with automatic backup. Continue?"
                ),
            };
            let btn_run = btn.clone();
            let rt_run = rt.clone();
            let coord_run = coord_c.clone();
            let st_run = st_lbl.clone();
            let applier_run = Rc::clone(&applier);

            confirm_suggested(
                Some(btn),
                heading,
                &body,
                tr(loc, "授权应用", "Authorize & Apply"),
                loc,
                move || {
                    btn_run.set_sensitive(false);
                    st_run.remove_css_class("error");
                    st_run.set_text(tr(
                        loc,
                        "正在请求系统鉴权并写入 ZRAM 配置…",
                        "Requesting Polkit authentication to apply ZRAM configuration...",
                    ));

                    let btn_done = btn_run.clone();
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let st_done = st_run.clone();
                    let applier_done = Rc::clone(&applier_run);
                    let expr_bg = expr.clone();
                    let algo_bg = algo.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                let res = apply_zram_config_via_polkit(&expr_bg, &algo_bg).map_err(|e| {
                                    (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string())
                                });
                                let probed = probe_power_hardware_status();
                                let gen_ok = is_zram_generator_installed();
                                let devs = probe_active_zram_devices();
                                (res, probed, gen_ok, devs)
                            })
                            .await
                            .map_err(|e| e.to_string())
                        },
                        move |join_res| {
                            btn_done.set_sensitive(!rt_done.read_only_mode);
                            let (res, probed, gen_ok, devs) = match join_res {
                                Ok(tuple) => tuple,
                                Err(err) => {
                                    st_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("ZRAM 后台任务异常：{err}"),
                                        UiLocale::EnUs => format!("ZRAM task error: {err}"),
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                    return;
                                }
                            };
                            applier_done(&probed, gen_ok, &devs);
                            match res {
                                Ok(()) => {
                                    st_done.remove_css_class("error");
                                    let msg = if gen_ok {
                                        tr(
                                            loc,
                                            "已写入 /etc/systemd/zram-generator.conf 并触发重载。",
                                            "Applied /etc/systemd/zram-generator.conf and reloaded ZRAM.",
                                        )
                                    } else {
                                        tr(
                                            loc,
                                            "已保存 /etc/systemd/zram-generator.conf，安装对应 ZRAM 生成器软件包后即可激活。",
                                            "Saved /etc/systemd/zram-generator.conf; install zram-generator to activate.",
                                        )
                                    };
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err((true, _)) => {
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，ZRAM 配置保持不变。",
                                        "Polkit authorization cancelled; ZRAM config unchanged.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err((false, err)) => {
                                    st_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("应用 ZRAM 配置失败：{err}"),
                                        UiLocale::EnUs => format!("Failed applying ZRAM config: {err}"),
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
                || {},
            );
        });
    }

    // Wire Maintenance Guard switches (`systemd-oomd.service`, `fstrim.timer`) with confirmation
    for (sw, unit, zh_name, en_name) in [
        (
            oomd_switch,
            "systemd-oomd.service",
            "内存溢出防卡死保护",
            "OOM Freeze Protection",
        ),
        (
            fstrim_switch,
            "fstrim.timer",
            "固态硬盘每周自动 TRIM",
            "Weekly SSD TRIM",
        ),
    ] {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let guard = Rc::clone(&updating_switches);
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(&apply_status);
        let unit_label = tr(loc, zh_name, en_name);

        sw.connect_state_set(move |sw_w, want| {
            if guard.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            let heading = match (want, loc) {
                (true, UiLocale::ZhCn) => format!("启用 {unit_label}？"),
                (false, UiLocale::ZhCn) => format!("停用 {unit_label}？"),
                (true, UiLocale::EnUs) => format!("Enable {unit_label}?"),
                (false, UiLocale::EnUs) => format!("Disable {unit_label}?"),
            };
            let body = match loc {
                UiLocale::ZhCn => format!("将通过 Polkit 管理员鉴权切换系统单元 {unit} 的运行与开机自启状态。是否继续？"),
                UiLocale::EnUs => format!("Requests Polkit authorization to toggle system unit {unit}. Continue?"),
            };
            let accept = if want {
                tr(loc, "授权启用", "Authorize & Enable")
            } else {
                tr(loc, "授权停用", "Authorize & Disable")
            };
            let sw_run = sw_w.clone();
            let sw_cancel = sw_w.clone();
            let guard_cancel = Rc::clone(&guard);
            let rt_run = rt.clone();
            let coord_run = coord_c.clone();
            let st_run = st_lbl.clone();
            let applier_run = Rc::clone(&applier);

            let do_toggle = move || {
                sw_run.set_sensitive(false);
                st_run.remove_css_class("error");
                st_run.set_text(&match loc {
                    UiLocale::ZhCn => format!("正在请求鉴权以切换 {unit}…"),
                    UiLocale::EnUs => format!("Requesting authentication to toggle {unit}..."),
                });

                let sw_done = sw_run.clone();
                let rt_done = rt_run.clone();
                let coord_done = coord_run.clone();
                let st_done = st_run.clone();
                let applier_done = Rc::clone(&applier_run);

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let res = toggle_system_maintenance_unit_via_polkit(unit, want).map_err(|e| {
                                (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string())
                            });
                            let probed = probe_power_hardware_status();
                            let gen_ok = is_zram_generator_installed();
                            let devs = probe_active_zram_devices();
                            (res, probed, gen_ok, devs)
                        })
                        .await
                        .map_err(|e| e.to_string())
                    },
                    move |join_res| {
                        sw_done.set_sensitive(!rt_done.read_only_mode);
                        let (res, probed, gen_ok, devs) = match join_res {
                            Ok(tuple) => tuple,
                            Err(err) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("切换 {unit_label} 后台任务异常：{err}"),
                                    UiLocale::EnUs => format!("Maintenance task error for {unit_label}: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                                return;
                            }
                        };
                        applier_done(&probed, gen_ok, &devs);
                        match res {
                            Ok(()) => {
                                st_done.remove_css_class("error");
                                let msg = match (want, loc) {
                                    (true, UiLocale::ZhCn) => format!("已开启 {unit_label}"),
                                    (false, UiLocale::ZhCn) => format!("已关闭 {unit_label}"),
                                    (true, UiLocale::EnUs) => format!("Enabled {unit_label}"),
                                    (false, UiLocale::EnUs) => format!("Disabled {unit_label}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            Err((true, _)) => {
                                st_done.remove_css_class("error");
                                let msg = tr(
                                    loc,
                                    "已取消管理员鉴权，服务状态保持不变。",
                                    "Polkit authorization cancelled; maintenance unit unchanged.",
                                );
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err((false, err)) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("切换 {unit_label} 失败：{err}"),
                                    UiLocale::EnUs => format!("Failed toggling {unit_label}: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            };
            let on_cancel = move || {
                guard_cancel.set(true);
                sw_cancel.set_active(!want);
                sw_cancel.set_state(!want);
                guard_cancel.set(false);
            };
            if want {
                confirm_suggested(Some(sw_w), &heading, &body, accept, loc, do_toggle, on_cancel);
            } else {
                confirm_destructive_with_cancel(
                    Some(sw_w),
                    &heading,
                    &body,
                    accept,
                    loc,
                    do_toggle,
                    on_cancel,
                );
            }
            glib::Propagation::Stop
        });
    }

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn zram_maint_copy_passes_single_language_audit() {
        for loc in UiLocale::ALL {
            for &(expr, zh_lbl, en_lbl) in ZRAM_SIZE_PRESETS {
                assert_eq!(normalize_zram_size_preset(expr), expr);
                let s = tr(loc, zh_lbl, en_lbl);
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "preset copy violation for {loc:?}: {s:?}"
                );
            }
            for &(algo, zh_desc, en_desc) in ZRAM_ALGO_PRESETS {
                assert_eq!(normalize_zram_algo(algo), algo);
                let d = tr(loc, zh_desc, en_desc);
                assert_eq!(
                    validate_single_language_copy(loc, d),
                    Ok(()),
                    "algo desc copy violation for {loc:?}: {d:?}"
                );
            }

            for s in [
                tr(
                    loc,
                    "ZRAM 内存压缩与后台维护保护",
                    "ZRAM Memory Compression & Maintenance Guards",
                ),
                tr(
                    loc,
                    "配置基于内存压缩的高效交换空间，并管理防止内存耗尽卡死与维持固态硬盘性能的后台守护服务。",
                    "Configure compressed ZRAM swap capacity and algorithm, and toggle OOM freeze protection and weekly SSD TRIM.",
                ),
                tr(
                    loc,
                    "未检测到 ZRAM 生成器组件。您仍可预先保存配置至 /etc/systemd/zram-generator.conf，安装对应软件包后重启即可生效。",
                    "zram-generator is not currently installed. You can save /etc/systemd/zram-generator.conf now or open Repo Search to install zram-generator.",
                ),
                tr(
                    loc,
                    "前往软件仓库搜索安装 ZRAM 生成器软件包",
                    "Open Package Repo Search to install zram-generator",
                ),
                tr(
                    loc,
                    "已保存 /etc/systemd/zram-generator.conf，安装对应 ZRAM 生成器软件包后即可激活。",
                    "Saved /etc/systemd/zram-generator.conf; install zram-generator to activate.",
                ),
                tr(loc, "应用 ZRAM 配置", "Apply ZRAM Config"),
                tr(loc, "内存溢出防卡死保护", "OOM Freeze Protection"),
                tr(
                    loc,
                    "通过 systemd-oomd.service 在内存耗尽触发整机卡死前温和释放压力",
                    "Use systemd-oomd.service to relieve memory pressure before system OOM freezes",
                ),
                tr(loc, "固态硬盘每周自动 TRIM", "Weekly SSD TRIM"),
                tr(
                    loc,
                    "通过 fstrim.timer 每周自动整理空闲闪存块以维持 SSD / NVMe 写入性能",
                    "Run fstrim.timer weekly to discard unused flash blocks and sustain SSD performance",
                ),
                tr(
                    loc,
                    "已保存 /etc/systemd/zram-generator.conf，安装对应 ZRAM 生成器软件包后即可激活。",
                    "Saved /etc/systemd/zram-generator.conf; install zram-generator via pacman to activate.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation for {loc:?}: {s:?}"
                );
            }
        }
    }

    #[test]
    fn detect_active_zram_devices_parses_proc_swaps_dynamically() {
        let sample = "Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n\
/dev/nvme0n1p2                          partition\t4194300\t0\t-2\n\
/dev/zram1                              partition\t8388604\t1024\t100\n\
/dev/zram2                              partition\t4194300\t0\t100\n";
        assert_eq!(
            detect_active_zram_devices_from_swaps(sample),
            vec!["/dev/zram1".to_string(), "/dev/zram2".to_string()]
        );
        assert!(detect_active_zram_devices_from_swaps("Filename Type Size Used Priority\n").is_empty());
        assert!(detect_active_zram_devices_from_swaps("").is_empty());
    }
}
