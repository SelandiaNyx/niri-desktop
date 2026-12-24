//! Section card layout, live ZRAM readout grid, configurator panes, and async status refresh
//! for `storage-zram-maint`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{PowerHardwareStatus, probe_power_hardware_status};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, configure_ellipsize,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

use super::helpers::{
    ZRAM_ALGO_PRESETS, ZRAM_SIZE_PRESETS, is_zram_generator_installed, make_two_line_pill,
    normalize_zram_algo, normalize_zram_size_preset, probe_active_zram_devices,
};
use super::zram_actions::{wire_apply_zram_button, wire_maintenance_switches};

pub(super) type ZramStatusApplier = Rc<dyn Fn(&PowerHardwareStatus, bool, &[String])>;

/// Build the `"storage-zram-maint"` section card for ZRAM compression and maintenance guards.
pub(in super::super) fn build_zram_maint_card(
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
        let oom_b = oomd_badge;
        let oom_sw = oomd_switch.clone();
        let trim_b = fstrim_badge;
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

    wire_apply_zram_button(
        &apply_zram_btn,
        runtime,
        coord,
        &selected_size,
        &selected_algo,
        &status_lbl,
        &apply_status,
        loc,
    );
    wire_maintenance_switches(
        oomd_switch,
        fstrim_switch,
        runtime,
        coord,
        &updating_switches,
        &status_lbl,
        &apply_status,
        loc,
    );

    card
}
