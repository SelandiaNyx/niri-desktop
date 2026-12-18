//! Domain 10 Sub-Tab 1 (`"kernel"`) — Kernel Tunables (`"kernel-tunables"`), Kernel Modules
//! Inspector / Drop-In Policy Governance (`"kernel-modules"`), and Isolated User Session
//! Environment Variables (`"configs-user-env"`).
//!
//! - **What this file owns**:
//!   1. Card `"kernel-tunables"`: THP (`madvise`/`always`/`never`), VM/gaming `sysctl` presets,
//!      and `/etc/pacman.conf` `ParallelDownloads`/`Color` Polkit controls.
//!   2. Card `"kernel-modules"`: Live `/proc/modules` viewer (`probe_kernel_modules`) with
//!      search + name/memory sorting, plus isolated `/etc/modules-load.d/99-selandia-studio.conf`
//!      (boot auto-load) and `/etc/modprobe.d/99-selandia-blacklist.conf` (blacklist) drop-in
//!      management enforcing `validate_kernel_module_name` and `CRITICAL_PROTECTED_MODULES`.
//!   3. Card `"configs-user-env"`: Symlink-safe atomic `0600` management of
//!      `$XDG_CONFIG_HOME/environment.d/61-selandia-user-env.conf` with strict key/value
//!      validation, curated preset chips, and zero touch on `60-selandia-proxy.conf`.
//! - **Explicitly does NOT touch**: Never invokes `pkexec` during build or `read_only_mode`,
//!   never allows blacklisting critical boot/storage/input modules, and never mutates unrelated
//!   drop-in files (`60-selandia-proxy.conf`, etc.).
//! - **Fault-isolation & safety boundaries**: Background `/proc/modules` and `environment.d`
//!   probes run asynchronously via `coord.spawn_scoped`; raw module names, holders, and env
//!   keys/values carry `.nyx-user-content` so strict single-language copy auditing validates all
//!   static UI copy cleanly.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    KernelModuleState, KernelModulesSnapshot, KernelTunablesSnapshot, LoadedKernelModule,
    SystemOpsError, UserEnvEntry, apply_modprobe_blacklist_via_polkit,
    apply_modules_load_via_polkit, apply_pacman_options_via_polkit, apply_thp_mode_via_polkit,
    apply_vm_tunables_via_polkit, curated_user_env_presets, is_critical_protected_module,
    load_user_env_vars, probe_kernel_modules, probe_kernel_tunables, save_user_env_vars,
    validate_blacklist_module_name, validate_env_value, validate_kernel_module_name,
    validate_posix_env_key,
};

use super::{ConfigsAuditHooks, VoidSyncHook};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button, score_search_match, set_badge_state, set_pill_active,
    set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

const MAX_RENDERED_MODULES: usize = 120;

type ApplyModuleListFn = Rc<dyn Fn(&gtk4::Widget, Vec<String>, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModuleSortMode {
    Name,
    MemoryDesc,
}

pub(super) fn thp_badge_copy(mode: &str, loc: UiLocale) -> (&'static str, BadgeKind) {
    match mode {
        "madvise" => (tr(loc, "透明大页：按需推荐", "THP: madvise"), BadgeKind::Ok),
        "always" => (tr(loc, "透明大页：全局常开", "THP: always"), BadgeKind::Warn),
        "never" => (tr(loc, "透明大页：已关闭", "THP: never"), BadgeKind::Neutral),
        _ => (tr(loc, "透明大页：未启用", "THP: unavailable"), BadgeKind::Neutral),
    }
}

pub(super) fn format_vm_readout(snap: &KernelTunablesSnapshot, loc: UiLocale) -> String {
    let unknown = tr(loc, "未知", "unknown");
    let sw = snap
        .vm_swappiness
        .map_or_else(|| unknown.to_string(), |v| v.to_string());
    let mm = snap
        .vm_max_map_count
        .map_or_else(|| unknown.to_string(), |v| v.to_string());
    let vfs = snap
        .vm_vfs_cache_pressure
        .map_or_else(|| unknown.to_string(), |v| v.to_string());
    if loc.is_zh() {
        format!(
            "当前生效：vm.swappiness {sw}，vm.max_map_count {mm}，vm.vfs_cache_pressure {vfs}"
        )
    } else {
        format!(
            "Active: vm.swappiness={sw} · vm.max_map_count={mm} · vm.vfs_cache_pressure={vfs}"
        )
    }
}

pub(super) fn format_loaded_modules_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("已加载 {count} 个")
    } else {
        format!("{count} Loaded")
    }
}

pub(super) fn format_module_state_badge(
    state: &KernelModuleState,
    loc: UiLocale,
) -> (&'static str, BadgeKind) {
    match state {
        KernelModuleState::Live => (tr(loc, "运行中", "Live"), BadgeKind::Ok),
        KernelModuleState::Loading => (tr(loc, "加载中", "Loading"), BadgeKind::Accent),
        KernelModuleState::Unloading => (tr(loc, "卸载中", "Unloading"), BadgeKind::Warn),
        KernelModuleState::Unknown(_) => (tr(loc, "未知", "Unknown"), BadgeKind::Neutral),
    }
}

fn contains_module_norm(list: &[String], candidate: &str) -> bool {
    let key = candidate.trim().to_ascii_lowercase().replace('-', "_");
    list.iter()
        .any(|m| m.trim().to_ascii_lowercase().replace('-', "_") == key)
}

fn toggle_module_in_list(list: &[String], module_name: &str, add: bool) -> Vec<String> {
    let key = module_name.trim().to_ascii_lowercase().replace('-', "_");
    let mut out: Vec<String> = list
        .iter()
        .filter(|m| m.trim().to_ascii_lowercase().replace('-', "_") != key)
        .cloned()
        .collect();
    if add {
        out.push(module_name.trim().to_string());
    }
    out
}

/// Build Card `"kernel-tunables"` (THP / VM Presets / Pacman options) for Sub-Tab 1 (`"kernel"`).
pub(super) fn build_kernel_tunables_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let initial_tunables = probe_kernel_tunables();

    let (tune_card, tune_hdr, tune_body) = build_section_card(
        tr(loc, "内核与系统核心调优", "Kernel & System Tunables"),
        Some(tr(
            loc,
            "一键调控透明大页、虚拟内存映射上限与 Pacman 并行下载，所有底层写入自动备份并经过管理员鉴权。",
            "One-click controls for Transparent Huge Pages, VM mapping limits, and Pacman downloads with local backups and Polkit elevation.",
        )),
    );

    let (init_thp_txt, init_thp_kind) = thp_badge_copy(&initial_tunables.thp_enabled, loc);
    let thp_header_badge = gtk4::Label::new(Some(init_thp_txt));
    thp_header_badge.add_css_class("nyx-badge");
    set_badge_state(&thp_header_badge, init_thp_kind, init_thp_txt);
    tune_hdr.append(&thp_header_badge);

    let tunables_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "已实时读取当前内核参数与 Pacman 配置，所有改动支持在配置编辑器随时撤销。",
        "Live kernel parameters and /etc/pacman.conf loaded. All changes create local backups for undo.",
    )));
    tunables_status_lbl.add_css_class("nyx-caption");
    tunables_status_lbl.set_halign(gtk4::Align::Start);
    tunables_status_lbl.set_wrap(true);
    tunables_status_lbl.set_xalign(0.0);

    // Row 1: Transparent Huge Pages (THP)
    let thp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    thp_row.add_css_class("nyx-stream-row");
    thp_row.set_hexpand(true);

    let thp_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    thp_col.set_hexpand(true);
    let thp_title = gtk4::Label::new(Some(tr(loc, "透明大页模式", "Transparent Huge Pages")));
    thp_title.add_css_class("nyx-nav-title");
    thp_title.set_halign(gtk4::Align::Start);
    let thp_desc = gtk4::Label::new(Some(tr(
        loc,
        "适合游戏与日常兼顾，避免跨核页表抖动。",
        "Recommended madvise mode balances gaming frame pacing and memory throughput, avoiding TLB stalls.",
    )));
    thp_desc.add_css_class("nyx-caption");
    thp_desc.set_halign(gtk4::Align::Start);
    thp_desc.set_wrap(true);
    thp_desc.set_xalign(0.0);
    thp_col.append(&thp_title);
    thp_col.append(&thp_desc);

    let thp_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    thp_btn_box.set_valign(gtk4::Align::Center);
    let btn_thp_madvise = make_pill_button(
        tr(loc, "按需推荐", "On-Demand (madvise)"),
        initial_tunables.thp_enabled == "madvise",
    );
    let btn_thp_always = make_pill_button(
        tr(loc, "全局常开", "Always"),
        initial_tunables.thp_enabled == "always",
    );
    let btn_thp_never = make_pill_button(
        tr(loc, "已关闭", "Disabled"),
        initial_tunables.thp_enabled == "never",
    );
    for b in [&btn_thp_madvise, &btn_thp_always, &btn_thp_never] {
        if runtime.read_only_mode {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(ro_tip));
        }
        thp_btn_box.append(b);
    }
    thp_row.append(&thp_col);
    thp_row.append(&thp_btn_box);
    tune_body.append(&thp_row);

    // Row 2: Memory & Game Mapping Presets (`vm.swappiness` & `vm.max_map_count`)
    let vm_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    vm_row.add_css_class("nyx-stream-row");
    vm_row.set_hexpand(true);

    let vm_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    vm_col.set_hexpand(true);
    let vm_title = gtk4::Label::new(Some(tr(
        loc,
        "内存与游戏映射预设",
        "Memory & Game Mapping Presets",
    )));
    vm_title.add_css_class("nyx-nav-title");
    vm_title.set_halign(gtk4::Align::Start);
    let vm_readout_lbl = gtk4::Label::new(Some(&format_vm_readout(&initial_tunables, loc)));
    vm_readout_lbl.add_css_class("nyx-caption");
    vm_readout_lbl.add_css_class("nyx-tabular");
    vm_readout_lbl.set_halign(gtk4::Align::Start);
    vm_readout_lbl.set_wrap(true);
    vm_readout_lbl.set_xalign(0.0);
    vm_col.append(&vm_title);
    vm_col.append(&vm_readout_lbl);

    let is_gaming_vm = initial_tunables.vm_max_map_count.is_some_and(|v| v >= 1_048_576)
        && initial_tunables.vm_swappiness == Some(60)
        && initial_tunables
            .vm_vfs_cache_pressure
            .is_some_and(|v| v <= 50);
    let is_balanced_vm = initial_tunables.vm_swappiness == Some(60)
        && initial_tunables.vm_max_map_count == Some(262_144);

    let vm_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    vm_btn_box.set_valign(gtk4::Align::Center);
    let btn_vm_balanced = make_pill_button(tr(loc, "均衡默认", "Balanced Default"), is_balanced_vm);
    let btn_vm_gaming = make_pill_button(tr(loc, "游戏高映射", "Gaming High-Map"), is_gaming_vm);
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
        if runtime.read_only_mode {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(ro_tip));
        }
        vm_btn_box.append(b);
    }
    vm_row.append(&vm_col);
    vm_row.append(&vm_btn_box);
    tune_body.append(&vm_row);

    // Row 3: Pacman ParallelDownloads & Color
    let pac_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    pac_row.add_css_class("nyx-stream-row");
    pac_row.set_hexpand(true);

    let pac_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    pac_col.set_hexpand(true);
    let pac_title = gtk4::Label::new(Some(tr(
        loc,
        "Pacman 并行下载与彩色输出",
        "Pacman Parallel Downloads & Color",
    )));
    pac_title.add_css_class("nyx-nav-title");
    pac_title.set_halign(gtk4::Align::Start);
    let pac_desc = gtk4::Label::new(Some(tr(
        loc,
        "完整保留全部软件源、仓库签名与注释，仅调整并行连接数与彩色输出。",
        "Preserves all repositories, SigLevel, and comments; updates ParallelDownloads and Color in /etc/pacman.conf.",
    )));
    pac_desc.add_css_class("nyx-caption");
    pac_desc.set_halign(gtk4::Align::Start);
    pac_desc.set_wrap(true);
    pac_desc.set_xalign(0.0);
    pac_col.append(&pac_title);
    pac_col.append(&pac_desc);

    let pac_ctrl_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    pac_ctrl_box.set_valign(gtk4::Align::Center);
    let init_pd = initial_tunables
        .pacman_parallel_downloads
        .unwrap_or(5)
        .clamp(1, 32);
    let btn_pd_5 = make_pill_button("5", init_pd == 5);
    let btn_pd_8 = make_pill_button("8", init_pd == 8);
    let btn_pd_10 = make_pill_button("10", init_pd == 10);
    let pd_spin = gtk4::SpinButton::with_range(1.0, 32.0, 1.0);
    pd_spin.set_value(f64::from(init_pd));
    pd_spin.set_digits(0);
    pd_spin.add_css_class("nyx-tabular");
    pd_spin.set_width_chars(3);
    pd_spin.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Pacman 并行下载线程数",
        "Pacman parallel downloads",
    ))]);

    let pac_color_lbl = gtk4::Label::new(Some(tr(loc, "彩色输出", "Color")));
    pac_color_lbl.add_css_class("nyx-caption");
    let pac_color_switch = gtk4::Switch::new();
    pac_color_switch.set_active(initial_tunables.pacman_color_enabled);
    pac_color_switch.set_valign(gtk4::Align::Center);
    pac_color_switch.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "开启 Pacman 彩色输出",
        "Enable Pacman color output",
    ))]);
    set_pointer(&pac_color_switch);

    let btn_apply_pac = make_pill_button(tr(loc, "应用设置", "Apply"), true);
    if runtime.read_only_mode {
        for b in [&btn_pd_5, &btn_pd_8, &btn_pd_10, &btn_apply_pac] {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(ro_tip));
        }
        pd_spin.set_sensitive(false);
        pac_color_switch.set_sensitive(false);
    }

    pac_ctrl_box.append(&btn_pd_5);
    pac_ctrl_box.append(&btn_pd_8);
    pac_ctrl_box.append(&btn_pd_10);
    pac_ctrl_box.append(&pd_spin);
    pac_ctrl_box.append(&pac_color_lbl);
    pac_ctrl_box.append(&pac_color_switch);
    pac_ctrl_box.append(&btn_apply_pac);

    pac_row.append(&pac_col);
    pac_row.append(&pac_ctrl_box);
    tune_body.append(&pac_row);
    tune_body.append(&tunables_status_lbl);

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
                && snap.vm_vfs_cache_pressure.is_some_and(|v| v <= 50);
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

    // Wire THP buttons
    for (mode, btn) in [
        ("madvise", btn_thp_madvise),
        ("always", btn_thp_always),
        ("never", btn_thp_never),
    ] {
        let rt = runtime.clone();
        let coord_t = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let hooks_t = hooks.clone();
        let st_lbl = tunables_status_lbl.clone();
        let hdr_b = thp_header_badge.clone();
        btn.connect_clicked(move |b| {
            if rt.read_only_mode {
                return;
            }
            let mode_owned = mode.to_string();
            let rt_c = rt.clone();
            let coord_c = coord_t.clone();
            let sync_c = Rc::clone(&sync_fn);
            let hooks_c = hooks_t.clone();
            let st_c = st_lbl.clone();
            let hdr_c = hdr_b.clone();
            let b_w = b.clone();
            let body = tr(
                loc,
                "将写入 /etc/tmpfiles.d/99-selandia-thp-madvise.conf 并立即刷新内核透明大页模式，系统会先自动备份原有配置。是否继续？",
                "Write /etc/tmpfiles.d/99-selandia-thp-madvise.conf and apply Transparent Huge Pages policy immediately via Polkit? A backup will be saved first.",
            );
            confirm_destructive(
                Some(b),
                tr(loc, "应用透明大页策略", "Apply THP Policy"),
                body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    b_w.set_sensitive(false);
                    st_c.remove_css_class("error");
                    st_c.set_text(tr(
                        loc,
                        "正在请求管理员鉴权并更新透明大页配置…",
                        "Requesting Polkit authorization to apply THP policy...",
                    ));
                    let b_done = b_w.clone();
                    let st_done = st_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
                    let hooks_done = hooks_c.clone();
                    let hdr_done = hdr_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_thp_mode_via_polkit(&mode_owned)
                                .await
                                .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                            let snap = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .unwrap_or_default();
                            (res, snap)
                        },
                        move |(res, snap)| {
                            b_done.set_sensitive(!rt_c.read_only_mode);
                            sync_done(&snap);
                            let (bt, bk) = thp_badge_copy(&snap.thp_enabled, loc);
                            set_badge_state(&hdr_done, bk, bt);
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
                                Err(true) => {
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，透明大页配置保持不变。",
                                        "Polkit authorization cancelled; THP configuration unchanged.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(false) => {
                                    st_done.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "应用透明大页策略失败，请检查系统日志或鉴权状态。",
                                        "Failed applying Transparent Huge Pages policy.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Wire VM presets
    let vm_presets = [
        (
            btn_vm_balanced,
            60_u32,
            262_144_u64,
            100_u32,
            tr(
                loc,
                "将写入 /etc/sysctl.d/99-selandia-studio.conf（vm.swappiness=60，vm.max_map_count=262144，vm.vfs_cache_pressure=100）并立即加载生效。是否继续？",
                "Write /etc/sysctl.d/99-selandia-studio.conf (vm.swappiness=60, vm.max_map_count=262144, vm.vfs_cache_pressure=100) and apply live via Polkit?",
            ),
        ),
        (
            btn_vm_gaming,
            60_u32,
            1_048_576_u64,
            50_u32,
            tr(
                loc,
                "将写入 /etc/sysctl.d/99-selandia-studio.conf（vm.swappiness=60，vm.max_map_count=1048576，vm.vfs_cache_pressure=50）并立即加载生效。是否继续？",
                "Write /etc/sysctl.d/99-selandia-studio.conf (vm.swappiness=60, vm.max_map_count=1048576, vm.vfs_cache_pressure=50) and apply live via Polkit?",
            ),
        ),
    ];
    for (btn, swappiness, max_map_count, vfs_pressure, body) in vm_presets {
        let rt = runtime.clone();
        let coord_v = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let hooks_v = hooks.clone();
        let st_lbl = tunables_status_lbl.clone();
        btn.connect_clicked(move |b| {
            if rt.read_only_mode {
                return;
            }
            let rt_c = rt.clone();
            let coord_c = coord_v.clone();
            let sync_c = Rc::clone(&sync_fn);
            let hooks_c = hooks_v.clone();
            let st_c = st_lbl.clone();
            let b_w = b.clone();
            confirm_destructive(
                Some(b),
                tr(loc, "应用虚拟内存预设", "Apply VM Preset"),
                body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    b_w.set_sensitive(false);
                    st_c.remove_css_class("error");
                    st_c.set_text(tr(
                        loc,
                        "正在请求管理员鉴权并加载内核内存参数…",
                        "Requesting Polkit authorization to load kernel VM tunables...",
                    ));
                    let b_done = b_w.clone();
                    let st_done = st_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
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
                            .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                            let snap = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .unwrap_or_default();
                            (res, snap)
                        },
                        move |(res, snap)| {
                            b_done.set_sensitive(!rt_c.read_only_mode);
                            sync_done(&snap);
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
                                Err(true) => {
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，内核内存参数保持不变。",
                                        "Polkit authorization cancelled; VM tunables unchanged.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(false) => {
                                    st_done.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "应用虚拟内存预设失败，请检查鉴权或参数范围。",
                                        "Failed applying VM preset.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Wire Pacman apply button
    {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let hooks_p = hooks.clone();
        let st_lbl = tunables_status_lbl;
        let sp_ref = pd_spin;
        let sw_ref = pac_color_switch;
        btn_apply_pac.connect_clicked(move |b| {
            if rt.read_only_mode {
                return;
            }
            let pd = (sp_ref.value().round() as i64).clamp(1, 32) as u32;
            let color = sw_ref.is_active();
            let rt_c = rt.clone();
            let coord_c = coord_p.clone();
            let sync_c = Rc::clone(&sync_fn);
            let hooks_c = hooks_p.clone();
            let st_c = st_lbl.clone();
            let b_w = b.clone();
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
                    b_w.set_sensitive(false);
                    st_c.remove_css_class("error");
                    st_c.set_text(tr(
                        loc,
                        "正在备份 /etc/pacman.conf 并请求管理员鉴权写入…",
                        "Backing up /etc/pacman.conf and requesting Polkit authorization...",
                    ));
                    let b_done = b_w.clone();
                    let st_done = st_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
                    let hooks_done = hooks_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_pacman_options_via_polkit(pd, color)
                                .await
                                .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                            let snap = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .unwrap_or_default();
                            (res, snap)
                        },
                        move |(res, snap)| {
                            b_done.set_sensitive(!rt_c.read_only_mode);
                            sync_done(&snap);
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
                                Err(true) => {
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，/etc/pacman.conf 未改动。",
                                        "Polkit authorization cancelled; /etc/pacman.conf untouched.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(false) => {
                                    st_done.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "更新 /etc/pacman.conf 失败，请检查文件权限或鉴权。",
                                        "Failed updating /etc/pacman.conf.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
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

/// Build Card `"kernel-modules"` (Live `/proc/modules` Inspector + Autoload/Blacklist drop-ins).
pub(super) fn build_kernel_modules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "内核模块检查与开机加载/黑名单策略",
            "Kernel Modules Inspector & Drop-In Policy",
        ),
        Some(tr(
            loc,
            "实时读取 /proc/modules 加载状态，并通过独立规则文件 /etc/modules-load.d/99-selandia-studio.conf 与 /etc/modprobe.d/99-selandia-blacklist.conf 安全管控模块自启与黑名单。",
            "Inspect live /proc/modules state and manage isolated /etc/modules-load.d/99-selandia-studio.conf and /etc/modprobe.d/99-selandia-blacklist.conf drop-ins.",
        )),
    );

    let loaded_badge = gtk4::Label::new(Some(tr(loc, "扫描中…", "Scanning...")));
    loaded_badge.add_css_class("nyx-badge");
    loaded_badge.add_css_class("nyx-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新模块", "Refresh"), false);
    actions.append(&loaded_badge);
    actions.append(&refresh_btn);

    // ------------------------------------------------------------------------
    // Section 1: Isolated Drop-In Policies (Boot Auto-Load & Safety-Guarded Blacklist)
    // ------------------------------------------------------------------------
    let policy_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    // Auto-Load subcard
    let autoload_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    autoload_card.add_css_class("nyx-subcard");

    let autoload_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let autoload_title = gtk4::Label::new(Some(tr(
        loc,
        "开机自动加载模块",
        "Boot Auto-Load Modules",
    )));
    autoload_title.add_css_class("nyx-nav-title");
    autoload_title.set_halign(gtk4::Align::Start);
    autoload_title.set_hexpand(true);
    let autoload_count_badge = gtk4::Label::new(Some(if loc.is_zh() { "0 项" } else { "0" }));
    autoload_count_badge.add_css_class("nyx-badge");
    autoload_count_badge.add_css_class("nyx-tabular");
    autoload_hdr.append(&autoload_title);
    autoload_hdr.append(&autoload_count_badge);
    autoload_card.append(&autoload_hdr);

    let autoload_path_lbl = gtk4::Label::new(Some(selandia_sys::MODULES_LOAD_STUDIO_PATH));
    autoload_path_lbl.add_css_class("nyx-caption");
    autoload_path_lbl.add_css_class("nyx-user-content");
    autoload_path_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&autoload_path_lbl, 46);
    autoload_card.append(&autoload_path_lbl);

    let autoload_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    autoload_card.append(&autoload_flow);

    let autoload_add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let autoload_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入要开机自动加载的模块名",
            "Module name (e.g. ntsync)",
        ))
        .hexpand(true)
        .build();
    autoload_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "输入开机自动加载的内核模块名称",
        "Enter kernel module name for boot auto-load",
    ))]);
    let btn_add_autoload = make_pill_button(tr(loc, "添加自启", "Add Auto-Load"), true);
    if runtime.read_only_mode {
        autoload_entry.set_sensitive(false);
        btn_add_autoload.set_sensitive(false);
        autoload_entry.set_tooltip_text(Some(ro_tip));
        btn_add_autoload.set_tooltip_text(Some(ro_tip));
    }
    autoload_add_row.append(&autoload_entry);
    autoload_add_row.append(&btn_add_autoload);
    autoload_card.append(&autoload_add_row);

    // Blacklist subcard
    let blacklist_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    blacklist_card.add_css_class("nyx-subcard");

    let blacklist_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let blacklist_title = gtk4::Label::new(Some(tr(
        loc,
        "安全受控模块黑名单",
        "Protected Module Blacklist",
    )));
    blacklist_title.add_css_class("nyx-nav-title");
    blacklist_title.set_halign(gtk4::Align::Start);
    blacklist_title.set_hexpand(true);
    let blacklist_count_badge = gtk4::Label::new(Some(if loc.is_zh() { "0 项" } else { "0" }));
    blacklist_count_badge.add_css_class("nyx-badge");
    blacklist_count_badge.add_css_class("nyx-tabular");
    blacklist_hdr.append(&blacklist_title);
    blacklist_hdr.append(&blacklist_count_badge);
    blacklist_card.append(&blacklist_hdr);

    let blacklist_path_lbl = gtk4::Label::new(Some(selandia_sys::MODPROBE_BLACKLIST_STUDIO_PATH));
    blacklist_path_lbl.add_css_class("nyx-caption");
    blacklist_path_lbl.add_css_class("nyx-user-content");
    blacklist_path_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&blacklist_path_lbl, 46);
    blacklist_card.append(&blacklist_path_lbl);

    let blacklist_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    blacklist_card.append(&blacklist_flow);

    let blacklist_add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let blacklist_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入要加入黑名单的模块名",
            "Module name (e.g. pcspkr)",
        ))
        .hexpand(true)
        .build();
    blacklist_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "输入加入黑名单的内核模块名称",
        "Enter kernel module name to blacklist",
    ))]);
    let btn_add_blacklist = make_pill_button(tr(loc, "加入黑名单", "Add Blacklist"), false);
    btn_add_blacklist.add_css_class("nyx-action-danger");
    if runtime.read_only_mode {
        blacklist_entry.set_sensitive(false);
        btn_add_blacklist.set_sensitive(false);
        blacklist_entry.set_tooltip_text(Some(ro_tip));
        btn_add_blacklist.set_tooltip_text(Some(ro_tip));
    }
    blacklist_add_row.append(&blacklist_entry);
    blacklist_add_row.append(&btn_add_blacklist);
    blacklist_card.append(&blacklist_add_row);

    policy_grid.attach(&autoload_card, 0, 0, 1, 1);
    policy_grid.attach(&blacklist_card, 1, 0, 1, 1);
    body.append(&policy_grid);

    let kmod_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "核心引导、磁盘文件系统与 USB/HID 输入设备关键内核模块受安全锁保护，禁止加入黑名单。",
        "Critical boot, storage, and input modules (ext4, btrfs, nvme, usbcore, hid, evdev, etc.) are protected against accidental blacklisting.",
    )));
    kmod_status_lbl.add_css_class("nyx-caption");
    kmod_status_lbl.set_halign(gtk4::Align::Start);
    kmod_status_lbl.set_wrap(true);
    kmod_status_lbl.set_xalign(0.0);
    body.append(&kmod_status_lbl);

    // ------------------------------------------------------------------------
    // Section 2: Live `/proc/modules` Explorer
    // ------------------------------------------------------------------------
    let search_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    search_bar.set_hexpand(true);
    let mod_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索已加载内核模块名称或依赖方…",
            "Filter loaded kernel modules by name or holder...",
        ))
        .hexpand(true)
        .build();
    mod_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索已加载内核模块",
        "Search loaded kernel modules",
    ))]);

    let btn_sort_name = make_pill_button(tr(loc, "按名称", "By Name"), true);
    let btn_sort_mem = make_pill_button(tr(loc, "按内存", "By Memory"), false);
    let visible_badge = gtk4::Label::new(Some(if loc.is_zh() { "0 项" } else { "0 Items" }));
    visible_badge.add_css_class("nyx-badge");
    visible_badge.add_css_class("nyx-tabular");

    search_bar.append(&mod_search);
    search_bar.append(&btn_sort_name);
    search_bar.append(&btn_sort_mem);
    search_bar.append(&visible_badge);
    body.append(&search_bar);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取 /proc/modules 与内核模块配置…",
        "Reading /proc/modules and module drop-ins in the background...",
    )));
    init_lbl.add_css_class("nyx-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&init_lbl);

    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(210)
        .max_content_height(350)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    let snapshot_rc: Rc<RefCell<KernelModulesSnapshot>> =
        Rc::new(RefCell::new(KernelModulesSnapshot::default()));
    let probed_once = Rc::new(Cell::new(false));
    let sort_mode = Rc::new(Cell::new(ModuleSortMode::Name));
    let op_busy = Rc::new(Cell::new(false));
    let render_slot: VoidSyncHook = Rc::new(RefCell::new(None));

    // Shared Polkit executors for autoload & blacklist mutations
    let apply_autoload_list: ApplyModuleListFn = {
        let rt = runtime.clone();
        let coord_a = coord.clone();
        let snap_ref = Rc::clone(&snapshot_rc);
        let busy_ref = Rc::clone(&op_busy);
        let st_lbl = kmod_status_lbl.clone();
        let hooks_a = hooks.clone();
        let r_slot = Rc::clone(&render_slot);

        Rc::new(move |anchor: &gtk4::Widget, next_list: Vec<String>, summary: String| {
            if rt.read_only_mode || busy_ref.get() {
                return;
            }
            let rt_c = rt.clone();
            let coord_c = coord_a.clone();
            let snap_c = Rc::clone(&snap_ref);
            let busy_c = Rc::clone(&busy_ref);
            let st_c = st_lbl.clone();
            let hooks_c = hooks_a.clone();
            let r_c = Rc::clone(&r_slot);

            confirm_destructive(
                Some(anchor),
                tr(loc, "更新开机自动加载模块", "Update Boot Auto-Load Modules"),
                &summary,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || {
                    busy_c.set(true);
                    st_c.remove_css_class("error");
                    st_c.set_text(tr(
                        loc,
                        "正在备份并请求管理员鉴权写入 /etc/modules-load.d/99-selandia-studio.conf…",
                        "Backing up and requesting Polkit authorization to write /etc/modules-load.d/99-selandia-studio.conf...",
                    ));
                    let busy_done = Rc::clone(&busy_c);
                    let snap_done = Rc::clone(&snap_c);
                    let st_done = st_c.clone();
                    let coord_done = coord_c.clone();
                    let hooks_done = hooks_c.clone();
                    let r_done = Rc::clone(&r_c);

                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_modules_load_via_polkit(&next_list)
                                .await
                                .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                            let refreshed = tokio::task::spawn_blocking(probe_kernel_modules)
                                .await
                                .unwrap_or_default();
                            (res, refreshed)
                        },
                        move |(res, refreshed)| {
                            busy_done.set(false);
                            *snap_done.borrow_mut() = refreshed;
                            if let Some(ref f) = *r_done.borrow() {
                                f();
                            }
                            match res {
                                Ok(()) => {
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "已保存开机自动加载模块配置。",
                                        "Saved boot auto-load kernel modules configuration.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(true) => {
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，开机自动加载配置未改动。",
                                        "Polkit authorization cancelled; boot auto-load unchanged.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(false) => {
                                    st_done.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "保存开机自动加载模块配置失败。",
                                        "Failed saving boot auto-load modules configuration.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        })
    };

    let apply_blacklist_list: ApplyModuleListFn = {
        let rt = runtime.clone();
        let coord_b = coord.clone();
        let snap_ref = Rc::clone(&snapshot_rc);
        let busy_ref = Rc::clone(&op_busy);
        let st_lbl = kmod_status_lbl.clone();
        let hooks_b = hooks.clone();
        let r_slot = Rc::clone(&render_slot);

        Rc::new(move |anchor: &gtk4::Widget, next_list: Vec<String>, summary: String| {
            if rt.read_only_mode || busy_ref.get() {
                return;
            }
            if let Err(err) = selandia_sys::render_modprobe_blacklist_conf(&next_list) {
                st_lbl.add_css_class("error");
                let msg = match err {
                    SystemOpsError::PermissionDenied(_) => tr(
                        loc,
                        "已拦截：核心引导、存储或输入设备模块受安全锁保护，禁止加入黑名单。",
                        "Blocked: critical boot, storage, or input module cannot be blacklisted.",
                    ),
                    _ => tr(
                        loc,
                        "模块名称格式无效，仅允许字母、数字、下划线与连字符。",
                        "Invalid kernel module name (only letters, digits, '_' and '-' allowed).",
                    ),
                };
                st_lbl.set_text(msg);
                coord_b.toast(msg);
                return;
            }

            let rt_c = rt.clone();
            let coord_c = coord_b.clone();
            let snap_c = Rc::clone(&snap_ref);
            let busy_c = Rc::clone(&busy_ref);
            let st_c = st_lbl.clone();
            let hooks_c = hooks_b.clone();
            let r_c = Rc::clone(&r_slot);

            confirm_destructive(
                Some(anchor),
                tr(loc, "更新内核模块黑名单", "Update Kernel Module Blacklist"),
                &summary,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || {
                    busy_c.set(true);
                    st_c.remove_css_class("error");
                    st_c.set_text(tr(
                        loc,
                        "正在备份并请求管理员鉴权写入 /etc/modprobe.d/99-selandia-blacklist.conf…",
                        "Backing up and requesting Polkit authorization to write /etc/modprobe.d/99-selandia-blacklist.conf...",
                    ));
                    let busy_done = Rc::clone(&busy_c);
                    let snap_done = Rc::clone(&snap_c);
                    let st_done = st_c.clone();
                    let coord_done = coord_c.clone();
                    let hooks_done = hooks_c.clone();
                    let r_done = Rc::clone(&r_c);

                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_modprobe_blacklist_via_polkit(&next_list)
                                .await
                                .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                            let refreshed = tokio::task::spawn_blocking(probe_kernel_modules)
                                .await
                                .unwrap_or_default();
                            (res, refreshed)
                        },
                        move |(res, refreshed)| {
                            busy_done.set(false);
                            *snap_done.borrow_mut() = refreshed;
                            if let Some(ref f) = *r_done.borrow() {
                                f();
                            }
                            match res {
                                Ok(()) => {
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "已保存安全受控模块黑名单配置。",
                                        "Saved protected kernel module blacklist configuration.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(true) => {
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，模块黑名单配置未改动。",
                                        "Polkit authorization cancelled; blacklist unchanged.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(false) => {
                                    st_done.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "保存内核模块黑名单失败。",
                                        "Failed saving kernel module blacklist.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        })
    };

    let render_fn: Rc<dyn Fn()> = {
        let snap_ref = Rc::clone(&snapshot_rc);
        let probed_r = Rc::clone(&probed_once);
        let sort_r = Rc::clone(&sort_mode);
        let search_w = mod_search.clone();
        let lb = list_box;
        let ld_b = loaded_badge.clone();
        let vis_b = visible_badge;
        let al_flow = autoload_flow;
        let bl_flow = blacklist_flow;
        let al_badge = autoload_count_badge;
        let bl_badge = blacklist_count_badge;
        let apply_al = Rc::clone(&apply_autoload_list);
        let apply_bl = Rc::clone(&apply_blacklist_list);
        let ro = runtime.read_only_mode;

        Rc::new(move || {
            let snap = snap_ref.borrow().clone();

            // 1. Rebuild Auto-Load & Blacklist FlowBox chips
            while let Some(c) = al_flow.first_child() {
                al_flow.remove(&c);
            }
            al_badge.set_text(&if loc.is_zh() {
                format!("{} 项", snap.autoload_configured.len())
            } else {
                format!("{}", snap.autoload_configured.len())
            });
            if snap.autoload_configured.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未配置 Studio 托管开机模块。",
                    "No Studio-managed auto-load modules yet.",
                )));
                empty.add_css_class("nyx-caption");
                al_flow.insert(&empty, -1);
            } else {
                for mod_name in &snap.autoload_configured {
                    let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                    chip.add_css_class("nyx-swatch-chip");
                    let lbl = gtk4::Label::new(Some(mod_name));
                    lbl.add_css_class("nyx-badge");
                    lbl.add_css_class("nyx-user-content");
                    let rm_btn = make_pill_button(tr(loc, "移除", "Remove"), false);
                    if ro {
                        rm_btn.set_sensitive(false);
                        rm_btn.set_tooltip_text(Some(ro_tip));
                    } else {
                        let m_owned = mod_name.clone();
                        let cur_list = snap.autoload_configured.clone();
                        let exec_al = Rc::clone(&apply_al);
                        rm_btn.connect_clicked(move |btn| {
                            let next = toggle_module_in_list(&cur_list, &m_owned, false);
                            let body = if loc.is_zh() {
                                "将从 /etc/modules-load.d/99-selandia-studio.conf 移除开机加载项并自动备份原配置。是否继续？".to_string()
                            } else {
                                format!("Remove {m_owned} from /etc/modules-load.d/99-selandia-studio.conf via Polkit? A backup will be created first.")
                            };
                            exec_al(btn.upcast_ref::<gtk4::Widget>(), next, body);
                        });
                    }
                    chip.append(&lbl);
                    chip.append(&rm_btn);
                    al_flow.insert(&chip, -1);
                }
            }

            while let Some(c) = bl_flow.first_child() {
                bl_flow.remove(&c);
            }
            bl_badge.set_text(&if loc.is_zh() {
                format!("{} 项", snap.blacklisted_configured.len())
            } else {
                format!("{}", snap.blacklisted_configured.len())
            });
            if snap.blacklisted_configured.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未配置 Studio 托管模块黑名单。",
                    "No Studio-managed blacklisted modules yet.",
                )));
                empty.add_css_class("nyx-caption");
                bl_flow.insert(&empty, -1);
            } else {
                for mod_name in &snap.blacklisted_configured {
                    let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                    chip.add_css_class("nyx-swatch-chip");
                    let lbl = gtk4::Label::new(Some(mod_name));
                    lbl.add_css_class("nyx-badge");
                    lbl.add_css_class("nyx-badge-warn");
                    lbl.add_css_class("nyx-user-content");
                    let rm_btn = make_pill_button(tr(loc, "解除", "Unblock"), false);
                    if ro {
                        rm_btn.set_sensitive(false);
                        rm_btn.set_tooltip_text(Some(ro_tip));
                    } else {
                        let m_owned = mod_name.clone();
                        let cur_list = snap.blacklisted_configured.clone();
                        let exec_bl = Rc::clone(&apply_bl);
                        rm_btn.connect_clicked(move |btn| {
                            let next = toggle_module_in_list(&cur_list, &m_owned, false);
                            let body = if loc.is_zh() {
                                "将从 /etc/modprobe.d/99-selandia-blacklist.conf 解除该模块的黑名单限制并自动备份原配置。是否继续？".to_string()
                            } else {
                                format!("Remove {m_owned} from /etc/modprobe.d/99-selandia-blacklist.conf via Polkit? A backup will be saved first.")
                            };
                            exec_bl(btn.upcast_ref::<gtk4::Widget>(), next, body);
                        });
                    }
                    chip.append(&lbl);
                    chip.append(&rm_btn);
                    bl_flow.insert(&chip, -1);
                }
            }

            // 2. Rebuild live `/proc/modules` list
            clear_box_children(&lb);
            if !probed_r.get() {
                set_badge_state(&ld_b, BadgeKind::Neutral, tr(loc, "扫描中…", "Scanning..."));
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在后台读取 /proc/modules 与内核模块配置…",
                    "Reading /proc/modules and module drop-ins in the background...",
                )));
                lbl.add_css_class("nyx-caption");
                lbl.set_halign(gtk4::Align::Start);
                lb.append(&lbl);
                return;
            }

            let badge_txt = format_loaded_modules_badge(snap.loaded.len(), loc);
            set_badge_state(
                &ld_b,
                if snap.loaded.is_empty() {
                    BadgeKind::Neutral
                } else {
                    BadgeKind::Ok
                },
                &badge_txt,
            );

            let query = search_w.text().trim().to_string();
            let mut filtered: Vec<(u32, &LoadedKernelModule)> = snap
                .loaded
                .iter()
                .filter_map(|m| {
                    if query.is_empty() {
                        Some((0_u32, m))
                    } else {
                        let holders_joined = m.holders.join(" ");
                        score_search_match(&query, &[&m.name], &[&holders_joined])
                            .map(|s| (s, m))
                    }
                })
                .collect();

            match sort_r.get() {
                ModuleSortMode::Name => {
                    filtered.sort_by(|a, b| {
                        b.0.cmp(&a.0)
                            .then_with(|| a.1.name.to_ascii_lowercase().cmp(&b.1.name.to_ascii_lowercase()))
                    });
                }
                ModuleSortMode::MemoryDesc => {
                    filtered.sort_by(|a, b| {
                        b.1.memory_bytes
                            .cmp(&a.1.memory_bytes)
                            .then_with(|| a.1.name.cmp(&b.1.name))
                    });
                }
            }

            let total_matches = filtered.len();
            vis_b.set_text(&if loc.is_zh() {
                format!("{total_matches} 项")
            } else {
                format!("{total_matches} Items")
            });

            if snap.loaded.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前环境未读取到 /proc/modules（常见于静态内核或受限容器）。",
                    "No modules found in /proc/modules (monolithic kernel or restricted container).",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            if filtered.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前搜索条件下未匹配到已加载的内核模块。",
                    "No loaded kernel modules match the current filter.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            for (_score, m) in filtered.iter().take(MAX_RENDERED_MODULES) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(&m.name));
                name_lbl.add_css_class("nyx-nav-title");
                name_lbl.add_css_class("nyx-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&name_lbl, 30);
                top_line.append(&name_lbl);

                let (st_txt, st_kind) = format_module_state_badge(&m.state, loc);
                let st_badge = gtk4::Label::new(Some(st_txt));
                st_badge.add_css_class("nyx-badge");
                set_badge_state(&st_badge, st_kind, st_txt);
                top_line.append(&st_badge);

                let is_protected = is_critical_protected_module(&m.name);
                if is_protected {
                    let prot_badge = gtk4::Label::new(Some(tr(loc, "关键模块保护", "Protected")));
                    prot_badge.add_css_class("nyx-badge");
                    prot_badge.add_css_class("nyx-badge-accent");
                    top_line.append(&prot_badge);
                }
                col.append(&top_line);

                let meta_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let mem_txt = format_bytes_compact(m.memory_bytes);
                let stats_txt = if loc.is_zh() {
                    format!("内存 {mem_txt} · 引用数 {}", m.refcount)
                } else {
                    format!("Mem {mem_txt} · Refs {}", m.refcount)
                };
                let stats_lbl = gtk4::Label::new(Some(&stats_txt));
                stats_lbl.add_css_class("nyx-caption");
                stats_lbl.add_css_class("nyx-tabular");
                stats_lbl.set_halign(gtk4::Align::Start);
                meta_line.append(&stats_lbl);

                if !m.holders.is_empty() {
                    let holders_lbl = gtk4::Label::new(Some(&m.holders.join(", ")));
                    holders_lbl.add_css_class("nyx-caption");
                    holders_lbl.add_css_class("nyx-user-content");
                    holders_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&holders_lbl, 36);
                    meta_line.append(&holders_lbl);
                }
                col.append(&meta_line);

                let in_autoload = contains_module_norm(&snap.autoload_configured, &m.name);
                let in_blacklist = contains_module_norm(&snap.blacklisted_configured, &m.name);

                let btn_al = make_pill_button(
                    if in_autoload {
                        tr(loc, "取消自启", "Auto-Loaded")
                    } else {
                        tr(loc, "设为自启", "Auto-Load")
                    },
                    in_autoload,
                );
                let btn_bl = make_pill_button(
                    if in_blacklist {
                        tr(loc, "已拉黑", "Blacklisted")
                    } else {
                        tr(loc, "黑名单", "Blacklist")
                    },
                    in_blacklist,
                );
                if !in_blacklist {
                    btn_bl.add_css_class("nyx-action-danger");
                }

                if ro {
                    btn_al.set_sensitive(false);
                    btn_bl.set_sensitive(false);
                    btn_al.set_tooltip_text(Some(ro_tip));
                    btn_bl.set_tooltip_text(Some(ro_tip));
                } else {
                    {
                        let m_owned = m.name.clone();
                        let cur_al = snap.autoload_configured.clone();
                        let exec_al = Rc::clone(&apply_al);
                        btn_al.connect_clicked(move |b| {
                            let next = toggle_module_in_list(&cur_al, &m_owned, !in_autoload);
                            let body = if loc.is_zh() {
                                if in_autoload {
                                    "将从 /etc/modules-load.d/99-selandia-studio.conf 移除该模块的开机自启项。是否继续？".to_string()
                                } else {
                                    "将该模块写入 /etc/modules-load.d/99-selandia-studio.conf 以在开机时自动加载。是否继续？".to_string()
                                }
                            } else if in_autoload {
                                format!("Remove {m_owned} from /etc/modules-load.d/99-selandia-studio.conf via Polkit?")
                            } else {
                                format!("Add {m_owned} to /etc/modules-load.d/99-selandia-studio.conf via Polkit?")
                            };
                            exec_al(b.upcast_ref::<gtk4::Widget>(), next, body);
                        });
                    }

                    if is_protected && !in_blacklist {
                        btn_bl.set_sensitive(false);
                        btn_bl.set_tooltip_text(Some(tr(
                            loc,
                            "受安全锁保护的核心引导、磁盘或输入模块不可加入黑名单",
                            "Critical boot, storage, or input module protected from blacklisting",
                        )));
                    } else {
                        let m_owned = m.name.clone();
                        let cur_bl = snap.blacklisted_configured.clone();
                        let exec_bl = Rc::clone(&apply_bl);
                        btn_bl.connect_clicked(move |b| {
                            let next = toggle_module_in_list(&cur_bl, &m_owned, !in_blacklist);
                            let body = if loc.is_zh() {
                                if in_blacklist {
                                    "将从 /etc/modprobe.d/99-selandia-blacklist.conf 移除该模块黑名单限制。是否继续？".to_string()
                                } else {
                                    "将该模块写入 /etc/modprobe.d/99-selandia-blacklist.conf 以禁止开机加载（写入前自动备份）。是否继续？".to_string()
                                }
                            } else if in_blacklist {
                                format!("Remove {m_owned} from /etc/modprobe.d/99-selandia-blacklist.conf via Polkit?")
                            } else {
                                format!("Blacklist {m_owned} in /etc/modprobe.d/99-selandia-blacklist.conf via Polkit? A local backup will be saved first.")
                            };
                            exec_bl(b.upcast_ref::<gtk4::Widget>(), next, body);
                        });
                    }
                }

                row.append(&col);
                row.append(&btn_al);
                row.append(&btn_bl);
                lb.append(&row);
            }

            if total_matches > MAX_RENDERED_MODULES {
                let cap_note = gtk4::Label::new(Some(&if loc.is_zh() {
                    format!(
                        "仅展示前 {MAX_RENDERED_MODULES} 项（共 {total_matches} 项），请输入关键词进一步筛选。"
                    )
                } else {
                    format!(
                        "Showing first {MAX_RENDERED_MODULES} of {total_matches} matching modules; refine search to narrow."
                    )
                }));
                cap_note.add_css_class("nyx-caption");
                cap_note.set_halign(gtk4::Align::Start);
                lb.append(&cap_note);
            }
        })
    };

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));
    render_fn();

    // Wire entry add buttons for auto-load & blacklist
    {
        let entry_al = autoload_entry.clone();
        let snap_r = Rc::clone(&snapshot_rc);
        let st_lbl = kmod_status_lbl.clone();
        let coord_a = coord.clone();
        let exec_al = Rc::clone(&apply_autoload_list);
        let rt_ro = runtime.read_only_mode;
        btn_add_autoload.connect_clicked(move |b| {
            if rt_ro {
                return;
            }
            let raw = entry_al.text();
            match validate_kernel_module_name(&raw) {
                Ok(valid) => {
                    entry_al.set_text("");
                    let cur = snap_r.borrow().autoload_configured.clone();
                    let next = toggle_module_in_list(&cur, &valid, true);
                    let body = if loc.is_zh() {
                        "将把输入的内核模块添加到 /etc/modules-load.d/99-selandia-studio.conf 并备份原有文件。是否继续？".to_string()
                    } else {
                        format!("Add module {valid} to /etc/modules-load.d/99-selandia-studio.conf via Polkit?")
                    };
                    exec_al(b.upcast_ref::<gtk4::Widget>(), next, body);
                }
                Err(_) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "模块名称无效：请填写 1 至 64 个字母、数字、下划线或连字符。",
                        "Invalid module name: expected 1..=64 characters matching [a-zA-Z0-9_-].",
                    );
                    st_lbl.set_text(msg);
                    coord_a.toast(msg);
                }
            }
        });

        let btn_al_act = btn_add_autoload;
        autoload_entry.connect_activate(move |_| {
            if btn_al_act.is_sensitive() {
                btn_al_act.emit_clicked();
            }
        });
    }

    {
        let entry_bl = blacklist_entry.clone();
        let snap_r = Rc::clone(&snapshot_rc);
        let st_lbl = kmod_status_lbl.clone();
        let coord_b = coord.clone();
        let exec_bl = Rc::clone(&apply_blacklist_list);
        let rt_ro = runtime.read_only_mode;
        btn_add_blacklist.connect_clicked(move |b| {
            if rt_ro {
                return;
            }
            let raw = entry_bl.text();
            match validate_blacklist_module_name(&raw) {
                Ok(valid) => {
                    entry_bl.set_text("");
                    let cur = snap_r.borrow().blacklisted_configured.clone();
                    let next = toggle_module_in_list(&cur, &valid, true);
                    let body = if loc.is_zh() {
                        "将把该模块添加到 /etc/modprobe.d/99-selandia-blacklist.conf 禁止开机加载并备份原有文件。是否继续？".to_string()
                    } else {
                        format!("Add module {valid} to /etc/modprobe.d/99-selandia-blacklist.conf via Polkit?")
                    };
                    exec_bl(b.upcast_ref::<gtk4::Widget>(), next, body);
                }
                Err(SystemOpsError::PermissionDenied(_)) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "已拦截：核心引导、存储或输入设备模块受安全锁保护，禁止加入黑名单。",
                        "Blocked: critical boot, storage, or input module cannot be blacklisted.",
                    );
                    st_lbl.set_text(msg);
                    coord_b.toast(msg);
                }
                Err(_) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "模块名称无效：请填写 1 至 64 个字母、数字、下划线或连字符。",
                        "Invalid module name: expected 1..=64 characters matching [a-zA-Z0-9_-].",
                    );
                    st_lbl.set_text(msg);
                    coord_b.toast(msg);
                }
            }
        });

        let btn_bl_act = btn_add_blacklist;
        blacklist_entry.connect_activate(move |_| {
            if btn_bl_act.is_sensitive() {
                btn_bl_act.emit_clicked();
            }
        });
    }

    // Wire search & sort controls
    {
        let r_s = Rc::clone(&render_fn);
        mod_search.connect_search_changed(move |_| r_s());
    }
    {
        let sm = Rc::clone(&sort_mode);
        let bn = btn_sort_name.clone();
        let bm = btn_sort_mem.clone();
        let r_n = Rc::clone(&render_fn);
        btn_sort_name.connect_clicked(move |_| {
            sm.set(ModuleSortMode::Name);
            set_pill_active(&bn, true);
            set_pill_active(&bm, false);
            r_n();
        });
    }
    {
        let sm = sort_mode;
        let bn = btn_sort_name;
        let bm = btn_sort_mem.clone();
        let r_m = Rc::clone(&render_fn);
        btn_sort_mem.connect_clicked(move |_| {
            sm.set(ModuleSortMode::MemoryDesc);
            set_pill_active(&bn, false);
            set_pill_active(&bm, true);
            r_m();
        });
    }

    let trigger_probe: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let snap_r = Rc::clone(&snapshot_rc);
        let probed_r = Rc::clone(&probed_once);
        let r_fn = Rc::clone(&render_fn);
        let ref_btn = refresh_btn.clone();

        Rc::new(move |notify_toast: bool| {
            ref_btn.set_sensitive(false);
            let snap_done = Rc::clone(&snap_r);
            let probed_done = Rc::clone(&probed_r);
            let r_done = Rc::clone(&r_fn);
            let btn_done = ref_btn.clone();
            let coord_done = coord_p.clone();
            coord_p.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_kernel_modules)
                        .await
                        .unwrap_or_default()
                },
                move |snap| {
                    btn_done.set_sensitive(true);
                    probed_done.set(true);
                    *snap_done.borrow_mut() = snap;
                    r_done();
                    if notify_toast {
                        coord_done.toast(tr(
                            loc,
                            "已刷新内核模块运行状态与规则列表。",
                            "Refreshed loaded kernel modules and drop-in policies.",
                        ));
                    }
                },
            );
        })
    };

    {
        let tp = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| tp(true));
    }
    trigger_probe(false);

    card
}

pub(super) fn format_user_env_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 项变量")
    } else {
        format!("{count} Vars")
    }
}

/// Build Card `"configs-user-env"` managing `$XDG_CONFIG_HOME/environment.d/61-selandia-user-env.conf`.
pub(super) fn build_user_env_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "用户会话环境变量", "Session Environment Variables"),
        Some(tr(
            loc,
            "通过 ~/.config/environment.d/61-selandia-user-env.conf 独立管理用户会话环境变量（与代理配置完全隔离），采用 0600 权限原子写入。",
            "Manage session variables in isolated ~/.config/environment.d/61-selandia-user-env.conf with atomic 0600 writes (isolated from 60-selandia-proxy.conf).",
        )),
    );

    let count_badge = gtk4::Label::new(Some(&format_user_env_count_badge(0, loc)));
    count_badge.add_css_class("nyx-badge");
    count_badge.add_css_class("nyx-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&count_badge);
    actions.append(&refresh_btn);

    // Quick preset hints strip
    let preset_hdr = gtk4::Label::new(Some(tr(
        loc,
        "常用会话变量预设快捷填入：",
        "Quick-fill common session environment presets:",
    )));
    preset_hdr.add_css_class("nyx-caption");
    preset_hdr.set_halign(gtk4::Align::Start);
    body.append(&preset_hdr);

    let preset_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    body.append(&preset_flow);

    // Editor input row
    let form_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let key_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入大写变量名（仅限大写字母、数字与下划线）",
            "Variable KEY (e.g. EDITOR)",
        ))
        .width_chars(24)
        .build();
    key_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量键名",
        "Environment variable key",
    ))]);
    let val_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入变量值（禁止换行与控制字符）",
            "Variable VALUE (e.g. nvim)",
        ))
        .hexpand(true)
        .build();
    val_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量值",
        "Environment variable value",
    ))]);
    let btn_save_var = make_pill_button(tr(loc, "添加或更新", "Add / Update"), true);
    if runtime.read_only_mode {
        key_entry.set_sensitive(false);
        val_entry.set_sensitive(false);
        btn_save_var.set_sensitive(false);
        key_entry.set_tooltip_text(Some(ro_tip));
        val_entry.set_tooltip_text(Some(ro_tip));
        btn_save_var.set_tooltip_text(Some(ro_tip));
    }
    form_row.append(&key_entry);
    form_row.append(&val_entry);
    form_row.append(&btn_save_var);
    body.append(&form_row);

    for preset in curated_user_env_presets() {
        let lbl = gtk4::Label::new(Some(preset.key));
        lbl.add_css_class("nyx-user-content");
        let p_btn = gtk4::Button::builder().child(&lbl).build();
        p_btn.add_css_class("nyx-pill-btn");
        p_btn.set_tooltip_text(Some(if loc.is_zh() {
            match preset.key {
                "EDITOR" => "终端与工具默认文本编辑器",
                "PROTON_ENABLE_WAYLAND" => "启用 Proton 原生 Wayland 驱动",
                "ELECTRON_OZONE_PLATFORM_HINT" => "桌面跨平台应用优先使用原生 Wayland",
                "SDL_VIDEODRIVER" => "游戏多媒体框架优先使用 Wayland 视频后端",
                "MOZ_ENABLE_WAYLAND" => "主流浏览器原生启用 Wayland 渲染",
                "QT_QPA_PLATFORM" => "Qt 应用优先 Wayland 并保留兼容回退",
                _ => preset.desc_zh,
            }
        } else {
            preset.desc_en
        }));
        crate::domains::set_pointer(&p_btn);
        if runtime.read_only_mode {
            p_btn.set_sensitive(false);
        } else {
            let k_w = key_entry.clone();
            let v_w = val_entry.clone();
            let k_str = preset.key;
            let v_str = preset.suggested_value;
            p_btn.connect_clicked(move |_| {
                k_w.set_text(k_str);
                v_w.set_text(v_str);
            });
        }
        preset_flow.insert(&p_btn, -1);
    }

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改仅作用于 ~/.config/environment.d/61-selandia-user-env.conf，新启动应用与下次登录会话生效。",
        "Changes write solely to ~/.config/environment.d/61-selandia-user-env.conf for new launches and logins.",
    )));
    status_lbl.add_css_class("nyx-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(110)
        .max_content_height(250)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    let vars_state: Rc<RefCell<Vec<UserEnvEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let probed_once = Rc::new(Cell::new(false));
    let busy_flag = Rc::new(Cell::new(false));
    let render_slot: VoidSyncHook = Rc::new(RefCell::new(None));

    type PersistVarsFn = Rc<dyn Fn(Vec<UserEnvEntry>, &'static str)>;
    let persist_vars: PersistVarsFn = {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let vars_r = Rc::clone(&vars_state);
        let busy_r = Rc::clone(&busy_flag);
        let st_lbl = status_lbl.clone();
        let hooks_p = hooks.clone();
        let r_slot = Rc::clone(&render_slot);

        Rc::new(move |next_vars: Vec<UserEnvEntry>, ok_toast: &'static str| {
            if rt.read_only_mode || busy_r.get() {
                return;
            }
            busy_r.set(true);
            st_lbl.remove_css_class("error");
            let vars_done = Rc::clone(&vars_r);
            let busy_done = Rc::clone(&busy_r);
            let st_done = st_lbl.clone();
            let coord_done = coord_p.clone();
            let hooks_done = hooks_p.clone();
            let r_done = Rc::clone(&r_slot);
            let vars_to_save = next_vars.clone();

            coord_p.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        save_user_env_vars(&vars_to_save)?;
                        load_user_env_vars()
                    })
                    .await
                    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))?
                },
                move |res| {
                    busy_done.set(false);
                    match res {
                        Ok(reloaded) => {
                            *vars_done.borrow_mut() = reloaded;
                            if let Some(ref f) = *r_done.borrow() {
                                f();
                            }
                            hooks_done.trigger_refresh_editor_catalog();
                            st_done.remove_css_class("error");
                            st_done.set_text(ok_toast);
                            coord_done.toast(ok_toast);
                        }
                        Err(err) => {
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存环境变量失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving environment drop-in: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    let render_fn: Rc<dyn Fn()> = {
        let lb = list_box;
        let vars_r = Rc::clone(&vars_state);
        let probed_r = Rc::clone(&probed_once);
        let badge_w = count_badge;
        let k_w = key_entry.clone();
        let v_w = val_entry.clone();
        let persist_r = Rc::clone(&persist_vars);
        let ro = runtime.read_only_mode;

        Rc::new(move || {
            clear_box_children(&lb);
            if !probed_r.get() {
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在读取 ~/.config/environment.d/61-selandia-user-env.conf…",
                    "Reading ~/.config/environment.d/61-selandia-user-env.conf...",
                )));
                lbl.add_css_class("nyx-caption");
                lbl.set_halign(gtk4::Align::Start);
                lb.append(&lbl);
                return;
            }
            let list = vars_r.borrow().clone();
            badge_w.set_text(&format_user_env_count_badge(list.len(), loc));

            if list.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前尚未配置自定义会话环境变量，点击上方预设或直接输入键值即可添加。",
                    "No custom session environment variables configured yet. Click a preset above or enter a KEY=VALUE pair.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            for (idx, item) in list.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let key_badge = gtk4::Label::new(Some(&item.key));
                key_badge.add_css_class("nyx-badge");
                key_badge.add_css_class("nyx-badge-accent");
                key_badge.add_css_class("nyx-user-content");
                row.append(&key_badge);

                let eq_lbl = gtk4::Label::new(Some("="));
                eq_lbl.add_css_class("nyx-caption");
                row.append(&eq_lbl);

                let val_lbl = gtk4::Label::new(Some(&item.value));
                val_lbl.add_css_class("nyx-caption");
                val_lbl.add_css_class("nyx-tabular");
                val_lbl.add_css_class("nyx-user-content");
                val_lbl.set_halign(gtk4::Align::Start);
                val_lbl.set_hexpand(true);
                val_lbl.set_tooltip_text(Some(&item.value));
                configure_ellipsize(&val_lbl, 48);
                row.append(&val_lbl);

                let edit_btn = make_pill_button(tr(loc, "编辑", "Edit"), false);
                let del_btn = make_pill_button(tr(loc, "删除", "Delete"), false);
                del_btn.add_css_class("nyx-action-danger");

                if ro {
                    edit_btn.set_sensitive(false);
                    del_btn.set_sensitive(false);
                    edit_btn.set_tooltip_text(Some(ro_tip));
                    del_btn.set_tooltip_text(Some(ro_tip));
                } else {
                    {
                        let k_in = k_w.clone();
                        let v_in = v_w.clone();
                        let k_s = item.key.clone();
                        let v_s = item.value.clone();
                        edit_btn.connect_clicked(move |_| {
                            k_in.set_text(&k_s);
                            v_in.set_text(&v_s);
                        });
                    }
                    {
                        let list_snap = list.clone();
                        let p_fn = Rc::clone(&persist_r);
                        del_btn.connect_clicked(move |_| {
                            let mut next = list_snap.clone();
                            if idx < next.len() {
                                next.remove(idx);
                            }
                            p_fn(
                                next,
                                tr(
                                    loc,
                                    "已删除会话环境变量并更新 61-selandia-user-env.conf。",
                                    "Removed environment variable and updated 61-selandia-user-env.conf.",
                                ),
                            );
                        });
                    }
                }

                row.append(&edit_btn);
                row.append(&del_btn);
                lb.append(&row);
            }
        })
    };

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));
    render_fn();

    // Wire Add / Update button
    {
        let rt_ro = runtime.read_only_mode;
        let k_w = key_entry;
        let v_w = val_entry.clone();
        let vars_r = Rc::clone(&vars_state);
        let st_lbl = status_lbl.clone();
        let coord_a = coord.clone();
        let persist_r = persist_vars;
        let btn_sv = btn_save_var.clone();

        btn_save_var.connect_clicked(move |_| {
            if rt_ro {
                return;
            }
            let raw_k = k_w.text();
            let raw_v = v_w.text();
            let key = match validate_posix_env_key(&raw_k) {
                Ok(k) => k,
                Err(_) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "变量名无效：仅允许 1 至 64 位大写字母、数字或下划线，且不能以数字开头。",
                        "Invalid key: must match ^[A-Z_][A-Z0-9_]{0,63}$.",
                    );
                    st_lbl.set_text(msg);
                    coord_a.toast(msg);
                    return;
                }
            };
            let value = match validate_env_value(&raw_v) {
                Ok(v) => v,
                Err(_) => {
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "变量值无效：不能为空且禁止包含换行符或控制字符。",
                        "Invalid value: must be non-empty without newlines or control chars.",
                    );
                    st_lbl.set_text(msg);
                    coord_a.toast(msg);
                    return;
                }
            };

            let mut next = vars_r.borrow().clone();
            if let Some(existing) = next.iter_mut().find(|e| e.key == key) {
                existing.value = value;
            } else {
                next.push(UserEnvEntry { key, value });
            }
            k_w.set_text("");
            v_w.set_text("");
            persist_r(
                next,
                tr(
                    loc,
                    "已保存会话环境变量至 61-selandia-user-env.conf。",
                    "Saved session environment variable to 61-selandia-user-env.conf.",
                ),
            );
        });

        val_entry.connect_activate(move |_| {
            if btn_sv.is_sensitive() {
                btn_sv.emit_clicked();
            }
        });
    }

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let vars_r = Rc::clone(&vars_state);
        let probed_r = Rc::clone(&probed_once);
        let r_fn = render_fn;
        let ref_w = refresh_btn.clone();
        let st_lbl = status_lbl;

        Rc::new(move |notify_toast: bool| {
            ref_w.set_sensitive(false);
            let vars_done = Rc::clone(&vars_r);
            let probed_done = Rc::clone(&probed_r);
            let r_done = Rc::clone(&r_fn);
            let ref_done = ref_w.clone();
            let st_done = st_lbl.clone();
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(load_user_env_vars)
                        .await
                        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))?
                },
                move |res| {
                    ref_done.set_sensitive(true);
                    probed_done.set(true);
                    match res {
                        Ok(loaded) => {
                            *vars_done.borrow_mut() = loaded;
                            r_done();
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新会话环境变量配置。",
                                    "Refreshed session environment variables.",
                                ));
                            }
                        }
                        Err(err) => {
                            r_done();
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取会话环境变量失败：{err}"),
                                UiLocale::EnUs => format!("Failed loading environment drop-in: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let tl = Rc::clone(&trigger_load);
        refresh_btn.connect_clicked(move |_| tl(true));
    }
    trigger_load(false);

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn user_env_card_copy_passes_strict_single_language_audit() {
        for loc in UiLocale::ALL {
            for count in [0, 3] {
                validate_single_language_copy(loc, &format_user_env_count_badge(count, loc))
                    .unwrap();
            }
            for s in [
                tr(loc, "用户会话环境变量", "Session Environment Variables"),
                tr(
                    loc,
                    "通过 ~/.config/environment.d/61-selandia-user-env.conf 独立管理用户会话环境变量（与代理配置完全隔离），采用 0600 权限原子写入。",
                    "Manage session variables in isolated ~/.config/environment.d/61-selandia-user-env.conf with atomic 0600 writes (isolated from 60-selandia-proxy.conf).",
                ),
                tr(
                    loc,
                    "变量名无效：仅允许 1 至 64 位大写字母、数字或下划线，且不能以数字开头。",
                    "Invalid key: must match ^[A-Z_][A-Z0-9_]{0,63}$.",
                ),
                tr(
                    loc,
                    "变量值无效：不能为空且禁止包含换行符或控制字符。",
                    "Invalid value: must be non-empty without newlines or control chars.",
                ),
            ] {
                validate_single_language_copy(loc, s).unwrap();
            }
        }
    }
}
