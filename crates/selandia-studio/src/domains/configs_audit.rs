//! Domain 10: Configs & System Audit (`配置管理与体检` / `Configs & Audit`):
//! - Quick Kernel & System Tunables (`probe_kernel_tunables`, THP `madvise`, VM sysctl presets, Pacman options)
//! - Full-OS Categorized Config Editor (`ConfigFilesManager`: Niri Modules / Desktop Configs / System `/etc` Configs)
//!   with cross-category search, unified diff preview, syntax validation, atomic backup save, Polkit elevation, and undo
//! - 7-Layer Read-Only System Health Audit (`run_seven_layer_health_audit`)
//! - Transactional Snapshots (`NiriSnapshotManager`) & Two-Step Factory Defaults (`restore_factory_defaults_transactional`)

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use selandia_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use selandia_ipc::UiLocale;
use selandia_sys::{
    AppearanceConfigFile, AuditSeverity, ConfigCatalogEntry, ConfigCategory, ConfigSnapshotMeta,
    KernelTunablesSnapshot, LanguageConfigFile, NiriAction, SystemHealthAuditReport,
    SystemOpsError, apply_pacman_options_via_polkit, apply_thp_mode_via_polkit,
    apply_vm_tunables_via_polkit, load_user_desktop_state, probe_kernel_tunables,
    restore_factory_defaults_transactional, run_seven_layer_health_audit, state_root_dir,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, confirm_destructive, create_domain_scroller, make_pill_button,
    score_search_match, set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

fn category_label(cat: ConfigCategory, loc: UiLocale) -> &'static str {
    match (cat, loc) {
        (ConfigCategory::NiriModules, UiLocale::ZhCn) => "Niri 模块配置",
        (ConfigCategory::DesktopApps, UiLocale::ZhCn) => "桌面应用配置",
        (ConfigCategory::ReadOnlySystemEtc, UiLocale::ZhCn) => "系统底层配置 /etc",
        (ConfigCategory::NiriModules, UiLocale::EnUs) => "Niri Modules",
        (ConfigCategory::DesktopApps, UiLocale::EnUs) => "Desktop Configs",
        (ConfigCategory::ReadOnlySystemEtc, UiLocale::EnUs) => "System /etc Configs",
    }
}

fn thp_badge_copy(mode: &str, loc: UiLocale) -> (&'static str, BadgeKind) {
    match mode {
        "madvise" => (tr(loc, "透明大页：按需推荐", "THP: madvise"), BadgeKind::Ok),
        "always" => (tr(loc, "透明大页：全局常开", "THP: always"), BadgeKind::Warn),
        "never" => (tr(loc, "透明大页：已关闭", "THP: never"), BadgeKind::Neutral),
        _ => (tr(loc, "透明大页：未启用", "THP: unavailable"), BadgeKind::Neutral),
    }
}

fn format_vm_readout(snap: &KernelTunablesSnapshot, loc: UiLocale) -> String {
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

fn format_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 项")
    } else {
        format!("{count} Items")
    }
}

fn severity_badge_copy(sev: AuditSeverity, loc: UiLocale) -> (&'static str, BadgeKind) {
    match (sev, loc) {
        (AuditSeverity::Ok, UiLocale::ZhCn) => ("正常", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::ZhCn) => ("提示", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::ZhCn) => ("异常", BadgeKind::Err),
        (AuditSeverity::Ok, UiLocale::EnUs) => ("OK", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::EnUs) => ("Warning", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::EnUs) => ("Error", BadgeKind::Err),
    }
}

/// Guarantee every dynamic audit string (which may embed raw PCI ID database strings or
/// `"unknown"`) passes `validate_single_language_copy`.
fn sanitize_audit_text(raw: &str, fallback_zh: &str, fallback_en: &str, loc: UiLocale) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match loc {
        UiLocale::EnUs => {
            if !contains_cjk(trimmed)
                && validate_single_language_copy(DesignLocale::EnUs, trimmed).is_ok()
            {
                trimmed.to_string()
            } else {
                fallback_en.to_string()
            }
        }
        UiLocale::ZhCn => {
            if validate_single_language_copy(DesignLocale::ZhCn, trimmed).is_ok() {
                return trimmed.to_string();
            }
            let normalized = trimmed
                .replace("Intel Corporation", "Intel")
                .replace("Graphics", "图形核心")
                .replace("Device", "设备")
                .replace("Corporation", "")
                .replace("unknown", "未知");
            if validate_single_language_copy(DesignLocale::ZhCn, &normalized).is_ok() {
                normalized
            } else {
                fallback_zh.to_string()
            }
        }
    }
}

fn localize_snapshot_title(snap: &ConfigSnapshotMeta, idx: usize, loc: UiLocale) -> String {
    let clean = snap.label.trim();
    match loc {
        UiLocale::ZhCn => {
            if !clean.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, clean).is_ok()
            {
                clean.to_string()
            } else {
                format!("配置恢复快照 #{:02}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !clean.is_empty()
                && !contains_cjk(clean)
                && validate_single_language_copy(DesignLocale::EnUs, clean).is_ok()
            {
                clean.to_string()
            } else {
                format!("Recovery Snapshot #{:02}", idx + 1)
            }
        }
    }
}

pub fn build_configs_audit_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;
    let (scroller, page) = create_domain_scroller();

    let catalog_all = runtime.config_mgr.catalog();
    let hero_badge_init = if let Some(ref rep) = initial.health_audit {
        if loc.is_zh() {
            format!("体检通过 {}/{}", rep.ok_count, rep.items.len())
        } else {
            format!("Audit OK {}/{}", rep.ok_count, rep.items.len())
        }
    } else if loc.is_zh() {
        format!("{} 份受管配置", catalog_all.len())
    } else {
        format!("{} Managed Files", catalog_all.len())
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "全系统配置治理与内核调优", "Full-OS Configuration & Kernel Governance"),
        tr(loc, "配置管理与体检", "Configs & Audit"),
        tr(
            loc,
            "一键调优透明大页、内核内存映射与 Pacman 并发；安全编辑全系统用户与底层配置、预览差异与撤销，执行七层健康诊断及事务级恢复默认。",
            "Tune THP, kernel memory limits, and Pacman options; edit user and /etc configs via Polkit with diff preview and undo; run 7-layer diagnostics and factory restore.",
        ),
        &hero_badge_init,
    );
    page.append(&hero);

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    // ========================================================================
    // Card 0: Quick Kernel & System Tunables (THP / VM Presets / Pacman)
    // ========================================================================
    let initial_tunables = probe_kernel_tunables();
    let (tune_card, tune_hdr, tune_body) = build_section_card(
        tr(loc, "内核与系统核心调优", "Kernel & System Tunables"),
        Some(tr(
            loc,
            "一键调控透明大页、虚拟内存映射上限与 Pacman 并行下载，所有底层写入自动备份并经过管理员鉴权。",
            "One-click controls for Transparent Huge Pages, VM mapping limits, and Pacman downloads with local backups and Polkit elevation.",
        )),
    );
    coord.register_card("kernel-tunables", &scroller, &tune_card);

    let (init_thp_txt, init_thp_kind) = thp_badge_copy(&initial_tunables.thp_enabled, loc);
    let thp_header_badge = gtk4::Label::new(Some(init_thp_txt));
    thp_header_badge.add_css_class("nyx-badge");
    set_badge_state(&thp_header_badge, init_thp_kind, init_thp_txt);
    tune_hdr.append(&thp_header_badge);

    let tunables_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "已实时读取当前内核参数与 Pacman 配置，所有改动支持在下方编辑器随时撤销。",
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
    let init_pd = initial_tunables.pacman_parallel_downloads.unwrap_or(5).clamp(1, 32);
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

    page.append(&tune_card);

    // ========================================================================
    // Card 1: Full-OS Config Editor (Search, Diff Preview, Validate, Backup Save, Undo)
    // ========================================================================
    let (ed_card, ed_hdr, ed_body) = build_section_card(
        tr(loc, "全系统配置文件编辑器", "Full-OS Configuration Editor"),
        Some(tr(
            loc,
            "保存前自动校验语法并创建本地备份，支持统一差异预览与一键撤销；系统底层文件按需请求管理员鉴权。",
            "Validates syntax and writes a local backup before saving, with diff preview and undo; /etc files elevate safely via Polkit.",
        )),
    );
    coord.register_card("configs-editor", &scroller, &ed_card);

    let ro_badge = gtk4::Label::new(Some(tr(loc, "可编辑配置", "Editable")));
    ro_badge.add_css_class("nyx-badge");
    ro_badge.add_css_class("nyx-badge-accent");
    ed_hdr.append(&ro_badge);

    // Cross-category real-time SearchEntry
    let search_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    search_row.set_hexpand(true);
    let config_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "跨分类搜索配置文件名称、路径或说明（如 pacman、nvim、greetd、/etc）…",
            "Search configs across all categories by name, path, or description...",
        ))
        .hexpand(true)
        .build();
    config_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索配置文件",
        "Search configuration files",
    ))]);
    let match_count_badge = gtk4::Label::new(Some(&format_count_badge(0, loc)));
    match_count_badge.add_css_class("nyx-badge");
    match_count_badge.add_css_class("nyx-tabular");
    search_row.append(&config_search);
    search_row.append(&match_count_badge);
    ed_body.append(&search_row);

    // Category selector pills
    let cat_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let categories = [
        ConfigCategory::NiriModules,
        ConfigCategory::DesktopApps,
        ConfigCategory::ReadOnlySystemEtc,
    ];
    let active_cat = Rc::new(Cell::new(ConfigCategory::NiriModules));
    let mut cat_btns: Vec<(ConfigCategory, gtk4::Button)> = Vec::new();
    for (idx, &cat) in categories.iter().enumerate() {
        let b = make_pill_button(category_label(cat, loc), idx == 0);
        cat_row.append(&b);
        cat_btns.push((cat, b));
    }
    ed_body.append(&cat_row);

    // File selector DropDown + path/description caption
    let file_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    file_row.set_hexpand(true);

    let file_str_list = gtk4::StringList::new(&[]);
    let file_dd = gtk4::DropDown::new(Some(file_str_list.clone()), gtk4::Expression::NONE);
    file_dd.set_hexpand(true);
    file_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "选择配置文件",
        "Select configuration file",
    ))]);
    set_pointer(&file_dd);

    let backup_count_badge = gtk4::Label::new(Some(tr(loc, "0 份备份", "0 Backups")));
    backup_count_badge.add_css_class("nyx-badge");
    backup_count_badge.add_css_class("nyx-tabular");

    file_row.append(&file_dd);
    file_row.append(&backup_count_badge);
    ed_body.append(&file_row);

    let file_desc_lbl = gtk4::Label::new(None);
    file_desc_lbl.add_css_class("nyx-caption");
    file_desc_lbl.set_halign(gtk4::Align::Start);
    file_desc_lbl.set_wrap(true);
    file_desc_lbl.set_xalign(0.0);
    ed_body.append(&file_desc_lbl);

    let file_path_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    file_path_row.set_hexpand(true);
    let file_path_lbl = gtk4::Label::new(None);
    file_path_lbl.add_css_class("nyx-caption");
    file_path_lbl.add_css_class("nyx-tabular");
    file_path_lbl.add_css_class("nyx-user-content");
    file_path_lbl.set_halign(gtk4::Align::Start);
    file_path_lbl.set_hexpand(true);
    file_path_lbl.set_single_line_mode(true);
    file_path_lbl.set_ellipsize(pango::EllipsizeMode::Middle);

    let copy_path_tip = tr(loc, "复制配置文件完整路径", "Copy configuration file path");
    let btn_copy_path = gtk4::Button::from_icon_name("edit-copy-symbolic");
    btn_copy_path.add_css_class("nyx-icon-btn");
    btn_copy_path.set_tooltip_text(Some(copy_path_tip));
    btn_copy_path.update_property(&[gtk4::accessible::Property::Label(copy_path_tip)]);
    set_pointer(&btn_copy_path);
    {
        let path_lbl_c = file_path_lbl.clone();
        let coord_cp = coord.clone();
        btn_copy_path.connect_clicked(move |btn| {
            let p = path_lbl_c.text();
            if p.trim().is_empty() {
                return;
            }
            btn.display().clipboard().set_text(p.as_str());
            coord_cp.toast(tr(loc, "已复制配置文件路径。", "Copied configuration path."));
        });
    }
    file_path_row.append(&file_path_lbl);
    file_path_row.append(&btn_copy_path);
    ed_body.append(&file_path_row);

    // Monospace Config TextView
    let editor_buffer = gtk4::TextBuffer::new(None);
    let editor_view = gtk4::TextView::with_buffer(&editor_buffer);
    editor_view.set_monospace(true);
    editor_view.set_top_margin(8);
    editor_view.set_bottom_margin(8);
    editor_view.set_left_margin(10);
    editor_view.set_right_margin(10);
    editor_view.add_css_class("nyx-code-editor");
    editor_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "配置文件内容编辑器",
        "Configuration file editor",
    ))]);

    let editor_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(210)
        .max_content_height(260)
        .hexpand(true)
        .child(&editor_view)
        .build();
    editor_scroll.add_css_class("nyx-code-scroll");
    ed_body.append(&editor_scroll);

    // Action toolbar
    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let btn_diff = make_pill_button(tr(loc, "预览差异", "Preview Diff"), false);
    let btn_validate = make_pill_button(tr(loc, "语法校验", "Validate Syntax"), false);
    let btn_save = make_pill_button(tr(loc, "原子备份保存", "Save with Backup"), true);
    let btn_undo = make_pill_button(tr(loc, "一键撤销修改", "Undo Last Change"), false);

    action_row.append(&btn_diff);
    action_row.append(&btn_validate);
    action_row.append(&btn_save);
    action_row.append(&btn_undo);
    let hint_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    hint_spacer.set_hexpand(true);
    let shortcut_hint = gtk4::Label::new(Some(tr(
        loc,
        "Ctrl+S 保存 · Ctrl+R 刷新 · Esc 退出焦点",
        "Ctrl+S Save · Ctrl+R Reload · Esc Unfocus",
    )));
    shortcut_hint.add_css_class("nyx-caption");
    shortcut_hint.add_css_class("dim");
    action_row.append(&hint_spacer);
    action_row.append(&shortcut_hint);
    ed_body.append(&action_row);

    let editor_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "选择上方配置文件即可检视或编辑内容。",
        "Select a configuration file above to inspect or edit.",
    )));
    editor_status_lbl.add_css_class("nyx-caption");
    editor_status_lbl.set_halign(gtk4::Align::Start);
    editor_status_lbl.set_wrap(true);
    editor_status_lbl.set_xalign(0.0);
    ed_body.append(&editor_status_lbl);

    // Collapsible Unified Diff / Validation Output Pane
    let diff_buffer = gtk4::TextBuffer::new(None);
    let diff_view = gtk4::TextView::with_buffer(&diff_buffer);
    diff_view.set_monospace(true);
    diff_view.set_editable(false);
    diff_view.set_top_margin(6);
    diff_view.set_bottom_margin(6);
    diff_view.set_left_margin(10);
    diff_view.set_right_margin(10);
    diff_view.add_css_class("nyx-code-editor");
    diff_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "差异对比与语法校验输出",
        "Diff preview and syntax validation output",
    ))]);

    let diff_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(130)
        .max_content_height(180)
        .hexpand(true)
        .visible(false)
        .child(&diff_view)
        .build();
    diff_scroll.add_css_class("nyx-code-scroll");
    ed_body.append(&diff_scroll);

    let visible_entries: Rc<RefCell<Vec<ConfigCatalogEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let suppress_dd = Rc::new(Cell::new(false));
    let loaded_text: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let suppress_dirty = Rc::new(Cell::new(false));
    let current_file_idx = Rc::new(Cell::new(0_u32));
    let current_spec_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    // Wire Quick Kernel & System Tunables actions now that `loaded_text` / `current_spec_id` exist.
    {
        let thp_buttons = [
            ("madvise", btn_thp_madvise),
            ("always", btn_thp_always),
            ("never", btn_thp_never),
        ];
        for (mode, btn) in thp_buttons {
            let rt = runtime.clone();
            let coord_t = coord.clone();
            let sync_fn = Rc::clone(&sync_tunables_ui);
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
            let st_lbl = tunables_status_lbl.clone();
            btn.connect_clicked(move |b| {
                if rt.read_only_mode {
                    return;
                }
                let rt_c = rt.clone();
                let coord_c = coord_v.clone();
                let sync_c = Rc::clone(&sync_fn);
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

        let rt = runtime.clone();
        let coord_p = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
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

    {
        let buf_c = editor_buffer.clone();
        let loaded_c = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        editor_buffer.connect_changed(move |_| {
            if sup_d.get() {
                return;
            }
            let cur = buf_c
                .text(&buf_c.start_iter(), &buf_c.end_iter(), false)
                .to_string();
            dirty_flag.set(cur != *loaded_c.borrow());
        });
    }

    let load_selected_entry: Rc<dyn Fn(usize)> = {
        let entries_ref = Rc::clone(&visible_entries);
        let mgr = Arc::clone(&runtime.config_mgr);
        let buf = editor_buffer.clone();
        let view = editor_view.clone();
        let desc_w = file_desc_lbl;
        let path_w = file_path_lbl;
        let copy_path_w = btn_copy_path;
        let ro_w = ro_badge;
        let bak_w = backup_count_badge.clone();
        let btn_diff_w = btn_diff.clone();
        let btn_save_w = btn_save.clone();
        let btn_val_w = btn_validate.clone();
        let btn_undo_w = btn_undo.clone();
        let diff_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();
        let loaded_c = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let global_ro = runtime.read_only_mode;

        Rc::new(move |idx: usize| {
            let entry_opt = entries_ref.borrow().get(idx).cloned();
            let Some(entry) = entry_opt else {
                cur_idx_ref.set(0);
                *cur_spec_ref.borrow_mut() = None;
                diff_sc.set_visible(false);
                sup_d.set(true);
                buf.set_text("");
                *loaded_c.borrow_mut() = String::new();
                sup_d.set(false);
                dirty_flag.set(false);
                view.set_editable(false);
                desc_w.set_text("");
                path_w.set_text("");
                path_w.set_tooltip_text(None);
                copy_path_w.set_sensitive(false);
                set_badge_state(&ro_w, BadgeKind::Neutral, tr(loc, "无配置文件", "No Configs"));
                set_badge_state(&bak_w, BadgeKind::Neutral, tr(loc, "0 份备份", "0 Backups"));
                btn_diff_w.set_sensitive(false);
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(false);
                btn_undo_w.set_sensitive(false);
                status_w.remove_css_class("error");
                status_w.set_text(tr(
                    loc,
                    "当前分类或搜索条件下暂无匹配的配置文件。",
                    "No matching configuration files found.",
                ));
                return;
            };
            cur_idx_ref.set(idx as u32);
            *cur_spec_ref.borrow_mut() = Some(entry.id.clone());
            diff_sc.set_visible(false);

            let content = mgr.read_config_text(&entry.id).unwrap_or_default();
            sup_d.set(true);
            buf.set_text(&content);
            *loaded_c.borrow_mut() = content;
            sup_d.set(false);
            dirty_flag.set(false);
            view.set_editable(!entry.read_only && !global_ro);
            btn_diff_w.set_sensitive(true);

            let abs_path = if entry.path.is_absolute() {
                entry.path.clone()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| std::path::PathBuf::from("/"))
                    .join(&entry.path)
            };
            let path_str = abs_path.display().to_string();
            desc_w.set_text(entry.description(loc.is_zh()));
            path_w.set_text(&path_str);
            path_w.set_tooltip_text(Some(&path_str));
            copy_path_w.set_sensitive(true);
            status_w.remove_css_class("error");

            if entry.read_only {
                set_badge_state(&ro_w, BadgeKind::Warn, tr(loc, "系统只读", "Read-Only"));
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(false);
                btn_undo_w.set_sensitive(false);
                btn_save_w.set_tooltip_text(Some(tr(
                    loc,
                    "系统级只读配置不可保存修改",
                    "Read-only system file cannot be modified",
                )));
                btn_undo_w.set_tooltip_text(None);
                set_badge_state(&bak_w, BadgeKind::Neutral, tr(loc, "只读文件", "Read-Only"));
                status_w.set_text(tr(
                    loc,
                    "当前为关键系统只读保护文件，禁止直接改写以防系统无法启动。",
                    "Protected critical system configuration; read-only view only.",
                ));
            } else if global_ro {
                set_badge_state(&ro_w, BadgeKind::Warn, tr(loc, "只读预览", "Preview Mode"));
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(true);
                btn_undo_w.set_sensitive(false);
                btn_save_w.set_tooltip_text(Some(ro_tip));
                btn_undo_w.set_tooltip_text(Some(ro_tip));
                let backups = mgr.list_backups(&entry.id);
                let bak_txt = if loc.is_zh() {
                    format!("{} 份备份", backups.len())
                } else {
                    format!("{} Backups", backups.len())
                };
                set_badge_state(&bak_w, BadgeKind::Neutral, &bak_txt);
                status_w.set_text(tr(
                    loc,
                    "当前处于只读预览模式，仅允许只读检视、对比差异与校验语法。",
                    "Read-only preview mode active; inspection, diff, and syntax validation remain enabled.",
                ));
            } else if entry.requires_polkit {
                set_badge_state(&ro_w, BadgeKind::Warn, tr(loc, "管理员鉴权", "Polkit Admin"));
                btn_save_w.set_sensitive(true);
                btn_val_w.set_sensitive(true);
                btn_save_w.set_tooltip_text(Some(tr(
                    loc,
                    "校验语法并请求管理员鉴权保存到 /etc（Ctrl+S）",
                    "Validate syntax, backup locally, and save to /etc via Polkit (Ctrl+S)",
                )));
                let backups = mgr.list_backups(&entry.id);
                btn_undo_w.set_sensitive(!backups.is_empty());
                btn_undo_w.set_tooltip_text(Some(tr(
                    loc,
                    "请求管理员鉴权并恢复最近一次备份",
                    "Restore most recent backup via Polkit",
                )));
                let bak_txt = if loc.is_zh() {
                    format!("{} 份备份", backups.len())
                } else {
                    format!("{} Backups", backups.len())
                };
                set_badge_state(
                    &bak_w,
                    if backups.is_empty() {
                        BadgeKind::Neutral
                    } else {
                        BadgeKind::Ok
                    },
                    &bak_txt,
                );
                status_w.set_text(if entry.exists {
                    tr(
                        loc,
                        "系统底层配置文件：保存或撤销前将自动备份并请求管理员鉴权。",
                        "Editable /etc system file: creates local backup and requests Polkit authorization on save or undo.",
                    )
                } else {
                    tr(
                        loc,
                        "该 /etc 配置文件尚未创建，鉴权保存后将按规范权限自动新建。",
                        "Target /etc file does not exist yet; saving via Polkit will create it with 0644 permissions.",
                    )
                });
            } else {
                set_badge_state(&ro_w, BadgeKind::Accent, tr(loc, "可编辑配置", "Editable"));
                btn_save_w.set_sensitive(true);
                btn_val_w.set_sensitive(true);
                btn_save_w.set_tooltip_text(Some(tr(
                    loc,
                    "校验语法并保存配置（Ctrl+S）",
                    "Validate syntax and save configuration (Ctrl+S)",
                )));
                let backups = mgr.list_backups(&entry.id);
                btn_undo_w.set_sensitive(!backups.is_empty());
                btn_undo_w.set_tooltip_text(None);
                let bak_txt = if loc.is_zh() {
                    format!("{} 份备份", backups.len())
                } else {
                    format!("{} Backups", backups.len())
                };
                set_badge_state(
                    &bak_w,
                    if backups.is_empty() {
                        BadgeKind::Neutral
                    } else {
                        BadgeKind::Ok
                    },
                    &bak_txt,
                );
                status_w.set_text(if entry.exists {
                    tr(
                        loc,
                        "已加载配置文件内容，可预览差异或执行语法校验。",
                        "Configuration loaded. Ready to preview diff or validate syntax.",
                    )
                } else {
                    tr(
                        loc,
                        "该配置文件尚未存在于磁盘，填写内容并保存后将自动新建。",
                        "Configuration file does not exist on disk yet; saving will create it.",
                    )
                });
            }
        })
    };

    type PopulateEntriesFn = Rc<dyn Fn(ConfigCategory, &str)>;
    let populate_entries_fn: PopulateEntriesFn = {
        let mgr = Arc::clone(&runtime.config_mgr);
        let list_model = file_str_list;
        let dd_w = file_dd.clone();
        let entries_ref = Rc::clone(&visible_entries);
        let sup = Rc::clone(&suppress_dd);
        let load_fn = Rc::clone(&load_selected_entry);
        let count_b = match_count_badge;
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let cur_idx_ref = Rc::clone(&current_file_idx);

        Rc::new(move |cat: ConfigCategory, query: &str| {
            sup.set(true);
            let old_len = list_model.n_items();
            let q_trimmed = query.trim();
            let all = mgr.catalog();
            let matching: Vec<ConfigCatalogEntry> = if q_trimmed.is_empty() {
                all.into_iter().filter(|e| e.category == cat).collect()
            } else {
                let mut scored: Vec<(u32, usize, ConfigCatalogEntry)> = all
                    .into_iter()
                    .enumerate()
                    .filter_map(|(ord, entry)| {
                        let p_str = entry.path.display().to_string();
                        score_search_match(
                            q_trimmed,
                            &[
                                entry.title(loc.is_zh()),
                                entry.title(!loc.is_zh()),
                                &entry.id,
                                &p_str,
                            ],
                            &[
                                entry.description(loc.is_zh()),
                                entry.description(!loc.is_zh()),
                            ],
                        )
                        .map(|score| (score, ord, entry))
                    })
                    .collect();
                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                scored.into_iter().map(|(_, _, e)| e).collect()
            };

            let titles: Vec<&str> = matching.iter().map(|e| e.title(loc.is_zh())).collect();
            count_b.set_text(&format_count_badge(matching.len(), loc));
            list_model.splice(0, old_len, &titles);

            let prev_id = cur_spec_ref.borrow().clone();
            let preserved_pos = prev_id
                .as_deref()
                .and_then(|id| matching.iter().position(|e| e.id == id));

            *entries_ref.borrow_mut() = matching;

            if let Some(pos) = preserved_pos {
                cur_idx_ref.set(pos as u32);
                dd_w.set_selected(pos as u32);
                sup.set(false);
            } else if dirty_ref.get() {
                dd_w.set_selected(gtk4::INVALID_LIST_POSITION);
                sup.set(false);
            } else {
                dd_w.set_selected(0);
                sup.set(false);
                load_fn(0);
            }
        })
    };

    populate_entries_fn(ConfigCategory::NiriModules, "");

    {
        let pop_s = Rc::clone(&populate_entries_fn);
        let active_c = Rc::clone(&active_cat);
        config_search.connect_search_changed(move |se| {
            pop_s(active_c.get(), &se.text());
        });
    }

    {
        let sup = Rc::clone(&suppress_dd);
        let load_fn = Rc::clone(&load_selected_entry);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        file_dd.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            let next_idx = dd.selected() as usize;
            let prev_idx = cur_idx_ref.get();
            if next_idx as u32 == prev_idx {
                return;
            }
            if !dirty_flag.get() {
                load_fn(next_idx);
                return;
            }
            let load_ok = Rc::clone(&load_fn);
            let dd_cancel = dd.clone();
            let sup_cancel = Rc::clone(&sup);
            confirm_discard_unsaved(
                dd.upcast_ref::<gtk4::Widget>(),
                loc,
                move || load_ok(next_idx),
                move || {
                    sup_cancel.set(true);
                    dd_cancel.set_selected(prev_idx);
                    sup_cancel.set(false);
                },
            );
        });
    }

    let cat_btns_rc = Rc::new(cat_btns);
    for (cat_val, btn) in cat_btns_rc.iter() {
        let target_cat = *cat_val;
        let active_c = Rc::clone(&active_cat);
        let all_b = Rc::clone(&cat_btns_rc);
        let pop_c = Rc::clone(&populate_entries_fn);
        let search_c = config_search.clone();
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        btn.connect_clicked(move |b| {
            let had_search = !search_c.text().trim().is_empty();
            if active_c.get() == target_cat && !had_search {
                return;
            }
            let apply_cat = {
                let active_c2 = Rc::clone(&active_c);
                let all_b2 = Rc::clone(&all_b);
                let pop_c2 = Rc::clone(&pop_c);
                let search_c2 = search_c.clone();
                move || {
                    active_c2.set(target_cat);
                    for (c, btn_item) in all_b2.iter() {
                        set_pill_active(btn_item, *c == target_cat);
                    }
                    if !search_c2.text().is_empty() {
                        search_c2.set_text("");
                    } else {
                        pop_c2(target_cat, "");
                    }
                }
            };
            if !dirty_flag.get() {
                apply_cat();
                return;
            }
            confirm_discard_unsaved(
                b.upcast_ref::<gtk4::Widget>(),
                loc,
                apply_cat,
                || {},
            );
        });
    }

    // Preview Diff button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let ed_buf = editor_buffer.clone();
        let df_buf = diff_buffer.clone();
        let df_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();

        btn_diff.connect_clicked(move |_| {
            let entry_opt = entries_ref.borrow().get(dd_w.selected() as usize).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            let text = ed_buf
                .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                .to_string();
            match mgr.preview_diff(&entry.id, &text) {
                Ok(diff) if diff.trim().is_empty() => {
                    df_sc.set_visible(false);
                    status_w.set_text(tr(
                        loc,
                        "编辑器内容与磁盘文件完全一致，无差异。",
                        "Editor buffer matches disk file; no differences found.",
                    ));
                }
                Ok(diff) => {
                    df_buf.set_text(&diff);
                    df_sc.set_visible(true);
                    status_w.set_text(tr(
                        loc,
                        "已生成统一差异对比预览。",
                        "Generated unified diff preview below.",
                    ));
                }
                Err(_) => {
                    status_w.set_text(tr(
                        loc,
                        "读取磁盘原文件进行差异对比时失败。",
                        "Failed reading disk file for unified diff preview.",
                    ));
                }
            }
        });
    }

    // Validate Syntax button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer.clone();
        let df_buf = diff_buffer.clone();
        let df_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();
        let btn_val_self = btn_validate.clone();
        let coord_v = coord.clone();

        btn_validate.connect_clicked(move |_| {
            let entry_opt = entries_ref.borrow().get(dd_w.selected() as usize).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            let proposed = ed_buf
                .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                .to_string();
            let spec_id = entry.id.clone();
            let mgr_bg = Arc::clone(&mgr);
            btn_val_self.set_sensitive(false);
            btn_val_self.set_label(tr(loc, "校验中…", "Validating…"));
            status_w.remove_css_class("error");
            status_w.set_text(tr(loc, "正在执行语法校验…", "Validating configuration syntax..."));
            let status_done = status_w.clone();
            let btn_done = btn_val_self.clone();
            let df_buf_done = df_buf.clone();
            let df_sc_done = df_sc.clone();
            let coord_done = coord_v.clone();

            rt.spawn_on_main(
                async move {
                    mgr_bg
                        .validate_proposed_content(&spec_id, &proposed)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_label(tr(loc, "语法校验", "Validate Syntax"));
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            df_sc_done.set_visible(false);
                            status_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "语法校验全部通过，可安全保存。",
                                "Syntax validation passed cleanly.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err_detail) => {
                            if !err_detail.trim().is_empty() {
                                df_buf_done.set_text(&err_detail);
                                df_sc_done.set_visible(true);
                            }
                            status_done.add_css_class("error");
                            let msg = tr(
                                loc,
                                "语法校验未通过，已在下方输出具体错误详情。",
                                "Syntax validation failed. See detailed validator output below.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
        });
    }

    // Save with Atomic Backup button (prompts Polkit confirmation for `/etc` targets)
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer.clone();
        let df_buf = diff_buffer.clone();
        let status_w = editor_status_lbl.clone();
        let bak_w = backup_count_badge.clone();
        let btn_save_self = btn_save.clone();
        let btn_val_w = btn_validate.clone();
        let btn_undo_w = btn_undo.clone();
        let df_sc = diff_scroll.clone();
        let loaded_ref = Rc::clone(&loaded_text);
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let coord_s = coord.clone();
        let sync_tunables = Rc::clone(&sync_tunables_ui);

        let rt_exec = rt.clone();
        let execute_save: Rc<dyn Fn(ConfigCatalogEntry)> = Rc::new(move |entry: ConfigCatalogEntry| {
            let proposed = ed_buf
                .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                .to_string();
            let spec_id = entry.id.clone();
            let is_niri = entry.category == ConfigCategory::NiriModules;
            let needs_tunable_sync = matches!(
                entry.id.as_str(),
                "etc.pacman" | "etc.thp_madvise" | "etc.sysctl_studio"
            );
            let mgr_bg = Arc::clone(&mgr);
            let niri_client = rt_exec.niri.clone();

            btn_save_self.set_sensitive(false);
            btn_save_self.set_label(tr(loc, "保存中…", "Saving…"));
            btn_val_w.set_sensitive(false);
            status_w.remove_css_class("error");
            status_w.set_text(if entry.requires_polkit {
                tr(
                    loc,
                    "正在校验语法、保存本地备份并请求管理员鉴权写入…",
                    "Validating syntax, writing local backup, and requesting Polkit authorization...",
                )
            } else {
                tr(
                    loc,
                    "正在校验语法并写入原子备份…",
                    "Validating syntax and writing atomic backup...",
                )
            });

            let status_done = status_w.clone();
            let bak_done = bak_w.clone();
            let save_done = btn_save_self.clone();
            let val_done = btn_val_w.clone();
            let undo_done = btn_undo_w.clone();
            let df_buf_done = df_buf.clone();
            let df_done = df_sc.clone();
            let mgr_after = Arc::clone(&mgr);
            let spec_after = entry.id;
            let loaded_done = Rc::clone(&loaded_ref);
            let dirty_done = Rc::clone(&dirty_ref);
            let saved_text = proposed.clone();
            let coord_done = coord_s.clone();
            let sync_done = Rc::clone(&sync_tunables);
            let is_polkit = entry.requires_polkit;

            rt_exec.spawn_on_main(
                async move {
                    let res = mgr_bg
                        .save_config_with_backup(&spec_id, &proposed)
                        .await
                        .map_err(|e| {
                            let kind = match e {
                                SystemOpsError::PermissionDenied(_) => 1_u8,
                                SystemOpsError::CommandFailed(_) | SystemOpsError::Io(_) => 2_u8,
                                _ => 0_u8,
                            };
                            (kind, e.to_string())
                        });
                    if res.is_ok()
                        && is_niri
                        && let Some(client) = niri_client
                    {
                        let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                    }
                    let tunables_snap = if res.is_ok() && needs_tunable_sync {
                        tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                    } else {
                        None
                    };
                    (res, tunables_snap)
                },
                move |(res, tunables_snap)| {
                    save_done.set_label(tr(loc, "原子备份保存", "Save with Backup"));
                    save_done.set_sensitive(true);
                    val_done.set_sensitive(true);
                    if let Some(ref snap) = tunables_snap {
                        sync_done(snap);
                    }
                    match res {
                        Ok(_) => {
                            *loaded_done.borrow_mut() = saved_text;
                            dirty_done.set(false);
                            df_done.set_visible(false);
                            status_done.remove_css_class("error");
                            let count = mgr_after.list_backups(&spec_after).len();
                            undo_done.set_sensitive(count > 0);
                            let bak_txt = if loc.is_zh() {
                                format!("{count} 份备份")
                            } else {
                                format!("{count} Backups")
                            };
                            set_badge_state(&bak_done, BadgeKind::Ok, &bak_txt);
                            let msg = if is_polkit {
                                tr(
                                    loc,
                                    "已保存本地备份并通过管理员鉴权写入系统配置。",
                                    "Saved local backup and committed system configuration via Polkit.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已创建备份并原子保存配置，实时重载已生效。",
                                    "Saved configuration with atomic backup and reloaded active session.",
                                )
                            };
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((err_kind, err_detail)) => {
                            if !err_detail.trim().is_empty() && err_kind != 1 {
                                df_buf_done.set_text(&err_detail);
                                df_done.set_visible(true);
                            }
                            let count = mgr_after.list_backups(&spec_after).len();
                            undo_done.set_sensitive(count > 0);
                            let msg = match err_kind {
                                1 => {
                                    status_done.remove_css_class("error");
                                    tr(
                                        loc,
                                        "已取消管理员鉴权，系统配置文件未改动。",
                                        "Polkit authorization cancelled; system file untouched.",
                                    )
                                }
                                2 => {
                                    status_done.add_css_class("error");
                                    tr(
                                        loc,
                                        "写入配置文件失败，原文件未改动（详见下方输出）。",
                                        "Write failed; original file untouched (details below).",
                                    )
                                }
                                _ => {
                                    status_done.add_css_class("error");
                                    tr(
                                        loc,
                                        "保存已拦截：语法校验未通过，原文件未改动（详见下方输出）。",
                                        "Save blocked: validation failed; original file untouched (details below).",
                                    )
                                }
                            };
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
        });

        btn_save.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode {
                return;
            }
            let entry_opt = entries_ref.borrow().get(dd_w.selected() as usize).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            if entry.read_only {
                return;
            }
            if entry.requires_polkit {
                let exec = Rc::clone(&execute_save);
                let body = if loc.is_zh() {
                    format!(
                        "即将通过管理员权限修改系统文件 {}，操作前会自动备份原内容。是否继续？",
                        entry.path.display()
                    )
                } else {
                    format!(
                        "Save changes to system file {} via Polkit administrator authentication? A local backup will be created first.",
                        entry.path.display()
                    )
                };
                confirm_destructive(
                    Some(btn_clicked),
                    tr(loc, "管理员鉴权保存系统配置", "Polkit Save System Config"),
                    &body,
                    tr(loc, "鉴权并保存", "Authorize & Save"),
                    move || exec(entry),
                );
            } else {
                execute_save(entry);
            }
        });
    }

    let dd_sc = file_dd.clone();
    let df_sc_key = diff_scroll.clone();
    let status_sc_key = editor_status_lbl.clone();

    // One-Click Undo Last Change button (prompts Polkit confirmation for `/etc` targets)
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd;
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer;
        let status_w = editor_status_lbl;
        let bak_w = backup_count_badge;
        let undo_btn_self = btn_undo.clone();
        let df_sc = diff_scroll;
        let loaded_ref = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let coord_u = coord.clone();
        let sync_tunables = Rc::clone(&sync_tunables_ui);

        let rt_exec = rt.clone();
        let execute_undo: Rc<dyn Fn(ConfigCatalogEntry)> = Rc::new(move |entry: ConfigCatalogEntry| {
            let spec_id = entry.id.clone();
            let is_niri = entry.category == ConfigCategory::NiriModules;
            let needs_tunable_sync = matches!(
                entry.id.as_str(),
                "etc.pacman" | "etc.thp_madvise" | "etc.sysctl_studio"
            );
            let mgr_bg = Arc::clone(&mgr);
            let niri_client = rt_exec.niri.clone();

            undo_btn_self.set_sensitive(false);
            undo_btn_self.set_label(tr(loc, "撤销中…", "Undoing…"));
            status_w.remove_css_class("error");

            let status_done = status_w.clone();
            let buf_done = ed_buf.clone();
            let bak_done = bak_w.clone();
            let undo_done = undo_btn_self.clone();
            let df_done = df_sc.clone();
            let mgr_after = Arc::clone(&mgr);
            let spec_after = entry.id;
            let loaded_done = Rc::clone(&loaded_ref);
            let sup_done = Rc::clone(&sup_d);
            let dirty_done = Rc::clone(&dirty_ref);
            let coord_done = coord_u.clone();
            let sync_done = Rc::clone(&sync_tunables);

            rt_exec.spawn_on_main(
                async move {
                    let res = mgr_bg.undo_last_change(&spec_id).await.map_err(|e| {
                        matches!(e, SystemOpsError::PermissionDenied(_))
                    });
                    if res.is_ok()
                        && is_niri
                        && let Some(client) = niri_client
                    {
                        let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                    }
                    let restored_txt = mgr_bg.read_config_text(&spec_id).unwrap_or_default();
                    let tunables_snap = if res.is_ok() && needs_tunable_sync {
                        tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                    } else {
                        None
                    };
                    (res, restored_txt, tunables_snap)
                },
                move |(res, restored_txt, tunables_snap)| {
                    undo_done.set_label(tr(loc, "一键撤销修改", "Undo Last Change"));
                    if let Some(ref snap) = tunables_snap {
                        sync_done(snap);
                    }
                    match res {
                        Ok(_) => {
                            sup_done.set(true);
                            buf_done.set_text(&restored_txt);
                            *loaded_done.borrow_mut() = restored_txt;
                            sup_done.set(false);
                            dirty_done.set(false);
                            df_done.set_visible(false);
                            status_done.remove_css_class("error");
                            let count = mgr_after.list_backups(&spec_after).len();
                            undo_done.set_sensitive(count > 0);
                            let bak_txt = if loc.is_zh() {
                                format!("{count} 份备份")
                            } else {
                                format!("{count} Backups")
                            };
                            set_badge_state(
                                &bak_done,
                                if count > 0 {
                                    BadgeKind::Ok
                                } else {
                                    BadgeKind::Neutral
                                },
                                &bak_txt,
                            );
                            let msg = tr(
                                loc,
                                "已恢复最近一次备份并重新应用配置。",
                                "Restored most recent backup and reloaded configuration.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(cancelled) => {
                            let count = mgr_after.list_backups(&spec_after).len();
                            undo_done.set_sensitive(count > 0);
                            let msg = if cancelled {
                                status_done.remove_css_class("error");
                                tr(
                                    loc,
                                    "已取消管理员鉴权，未能恢复历史备份。",
                                    "Polkit authorization cancelled; backup was not restored.",
                                )
                            } else {
                                status_done.add_css_class("error");
                                tr(
                                    loc,
                                    "当前文件没有可撤销的历史备份记录。",
                                    "No previous backup found to undo for this file.",
                                )
                            };
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
        });

        btn_undo.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode {
                return;
            }
            let entry_opt = entries_ref.borrow().get(dd_w.selected() as usize).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            if entry.read_only {
                return;
            }
            if entry.requires_polkit {
                let exec = Rc::clone(&execute_undo);
                let body = if loc.is_zh() {
                    format!(
                        "即将通过管理员权限将系统文件 {} 还原到最近一次备份内容。是否继续？",
                        entry.path.display()
                    )
                } else {
                    format!(
                        "Restore system file {} to its most recent local backup via Polkit administrator authentication?",
                        entry.path.display()
                    )
                };
                confirm_destructive(
                    Some(btn_clicked),
                    tr(loc, "管理员鉴权恢复备份", "Polkit Restore Backup"),
                    &body,
                    tr(loc, "鉴权并恢复", "Authorize & Restore"),
                    move || exec(entry),
                );
            } else {
                execute_undo(entry);
            }
        });
    }

    // Configs & Audit keyboard shortcuts:
    // - `Ctrl+S`: save with atomic backup (or toast why read-only)
    // - `Ctrl+R` / `F5`: reload active config from disk (guarded if dirty)
    // - `Esc`: collapse diff/validation output or release `TextView` focus cleanly
    {
        let save_sc = gtk4::ShortcutController::new();
        save_sc.set_scope(gtk4::ShortcutScope::Local);
        save_sc.set_propagation_phase(gtk4::PropagationPhase::Capture);

        let btn_save_sc = btn_save;
        let coord_save = coord.clone();
        save_sc.add_shortcut(gtk4::Shortcut::new(
            gtk4::ShortcutTrigger::parse_string("<Control>s"),
            Some(gtk4::CallbackAction::new(move |_, _| {
                if btn_save_sc.is_sensitive() {
                    btn_save_sc.emit_clicked();
                } else {
                    coord_save.toast(tr(
                        loc,
                        "当前为只读模式或只读系统文件，无法保存。",
                        "Read-only file or preview mode; saving is disabled.",
                    ));
                }
                glib::Propagation::Stop
            })),
        ));

        let add_reload_shortcut = |trigger_str: &str| {
            let dd_r = dd_sc.clone();
            let load_r = Rc::clone(&load_selected_entry);
            let dirty_r = Rc::clone(&coord.editor_dirty);
            let status_r = status_sc_key.clone();
            let coord_r = coord.clone();
            save_sc.add_shortcut(gtk4::Shortcut::new(
                gtk4::ShortcutTrigger::parse_string(trigger_str),
                Some(gtk4::CallbackAction::new(move |w, _| {
                    let cur_idx = dd_r.selected() as usize;
                    let load_ok = Rc::clone(&load_r);
                    let st_ok = status_r.clone();
                    let cd_ok = coord_r.clone();
                    let do_reload = move || {
                        load_ok(cur_idx);
                        let msg = tr(
                            loc,
                            "已从磁盘重新加载当前配置文件。",
                            "Reloaded active configuration from disk.",
                        );
                        st_ok.set_text(msg);
                        cd_ok.toast(msg);
                    };
                    if dirty_r.get() {
                        confirm_discard_unsaved(w, loc, do_reload, || {});
                    } else {
                        do_reload();
                    }
                    glib::Propagation::Stop
                })),
            ));
        };
        add_reload_shortcut("<Control>r");
        add_reload_shortcut("F5");

        let df_esc = df_sc_key;
        let ed_esc = editor_view;
        let dd_esc = dd_sc;
        save_sc.add_shortcut(gtk4::Shortcut::new(
            gtk4::ShortcutTrigger::parse_string("Escape"),
            Some(gtk4::CallbackAction::new(move |_, _| {
                if df_esc.is_visible() {
                    df_esc.set_visible(false);
                    return glib::Propagation::Stop;
                }
                if ed_esc.has_focus() {
                    let _ = dd_esc.grab_focus();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            })),
        ));

        page.add_controller(save_sc);
    }

    page.append(&ed_card);

    // ========================================================================
    // Card 2: 7-Layer Read-Only System Health Audit (`run_seven_layer_health_audit`)
    // ========================================================================
    let (audit_card, audit_hdr, audit_body) = build_section_card(
        tr(loc, "七层系统健康诊断中心", "7-Layer System Health Audit"),
        Some(tr(
            loc,
            "只读巡检合成器 KDL、显卡 VA-API、PipeWire 管线、桌面门户、字体输入法、ZRAM 存储与安全策略。",
            "Read-only diagnostic across compositor KDL, GPU VA-API, PipeWire audio, portals, fonts/IME, ZRAM swap, and security.",
        )),
    );
    coord.register_card("system-audit", &scroller, &audit_card);

    let audit_summary_badge = gtk4::Label::new(Some(tr(loc, "准备就绪", "Ready")));
    audit_summary_badge.add_css_class("nyx-badge");
    audit_summary_badge.add_css_class("nyx-tabular");
    audit_hdr.append(&audit_summary_badge);

    let btn_run_audit =
        make_pill_button(tr(loc, "执行七层系统诊断", "Run 7-Layer Health Audit"), true);
    audit_hdr.append(&btn_run_audit);

    let audit_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    audit_rows_box.set_hexpand(true);
    audit_body.append(&audit_rows_box);

    let render_audit_report: Rc<dyn Fn(&SystemHealthAuditReport)> = {
        let rows_w = audit_rows_box.clone();
        let sum_w = audit_summary_badge;
        let hero_w = hero_badge;

        Rc::new(move |rep: &SystemHealthAuditReport| {
            clear_box_children(&rows_w);
            let sum_txt = if loc.is_zh() {
                format!(
                    "正常 {} · 提示 {} · 异常 {}",
                    rep.ok_count, rep.warn_count, rep.error_count
                )
            } else {
                format!(
                    "{} OK · {} Warnings · {} Errors",
                    rep.ok_count, rep.warn_count, rep.error_count
                )
            };
            let sum_kind = if rep.error_count > 0 {
                BadgeKind::Err
            } else if rep.warn_count > 0 {
                BadgeKind::Warn
            } else {
                BadgeKind::Ok
            };
            set_badge_state(&sum_w, sum_kind, &sum_txt);
            set_badge_state(&hero_w, sum_kind, &sum_txt);

            for item in &rep.items {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let idx_pill = gtk4::Label::new(Some(&format!("{:02}", item.layer_index)));
                idx_pill.add_css_class("nyx-kbd");
                idx_pill.add_css_class("nyx-tabular");
                idx_pill.set_valign(gtk4::Align::Start);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                col.set_hexpand(true);

                let layer_txt = sanitize_audit_text(
                    item.layer_label(loc.is_zh()),
                    "系统诊断层",
                    "Diagnostic Layer",
                    loc,
                );
                let title_txt = sanitize_audit_text(
                    item.title(loc.is_zh()),
                    "系统组件健康检查",
                    "Component Health Check",
                    loc,
                );
                let hdr_line = format!("{layer_txt} — {title_txt}");
                let t_lbl = gtk4::Label::new(Some(&hdr_line));
                t_lbl.add_css_class("nyx-nav-title");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 64);

                let detail_txt = sanitize_audit_text(
                    item.detail(loc.is_zh()),
                    "已完成只读状态巡检",
                    "Read-only status check completed",
                    loc,
                );
                let d_lbl = gtk4::Label::new(Some(&detail_txt));
                d_lbl.add_css_class("nyx-caption");
                d_lbl.set_halign(gtk4::Align::Start);
                d_lbl.set_wrap(true);
                d_lbl.set_xalign(0.0);

                col.append(&t_lbl);
                col.append(&d_lbl);

                let raw_hint = item.hint(loc.is_zh());
                if !raw_hint.trim().is_empty() {
                    let hint_txt = sanitize_audit_text(
                        raw_hint,
                        "可在软件与安全页查看可选组件建议",
                        "Check Packages & Security for optional tool recommendations",
                        loc,
                    );
                    let h_lbl = gtk4::Label::new(Some(&hint_txt));
                    h_lbl.add_css_class("nyx-caption");
                    h_lbl.set_halign(gtk4::Align::Start);
                    h_lbl.set_wrap(true);
                    h_lbl.set_xalign(0.0);
                    col.append(&h_lbl);
                }

                let (sev_txt, sev_kind) = severity_badge_copy(item.severity, loc);
                let sev_badge = gtk4::Label::new(Some(sev_txt));
                sev_badge.add_css_class("nyx-badge");
                set_badge_state(&sev_badge, sev_kind, sev_txt);
                sev_badge.set_valign(gtk4::Align::Center);

                row.append(&idx_pill);
                row.append(&col);
                row.append(&sev_badge);
                rows_w.append(&row);
            }
        })
    };

    if let Some(ref initial_audit) = initial.health_audit {
        render_audit_report(initial_audit);
    } else {
        let placeholder = gtk4::Label::new(Some(tr(
            loc,
            "点击右上角按钮即可在后台执行七层只读健康体检。",
            "Click Run 7-Layer Health Audit above to inspect all seven desktop layers.",
        )));
        placeholder.add_css_class("nyx-caption");
        placeholder.set_halign(gtk4::Align::Start);
        audit_rows_box.append(&placeholder);
    }

    {
        let rt = runtime.clone();
        let niri_dir = runtime
            .niri_root_config
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let render_c = Rc::clone(&render_audit_report);
        let btn_self = btn_run_audit.clone();
        let coord_a = coord.clone();

        btn_run_audit.connect_clicked(move |_| {
            btn_self.set_sensitive(false);
            btn_self.set_label(tr(loc, "诊断中…", "Auditing…"));
            let dir_bg = niri_dir.clone();
            let render_done = Rc::clone(&render_c);
            let btn_done = btn_self.clone();
            let coord_done = coord_a.clone();
            rt.spawn_on_main(
                async move { run_seven_layer_health_audit(&dir_bg).await },
                move |report| {
                    render_done(&report);
                    btn_done.set_label(tr(loc, "执行七层系统诊断", "Run 7-Layer Health Audit"));
                    btn_done.set_sensitive(true);
                    coord_done.toast(tr(
                        loc,
                        "七层系统健康诊断已完成。",
                        "Completed 7-layer system health audit.",
                    ));
                },
            );
        });
    }

    page.append(&audit_card);

    // ========================================================================
    // Card 3: Transactional Snapshots & Two-Step Factory Defaults
    // ========================================================================
    let (snap_card, snap_hdr, snap_body) = build_section_card(
        tr(loc, "配置时间点快照与出厂默认恢复", "Config Snapshots & Factory Defaults"),
        Some(tr(
            loc,
            "创建与恢复完整 KDL 模块快照；恢复出厂默认将严格保留显示器分辨率与显卡环境防闪烁参数。",
            "Create and restore full KDL module snapshots; factory reset preserves monitor layout and hardware display stability guards.",
        )),
    );
    coord.register_card("kdl-snapshots", &scroller, &snap_card);

    let snap_count_init = if loc.is_zh() {
        format!("{} 份快照", initial.snapshots.len())
    } else {
        format!("{} Snapshots", initial.snapshots.len())
    };
    let snap_count_badge = gtk4::Label::new(Some(&snap_count_init));
    snap_count_badge.add_css_class("nyx-badge");
    snap_count_badge.add_css_class("nyx-tabular");
    snap_hdr.append(&snap_count_badge);

    // Create Snapshot row
    let create_snap_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let snap_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "快照备注名称（如：调整多屏高刷前）",
            "Snapshot label (e.g. Before monitor tuning)",
        ))
        .hexpand(true)
        .build();
    snap_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "快照备注名称",
        "Snapshot label",
    ))]);
    let btn_create_snap = make_pill_button(tr(loc, "创建配置快照", "Create Snapshot"), true);
    if runtime.read_only_mode {
        snap_entry.set_sensitive(false);
        btn_create_snap.set_sensitive(false);
        snap_entry.set_tooltip_text(Some(ro_tip));
        btn_create_snap.set_tooltip_text(Some(ro_tip));
    }
    create_snap_row.append(&snap_entry);
    create_snap_row.append(&btn_create_snap);
    snap_body.append(&create_snap_row);

    let snap_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "恢复任何快照前均会自动执行 Niri 语法完整性校验。",
        "Every snapshot is validated via niri validate before atomic restoration.",
    )));
    snap_status_lbl.add_css_class("nyx-caption");
    snap_status_lbl.set_halign(gtk4::Align::Start);
    snap_status_lbl.set_wrap(true);
    snap_status_lbl.set_xalign(0.0);
    snap_body.append(&snap_status_lbl);

    let snaps_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    snaps_list_box.set_hexpand(true);
    snap_body.append(&snaps_list_box);

    let snaps_state: Rc<RefCell<Vec<ConfigSnapshotMeta>>> =
        Rc::new(RefCell::new(initial.snapshots.clone()));
    type RebuildSnapsFn = Rc<dyn Fn()>;
    let rebuild_snaps_slot: Rc<RefCell<Option<RebuildSnapsFn>>> = Rc::new(RefCell::new(None));

    let rebuild_snaps_fn: RebuildSnapsFn = {
        let list_w = snaps_list_box;
        let state_ref = Rc::clone(&snaps_state);
        let badge_w = snap_count_badge;
        let status_w = snap_status_lbl.clone();
        let rt_base = runtime.clone();
        let reload_ed = Rc::clone(&load_selected_entry);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        let coord_base = coord.clone();
        let slot_base = Rc::clone(&rebuild_snaps_slot);

        Rc::new(move || {
            clear_box_children(&list_w);
            let list = state_ref.borrow().clone();
            if loc.is_zh() {
                badge_w.set_text(&format!("{} 份快照", list.len()));
            } else {
                badge_w.set_text(&format!("{} Snapshots", list.len()));
            }

            if list.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无历史配置快照，点击上方按钮即可一键备份整套 KDL 配置。",
                    "No recovery snapshots saved yet. Click Create Snapshot above to capture all KDL modules.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            let ro = rt_base.read_only_mode;
            for (idx, snap) in list.iter().take(12).enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let disp_title = localize_snapshot_title(snap, idx, loc);
                let t_lbl = gtk4::Label::new(Some(&disp_title));
                t_lbl.add_css_class("nyx-nav-title");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 44);

                let ts_secs = (snap.created_at_ms / 1000) as i64;
                let ts_txt = glib::DateTime::from_unix_local(ts_secs)
                    .ok()
                    .and_then(|dt| dt.format("%Y-%m-%d %H:%M").ok())
                    .map(|g| g.to_string())
                    .unwrap_or_default();

                let meta_txt = match (loc.is_zh(), ts_txt.is_empty()) {
                    (true, false) => format!("{ts_txt} · 包含 {} 个 .kdl 模块文件", snap.file_count),
                    (true, true) => format!("包含 {} 个 .kdl 模块文件", snap.file_count),
                    (false, false) => format!("{ts_txt} · {} .kdl module files", snap.file_count),
                    (false, true) => format!("{} .kdl module files", snap.file_count),
                };
                let m_lbl = gtk4::Label::new(Some(&meta_txt));
                m_lbl.add_css_class("nyx-caption");
                m_lbl.add_css_class("nyx-tabular");
                m_lbl.set_halign(gtk4::Align::Start);

                col.append(&t_lbl);
                col.append(&m_lbl);

                let btn_restore =
                    make_pill_button(tr(loc, "校验并恢复", "Validate & Restore"), false);
                if ro {
                    btn_restore.set_sensitive(false);
                    btn_restore.set_tooltip_text(Some(ro_tip));
                }

                let snap_id = snap.id.clone();
                let rt_r = rt_base.clone();
                let status_r = status_w.clone();
                let reload_r = Rc::clone(&reload_ed);
                let cur_idx_r = Rc::clone(&cur_idx_ref);
                let coord_r = coord_base.clone();
                let snap_title_confirm = disp_title.clone();
                btn_restore.connect_clicked(move |btn_clicked| {
                    if rt_r.read_only_mode {
                        return;
                    }
                    let btn_action = btn_clicked.clone();
                    let rt_c = rt_r.clone();
                    let id_bg = snap_id.clone();
                    let st_done = status_r.clone();
                    let reload_done = Rc::clone(&reload_r);
                    let idx_done = Rc::clone(&cur_idx_r);
                    let coord_done = coord_r.clone();

                    let confirm_body = if loc.is_zh() {
                        format!("确定将整套配置回滚到快照“{snap_title_confirm}”吗？恢复前会自动校验语法。")
                    } else {
                        format!(
                            "Restore all Niri configuration modules to snapshot \"{snap_title_confirm}\"? Syntax will be validated before overwriting."
                        )
                    };
                    confirm_destructive(
                        Some(btn_clicked),
                        tr(loc, "恢复配置快照", "Restore Snapshot"),
                        &confirm_body,
                        tr(loc, "校验并恢复", "Validate & Restore"),
                        move || {
                            btn_action.set_sensitive(false);
                            btn_action.set_label(tr(loc, "恢复中…", "Restoring…"));
                            st_done.remove_css_class("error");
                            let mgr = rt_c.snapshot_mgr.clone();
                            let niri_c = rt_c.niri.clone();
                            let btn_done = btn_action.clone();
                            let st_cb = st_done.clone();
                            let coord_cb = coord_done.clone();
                            rt_c.spawn_on_main(
                                async move {
                                    let res = mgr.restore_snapshot(&id_bg).await;
                                    if res.is_ok()
                                        && let Some(client) = niri_c
                                    {
                                        let _ = client
                                            .action(NiriAction::LoadConfigFile { path: None })
                                            .await;
                                    }
                                    res
                                },
                                move |res| {
                                    btn_done.set_label(tr(
                                        loc,
                                        "校验并恢复",
                                        "Validate & Restore",
                                    ));
                                    btn_done.set_sensitive(!rt_c.read_only_mode);
                                    match res {
                                        Ok(count) => {
                                            reload_done(idx_done.get() as usize);
                                            st_cb.remove_css_class("error");
                                            let msg = if loc.is_zh() {
                                                format!(
                                                    "已通过校验并成功恢复 {count} 个 .kdl 模块文件。"
                                                )
                                            } else {
                                                format!(
                                                    "Validated and restored {count} .kdl module files."
                                                )
                                            };
                                            st_cb.set_text(&msg);
                                            coord_cb.toast(&msg);
                                        }
                                        Err(_) => {
                                            st_cb.add_css_class("error");
                                            let msg = tr(
                                                loc,
                                                "快照恢复失败：语法校验未通过或快照目录缺失。",
                                                "Snapshot restore failed validation or snapshot files were missing.",
                                            );
                                            st_cb.set_text(msg);
                                            coord_cb.toast(msg);
                                        }
                                    }
                                },
                            );
                        },
                    );
                });

                let btn_del_snap = make_pill_button(tr(loc, "删除", "Delete"), false);
                btn_del_snap.add_css_class("nyx-action-danger");
                if ro {
                    btn_del_snap.set_sensitive(false);
                    btn_del_snap.set_tooltip_text(Some(ro_tip));
                }
                {
                    let del_id = snap.id.clone();
                    let del_dir = snap.snapshot_dir.clone();
                    let del_title = disp_title.clone();
                    let rt_d = rt_base.clone();
                    let st_d = status_w.clone();
                    let list_d = Rc::clone(&state_ref);
                    let slot_d = Rc::clone(&slot_base);
                    let coord_d = coord_base.clone();
                    btn_del_snap.connect_clicked(move |btn_clicked| {
                        if rt_d.read_only_mode {
                            return;
                        }
                        let btn_action = btn_clicked.clone();
                        let rt_c = rt_d.clone();
                        let st_done = st_d.clone();
                        let list_done = Rc::clone(&list_d);
                        let slot_done = Rc::clone(&slot_d);
                        let coord_done = coord_d.clone();
                        let id_bg = del_id.clone();
                        let dir_bg = del_dir.clone();
                        let confirm_body = if loc.is_zh() {
                            format!("确定永久删除配置快照“{del_title}”吗？此操作无法撤销。")
                        } else {
                            format!("Permanently delete snapshot \"{del_title}\"? This cannot be undone.")
                        };
                        confirm_destructive(
                            Some(btn_clicked),
                            tr(loc, "删除配置快照", "Delete Snapshot"),
                            &confirm_body,
                            tr(loc, "确认删除", "Delete Snapshot"),
                            move || {
                                btn_action.set_sensitive(false);
                                let mgr = rt_c.snapshot_mgr.clone();
                                let btn_fin = btn_action.clone();
                                let st_cb = st_done.clone();
                                let list_cb = Rc::clone(&list_done);
                                let slot_cb = Rc::clone(&slot_done);
                                let coord_cb = coord_done.clone();
                                rt_c.spawn_on_main(
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            let valid = !id_bg.is_empty()
                                                && !id_bg.contains('/')
                                                && !id_bg.contains("..")
                                                && dir_bg.file_name().and_then(|s| s.to_str())
                                                    == Some(id_bg.as_str())
                                                && dir_bg.starts_with(state_root_dir())
                                                && dir_bg.is_dir();
                                            if !valid {
                                                return Err("invalid snapshot directory".to_string());
                                            }
                                            std::fs::remove_dir_all(&dir_bg)
                                                .map_err(|e| e.to_string())?;
                                            mgr.list_snapshots().map_err(|e| e.to_string())
                                        })
                                        .await
                                        .map_err(|e| e.to_string())?
                                    },
                                    move |res| {
                                        btn_fin.set_sensitive(!rt_c.read_only_mode);
                                        match res {
                                            Ok(updated) => {
                                                *list_cb.borrow_mut() = updated;
                                                if let Some(ref f) = *slot_cb.borrow() {
                                                    f();
                                                }
                                                st_cb.remove_css_class("error");
                                                let msg = tr(
                                                    loc,
                                                    "已删除所选配置快照。",
                                                    "Deleted selected configuration snapshot.",
                                                );
                                                st_cb.set_text(msg);
                                                coord_cb.toast(msg);
                                            }
                                            Err(_) => {
                                                st_cb.add_css_class("error");
                                                let msg = tr(
                                                    loc,
                                                    "删除配置快照失败，请检查文件权限。",
                                                    "Failed deleting configuration snapshot.",
                                                );
                                                st_cb.set_text(msg);
                                                coord_cb.toast(msg);
                                            }
                                        }
                                    },
                                );
                            },
                        );
                    });
                }

                row.append(&col);
                row.append(&btn_restore);
                row.append(&btn_del_snap);
                list_w.append(&row);
            }
        })
    };

    *rebuild_snaps_slot.borrow_mut() = Some(Rc::clone(&rebuild_snaps_fn));
    rebuild_snaps_fn();

    {
        let btn_cs = btn_create_snap.clone();
        snap_entry.connect_activate(move |_| {
            if btn_cs.is_sensitive() {
                btn_cs.emit_clicked();
            }
        });
    }

    {
        let rt = runtime.clone();
        let entry_w = snap_entry;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);
        let status_w = snap_status_lbl.clone();
        let btn_cs = btn_create_snap;
        let coord_cs = coord.clone();

        btn_cs.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode {
                return;
            }
            let raw_lbl = entry_w.text().trim().to_string();
            let label = if !raw_lbl.is_empty() {
                raw_lbl
            } else if loc.is_zh() {
                "手动创建快照".to_string()
            } else {
                "Manual Snapshot".to_string()
            };
            btn_clicked.set_sensitive(false);
            btn_clicked.set_label(tr(loc, "创建中…", "Creating…"));
            status_w.remove_css_class("error");

            let mgr = rt.snapshot_mgr.clone();
            let entry_done = entry_w.clone();
            let st_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let msg_done = status_w.clone();
            let btn_done = btn_clicked.clone();
            let coord_done = coord_cs.clone();
            let ro_after = rt.read_only_mode;

            rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let created = mgr.create_snapshot(&label)?;
                        let list = mgr.list_snapshots()?;
                        Ok::<_, selandia_sys::NiriError>((created, list))
                    })
                    .await
                },
                move |join_res| {
                    btn_done.set_label(tr(loc, "创建配置快照", "Create Snapshot"));
                    btn_done.set_sensitive(!ro_after);
                    if let Ok(Ok((_, updated_list))) = join_res {
                        entry_done.set_text("");
                        *st_done.borrow_mut() = updated_list;
                        rb_done();
                        msg_done.remove_css_class("error");
                        let msg = tr(
                            loc,
                            "已创建新的配置恢复快照。",
                            "Created new configuration recovery snapshot.",
                        );
                        msg_done.set_text(msg);
                        coord_done.toast(msg);
                    } else {
                        msg_done.add_css_class("error");
                        let msg = tr(
                            loc,
                            "创建配置快照时发生读写错误。",
                            "Failed creating configuration snapshot.",
                        );
                        msg_done.set_text(msg);
                        coord_done.toast(msg);
                    }
                },
            );
        });
    }

    // Two-step confirmed Transactional Factory Defaults row
    let factory_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    snap_body.append(&factory_sep);

    let factory_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    factory_row.set_hexpand(true);

    let factory_desc = gtk4::Label::new(Some(tr(
        loc,
        "恢复出厂默认会自动创建回滚快照，重置外观、平铺与电源参数，同时保留显示器与硬件环境配置。",
        "Transactional factory reset creates a pre-reset snapshot, resets managed theme/layout/power files, and preserves monitor and hardware guards.",
    )));
    factory_desc.add_css_class("nyx-caption");
    factory_desc.set_halign(gtk4::Align::Start);
    factory_desc.set_hexpand(true);
    factory_desc.set_wrap(true);
    factory_desc.set_xalign(0.0);

    let btn_factory = make_pill_button(
        tr(loc, "恢复出厂默认设置", "Restore Factory Defaults"),
        false,
    );
    btn_factory.add_css_class("nyx-action-danger");
    if runtime.read_only_mode {
        btn_factory.set_sensitive(false);
        btn_factory.set_tooltip_text(Some(ro_tip));
    }

    {
        let rt = runtime.clone();
        let status_w = snap_status_lbl;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);
        let reload_ed = Rc::clone(&load_selected_entry);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        let coord_c = coord.clone();

        btn_factory.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode {
                return;
            }
            let btn_action = btn_clicked.clone();
            let rt_c = rt.clone();
            let st_done = status_w.clone();
            let list_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let reload_done = Rc::clone(&reload_ed);
            let idx_done = Rc::clone(&cur_idx_ref);
            let coord_done = coord_c.clone();

            confirm_destructive(
                Some(btn_clicked),
                tr(loc, "恢复出厂默认设置", "Restore Factory Defaults"),
                tr(
                    loc,
                    "将自动备份当前配置并重置外观、平铺与电源参数，同时保留显示器与硬件防护文件。是否继续？",
                    "A pre-reset snapshot will be created before resetting managed theme, layout, and power files while preserving monitor and hardware guards. Continue?",
                ),
                tr(loc, "确认恢复出厂默认", "Confirm Factory Reset"),
                move || {
                    btn_action.set_sensitive(false);
                    btn_action.set_label(tr(loc, "重置中…", "Resetting…"));
                    st_done.remove_css_class("error");
                    let niri_dir = rt_c
                        .niri_root_config
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .to_path_buf();
                    let state_dir = state_root_dir();
                    let mgr = rt_c.snapshot_mgr.clone();
                    let niri_c = rt_c.niri.clone();
                    let rt_done = rt_c.clone();
                    let btn_done = btn_action.clone();
                    let st_cb = st_done.clone();
                    let coord_cb = coord_done.clone();

                    rt_c.spawn_on_main(
                        async move {
                            let res =
                                restore_factory_defaults_transactional(&niri_dir, &state_dir).await;
                            if res.is_ok()
                                && let Some(client) = niri_c
                            {
                                let _ = client
                                    .action(NiriAction::LoadConfigFile { path: None })
                                    .await;
                            }
                            let snaps = mgr.list_snapshots().unwrap_or_default();
                            let disk_state = load_user_desktop_state();
                            let app_file =
                                AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
                            let lang_file =
                                LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
                            (res, snaps, disk_state, app_file, lang_file)
                        },
                        move |(res, snaps, disk_state, app_file, lang_file)| {
                            btn_done.set_label(tr(
                                loc,
                                "恢复出厂默认设置",
                                "Restore Factory Defaults",
                            ));
                            btn_done.set_sensitive(!rt_done.read_only_mode);
                            match res {
                                Ok(outcome) => {
                                    *list_done.borrow_mut() = snaps;
                                    rb_done();
                                    reload_done(idx_done.get() as usize);

                                    let scale = rt_done.theme_state.borrow().output_scale;
                                    let prev_locale = rt_done.theme_state.borrow().locale;
                                    let new_cfg = ActiveThemeConfig::from_files(
                                        &disk_state,
                                        &app_file,
                                        &lang_file,
                                        scale,
                                    );
                                    *rt_done.theme_state.borrow_mut() = new_cfg.clone();
                                    coord_done.notify_theme_changed(&new_cfg);
                                    rt_done.persist_and_broadcast_theme(&new_cfg);
                                    if new_cfg.locale != prev_locale {
                                        coord_done.request_locale_switch(new_cfg.locale);
                                    }

                                    st_cb.remove_css_class("error");
                                    let msg = if loc.is_zh() {
                                        format!(
                                            "已事务级恢复 {} 份默认配置，并完好保留 {} 份显示器与硬件防护文件。",
                                            outcome.reset_files.len(),
                                            outcome.preserved_guards.len()
                                        )
                                    } else {
                                        format!(
                                            "Reset {} managed files to factory defaults while preserving {} hardware guard files.",
                                            outcome.reset_files.len(),
                                            outcome.preserved_guards.len()
                                        )
                                    };
                                    st_cb.set_text(&msg);
                                    coord_cb.toast(&msg);
                                }
                                Err(_) => {
                                    st_cb.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "恢复出厂默认失败，所有配置文件已自动原子回滚。",
                                        "Factory reset failed validation; all touched files were atomically rolled back.",
                                    );
                                    st_cb.set_text(msg);
                                    coord_cb.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    factory_row.append(&factory_desc);
    factory_row.append(&btn_factory);
    snap_body.append(&factory_row);

    page.append(&snap_card);
    scroller
}

fn confirm_discard_unsaved(
    anchor: &gtk4::Widget,
    loc: UiLocale,
    on_discard: impl FnOnce() + 'static,
    on_cancel: impl FnOnce() + 'static,
) {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "放弃未保存的修改？", "Discard Unsaved Changes?"))
        .body(tr(
            loc,
            "当前配置文件有尚未保存的编辑内容，切换文件或分类将丢失这些修改。",
            "The current configuration file has unsaved edits. Switching will discard your changes.",
        ))
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("discard", tr(loc, "放弃修改", "Discard"));
    dialog.set_response_appearance("discard", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let discard_cb = RefCell::new(Some(on_discard));
    let cancel_cb = RefCell::new(Some(on_cancel));
    let parent = anchor.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
    dialog.choose(parent.as_ref(), gio::Cancellable::NONE, move |resp| {
        if resp == "discard" {
            if let Some(cb) = discard_cb.borrow_mut().take() {
                cb();
            }
        } else if let Some(cb) = cancel_cb.borrow_mut().take() {
            cb();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_category_audit_badges_sanitization_and_snapshots_obey_single_locale() {
        for cat in [
            ConfigCategory::NiriModules,
            ConfigCategory::DesktopApps,
            ConfigCategory::ReadOnlySystemEtc,
        ] {
            for (loc, d_loc) in [
                (UiLocale::ZhCn, DesignLocale::ZhCn),
                (UiLocale::EnUs, DesignLocale::EnUs),
            ] {
                let lbl = category_label(cat, loc);
                assert!(!lbl.is_empty());
                assert_eq!(validate_single_language_copy(d_loc, lbl), Ok(()));
            }
        }

        // Verify ALL catalog entry titles and descriptions obey single-language UI copy!
        let mgr = selandia_sys::ConfigFilesManager::from_default_paths();
        for entry in mgr.catalog() {
            assert_eq!(
                validate_single_language_copy(DesignLocale::ZhCn, &entry.title_zh),
                Ok(()),
                "invalid title_zh for {}: {:?}",
                entry.id,
                entry.title_zh
            );
            assert_eq!(
                validate_single_language_copy(DesignLocale::EnUs, &entry.title_en),
                Ok(()),
                "invalid title_en for {}: {:?}",
                entry.id,
                entry.title_en
            );
            assert_eq!(
                validate_single_language_copy(DesignLocale::ZhCn, &entry.description_zh),
                Ok(()),
                "invalid description_zh for {}: {:?}",
                entry.id,
                entry.description_zh
            );
            assert_eq!(
                validate_single_language_copy(DesignLocale::EnUs, &entry.description_en),
                Ok(()),
                "invalid description_en for {}: {:?}",
                entry.id,
                entry.description_en
            );
        }

        // Verify kernel tunables badges & readouts obey single-language UI copy!
        let snap = KernelTunablesSnapshot {
            thp_enabled: "madvise".into(),
            thp_defrag: "defer+madvise".into(),
            vm_swappiness: Some(60),
            vm_max_map_count: Some(1_048_576),
            vm_vfs_cache_pressure: Some(50),
            pacman_parallel_downloads: Some(10),
            pacman_color_enabled: true,
        };
        for (loc, d_loc) in [
            (UiLocale::ZhCn, DesignLocale::ZhCn),
            (UiLocale::EnUs, DesignLocale::EnUs),
        ] {
            for mode in ["madvise", "always", "never", "unavailable"] {
                let (txt, _) = thp_badge_copy(mode, loc);
                assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));
            }
            let vm_line = format_vm_readout(&snap, loc);
            assert_eq!(validate_single_language_copy(d_loc, &vm_line), Ok(()));
            let cnt = format_count_badge(12, loc);
            assert_eq!(validate_single_language_copy(d_loc, &cnt), Ok(()));
        }

        let (ok_zh, kind_ok) = severity_badge_copy(AuditSeverity::Ok, UiLocale::ZhCn);
        assert_eq!(ok_zh, "正常");
        assert!(matches!(kind_ok, BadgeKind::Ok));
        let (err_en, kind_err) = severity_badge_copy(AuditSeverity::Error, UiLocale::EnUs);
        assert_eq!(err_en, "Error");
        assert!(matches!(kind_err, BadgeKind::Err));

        // Pure English diagnostic text in ZhCn falls back cleanly to pure-Chinese fallback.
        let sanitized = sanitize_audit_text(
            "Pipeline check failed with timeout",
            "检测到系统链路异常，请展开查看详情",
            "Pipeline check failed with timeout",
            UiLocale::ZhCn,
        );
        assert_eq!(sanitized, "检测到系统链路异常，请展开查看详情");

        let meta = ConfigSnapshotMeta {
            id: "manual-123".into(),
            label: "pre-edit".into(),
            created_at_ms: 1_700_000_000_000,
            file_count: 5,
            snapshot_dir: std::path::PathBuf::from("/tmp/snap"),
        };
        assert_eq!(localize_snapshot_title(&meta, 0, UiLocale::ZhCn), "配置恢复快照 #01");
        assert_eq!(localize_snapshot_title(&meta, 1, UiLocale::EnUs), "pre-edit");
    }
}
