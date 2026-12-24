//! Card `"kernel-tunables"`: THP (`madvise`/`always`/`never`), VM/gaming `sysctl` presets,
//! and `/etc/pacman.conf` Polkit controls.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    KernelTunablesSnapshot, apply_pacman_options_via_polkit, apply_thp_mode_via_polkit,
    apply_vm_tunables_via_polkit, probe_kernel_tunables,
};

use super::super::{
    ConfigsAuditHooks, PolkitOpError, classify_polkit_error,
};
use super::helpers::{format_thp_confirm_body, format_vm_readout, thp_badge_copy};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, confirm_destructive,
    build_section_card, make_pill_button, set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::configs_audit) fn build_kernel_tunables_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let (tune_card, tune_hdr, tune_body) = build_section_card(
        tr(loc, "内核与系统核心调优", "Kernel & System Tunables"),
        Some(tr(
            loc,
            "一键调控透明大页、虚拟内存映射上限与 Pacman 并行下载，所有底层写入自动备份并经过管理员鉴权。",
            "One-click controls for Transparent Huge Pages, VM mapping limits, and Pacman downloads with local backups and Polkit elevation.",
        )),
    );

    let thp_header_badge = gtk4::Label::new(Some(tr(loc, "扫描中…", "Scanning...")));
    thp_header_badge.add_css_class("nd-badge");
    tune_hdr.append(&thp_header_badge);

    let tunables_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取当前内核参数与 Pacman 配置…",
        "Reading live kernel parameters and /etc/pacman.conf in the background...",
    )));
    tunables_status_lbl.add_css_class("nd-caption");
    tunables_status_lbl.set_halign(gtk4::Align::Start);
    tunables_status_lbl.set_wrap(true);
    tunables_status_lbl.set_xalign(0.0);

    // Unified 3-row borderless hairline list (eliminates 3 nested `.nd-stream-row` boxes
    // and oversized full-width stretched buttons).
    let tunables_list = build_list();

    // Row 1: Transparent Huge Pages (THP)
    let thp_row = build_list_row(
        None,
        tr(loc, "透明大页模式", "Transparent Huge Pages"),
        Some(tr(
            loc,
            "适合游戏与日常兼顾，避免跨核页表抖动。",
            "Recommended madvise mode balances gaming frame pacing and memory throughput.",
        )),
        false,
    );
    let thp_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    thp_seg.add_css_class("nd-segmented");
    thp_seg.add_css_class("linked");
    let btn_thp_madvise = make_pill_button(tr(loc, "按需推荐", "madvise"), false);
    let btn_thp_always = make_pill_button(tr(loc, "全局常开", "Always"), false);
    let btn_thp_never = make_pill_button(tr(loc, "已关闭", "Disabled"), false);
    for b in [&btn_thp_madvise, &btn_thp_always, &btn_thp_never] {
        b.set_sensitive(false);
        if runtime.read_only_mode {
            b.set_tooltip_text(Some(ro_tip));
        }
        thp_seg.append(b);
    }
    thp_row.trailing.append(&thp_seg);
    tunables_list.append(&thp_row.root);

    // Row 2: Memory & Game Mapping Presets (`vm.swappiness` & `vm.max_map_count`)
    let vm_row = build_list_row(
        None,
        tr(loc, "内存与游戏映射预设", "Memory & Game Mapping Presets"),
        Some(tr(
            loc,
            "正在读取当前内存映射参数…",
            "Reading active VM mapping parameters...",
        )),
        false,
    );
    let vm_readout_lbl = vm_row
        .subtitle
        .unwrap_or_else(|| gtk4::Label::new(None));
    vm_readout_lbl.add_css_class("nd-tabular");

    let vm_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    vm_seg.add_css_class("nd-segmented");
    vm_seg.add_css_class("linked");
    let btn_vm_balanced = make_pill_button(tr(loc, "均衡默认", "Balanced"), false);
    let btn_vm_gaming = make_pill_button(tr(loc, "游戏高映射", "Gaming"), false);
    btn_vm_balanced.set_tooltip_text(Some(tr(
        loc,
        "vm.swappiness=60，vm.max_map_count=262144，vm.vfs_cache_pressure=100",
        "vm.swappiness=60, vm.max_map_count=262144, vm.vfs_cache_pressure=100",
    )));
    btn_vm_gaming.set_tooltip_text(Some(tr(
        loc,
        "vm.swappiness=60，vm.max_map_count=1048576，vm.vfs_cache_pressure=50",
        "vm.swappiness=60, vm.max_map_count=1048576, vm.vfs_cache_pressure=50",
    )));
    for b in [&btn_vm_balanced, &btn_vm_gaming] {
        b.set_sensitive(false);
        if runtime.read_only_mode {
            b.set_tooltip_text(Some(ro_tip));
        }
        vm_seg.append(b);
    }
    vm_row.trailing.append(&vm_seg);
    tunables_list.append(&vm_row.root);

    // Row 3: Pacman ParallelDownloads & Color
    let pac_row = build_list_row(
        None,
        tr(
            loc,
            "Pacman 并行下载与彩色输出",
            "Pacman Parallel Downloads & Color",
        ),
        Some(tr(
            loc,
            "完整保留全部软件源、仓库签名与注释，仅调整并行连接数与彩色输出。",
            "Preserves all repositories and comments; updates ParallelDownloads and Color.",
        )),
        false,
    );
    let pac_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    pac_seg.add_css_class("nd-segmented");
    pac_seg.add_css_class("linked");
    let btn_pd_5 = make_pill_button("5", false);
    let btn_pd_8 = make_pill_button("8", false);
    let btn_pd_10 = make_pill_button("10", false);
    let pd_spin = gtk4::SpinButton::with_range(1.0, 32.0, 1.0);
    pd_spin.set_value(5.0);
    pd_spin.set_digits(0);
    pd_spin.add_css_class("nd-tabular");
    pd_spin.set_width_chars(3);
    pd_spin.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Pacman 并行下载线程数",
        "Pacman parallel downloads",
    ))]);

    let color_wrap = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    color_wrap.set_valign(gtk4::Align::Center);
    let pac_color_lbl = gtk4::Label::new(Some(tr(loc, "彩色", "Color")));
    pac_color_lbl.add_css_class("nd-caption");
    let pac_color_switch = gtk4::Switch::new();
    pac_color_switch.set_valign(gtk4::Align::Center);
    pac_color_switch.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "开启 Pacman 彩色输出",
        "Enable Pacman color output",
    ))]);
    set_pointer(&pac_color_switch);
    color_wrap.append(&pac_color_lbl);
    color_wrap.append(&pac_color_switch);

    let btn_apply_pac = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
    btn_apply_pac.add_css_class("nd-action-primary");
    set_pointer(&btn_apply_pac);
    for b in [&btn_pd_5, &btn_pd_8, &btn_pd_10, &btn_apply_pac] {
        b.set_sensitive(false);
        if runtime.read_only_mode {
            b.set_tooltip_text(Some(ro_tip));
        }
    }
    pd_spin.set_sensitive(false);
    pac_color_switch.set_sensitive(false);

    pac_seg.append(&btn_pd_5);
    pac_seg.append(&btn_pd_8);
    pac_seg.append(&btn_pd_10);
    pac_row.trailing.append(&pac_seg);
    pac_row.trailing.append(&pd_spin);
    pac_row.trailing.append(&color_wrap);
    pac_row.trailing.append(&btn_apply_pac);
    tunables_list.append(&pac_row.root);

    tune_body.append(&tunables_list);
    tune_body.append(&tunables_status_lbl);

    let op_busy = Rc::new(Cell::new(false));
    let probed_once = Rc::new(Cell::new(false));
    let sync_controls_sensitivity: Rc<dyn Fn()> = {
        let ro = runtime.read_only_mode;
        let busy_r = Rc::clone(&op_busy);
        let probed_r = Rc::clone(&probed_once);
        let controls_btns = vec![
            btn_thp_madvise.clone(),
            btn_thp_always.clone(),
            btn_thp_never.clone(),
            btn_vm_balanced.clone(),
            btn_vm_gaming.clone(),
            btn_pd_5.clone(),
            btn_pd_8.clone(),
            btn_pd_10.clone(),
            btn_apply_pac.clone(),
        ];
        let sp = pd_spin.clone();
        let sw = pac_color_switch.clone();
        Rc::new(move || {
            let enabled = !ro && probed_r.get() && !busy_r.get();
            for b in &controls_btns {
                b.set_sensitive(enabled);
            }
            sp.set_sensitive(enabled);
            sw.set_sensitive(enabled);
        })
    };

    let sync_tunables_ui: Rc<dyn Fn(&KernelTunablesSnapshot)> = {
        let thp_b = thp_header_badge.clone();
        let b_mad = btn_thp_madvise.clone();
        let b_alw = btn_thp_always.clone();
        let b_nev = btn_thp_never.clone();
        let vm_lbl = vm_readout_lbl.clone();
        let b_bal = btn_vm_balanced.clone();
        let b_gam = btn_vm_gaming.clone();
        let b5 = btn_pd_5.clone();
        let b8 = btn_pd_8.clone();
        let b10 = btn_pd_10.clone();
        let sp = pd_spin.clone();
        let sw = pac_color_switch.clone();

        Rc::new(move |snap: &KernelTunablesSnapshot| {
            let (txt, kind) = thp_badge_copy(&snap.thp_enabled, loc);
            set_badge_state(&thp_b, kind, txt);
            set_pill_active(&b_mad, snap.thp_enabled == "madvise");
            set_pill_active(&b_alw, snap.thp_enabled == "always");
            set_pill_active(&b_nev, snap.thp_enabled == "never");

            vm_lbl.set_text(&format_vm_readout(snap, loc));
            let is_g = snap.vm_max_map_count.is_some_and(|v| v >= 1_048_576)
                && snap.vm_swappiness == Some(60)
                && snap
                    .vm_vfs_cache_pressure
                    .is_some_and(|v| v <= 50);
            let is_b = snap.vm_swappiness == Some(60) && snap.vm_max_map_count == Some(262_144);
            set_pill_active(&b_bal, is_b);
            set_pill_active(&b_gam, is_g);

            let pd = snap.pacman_parallel_downloads.unwrap_or(5).clamp(1, 32);
            sp.set_value(f64::from(pd));
            set_pill_active(&b5, pd == 5);
            set_pill_active(&b8, pd == 8);
            set_pill_active(&b10, pd == 10);
            sw.set_active(snap.pacman_color_enabled);
        })
    };
    *hooks.sync_tunables.borrow_mut() = Some(Rc::clone(&sync_tunables_ui));

    // Perform initial `probe_kernel_tunables()` off the GTK main thread.
    {
        let sync_init = Rc::clone(&sync_tunables_ui);
        let probed_init = Rc::clone(&probed_once);
        let sens_init = Rc::clone(&sync_controls_sensitivity);
        let st_init = tunables_status_lbl.clone();
        let hdr_init = thp_header_badge.clone();
        let vm_init = vm_readout_lbl;
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_kernel_tunables)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| match res {
                Ok(snap) => {
                    probed_init.set(true);
                    sync_init(&snap);
                    sens_init();
                    st_init.remove_css_class("error");
                    st_init.set_text(tr(
                        loc,
                        "已实时读取当前内核参数与 Pacman 配置，所有改动支持在配置编辑器随时撤销。",
                        "Live kernel parameters and /etc/pacman.conf loaded. All changes create local backups for undo.",
                    ));
                }
                Err(err) => {
                    set_badge_state(&hdr_init, BadgeKind::Err, tr(loc, "读取失败", "Probe Failed"));
                    st_init.add_css_class("error");
                    let msg = match loc {
                        UiLocale::ZhCn => format!("读取当前内核调优参数失败：{err}"),
                        UiLocale::EnUs => format!("Failed probing kernel tunables: {err}"),
                    };
                    vm_init.set_text(&msg);
                    st_init.set_text(&msg);
                }
            },
        );
    }

    for (target_pd, btn) in [(5_u32, &btn_pd_5), (8_u32, &btn_pd_8), (10_u32, &btn_pd_10)] {
        let sp = pd_spin.clone();
        btn.connect_clicked(move |_| {
            sp.set_value(f64::from(target_pd));
        });
    }
    {
        let b5 = btn_pd_5.clone();
        let b8 = btn_pd_8.clone();
        let b10 = btn_pd_10.clone();
        pd_spin.connect_value_changed(move |sp| {
            let val = sp.value().round() as u32;
            set_pill_active(&b5, val == 5);
            set_pill_active(&b8, val == 8);
            set_pill_active(&b10, val == 10);
        });
    }

    // Wire THP buttons with shared `op_busy` guard
    for (mode, btn) in [
        ("madvise", btn_thp_madvise),
        ("always", btn_thp_always),
        ("never", btn_thp_never),
    ] {
        let rt = runtime.clone();
        let coord_t = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let sens_t = Rc::clone(&sync_controls_sensitivity);
        let busy_t = Rc::clone(&op_busy);
        let hooks_t = hooks.clone();
        let st_lbl = tunables_status_lbl.clone();
        let hdr_b = thp_header_badge.clone();
        btn.connect_clicked(move |b| {
            if rt.read_only_mode || busy_t.get() {
                return;
            }
            let mode_owned = mode.to_string();
            let rt_c = rt.clone();
            let coord_c = coord_t.clone();
            let sync_c = Rc::clone(&sync_fn);
            let sens_c = Rc::clone(&sens_t);
            let busy_c = Rc::clone(&busy_t);
            let hooks_c = hooks_t.clone();
            let st_c = st_lbl.clone();
            let hdr_c = hdr_b.clone();
            let body = format_thp_confirm_body(&mode_owned, loc);
            confirm_destructive(
                Some(b),
                tr(loc, "应用透明大页策略", "Apply THP Policy"),
                &body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    if busy_c.get() {
                        return;
                    }
                    busy_c.set(true);
                    sens_c();
                    st_c.remove_css_class("error");
                    st_c.set_text(tr(
                        loc,
                        "正在请求管理员鉴权并更新透明大页配置…",
                        "Requesting Polkit authorization to apply THP policy...",
                    ));
                    let st_done = st_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
                    let sens_done = Rc::clone(&sens_c);
                    let busy_done = Rc::clone(&busy_c);
                    let hooks_done = hooks_c.clone();
                    let hdr_done = hdr_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_thp_mode_via_polkit(&mode_owned)
                                .await
                                .map_err(classify_polkit_error);
                            let snap_res = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .ok();
                            (res, snap_res)
                        },
                        move |(res, snap_opt)| {
                            busy_done.set(false);
                            sens_done();
                            if let Some(ref snap) = snap_opt {
                                sync_done(snap);
                                let (bt, bk) = thp_badge_copy(&snap.thp_enabled, loc);
                                set_badge_state(&hdr_done, bk, bt);
                            }
                            match res {
                                Ok(()) => {
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "透明大页策略已更新并即时生效。",
                                        "Transparent Huge Pages policy updated and applied live.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，透明大页配置保持不变：{detail}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or denied; THP configuration unchanged: {detail}"
                                        ),
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    st_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("应用透明大页策略失败：{detail}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed applying THP policy: {detail}")
                                        }
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Wire VM presets with shared `op_busy` guard
    let vm_presets = [
        (
            btn_vm_balanced,
            60_u32,
            262_144_u64,
            100_u32,
            tr(
                loc,
                "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness=60，vm.max_map_count=262144，vm.vfs_cache_pressure=100）并立即加载生效。是否继续？",
                "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness=60, vm.max_map_count=262144, vm.vfs_cache_pressure=100) and apply live via Polkit?",
            ),
        ),
        (
            btn_vm_gaming,
            60_u32,
            1_048_576_u64,
            50_u32,
            tr(
                loc,
                "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness=60，vm.max_map_count=1048576，vm.vfs_cache_pressure=50）并立即加载生效。是否继续？",
                "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness=60, vm.max_map_count=1048576, vm.vfs_cache_pressure=50) and apply live via Polkit?",
            ),
        ),
    ];
    for (btn, swappiness, max_map_count, vfs_pressure, body) in vm_presets {
        let rt = runtime.clone();
        let coord_v = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let sens_v = Rc::clone(&sync_controls_sensitivity);
        let busy_v = Rc::clone(&op_busy);
        let hooks_v = hooks.clone();
        let st_lbl = tunables_status_lbl.clone();
        btn.connect_clicked(move |b| {
            if rt.read_only_mode || busy_v.get() {
                return;
            }
            let rt_c = rt.clone();
            let coord_c = coord_v.clone();
            let sync_c = Rc::clone(&sync_fn);
            let sens_c = Rc::clone(&sens_v);
            let busy_c = Rc::clone(&busy_v);
            let hooks_c = hooks_v.clone();
            let st_c = st_lbl.clone();
            confirm_destructive(
                Some(b),
                tr(loc, "应用虚拟内存预设", "Apply VM Preset"),
                body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    if busy_c.get() {
                        return;
                    }
                    busy_c.set(true);
                    sens_c();
                    st_c.remove_css_class("error");
                    st_c.set_text(tr(
                        loc,
                        "正在请求管理员鉴权并加载内核内存参数…",
                        "Requesting Polkit authorization to load kernel VM tunables...",
                    ));
                    let st_done = st_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
                    let sens_done = Rc::clone(&sens_c);
                    let busy_done = Rc::clone(&busy_c);
                    let hooks_done = hooks_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_vm_tunables_via_polkit(
                                swappiness,
                                max_map_count,
                                vfs_pressure,
                            )
                            .await
                            .map_err(classify_polkit_error);
                            let snap_opt = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .ok();
                            (res, snap_opt)
                        },
                        move |(res, snap_opt)| {
                            busy_done.set(false);
                            sens_done();
                            if let Some(ref snap) = snap_opt {
                                sync_done(snap);
                            }
                            match res {
                                Ok(()) => {
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "内存与游戏映射预设已持久化并即时生效。",
                                        "VM and game mapping preset persisted and applied live.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，内核内存参数保持不变：{detail}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or denied; VM tunables unchanged: {detail}"
                                        ),
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    st_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("应用虚拟内存预设失败：{detail}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed applying VM preset: {detail}")
                                        }
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Wire Pacman apply button with shared `op_busy` guard
    {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let sens_p = sync_controls_sensitivity;
        let busy_p = op_busy;
        let hooks_p = hooks.clone();
        let st_lbl = tunables_status_lbl;
        let sp_ref = pd_spin;
        let sw_ref = pac_color_switch;
        btn_apply_pac.connect_clicked(move |b| {
            if rt.read_only_mode || busy_p.get() {
                return;
            }
            let pd = (sp_ref.value().round() as i64).clamp(1, 32) as u32;
            let color = sw_ref.is_active();
            let rt_c = rt.clone();
            let coord_c = coord_p.clone();
            let sync_c = Rc::clone(&sync_fn);
            let sens_c = Rc::clone(&sens_p);
            let busy_c = Rc::clone(&busy_p);
            let hooks_c = hooks_p.clone();
            let st_c = st_lbl.clone();
            let body = if loc.is_zh() {
                format!(
                    "将修改 /etc/pacman.conf（并行下载设为 {pd}，彩色输出设为{}），原有文件会自动备份并保留全部软件源与注释。是否继续？",
                    if color { "开启" } else { "关闭" }
                )
            } else {
                format!(
                    "Update /etc/pacman.conf (ParallelDownloads={pd}, Color={}) via Polkit? A local backup is saved first and all repositories/comments are preserved.",
                    if color { "on" } else { "off" }
                )
            };
            confirm_destructive(
                Some(b),
                tr(loc, "应用 Pacman 配置", "Apply Pacman Options"),
                &body,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || {
                    if busy_c.get() {
                        return;
                    }
                    busy_c.set(true);
                    sens_c();
                    st_c.remove_css_class("error");
                    st_c.set_text(tr(
                        loc,
                        "正在备份 /etc/pacman.conf 并请求管理员鉴权写入…",
                        "Backing up /etc/pacman.conf and requesting Polkit authorization...",
                    ));
                    let st_done = st_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
                    let sens_done = Rc::clone(&sens_c);
                    let busy_done = Rc::clone(&busy_c);
                    let hooks_done = hooks_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_pacman_options_via_polkit(pd, color)
                                .await
                                .map_err(classify_polkit_error);
                            let snap_opt = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .ok();
                            (res, snap_opt)
                        },
                        move |(res, snap_opt)| {
                            busy_done.set(false);
                            sens_done();
                            if let Some(ref snap) = snap_opt {
                                sync_done(snap);
                            }
                            match res {
                                Ok(()) => {
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "已保存 Pacman 并行下载与彩色输出设置。",
                                        "Saved Pacman parallel downloads and color settings.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，/etc/pacman.conf 未改动：{detail}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or denied; /etc/pacman.conf untouched: {detail}"
                                        ),
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    st_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("更新 /etc/pacman.conf 失败：{detail}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed updating /etc/pacman.conf: {detail}")
                                        }
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    tune_card
}
