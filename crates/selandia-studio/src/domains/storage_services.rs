//! Domain 7 — Storage, ZRAM, Boot/Kernel, Full Systemd Control Center & Logs (`StudioTab::StorageServices`):
//!
//! Organized into a 4-sub-tab workspace via `build_subtab_workspace` where every sub-tab owns
//! its own `gtk4::ScrolledWindow` (`register_card_in_subtab`) so `Ctrl+K` and cross-card jumps
//! switch tabs and scroll the exact active viewport:
//! - `"disks-zram"`: Disk partition mounts & NVMe thermals + `UDisks2` removable drive mount/eject
//!   (`storage-mounts`), visual ZRAM compression & `systemd-oomd`/`fstrim.timer` maintenance guards
//!   (`storage-zram-maint` in `storage_services/zram_maint.rs`), and symlink-safe Thumbnail/Trash
//!   Cleaner (`storage-cleaner`).
//! - `"boot-snap"`: Bootloader (`GRUB`/`systemd-boot`), installed Arch kernel inventory & default
//!   boot selector (`boot-kernels` in `storage_services/boot_kernels.rs`), plus Btrfs Snapper
//!   snapshot timeline with 1-click Polkit snapshot creation (`storage-snapper`).
//! - `"services"`: Full Systemd Control Center (`services-systemd`) + Boot Speed Profiler
//!   (`services-boot-profile`).
//! - `"logs"`: Live `journalctl` Structured Log Viewer (`services-journal`).
//!
//! - **Does NOT own**: kernel sysctl/THP tunables (`configs_audit.rs`), CPU/GPU silicon & USB/battery
//!   power (`performance_gaming.rs`), or any privileged write logic (delegated to `selandia-sys`).
//! - **Fault-isolation & safety boundaries**: Each card probes asynchronously via `coord.spawn_scoped`
//!   and degrades independently when optional tools (`zram-generator`, `snapper`, `systemd-analyze`)
//!   are absent; `build_storage_services_domain` preserves its public signature 100%.

mod boot_kernels;
mod zram_maint;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    BootBlameEntry, BootKernelStatus, BootPerformanceReport, JournalLogEntry, JournalLogFilter,
    SafeCacheTarget, SnapperSnapshotEntry, StorageOverview, SystemOpsError, SystemdServiceInfo,
    SystemdUnitAction, clean_user_cache, control_systemd_unit, create_snapper_snapshot_via_polkit,
    inspect_systemd_unit_definition, inspect_user_caches, is_protected_critical_system_unit,
    is_restart_fatal_system_unit, list_systemd_services, list_systemd_unit_enablement,
    lookup_unit_enablement, probe_boot_performance, probe_snapper_snapshots,
    probe_storage_overview, query_journalctl_logs, udisks2_mount_removable,
    udisks2_unmount_removable,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, SubtabSpec, build_domain_hero, build_section_card,
    build_subtab_workspace, clear_box_children, confirm_destructive, configure_ellipsize,
    make_pill_button, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{
    format_bytes_compact, localize_systemd_description, localize_systemd_unit_label,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
type LogJumpFn = Rc<dyn Fn(&str, bool)>;

fn create_subtab_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nyx-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    page_box.set_hexpand(true);
    page_box.set_margin_top(4);
    page_box.set_margin_bottom(26);
    page_box.set_margin_start(4);
    page_box.set_margin_end(4);
    scroller.set_child(Some(&page_box));
    (scroller, page_box)
}

pub fn build_storage_services_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    // Outer non-scrolling shell keeps `hero` + segmented sub-tab bar fixed above the active
    // sub-tab `ScrolledWindow` viewport while preserving the `-> gtk4::ScrolledWindow` signature.
    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_page = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_page.set_hexpand(true);
    outer_page.set_vexpand(true);
    outer_page.set_margin_top(16);
    outer_page.set_margin_start(16);
    outer_page.set_margin_end(16);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_page)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let (disks_scroller, disks_page) = create_subtab_scroller();
    let (boot_scroller, boot_page) = create_subtab_scroller();
    let (services_scroller, services_page) = create_subtab_scroller();
    let (logs_scroller, logs_page) = create_subtab_scroller();

    let loc = runtime.theme_state.borrow().locale;

    let mount_cnt = initial.storage_overview.mounts.len();
    let svc_cnt = initial.systemd_services.len();
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("{mount_cnt} 个分区 · {svc_cnt} 项服务"),
        UiLocale::EnUs => format!("{mount_cnt} Mounts · {svc_cnt} Units"),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "存储、引导、服务与日志", "STORAGE, BOOT, SERVICES & LOGS"),
        tr(loc, "存储与服务", "Storage & Services"),
        tr(
            loc,
            "监控磁盘空间、NVMe 温度、ZRAM 压缩、内核引导与系统快照，统一控制 systemd 服务、启动耗时及实时日志。",
            "Monitor disk usage, NVMe thermals, ZRAM compression, boot kernels, and snapshots; control systemd units, boot profile, and live logs.",
        ),
        &hero_badge_txt,
    );
    outer_page.append(&hero);

    // ========================================================================
    // Sub-tab 1 ("disks-zram"): Card 1 — Disk Mounts, NVMe Thermals & UDisks2
    // ========================================================================
    let (disk_card, disk_actions, disk_body) = build_section_card(
        tr(
            loc,
            "磁盘分区、NVMe 温度与移动存储",
            "Disk Partitions, NVMe Thermals & Removable Drives",
        ),
        Some(tr(
            loc,
            "实时监控各文件系统空间使用率与固态硬盘温度，安全挂载或弹出 UDisks2 外接设备。",
            "Track partition capacity and NVMe temperatures, and mount or eject removable USB/NVMe media via UDisks2.",
        )),
    );

    let thermals_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    disk_actions.append(&thermals_box);

    let refresh_storage_btn = gtk4::Button::with_label(tr(loc, "刷新磁盘", "Refresh"));
    refresh_storage_btn.add_css_class("nyx-pill-btn");
    set_pointer(&refresh_storage_btn);
    disk_actions.append(&refresh_storage_btn);

    let mounts_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let removable_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let storage_status = gtk4::Label::new(Some(tr(
        loc,
        "系统核心分区受写保护，仅移动设备支持卸载弹出。",
        "System partitions are protected; only removable media can be unmounted.",
    )));
    storage_status.add_css_class("nyx-caption");
    storage_status.set_halign(gtk4::Align::Start);

    disk_body.append(&mounts_box);
    disk_body.append(&removable_box);
    disk_body.append(&storage_status);
    disks_page.append(&disk_card);

    let refresh_storage_slot: RefreshSlot = Rc::new(RefCell::new(None));
    populate_storage_ui(
        &mounts_box,
        &thermals_box,
        &removable_box,
        &initial.storage_overview,
        runtime,
        &storage_status,
        coord,
        &refresh_storage_slot,
        loc,
    );

    let refresh_storage: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let m_box = mounts_box;
        let t_box = thermals_box;
        let r_box = removable_box;
        let st_lbl = storage_status;
        let h_badge = hero_badge;
        let slot_r = Rc::clone(&refresh_storage_slot);
        Rc::new(move || {
            let rt_c = rt.clone();
            let coord_done = coord_c.clone();
            let m_done = m_box.clone();
            let t_done = t_box.clone();
            let r_done = r_box.clone();
            let st_done = st_lbl.clone();
            let h_done = h_badge.clone();
            let slot_done = Rc::clone(&slot_r);
            coord_c.spawn_scoped(&rt, probe_storage_overview(), move |ov| {
                h_done.set_text(&match loc {
                    UiLocale::ZhCn => format!("{} 个挂载分区", ov.mounts.len()),
                    UiLocale::EnUs => format!("{} Active Mounts", ov.mounts.len()),
                });
                populate_storage_ui(
                    &m_done,
                    &t_done,
                    &r_done,
                    &ov,
                    &rt_c,
                    &st_done,
                    &coord_done,
                    &slot_done,
                    loc,
                );
            });
        })
    };
    *refresh_storage_slot.borrow_mut() = Some(Rc::clone(&refresh_storage));
    {
        let ref_fn = Rc::clone(&refresh_storage);
        refresh_storage_btn.connect_clicked(move |_| ref_fn());
    }

    // ========================================================================
    // Sub-tab 1 ("disks-zram"): Card 2 — ZRAM Memory Compression & Maintenance Guards
    // ========================================================================
    let zram_card = zram_maint::build_zram_maint_card(runtime, coord, loc);
    disks_page.append(&zram_card);

    // ========================================================================
    // Sub-tab 1 ("disks-zram"): Card 3 — Safe Thumbnail Cache & Trash Cleaner
    // ========================================================================
    let (clean_card, clean_actions, clean_body) = build_section_card(
        tr(loc, "缓存与回收站清理", "Cache & Trash Cleaner"),
        Some(tr(
            loc,
            "不跟随符号链接安全统计并释放用户缩略图缓存与回收站空间。",
            "Safely measure and reclaim space from user thumbnail cache and trash directories.",
        )),
    );

    let clean_status_badge = gtk4::Label::new(Some(tr(loc, "安全保护已启用", "Symlink-Safe")));
    clean_status_badge.add_css_class("nyx-badge");
    clean_status_badge.add_css_class("nyx-badge-ok");
    clean_actions.append(&clean_status_badge);

    let clean_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let ci = &initial.cache_inspection;
    let thumb_pane = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    thumb_pane.add_css_class("nyx-subcard");
    let thumb_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    thumb_col.set_hexpand(true);
    let thumb_title =
        gtk4::Label::new(Some(tr(loc, "缩略图缓存 (~/.cache/thumbnails)", "Thumbnail Cache")));
    thumb_title.add_css_class("nyx-nav-title");
    thumb_title.set_halign(gtk4::Align::Start);
    let thumb_sub = gtk4::Label::new(Some(&format_cache_stat(
        ci.thumbnails_bytes,
        ci.thumbnails_files,
        loc,
    )));
    thumb_sub.add_css_class("nyx-caption");
    thumb_sub.set_halign(gtk4::Align::Start);
    thumb_col.append(&thumb_title);
    thumb_col.append(&thumb_sub);

    let btn_clean_thumb = gtk4::Button::with_label(tr(loc, "清理缩略图", "Clean Cache"));
    btn_clean_thumb.add_css_class("nyx-pill-btn");
    set_pointer(&btn_clean_thumb);
    thumb_pane.append(&thumb_col);
    thumb_pane.append(&btn_clean_thumb);

    let trash_pane = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    trash_pane.add_css_class("nyx-subcard");
    let trash_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    trash_col.set_hexpand(true);
    let trash_title =
        gtk4::Label::new(Some(tr(loc, "用户回收站 (~/.local/share/Trash)", "Recycle Trash")));
    trash_title.add_css_class("nyx-nav-title");
    trash_title.set_halign(gtk4::Align::Start);
    let trash_sub = gtk4::Label::new(Some(&format_cache_stat(
        ci.trash_bytes,
        ci.trash_files,
        loc,
    )));
    trash_sub.add_css_class("nyx-caption");
    trash_sub.set_halign(gtk4::Align::Start);
    trash_col.append(&trash_title);
    trash_col.append(&trash_sub);

    let btn_clean_trash = gtk4::Button::with_label(tr(loc, "清空回收站", "Empty Trash"));
    btn_clean_trash.add_css_class("nyx-action-danger");
    set_pointer(&btn_clean_trash);
    trash_pane.append(&trash_col);
    trash_pane.append(&btn_clean_trash);

    clean_grid.attach(&thumb_pane, 0, 0, 1, 1);
    clean_grid.attach(&trash_pane, 1, 0, 1, 1);
    clean_body.append(&clean_grid);
    disks_page.append(&clean_card);

    if runtime.read_only_mode {
        btn_clean_thumb.set_sensitive(false);
        btn_clean_thumb.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        btn_clean_trash.set_sensitive(false);
        btn_clean_trash.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    {
        let rt = runtime.clone();
        let sub_lbl = thumb_sub;
        let badge = clean_status_badge.clone();
        let coord_c = coord.clone();
        btn_clean_thumb.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let sub_done = sub_lbl.clone();
            let badge_done = badge.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(|| {
                        let freed =
                            clean_user_cache(SafeCacheTarget::Thumbnails).map_err(|e| e.to_string())?;
                        let after = inspect_user_caches();
                        Ok::<_, String>((freed, after))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((freed, after)) => {
                            sub_done.set_text(&format_cache_stat(
                                after.thumbnails_bytes,
                                after.thumbnails_files,
                                loc,
                            ));
                            let freed_str = format_bytes_compact(freed);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已释放 {freed_str}"),
                                UiLocale::EnUs => format!("Freed {freed_str}"),
                            };
                            set_badge_state(&badge_done, BadgeKind::Ok, &msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "清理失败", "Clean Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("清理缩略图缓存失败：{err}"),
                                UiLocale::EnUs => format!("Failed cleaning thumbnails: {err}"),
                            });
                        }
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let sub_lbl = trash_sub;
        let badge = clean_status_badge;
        let coord_c = coord.clone();
        btn_clean_trash.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let rt_bg = rt.clone();
            let sub_done = sub_lbl.clone();
            let badge_done = badge.clone();
            let coord_done = coord_c.clone();
            let btn_confirm = btn.clone();
            confirm_destructive(
                Some(btn),
                tr(loc, "永久清空用户回收站？", "Empty User Trash Permanently?"),
                tr(
                    loc,
                    "回收站中的所有文件将被永久删除且无法恢复。",
                    "All files currently in user Trash will be permanently deleted and cannot be recovered.",
                ),
                tr(loc, "清空回收站", "Empty Trash"),
                move || {
                    btn_confirm.set_sensitive(false);
                    let btn_fin = btn_confirm.clone();
                    let sub_fin = sub_done.clone();
                    let badge_fin = badge_done.clone();
                    let coord_fin = coord_done.clone();
                    rt_bg.spawn_on_main(
                        async move {
                            tokio::task::spawn_blocking(|| {
                                let freed = clean_user_cache(SafeCacheTarget::Trash)
                                    .map_err(|e| e.to_string())?;
                                let after = inspect_user_caches();
                                Ok::<_, String>((freed, after))
                            })
                            .await
                            .map_err(|e| e.to_string())?
                        },
                        move |res| {
                            btn_fin.set_sensitive(true);
                            match res {
                                Ok((freed, after)) => {
                                    sub_fin.set_text(&format_cache_stat(
                                        after.trash_bytes,
                                        after.trash_files,
                                        loc,
                                    ));
                                    let freed_str = format_bytes_compact(freed);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("已释放 {freed_str}"),
                                        UiLocale::EnUs => format!("Freed {freed_str}"),
                                    };
                                    set_badge_state(&badge_fin, BadgeKind::Ok, &msg);
                                    coord_fin.toast(&msg);
                                }
                                Err(err) => {
                                    set_badge_state(
                                        &badge_fin,
                                        BadgeKind::Err,
                                        tr(loc, "清空失败", "Failed"),
                                    );
                                    badge_fin.set_tooltip_text(Some(&err));
                                    coord_fin.toast(&match loc {
                                        UiLocale::ZhCn => format!("清空回收站失败：{err}"),
                                        UiLocale::EnUs => format!("Failed emptying trash: {err}"),
                                    });
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // ========================================================================
    // Sub-tab 3 ("services"): Card 1 — Full Systemd Service & Unit Control Center
    // ========================================================================
    let (svc_card, svc_actions, svc_body) = build_section_card(
        tr(
            loc,
            "systemd 服务与自启控制中心",
            "Systemd Service & Unit Control Center",
        ),
        Some(tr(
            loc,
            "统一检索用户会话与系统级 systemd 服务：支持启停重启、开机自启切换、单元文件检视及一键跳转日志。",
            "Control user session and system-wide systemd units with Polkit elevation, boot enablement toggles, unit file inspection, and instant log jumping.",
        )),
    );

    let user_scope_flag = Rc::new(Cell::new(true));
    let btn_user_svcs = make_pill_button(tr(loc, "用户会话服务", "User Services"), true);
    let btn_sys_svcs = make_pill_button(tr(loc, "系统级服务", "System Services"), false);
    let svc_count_badge = gtk4::Label::new(Some(&format_unit_count_badge(
        initial.systemd_services.len(),
        loc,
    )));
    svc_count_badge.add_css_class("nyx-badge");
    svc_count_badge.add_css_class("nyx-tabular");
    let btn_svc_refresh = gtk4::Button::with_label(tr(loc, "刷新服务", "Refresh"));
    btn_svc_refresh.add_css_class("nyx-pill-btn");
    set_pointer(&btn_svc_refresh);

    svc_actions.append(&svc_count_badge);
    svc_actions.append(&btn_user_svcs);
    svc_actions.append(&btn_sys_svcs);
    svc_actions.append(&btn_svc_refresh);

    let svc_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索服务单元名称（例如 pipewire.service、xdg-desktop-portal.service）…",
            "Filter systemd unit names (e.g. pipewire.service, portal)...",
        ))
        .hexpand(true)
        .build();
    svc_body.append(&svc_search);

    let svc_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(220)
        .max_content_height(320)
        .hexpand(true)
        .build();
    svc_scroll.add_css_class("nyx-code-scroll");
    let svc_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    svc_list_box.set_margin_top(6);
    svc_list_box.set_margin_bottom(6);
    svc_list_box.set_margin_start(6);
    svc_list_box.set_margin_end(6);
    svc_scroll.set_child(Some(&svc_list_box));
    svc_body.append(&svc_scroll);
    services_page.append(&svc_card);

    // ========================================================================
    // Sub-tab 3 ("services"): Card 2 — Boot Speed & Startup Impact Profiler
    // ========================================================================
    let (boot_card, boot_actions, boot_body) = build_section_card(
        tr(loc, "启动耗时与服务影响分析", "Boot Speed & Startup Impact"),
        Some(tr(
            loc,
            "统计固件、引导器、内核与用户空间启动阶段耗时，快速定位拖慢开机的后台服务。",
            "Analyze firmware, bootloader, kernel, initrd, and userspace boot stages and rank the slowest startup units.",
        )),
    );

    let boot_total_badge = gtk4::Label::new(Some(tr(loc, "分析中…", "Profiling...")));
    boot_total_badge.add_css_class("nyx-badge");
    boot_total_badge.add_css_class("nyx-badge-accent");
    boot_total_badge.add_css_class("nyx-tabular");
    let btn_boot_refresh = gtk4::Button::with_label(tr(loc, "刷新分析", "Refresh"));
    btn_boot_refresh.add_css_class("nyx-pill-btn");
    set_pointer(&btn_boot_refresh);
    boot_actions.append(&boot_total_badge);
    boot_actions.append(&btn_boot_refresh);

    let boot_content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let boot_loading_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台采集系统启动耗时指标…",
        "Collecting boot timing metrics in the background...",
    )));
    boot_loading_lbl.add_css_class("nyx-caption");
    boot_loading_lbl.set_halign(gtk4::Align::Start);
    boot_content_box.append(&boot_loading_lbl);
    boot_body.append(&boot_content_box);
    services_page.append(&boot_card);

    // ========================================================================
    // Sub-tab 4 ("logs"): Card 1 — Live `journalctl` Structured Log Viewer
    // ========================================================================
    let (log_card, log_actions, log_body) = build_section_card(
        tr(loc, "journalctl 系统与会话日志", "Live journalctl Log Viewer"),
        Some(tr(
            loc,
            "按服务单元、严重级别与关键词实时筛选结构化系统日志。",
            "Filter live structured journalctl entries by unit name, severity priority, and keyword.",
        )),
    );

    let log_user_scope = Rc::new(Cell::new(true));
    let log_scope_btn = make_pill_button(tr(loc, "当前：会话日志", "Scope: Session"), true);
    log_scope_btn.set_tooltip_text(Some(tr(
        loc,
        "切换仅查看当前用户会话日志或全系统 journalctl 日志",
        "Toggle between user session logs and system-wide journalctl logs",
    )));
    log_actions.append(&log_scope_btn);

    let log_count_badge = gtk4::Label::new(Some(&match loc {
        UiLocale::ZhCn => format!("{} 条日志", initial.journal_logs.len()),
        UiLocale::EnUs => format!("{} Entries", initial.journal_logs.len()),
    }));
    log_count_badge.add_css_class("nyx-badge");
    log_count_badge.add_css_class("nyx-tabular");
    log_actions.append(&log_count_badge);

    let log_filter_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let log_unit_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "指定单元（可选，如 pipewire.service）",
            "Unit filter (optional, e.g. pipewire.service)",
        ))
        .build();

    let sev_labels = [
        tr(loc, "信息及以上", "Info & Above"),
        tr(loc, "警告及以上", "Warnings & Above"),
        tr(loc, "仅严重错误", "Errors Only"),
        tr(loc, "全部调试日志", "All Debug Logs"),
    ];
    let log_sev_dd = gtk4::DropDown::from_strings(&sev_labels);
    log_sev_dd.set_selected(0);
    log_sev_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "日志严重级别",
        "Log Severity Filter",
    ))]);
    log_sev_dd.set_tooltip_text(Some(tr(
        loc,
        "按日志严重级别筛选系统日志",
        "Filter journal logs by severity level",
    )));
    set_pointer(&log_sev_dd);

    let log_kw_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "输入日志关键词过滤…",
            "Filter log messages by keyword...",
        ))
        .hexpand(true)
        .build();

    let log_query_btn = gtk4::Button::with_label(tr(loc, "查询日志", "Query Logs"));
    log_query_btn.add_css_class("nyx-action-primary");
    set_pointer(&log_query_btn);

    log_filter_row.append(&log_unit_entry);
    log_filter_row.append(&log_sev_dd);
    log_filter_row.append(&log_kw_entry);
    log_filter_row.append(&log_query_btn);
    log_body.append(&log_filter_row);

    let log_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(220)
        .hexpand(true)
        .build();
    log_scroll.add_css_class("nyx-code-scroll");

    let log_view = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    log_view.add_css_class("nyx-code-editor");
    log_view.add_css_class("nyx-user-content");
    log_view
        .buffer()
        .set_text(&format_journal_entries(&initial.journal_logs, loc));
    log_scroll.set_child(Some(&log_view));
    log_body.append(&log_scroll);

    logs_page.append(&log_card);

    // ========================================================================
    // Sub-tab 2 ("boot-snap"): Card 2 — Btrfs Snapper Overview + 1-Click Create
    // (Built before Card 1 so `boot-kernels` probe updates Snapper create bar)
    // ========================================================================
    let (snap_card, snap_actions, snap_body) = build_section_card(
        tr(loc, "Btrfs 系统快照与一键创建", "Btrfs Snapper Snapshots"),
        Some(tr(
            loc,
            "检索最近的系统与主目录 Btrfs 快照记录，并在变更前一键创建带描述的新快照恢复点。",
            "Browse recent Snapper Btrfs restore points across root and home subvolumes and create snapshots with one click.",
        )),
    );

    let snap_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    snap_badge.add_css_class("nyx-badge");
    snap_badge.add_css_class("nyx-tabular");
    let btn_snap_refresh = gtk4::Button::with_label(tr(loc, "刷新快照", "Refresh"));
    btn_snap_refresh.add_css_class("nyx-pill-btn");
    set_pointer(&btn_snap_refresh);
    snap_actions.append(&snap_badge);
    snap_actions.append(&btn_snap_refresh);

    // 1-Click Create Snapshot bar
    let snap_create_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    snap_create_pane.add_css_class("nyx-subcard");
    let snap_create_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    snap_create_row.set_hexpand(true);

    let snap_cfg_dd = gtk4::DropDown::from_strings(&["root"]);
    snap_cfg_dd.add_css_class("nyx-user-content");
    snap_cfg_dd.set_visible(false);
    set_pointer(&snap_cfg_dd);
    snap_cfg_dd.set_tooltip_text(Some(tr(
        loc,
        "选择要创建快照的 Snapper 子卷配置",
        "Select the Snapper subvolume configuration",
    )));

    let snap_desc_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入本次快照说明（留空则使用默认说明）",
            "Snapshot description (optional)",
        ))
        .hexpand(true)
        .sensitive(false)
        .build();

    let btn_snap_create =
        gtk4::Button::with_label(tr(loc, "立即创建系统快照", "Create Snapshot Now"));
    btn_snap_create.add_css_class("nyx-action-primary");
    btn_snap_create.set_sensitive(false);
    set_pointer(&btn_snap_create);

    let snap_create_status = gtk4::Label::new(Some(tr(
        loc,
        "正在检测 Snapper 配置可用性…",
        "Checking Snapper configuration availability...",
    )));
    snap_create_status.add_css_class("nyx-caption");
    snap_create_status.set_halign(gtk4::Align::Start);
    snap_create_status.set_xalign(0.0);
    snap_create_status.set_wrap(true);

    snap_create_row.append(&snap_cfg_dd);
    snap_create_row.append(&snap_desc_entry);
    snap_create_row.append(&btn_snap_create);
    snap_create_pane.append(&snap_create_row);
    snap_create_pane.append(&snap_create_status);
    snap_body.append(&snap_create_pane);

    let snap_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let snap_init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取 Btrfs 快照时间线…",
        "Probing Btrfs snapshot timeline in the background...",
    )));
    snap_init_lbl.add_css_class("nyx-caption");
    snap_init_lbl.set_halign(gtk4::Align::Start);
    snap_list_box.append(&snap_init_lbl);
    snap_body.append(&snap_list_box);

    let snapper_configs_state: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let on_boot_status_for_snapper: Rc<dyn Fn(&BootKernelStatus)> = {
        let cfgs_ref = Rc::clone(&snapper_configs_state);
        let dd_w = snap_cfg_dd.clone();
        let entry_w = snap_desc_entry.clone();
        let btn_w = btn_snap_create.clone();
        let st_w = snap_create_status.clone();
        let ro = runtime.read_only_mode;

        Rc::new(move |boot: &BootKernelStatus| {
            *cfgs_ref.borrow_mut() = boot.snapper_configs.clone();
            if boot.snapper_configs.is_empty() {
                dd_w.set_visible(false);
                entry_w.set_sensitive(false);
                btn_w.set_sensitive(false);
                let tip = tr(
                    loc,
                    "未检测到可用的 Snapper 配置，已安全禁用快照创建。",
                    "Snapper is not configured on this system; snapshot creation is disabled.",
                );
                btn_w.set_tooltip_text(Some(tip));
                st_w.set_text(tip);
            } else {
                let items: Vec<&str> = boot.snapper_configs.iter().map(String::as_str).collect();
                let model = gtk4::StringList::new(&items);
                dd_w.set_model(Some(&model));
                dd_w.set_selected(0);
                dd_w.set_visible(boot.snapper_configs.len() > 1);
                if ro {
                    entry_w.set_sensitive(false);
                    btn_w.set_sensitive(false);
                    btn_w.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    st_w.set_text(tr(loc, "只读预览模式", "Read-only preview"));
                } else {
                    entry_w.set_sensitive(true);
                    btn_w.set_sensitive(true);
                    btn_w.set_tooltip_text(Some(tr(
                        loc,
                        "通过 Polkit 鉴权立即创建一份新的 Snapper 系统快照",
                        "Create a new Snapper snapshot via Polkit authentication",
                    )));
                    st_w.set_text(tr(
                        loc,
                        "创建快照将弹出 Polkit 管理员鉴权窗口，完成后自动刷新下方快照列表。",
                        "Creating a snapshot requests Polkit authentication and refreshes the timeline below.",
                    ));
                }
            }
        })
    };

    // ========================================================================
    // Sub-tab 2 ("boot-snap"): Card 1 — Bootloader & Installed Kernels
    // ========================================================================
    let (boot_kernels_card, _) =
        boot_kernels::build_boot_kernels_card(runtime, coord, loc, on_boot_status_for_snapper);
    boot_page.append(&boot_kernels_card);
    boot_page.append(&snap_card);

    // Build 4-Sub-Tab Workspace and register every card with its sub-tab viewport
    let subtabs: [SubtabSpec<'_>; 4] = [
        (
            "disks-zram",
            tr(loc, "磁盘与内存优化", "Disks & ZRAM"),
            "drive-harddisk-symbolic",
            disks_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            "boot-snap",
            tr(loc, "内核引导与快照", "Boot & Snapshots"),
            "system-reboot-symbolic",
            boot_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            "services",
            tr(loc, "系统服务与启动", "Services & Boot"),
            "system-run-symbolic",
            services_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            "logs",
            tr(loc, "实时系统日志", "System Logs"),
            "text-x-generic-symbolic",
            logs_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let pane = build_subtab_workspace(&subtabs);
    outer_page.append(&pane.container);

    coord.register_card_in_subtab(
        "storage-mounts",
        &pane.switch_to,
        "disks-zram",
        &disks_scroller,
        &disk_card,
    );
    coord.register_card_in_subtab(
        "storage-zram-maint",
        &pane.switch_to,
        "disks-zram",
        &disks_scroller,
        &zram_card,
    );
    coord.register_card_in_subtab(
        "storage-cleaner",
        &pane.switch_to,
        "disks-zram",
        &disks_scroller,
        &clean_card,
    );
    coord.register_card_in_subtab(
        "boot-kernels",
        &pane.switch_to,
        "boot-snap",
        &boot_scroller,
        &boot_kernels_card,
    );
    coord.register_card_in_subtab(
        "storage-snapper",
        &pane.switch_to,
        "boot-snap",
        &boot_scroller,
        &snap_card,
    );
    coord.register_card_in_subtab(
        "services-systemd",
        &pane.switch_to,
        "services",
        &services_scroller,
        &svc_card,
    );
    coord.register_card_in_subtab(
        "services-boot-profile",
        &pane.switch_to,
        "services",
        &services_scroller,
        &boot_card,
    );
    coord.register_card_in_subtab(
        "services-journal",
        &pane.switch_to,
        "logs",
        &logs_scroller,
        &log_card,
    );

    // ========================================================================
    // Shared Journal Query & Cross-Card Log Jump Hook
    // ========================================================================
    let run_log_query: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let scope_ref = Rc::clone(&log_user_scope);
        let unit_w = log_unit_entry.clone();
        let sev_w = log_sev_dd.clone();
        let kw_w = log_kw_entry.clone();
        let buf = log_view.buffer();
        let badge = log_count_badge;

        Rc::new(move || {
            let raw_unit = unit_w.text().trim().to_string();
            let max_priority = match sev_w.selected() {
                1 => Some(4),
                2 => Some(3),
                3 => Some(7),
                _ => Some(6),
            };
            let filter = JournalLogFilter {
                user_scope: scope_ref.get(),
                unit: if raw_unit.is_empty() {
                    None
                } else {
                    Some(raw_unit)
                },
                max_priority,
                keyword: kw_w.text().to_string(),
                limit: 120,
            };
            let buf_done = buf.clone();
            let badge_done = badge.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { query_journalctl_logs(&filter).await.unwrap_or_default() },
                move |entries| {
                    badge_done.set_text(&match loc {
                        UiLocale::ZhCn => format!("{} 条日志", entries.len()),
                        UiLocale::EnUs => format!("{} Entries", entries.len()),
                    });
                    buf_done.set_text(&format_journal_entries(&entries, loc));
                },
            );
        })
    };

    {
        let scope_ref = Rc::clone(&log_user_scope);
        let rq = Rc::clone(&run_log_query);
        log_scope_btn.connect_clicked(move |btn| {
            let next_user = !scope_ref.get();
            scope_ref.set(next_user);
            set_pill_active(btn, next_user);
            btn.set_label(if next_user {
                tr(loc, "当前：会话日志", "Scope: Session")
            } else {
                tr(loc, "当前：系统日志", "Scope: System")
            });
            rq();
        });
    }
    {
        let q = Rc::clone(&run_log_query);
        log_query_btn.connect_clicked(move |_| q());
    }
    {
        let q = Rc::clone(&run_log_query);
        log_unit_entry.connect_activate(move |_| q());
    }
    {
        let q = Rc::clone(&run_log_query);
        log_sev_dd.connect_selected_notify(move |_| q());
    }
    {
        let q = Rc::clone(&run_log_query);
        log_kw_entry.connect_activate(move |_| q());
    }

    let jump_to_unit_logs: LogJumpFn = {
        let scope_ref = Rc::clone(&log_user_scope);
        let scope_btn = log_scope_btn;
        let unit_w = log_unit_entry;
        let rq = Rc::clone(&run_log_query);
        let coord_c = coord.clone();
        Rc::new(move |unit: &str, user_scope: bool| {
            scope_ref.set(user_scope);
            set_pill_active(&scope_btn, user_scope);
            scope_btn.set_label(if user_scope {
                tr(loc, "当前：会话日志", "Scope: Session")
            } else {
                tr(loc, "当前：系统日志", "Scope: System")
            });
            unit_w.set_text(unit);
            rq();
            coord_c.scroll_and_flash_card("services-journal");
        })
    };

    // ========================================================================
    // Card 3 Wiring: Services + Enablement States + Initial Async Load
    // ========================================================================
    let cached_services: Rc<RefCell<Vec<SystemdServiceInfo>>> =
        Rc::new(RefCell::new(initial.systemd_services.clone()));
    let user_enablement: Rc<RefCell<HashMap<String, String>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let sys_enablement: Rc<RefCell<HashMap<String, String>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let user_enablement_loaded = Rc::new(Cell::new(false));
    let sys_enablement_loaded = Rc::new(Cell::new(false));
    let svc_reload_slot: RefreshSlot = Rc::new(RefCell::new(None));

    populate_systemd_rows(
        &svc_list_box,
        &cached_services.borrow(),
        &user_enablement.borrow(),
        user_enablement_loaded.get(),
        runtime,
        coord,
        &svc_reload_slot,
        &jump_to_unit_logs,
        loc,
    );

    let svc_search_seq = Rc::new(Cell::new(0_u64));
    let reload_services: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let scope_ref = Rc::clone(&user_scope_flag);
        let search_w = svc_search.clone();
        let list_w = svc_list_box.clone();
        let count_lbl = svc_count_badge.clone();
        let seq_ref = Rc::clone(&svc_search_seq);
        let slot_r = Rc::clone(&svc_reload_slot);
        let cached_r = Rc::clone(&cached_services);
        let u_en_r = Rc::clone(&user_enablement);
        let s_en_r = Rc::clone(&sys_enablement);
        let u_loaded_r = Rc::clone(&user_enablement_loaded);
        let s_loaded_r = Rc::clone(&sys_enablement_loaded);
        let jump_r = Rc::clone(&jump_to_unit_logs);

        Rc::new(move || {
            let user_scope = scope_ref.get();
            let kw = search_w.text().to_string();
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let list_done = list_w.clone();
            let count_done = count_lbl.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot_r);
            let cached_done = Rc::clone(&cached_r);
            let u_en_done = Rc::clone(&u_en_r);
            let s_en_done = Rc::clone(&s_en_r);
            let u_loaded_done = Rc::clone(&u_loaded_r);
            let s_loaded_done = Rc::clone(&s_loaded_r);
            let jump_done = Rc::clone(&jump_r);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let filt = if kw.trim().is_empty() {
                        None
                    } else {
                        Some(kw.as_str())
                    };
                    let (svcs_res, enable_map) = tokio::join!(
                        list_systemd_services(user_scope, filt),
                        list_systemd_unit_enablement(user_scope),
                    );
                    (svcs_res.unwrap_or_default(), enable_map)
                },
                move |(units, enable_map)| {
                    if seq_check.get() != seq {
                        return;
                    }
                    *cached_done.borrow_mut() = units.clone();
                    if user_scope {
                        *u_en_done.borrow_mut() = enable_map;
                        u_loaded_done.set(true);
                    } else {
                        *s_en_done.borrow_mut() = enable_map;
                        s_loaded_done.set(true);
                    }
                    count_done.set_text(&format_unit_count_badge(units.len(), loc));
                    let map_ref = if user_scope {
                        u_en_done.borrow()
                    } else {
                        s_en_done.borrow()
                    };
                    populate_systemd_rows(
                        &list_done,
                        &units,
                        &map_ref,
                        true,
                        &rt_done,
                        &coord_done,
                        &slot_done,
                        &jump_done,
                        loc,
                    );
                },
            );
        })
    };
    *svc_reload_slot.borrow_mut() = Some(Rc::clone(&reload_services));

    // Non-blocking initial load for enablement states (and units if fast-init left them empty)
    {
        let rt_init = runtime.clone();
        let coord_init = coord.clone();
        let scope_init = Rc::clone(&user_scope_flag);
        let list_init = svc_list_box;
        let count_init = svc_count_badge;
        let cached_init = Rc::clone(&cached_services);
        let u_en_init = Rc::clone(&user_enablement);
        let u_loaded_init = Rc::clone(&user_enablement_loaded);
        let slot_init = Rc::clone(&svc_reload_slot);
        let jump_init = Rc::clone(&jump_to_unit_logs);
        let need_units = initial.systemd_services.is_empty();

        coord.spawn_scoped(
            runtime,
            async move {
                let svcs_opt = if need_units {
                    Some(list_systemd_services(true, None).await.unwrap_or_default())
                } else {
                    None
                };
                let enable_map = list_systemd_unit_enablement(true).await;
                (svcs_opt, enable_map)
            },
            move |(svcs_opt, enable_map)| {
                *u_en_init.borrow_mut() = enable_map;
                u_loaded_init.set(true);
                if let Some(svcs) = svcs_opt {
                    *cached_init.borrow_mut() = svcs;
                }
                if scope_init.get() {
                    let units = cached_init.borrow();
                    count_init.set_text(&format_unit_count_badge(units.len(), loc));
                    populate_systemd_rows(
                        &list_init,
                        &units,
                        &u_en_init.borrow(),
                        true,
                        &rt_init,
                        &coord_init,
                        &slot_init,
                        &jump_init,
                        loc,
                    );
                }
            },
        );
    }

    {
        let scope_ref = Rc::clone(&user_scope_flag);
        let b_u = btn_user_svcs.clone();
        let b_s = btn_sys_svcs.clone();
        let rel = Rc::clone(&reload_services);
        btn_user_svcs.connect_clicked(move |_| {
            scope_ref.set(true);
            set_pill_active(&b_u, true);
            set_pill_active(&b_s, false);
            rel();
        });
    }
    {
        let scope_ref = Rc::clone(&user_scope_flag);
        let b_u = btn_user_svcs;
        let b_s = btn_sys_svcs.clone();
        let rel = Rc::clone(&reload_services);
        btn_sys_svcs.connect_clicked(move |_| {
            scope_ref.set(false);
            set_pill_active(&b_u, false);
            set_pill_active(&b_s, true);
            rel();
        });
    }
    {
        let rel = Rc::clone(&reload_services);
        btn_svc_refresh.connect_clicked(move |_| rel());
    }
    {
        let rel = Rc::clone(&reload_services);
        let seq_ref = Rc::clone(&svc_search_seq);
        svc_search.connect_search_changed(move |_| {
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let rel_c = Rc::clone(&rel);
            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                if seq_check.get() == seq {
                    rel_c();
                }
            });
        });
    }

    // ========================================================================
    // Card 4 Wiring: Non-blocking Boot Speed Profiler
    // ========================================================================
    let refresh_boot_profile: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let box_w = boot_content_box;
        let badge_w = boot_total_badge;
        let jump_w = Rc::clone(&jump_to_unit_logs);
        Rc::new(move || {
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let box_done = box_w.clone();
            let badge_done = badge_w.clone();
            let jump_done = Rc::clone(&jump_w);
            coord_c.spawn_scoped(&rt, probe_boot_performance(64), move |report| {
                populate_boot_profile_ui(
                    &box_done,
                    &badge_done,
                    &report,
                    &rt_done,
                    &coord_done,
                    &jump_done,
                    loc,
                );
            });
        })
    };
    refresh_boot_profile();
    {
        let ref_boot = Rc::clone(&refresh_boot_profile);
        btn_boot_refresh.connect_clicked(move |_| ref_boot());
    }

    // ========================================================================
    // Card 6 Wiring: Non-blocking Btrfs Snapshot Overview + 1-Click Create
    // ========================================================================
    let refresh_snapper: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let list_w = snap_list_box;
        let badge_w = snap_badge;
        Rc::new(move || {
            let list_done = list_w.clone();
            let badge_done = badge_w.clone();
            coord_c.spawn_scoped(&rt, probe_snapper_snapshots(12), move |snaps| {
                populate_snapper_ui(&list_done, &badge_done, &snaps, loc);
            });
        })
    };
    refresh_snapper();
    {
        let ref_snap = Rc::clone(&refresh_snapper);
        btn_snap_refresh.connect_clicked(move |_| ref_snap());
    }
    {
        let btn_act = btn_snap_create.clone();
        snap_desc_entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let cfgs_ref = Rc::clone(&snapper_configs_state);
        let dd_w = snap_cfg_dd;
        let entry_w = snap_desc_entry;
        let st_w = snap_create_status;
        let ref_snap = Rc::clone(&refresh_snapper);

        btn_snap_create.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let cfg_name = {
                let cfgs = cfgs_ref.borrow();
                if cfgs.is_empty() {
                    return;
                }
                let sel_idx = dd_w.selected() as usize;
                cfgs.get(sel_idx)
                    .or_else(|| cfgs.first())
                    .cloned()
                    .unwrap_or_else(|| "root".to_string())
            };
            let raw_desc = entry_w.text().trim().to_string();
            let desc = if raw_desc.is_empty() {
                "Selandia Studio Snapshot".to_string()
            } else {
                raw_desc
            };

            btn.set_sensitive(false);
            entry_w.set_sensitive(false);
            st_w.remove_css_class("error");
            st_w.set_text(tr(
                loc,
                "正在请求 Polkit 鉴权并创建系统快照…",
                "Requesting Polkit authentication to create snapshot...",
            ));

            let btn_done = btn.clone();
            let entry_done = entry_w.clone();
            let st_done = st_w.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let ref_done = Rc::clone(&ref_snap);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        create_snapper_snapshot_via_polkit(&cfg_name, &desc).map_err(|e| {
                            (
                                matches!(e, SystemOpsError::PermissionDenied(_)),
                                e.to_string(),
                            )
                        })
                    })
                    .await
                    .unwrap_or_else(|e| Err((false, e.to_string())))
                },
                move |res| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    entry_done.set_sensitive(!rt_done.read_only_mode);
                    match res {
                        Ok(num) => {
                            st_done.remove_css_class("error");
                            entry_done.set_text("");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已成功创建 Snapper 快照 #{num}"),
                                UiLocale::EnUs => format!("Created Snapper snapshot #{num}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                            ref_done();
                        }
                        Err((true, _)) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，未创建系统快照。",
                                "Polkit authorization cancelled; no snapshot created.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("创建系统快照失败：{err}"),
                                UiLocale::EnUs => format!("Failed creating snapshot: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    outer_scroller
}

fn format_unit_count_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 项服务"),
        UiLocale::EnUs => format!("{count} Units"),
    }
}

fn format_cache_stat(bytes: u64, files: usize, locale: UiLocale) -> String {
    let sz = format_bytes_compact(bytes);
    match locale {
        UiLocale::ZhCn => format!("当前占用：{sz}（共 {files} 个文件）"),
        UiLocale::EnUs => format!("Size: {sz} ({files} files)"),
    }
}

fn format_duration_compact(ms: u64, locale: UiLocale) -> String {
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        return format!("{:.2}s", ms as f64 / 1000.0);
    }
    let mins = ms / 60_000;
    let rem_s = (ms % 60_000) as f64 / 1000.0;
    match locale {
        UiLocale::ZhCn => format!("{mins}m {rem_s:.1}s"),
        UiLocale::EnUs => format!("{mins}m {rem_s:.1}s"),
    }
}

fn format_boot_total_badge(total_ms: Option<u64>, locale: UiLocale) -> String {
    match (total_ms, locale) {
        (Some(ms), UiLocale::ZhCn) => format!("总计 {}", format_duration_compact(ms, locale)),
        (Some(ms), UiLocale::EnUs) => format!("Total {}", format_duration_compact(ms, locale)),
        (None, UiLocale::ZhCn) => "分析完成".to_string(),
        (None, UiLocale::EnUs) => "Ready".to_string(),
    }
}

fn enablement_badge_spec(
    state: Option<&str>,
    enablement_loaded: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str, bool, Option<&'static str>) {
    match state {
        Some("enabled" | "enabled-runtime") => (
            BadgeKind::Accent,
            tr(locale, "开机自启", "Enabled"),
            true,
            None,
        ),
        Some("disabled") => (
            BadgeKind::Neutral,
            tr(locale, "已禁用", "Disabled"),
            false,
            None,
        ),
        Some("masked" | "masked-runtime") => (
            BadgeKind::Err,
            tr(locale, "已屏蔽", "Masked"),
            false,
            Some(tr(
                locale,
                "该单元已被屏蔽，暂不支持直接切换开机自启。",
                "This unit is masked and cannot be toggled directly.",
            )),
        ),
        Some("static" | "indirect" | "generated" | "transient" | "alias") => (
            BadgeKind::Neutral,
            tr(locale, "静态", "Static"),
            false,
            Some(tr(
                locale,
                "静态或动态生成单元由系统依赖按需拉起，无需手动设置开机自启。",
                "Static or generated units are activated by dependencies and cannot be toggled.",
            )),
        ),
        Some(_) => (
            BadgeKind::Neutral,
            tr(locale, "其他", "Other"),
            false,
            Some(tr(
                locale,
                "该单元当前处于特殊安装状态，不支持在此切换开机自启。",
                "This unit has a special install state and cannot be toggled here.",
            )),
        ),
        None if enablement_loaded => (
            BadgeKind::Neutral,
            tr(locale, "静态", "Static"),
            false,
            Some(tr(
                locale,
                "动态或临时运行单元无独立启用配置。",
                "Transient or dynamic units have no standalone enablement file.",
            )),
        ),
        None => (
            BadgeKind::Neutral,
            tr(locale, "检测中", "Checking"),
            false,
            Some(tr(
                locale,
                "正在读取服务开机自启状态…",
                "Loading unit boot enablement state...",
            )),
        ),
    }
}

fn build_unit_inspector_button(
    unit: &str,
    user_scope: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    button_label: &str,
    locale: UiLocale,
) -> gtk4::MenuButton {
    let mb = gtk4::MenuButton::builder().label(button_label).build();
    mb.add_css_class("nyx-cpu-menu");
    mb.set_tooltip_text(Some(tr(
        locale,
        "查看该单元的完整配置定义与覆写片段",
        "Inspect merged unit file definition and drop-in overrides",
    )));
    set_pointer(&mb);

    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(10);
    root.set_margin_bottom(10);
    root.set_margin_start(10);
    root.set_margin_end(10);
    root.set_size_request(520, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let u_lbl = gtk4::Label::new(Some(unit));
    u_lbl.add_css_class("nyx-nav-title");
    u_lbl.add_css_class("nyx-user-content");
    u_lbl.set_halign(gtk4::Align::Start);
    u_lbl.set_hexpand(true);
    configure_ellipsize(&u_lbl, 44);

    let scope_badge = gtk4::Label::new(Some(if user_scope {
        tr(locale, "用户会话", "User Scope")
    } else {
        tr(locale, "系统级", "System Scope")
    }));
    scope_badge.add_css_class("nyx-badge");
    scope_badge.add_css_class("nyx-badge-accent");
    head.append(&u_lbl);
    head.append(&scope_badge);
    root.append(&head);

    let code_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_width(500)
        .min_content_height(240)
        .max_content_height(380)
        .build();
    code_scroll.add_css_class("nyx-code-scroll");

    let tv = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    tv.add_css_class("nyx-code-editor");
    tv.add_css_class("nyx-user-content");
    tv.buffer().set_text(tr(
        locale,
        "正在读取单元定义文件…",
        "Loading unit definition...",
    ));
    code_scroll.set_child(Some(&tv));
    root.append(&code_scroll);
    popover.set_child(Some(&root));
    mb.set_popover(Some(&popover));

    let unit_owned = unit.to_string();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    let tv_c = tv;
    popover.connect_visible_notify(move |pop| {
        if !pop.is_visible() {
            return;
        }
        let buf = tv_c.buffer();
        buf.set_text(tr(
            locale,
            "正在读取单元定义文件…",
            "Loading unit definition...",
        ));
        let u = unit_owned.clone();
        let buf_done = buf.clone();
        coord_c.spawn_scoped(
            &rt_c,
            async move {
                inspect_systemd_unit_definition(&u, user_scope)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| match res {
                Ok(content) if !content.trim().is_empty() => buf_done.set_text(&content),
                Ok(_) => buf_done.set_text(tr(
                    locale,
                    "未找到该单元的配置文件内容。",
                    "No unit definition content found.",
                )),
                Err(err) => buf_done.set_text(&match locale {
                    UiLocale::ZhCn => format!("无法读取单元定义：{err}"),
                    UiLocale::EnUs => format!("Failed reading unit definition: {err}"),
                }),
            },
        );
    });

    mb
}

#[allow(clippy::too_many_arguments)]
fn populate_storage_ui(
    mounts_box: &gtk4::Box,
    thermals_box: &gtk4::Box,
    removable_box: &gtk4::Box,
    ov: &StorageOverview,
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    storage_refresh_slot: &RefreshSlot,
    locale: UiLocale,
) {
    clear_box_children(mounts_box);
    clear_box_children(thermals_box);
    clear_box_children(removable_box);

    for sensor in ov.nvme_thermals.iter().take(4) {
        let pill = gtk4::Label::new(Some(&format!("NVMe {:.0}°C", sensor.temp_c)));
        pill.add_css_class("nyx-badge");
        pill.add_css_class("nyx-tabular");
        thermals_box.append(&pill);
    }

    if ov.mounts.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "暂无已挂载的本地文件系统分区（可点击右上角刷新重试）。",
            "No active local filesystem mount points detected (click Refresh to retry).",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_wrap(true);
        mounts_box.append(&empty);
    } else {
        for d in &ov.mounts {
            let d_row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            d_row.add_css_class("nyx-subcard");
            let d_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let mp_str = d.mount_point.display().to_string();
            let m_lbl = gtk4::Label::new(Some(&mp_str));
            m_lbl.add_css_class("nyx-nav-title");
            m_lbl.set_halign(gtk4::Align::Start);
            m_lbl.set_hexpand(true);

            let v_lbl = gtk4::Label::new(Some(&format!(
                "{} / {} ({:.0}%)",
                format_bytes_compact(d.used_bytes),
                format_bytes_compact(d.total_bytes),
                d.usage_percent
            )));
            v_lbl.add_css_class("nyx-metric-sm");
            d_hdr.append(&m_lbl);
            d_hdr.append(&v_lbl);

            let pb = gtk4::ProgressBar::new();
            pb.add_css_class("nyx-meter");
            if d.usage_percent >= 96.0 {
                pb.add_css_class("err");
            } else if d.usage_percent >= 90.0 {
                pb.add_css_class("warn");
            }
            pb.set_fraction(f64::from(d.usage_percent / 100.0).clamp(0.0, 1.0));
            d_row.append(&d_hdr);
            d_row.append(&pb);
            mounts_box.append(&d_row);
        }
    }

    if ov.removable_drives.is_empty() {
        let rem_empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        rem_empty.add_css_class("nyx-subcard");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前未插入可移动 USB 或外置存储设备（插入后支持 UDisks2 一键挂载与安全弹出）。",
            "No removable USB or external drives detected (UDisks2 mount and eject appear automatically when connected).",
        )));
        lbl.add_css_class("nyx-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        rem_empty.append(&lbl);
        removable_box.append(&rem_empty);
    } else {
        for rem in &ov.removable_drives {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.add_css_class("nyx-subcard");

            let dev_lbl = gtk4::Label::new(Some(&rem.block_device));
            dev_lbl.add_css_class("nyx-nav-title");
            dev_lbl.set_halign(gtk4::Align::Start);
            dev_lbl.set_hexpand(true);

            let sz_badge = gtk4::Label::new(Some(&format_bytes_compact(rem.size_bytes)));
            sz_badge.add_css_class("nyx-badge");

            let is_mounted = rem.mountpoint.is_some();
            let act_btn = gtk4::Button::with_label(if is_mounted {
                tr(locale, "安全弹出", "Eject")
            } else {
                tr(locale, "挂载设备", "Mount")
            });
            act_btn.add_css_class("nyx-pill-btn");
            if rt.read_only_mode {
                act_btn.set_sensitive(false);
                act_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else {
                act_btn.set_tooltip_text(Some(if is_mounted {
                    tr(
                        locale,
                        "安全卸载并弹出此可移动存储设备",
                        "Safely unmount and eject this removable drive",
                    )
                } else {
                    tr(
                        locale,
                        "挂载此可移动存储设备以供文件访问",
                        "Mount this removable drive for file access",
                    )
                }));
            }
            set_pointer(&act_btn);

            let dev_path = rem.block_device.clone();
            let rt_c = rt.clone();
            let st_c = status_lbl.clone();
            let coord_c = coord.clone();
            let slot_c = Rc::clone(storage_refresh_slot);
            act_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let dev = dev_path.clone();
                let st_done = st_c.clone();
                let coord_done = coord_c.clone();
                let slot_done = Rc::clone(&slot_c);
                rt_c.spawn_on_main(
                    async move {
                        if is_mounted {
                            udisks2_unmount_removable(&dev)
                                .await
                                .map(|()| None)
                                .map_err(|e| e.to_string())
                        } else {
                            udisks2_mount_removable(&dev)
                                .await
                                .map(Some)
                                .map_err(|e| e.to_string())
                        }
                    },
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(Some(mp)) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("已挂载到 {mp}"),
                                    UiLocale::EnUs => format!("Mounted at {mp}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                                if let Some(ref f) = *slot_done.borrow() {
                                    f();
                                }
                            }
                            Ok(None) => {
                                let msg = tr(
                                    locale,
                                    "已安全卸载移动设备。",
                                    "Device ejected safely.",
                                );
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                                if let Some(ref f) = *slot_done.borrow() {
                                    f();
                                }
                            }
                            Err(err) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("移动设备操作失败：{err}"),
                                    UiLocale::EnUs => format!("Removable drive action failed: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });

            row.append(&dev_lbl);
            row.append(&sz_badge);
            row.append(&act_btn);
            removable_box.append(&row);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_systemd_rows(
    container: &gtk4::Box,
    services: &[SystemdServiceInfo],
    enablement_map: &HashMap<String, String>,
    enablement_loaded: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    reload_slot: &RefreshSlot,
    jump_to_logs: &LogJumpFn,
    locale: UiLocale,
) {
    clear_box_children(container);
    if services.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未找到匹配的 systemd 服务单元。",
            "No matching systemd units found.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for svc in services.iter().take(28) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nyx-subcard");

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let hdr_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let unit_disp = localize_systemd_unit_label(&svc.unit, locale);
        let u_lbl = gtk4::Label::new(Some(&unit_disp));
        u_lbl.add_css_class("nyx-nav-title");
        u_lbl.add_css_class("nyx-user-content");
        u_lbl.set_halign(gtk4::Align::Start);
        u_lbl.set_tooltip_text(Some(&svc.unit));
        configure_ellipsize(&u_lbl, 28);
        hdr_line.append(&u_lbl);

        let is_active = svc.active_state == "active";
        let state_badge = gtk4::Label::new(None);
        if is_active {
            set_badge_state(&state_badge, BadgeKind::Ok, tr(locale, "运行中", "Active"));
        } else if svc.active_state == "failed" {
            set_badge_state(&state_badge, BadgeKind::Err, tr(locale, "失败", "Failed"));
        } else {
            set_badge_state(
                &state_badge,
                BadgeKind::Neutral,
                tr(locale, "未运行", "Inactive"),
            );
        }
        hdr_line.append(&state_badge);

        let raw_enable_state = lookup_unit_enablement(enablement_map, &svc.unit);
        let (en_kind, en_text, is_enabled_state, non_toggle_reason) =
            enablement_badge_spec(raw_enable_state, enablement_loaded, locale);
        let enable_badge = gtk4::Label::new(None);
        set_badge_state(&enable_badge, en_kind, en_text);
        hdr_line.append(&enable_badge);

        let is_protected = !svc.user_scope && is_protected_critical_system_unit(&svc.unit);
        if is_protected {
            let prot_badge = gtk4::Label::new(None);
            set_badge_state(
                &prot_badge,
                BadgeKind::Warn,
                tr(locale, "核心保护", "Protected"),
            );
            prot_badge.set_tooltip_text(Some(tr(
                locale,
                "系统核心引导或会话关键单元受保护，禁止停止或禁用。",
                "Critical system or session unit is protected against Stop and Disable.",
            )));
            hdr_line.append(&prot_badge);
        }

        let desc_txt = localize_systemd_description(&svc.unit, &svc.description, locale);
        let d_lbl = gtk4::Label::new(Some(&desc_txt));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&d_lbl, 44);

        col.append(&hdr_line);
        col.append(&d_lbl);
        row.append(&col);

        let actions_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        actions_strip.set_valign(gtk4::Align::Center);

        // 1. Runtime Lifecycle Controls (Start / Restart / Stop) for BOTH User & System scopes
        let runtime_actions: &[SystemdUnitAction] = if is_active {
            &[SystemdUnitAction::Restart, SystemdUnitAction::Stop]
        } else {
            &[SystemdUnitAction::Start]
        };

        for &action in runtime_actions {
            let btn = make_systemd_action_button(
                svc,
                action,
                is_protected,
                None,
                rt,
                &state_badge,
                &enable_badge,
                coord,
                reload_slot,
                locale,
            );
            actions_strip.append(&btn);
        }

        // 2. Boot Enablement Toggle (`设为自启` / `禁用自启`)
        let enable_action = if is_enabled_state {
            SystemdUnitAction::Disable
        } else {
            SystemdUnitAction::Enable
        };
        let can_toggle_enablement = matches!(
            raw_enable_state,
            Some("enabled" | "enabled-runtime" | "disabled")
        );
        let disable_reason = if !can_toggle_enablement {
            non_toggle_reason
        } else {
            None
        };
        let toggle_btn = make_systemd_action_button(
            svc,
            enable_action,
            is_protected,
            disable_reason,
            rt,
            &state_badge,
            &enable_badge,
            coord,
            reload_slot,
            locale,
        );
        actions_strip.append(&toggle_btn);

        // 3. One-Click Quick Button: Jump to Journal Logs
        let logs_btn = make_pill_button(tr(locale, "日志", "Logs"), false);
        logs_btn.set_tooltip_text(Some(tr(
            locale,
            "在日志检视器中过滤并查看该服务单元日志",
            "Filter and inspect live journal logs for this unit",
        )));
        {
            let u = svc.unit.clone();
            let u_scope = svc.user_scope;
            let jump_c = Rc::clone(jump_to_logs);
            logs_btn.connect_clicked(move |_| jump_c(&u, u_scope));
        }
        actions_strip.append(&logs_btn);

        // 4. One-Click Quick Button: Unit Definition Inspector Popover (`systemctl cat`)
        let def_btn = build_unit_inspector_button(
            &svc.unit,
            svc.user_scope,
            rt,
            coord,
            tr(locale, "定义", "Unit"),
            locale,
        );
        actions_strip.append(&def_btn);

        row.append(&actions_strip);
        container.append(&row);
    }
}

#[allow(clippy::too_many_arguments)]
fn make_systemd_action_button(
    svc: &SystemdServiceInfo,
    action: SystemdUnitAction,
    is_protected: bool,
    static_block_reason: Option<&'static str>,
    rt: &StudioRuntime,
    state_badge: &gtk4::Label,
    enable_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    reload_slot: &RefreshSlot,
    locale: UiLocale,
) -> gtk4::Button {
    let label_txt = match action {
        SystemdUnitAction::Start => tr(locale, "启动", "Start"),
        SystemdUnitAction::Restart => tr(locale, "重启", "Restart"),
        SystemdUnitAction::Stop => tr(locale, "停止", "Stop"),
        SystemdUnitAction::Enable => tr(locale, "设为自启", "Enable"),
        SystemdUnitAction::Disable => tr(locale, "禁用自启", "Disable"),
    };
    let b = gtk4::Button::with_label(label_txt);
    if action == SystemdUnitAction::Stop {
        b.add_css_class("nyx-action-danger");
    } else {
        b.add_css_class("nyx-pill-btn");
    }
    set_pointer(&b);

    let restart_fatal = !svc.user_scope
        && action == SystemdUnitAction::Restart
        && is_restart_fatal_system_unit(&svc.unit);
    let stop_or_disable_protected =
        is_protected && matches!(action, SystemdUnitAction::Stop | SystemdUnitAction::Disable);

    if rt.read_only_mode {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else if stop_or_disable_protected {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(
            locale,
            "关键系统或会话核心服务受保护，禁止停止或禁用以防系统崩溃。",
            "Critical system/session unit is protected; Stop and Disable are blocked.",
        )));
    } else if restart_fatal {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(
            locale,
            "重启消息总线或登录会话服务将立即中断当前图形桌面。",
            "Restarting the core bus or login manager would immediately terminate the active desktop.",
        )));
    } else if let Some(reason) = static_block_reason {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(reason));
    } else if !svc.user_scope {
        b.set_tooltip_text(Some(tr(
            locale,
            "通过 Polkit 管理员权限控制系统级服务单元",
            "Control this system unit via Polkit administrator authentication",
        )));
    }

    let unit_name = svc.unit.clone();
    let user_scope = svc.user_scope;
    let unit_disp = localize_systemd_unit_label(&svc.unit, locale);
    let rt_c = rt.clone();
    let rt_click = rt.clone();
    let state_b = state_badge.clone();
    let enable_b = enable_badge.clone();
    let coord_c = coord.clone();
    let slot_c = Rc::clone(reload_slot);

    let run_unit_action: Rc<dyn Fn(gtk4::Button)> = {
        let u_label = unit_disp.clone();
        Rc::new(move |btn_w: gtk4::Button| {
            btn_w.set_sensitive(false);
            let u = unit_name.clone();
            let ul = u_label.clone();
            let state_done = state_b.clone();
            let enable_done = enable_b.clone();
            let btn_done = btn_w.clone();
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot_c);
            rt_c.spawn_on_main(
                async move {
                    control_systemd_unit(&u, user_scope, action)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            match action {
                                SystemdUnitAction::Stop => set_badge_state(
                                    &state_done,
                                    BadgeKind::Neutral,
                                    tr(locale, "已停止", "Stopped"),
                                ),
                                SystemdUnitAction::Start | SystemdUnitAction::Restart => {
                                    set_badge_state(
                                        &state_done,
                                        BadgeKind::Ok,
                                        tr(locale, "运行中", "Active"),
                                    );
                                }
                                SystemdUnitAction::Enable => set_badge_state(
                                    &enable_done,
                                    BadgeKind::Accent,
                                    tr(locale, "开机自启", "Enabled"),
                                ),
                                SystemdUnitAction::Disable => set_badge_state(
                                    &enable_done,
                                    BadgeKind::Neutral,
                                    tr(locale, "已禁用", "Disabled"),
                                ),
                            }
                            coord_done.toast(&format_unit_action_toast(action, &ul, locale));
                            if let Some(ref f) = *slot_done.borrow() {
                                f();
                            }
                        }
                        Err(err) => {
                            set_badge_state(
                                &state_done,
                                BadgeKind::Err,
                                tr(locale, "失败", "Failed"),
                            );
                            state_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match locale {
                                UiLocale::ZhCn => format!("服务控制失败 ({ul})：{err}"),
                                UiLocale::EnUs => format!("Service control failed ({ul}): {err}"),
                            });
                        }
                    }
                },
            );
        })
    };

    let unit_for_confirm = unit_disp;
    let blocked_permanently =
        rt.read_only_mode || stop_or_disable_protected || restart_fatal || static_block_reason.is_some();

    b.connect_clicked(move |btn| {
        if rt_click.read_only_mode || blocked_permanently {
            return;
        }
        let needs_confirm =
            !user_scope || matches!(action, SystemdUnitAction::Stop | SystemdUnitAction::Disable);
        if needs_confirm {
            let btn_c = btn.clone();
            let run_c = Rc::clone(&run_unit_action);
            let (heading, body, accept_lbl) =
                build_systemd_confirm_copy(&unit_for_confirm, user_scope, action, locale);
            confirm_destructive(Some(btn), &heading, body, accept_lbl, move || {
                run_c(btn_c)
            });
        } else {
            run_unit_action(btn.clone());
        }
    });

    b
}

fn format_unit_action_toast(
    action: SystemdUnitAction,
    unit_label: &str,
    locale: UiLocale,
) -> String {
    match (action, locale) {
        (SystemdUnitAction::Start, UiLocale::ZhCn) => format!("已启动服务：{unit_label}"),
        (SystemdUnitAction::Restart, UiLocale::ZhCn) => format!("已重启服务：{unit_label}"),
        (SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("已停止服务：{unit_label}"),
        (SystemdUnitAction::Enable, UiLocale::ZhCn) => format!("已开启自启：{unit_label}"),
        (SystemdUnitAction::Disable, UiLocale::ZhCn) => format!("已禁用自启：{unit_label}"),
        (SystemdUnitAction::Start, UiLocale::EnUs) => format!("Started {unit_label}"),
        (SystemdUnitAction::Restart, UiLocale::EnUs) => format!("Restarted {unit_label}"),
        (SystemdUnitAction::Stop, UiLocale::EnUs) => format!("Stopped {unit_label}"),
        (SystemdUnitAction::Enable, UiLocale::EnUs) => format!("Enabled at boot: {unit_label}"),
        (SystemdUnitAction::Disable, UiLocale::EnUs) => format!("Disabled at boot: {unit_label}"),
    }
}

fn build_systemd_confirm_copy(
    unit_label: &str,
    user_scope: bool,
    action: SystemdUnitAction,
    locale: UiLocale,
) -> (String, &'static str, &'static str) {
    let heading = match (user_scope, action, locale) {
        (true, SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("停止用户服务 {unit_label}？"),
        (true, SystemdUnitAction::Disable, UiLocale::ZhCn) => {
            format!("禁用用户服务自启 {unit_label}？")
        }
        (false, SystemdUnitAction::Start, UiLocale::ZhCn) => format!("启动系统服务 {unit_label}？"),
        (false, SystemdUnitAction::Restart, UiLocale::ZhCn) => {
            format!("重启系统服务 {unit_label}？")
        }
        (false, SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("停止系统服务 {unit_label}？"),
        (false, SystemdUnitAction::Enable, UiLocale::ZhCn) => {
            format!("开启系统服务自启 {unit_label}？")
        }
        (false, SystemdUnitAction::Disable, UiLocale::ZhCn) => {
            format!("禁用系统服务自启 {unit_label}？")
        }
        (_, _, UiLocale::ZhCn) => format!("修改服务 {unit_label}？"),
        (true, SystemdUnitAction::Stop, UiLocale::EnUs) => format!("Stop User Service {unit_label}?"),
        (true, SystemdUnitAction::Disable, UiLocale::EnUs) => {
            format!("Disable User Service {unit_label}?")
        }
        (false, SystemdUnitAction::Start, UiLocale::EnUs) => {
            format!("Start System Service {unit_label}?")
        }
        (false, SystemdUnitAction::Restart, UiLocale::EnUs) => {
            format!("Restart System Service {unit_label}?")
        }
        (false, SystemdUnitAction::Stop, UiLocale::EnUs) => {
            format!("Stop System Service {unit_label}?")
        }
        (false, SystemdUnitAction::Enable, UiLocale::EnUs) => {
            format!("Enable System Service {unit_label}?")
        }
        (false, SystemdUnitAction::Disable, UiLocale::EnUs) => {
            format!("Disable System Service {unit_label}?")
        }
        (_, _, UiLocale::EnUs) => format!("Modify Service {unit_label}?"),
    };

    let body = if user_scope {
        tr(
            locale,
            "停止或禁用关键用户会话服务可能中断桌面、音频或输入法功能。",
            "Stopping or disabling core session services may interrupt active desktop, audio, or input features.",
        )
    } else {
        tr(
            locale,
            "系统级单元操作将通过 Polkit 请求管理员鉴权，请确认是否继续。",
            "Controlling a system-wide systemd unit requires administrator authentication via Polkit.",
        )
    };

    let accept = match (action, locale) {
        (SystemdUnitAction::Start, UiLocale::ZhCn) => "启动服务",
        (SystemdUnitAction::Restart, UiLocale::ZhCn) => "重启服务",
        (SystemdUnitAction::Stop, UiLocale::ZhCn) => "停止服务",
        (SystemdUnitAction::Enable, UiLocale::ZhCn) => "开启自启",
        (SystemdUnitAction::Disable, UiLocale::ZhCn) => "禁用自启",
        (SystemdUnitAction::Start, UiLocale::EnUs) => "Start Service",
        (SystemdUnitAction::Restart, UiLocale::EnUs) => "Restart Service",
        (SystemdUnitAction::Stop, UiLocale::EnUs) => "Stop Service",
        (SystemdUnitAction::Enable, UiLocale::EnUs) => "Enable Unit",
        (SystemdUnitAction::Disable, UiLocale::EnUs) => "Disable Unit",
    };

    (heading, body, accept)
}

fn select_top_boot_blame_entries(entries: &[BootBlameEntry], cap: usize) -> Vec<&BootBlameEntry> {
    let non_device: Vec<&BootBlameEntry> = entries
        .iter()
        .filter(|e| !e.unit.ends_with(".device"))
        .take(cap)
        .collect();
    if !non_device.is_empty() {
        non_device
    } else {
        entries.iter().take(cap).collect()
    }
}

fn populate_boot_profile_ui(
    container: &gtk4::Box,
    badge: &gtk4::Label,
    report: &BootPerformanceReport,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    jump_to_logs: &LogJumpFn,
    locale: UiLocale,
) {
    clear_box_children(container);

    if !report.available {
        set_badge_state(
            badge,
            BadgeKind::Neutral,
            tr(locale, "暂不可用", "Unavailable"),
        );
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前环境暂不支持启动耗时分析（常见于容器环境或系统启动尚未完成）。",
            "Boot timing breakdown is unavailable in this environment (common inside containers or while boot is in progress).",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        container.append(&empty);
        return;
    }

    let total_kind = match report.total_ms {
        Some(ms) if ms >= 45_000 => BadgeKind::Warn,
        _ => BadgeKind::Ok,
    };
    set_badge_state(
        badge,
        total_kind,
        &format_boot_total_badge(report.total_ms, locale),
    );

    // Phase breakdown row (Firmware / Bootloader / Kernel / Initrd / Userspace)
    let stages: [(&str, Option<u64>); 5] = [
        (tr(locale, "固件初始化", "Firmware"), report.firmware_ms),
        (tr(locale, "引导加载器", "Bootloader"), report.loader_ms),
        (tr(locale, "Linux 内核", "Kernel"), report.kernel_ms),
        (tr(locale, "初始内存盘", "Initrd"), report.initrd_ms),
        (tr(locale, "用户空间", "Userspace"), report.userspace_ms),
    ];
    let active_stages: Vec<(&str, u64)> = stages
        .into_iter()
        .filter_map(|(lbl, opt)| opt.map(|ms| (lbl, ms)))
        .collect();

    if !active_stages.is_empty() {
        let phase_grid = gtk4::Grid::builder()
            .column_spacing(8)
            .row_spacing(8)
            .column_homogeneous(true)
            .hexpand(true)
            .build();
        let denom_ms = report
            .total_ms
            .unwrap_or_else(|| active_stages.iter().map(|(_, m)| *m).sum::<u64>())
            .max(1);

        for (idx, (stage_lbl, stage_ms)) in active_stages.iter().enumerate() {
            let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            pane.add_css_class("nyx-subcard");

            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let k_lbl = gtk4::Label::new(Some(stage_lbl));
            k_lbl.add_css_class("nyx-caption");
            k_lbl.set_halign(gtk4::Align::Start);
            k_lbl.set_hexpand(true);

            let dur_str = format_duration_compact(*stage_ms, locale);
            let v_lbl = gtk4::Label::new(Some(&dur_str));
            v_lbl.add_css_class("nyx-metric-sm");
            hdr.append(&k_lbl);
            hdr.append(&v_lbl);

            let pb = gtk4::ProgressBar::new();
            pb.add_css_class("nyx-meter");
            pb.add_css_class("secondary");
            pb.set_fraction((*stage_ms as f64 / denom_ms as f64).clamp(0.03, 1.0));

            pane.append(&hdr);
            pane.append(&pb);
            phase_grid.attach(&pane, idx as i32, 0, 1, 1);
        }
        container.append(&phase_grid);
    }

    let top_units = select_top_boot_blame_entries(&report.blame_entries, 10);
    if top_units.is_empty() {
        let no_blame = gtk4::Label::new(Some(tr(
            locale,
            "暂无单项启动耗时排名数据。",
            "No individual unit startup blame entries reported.",
        )));
        no_blame.add_css_class("nyx-caption");
        no_blame.set_halign(gtk4::Align::Start);
        container.append(&no_blame);
        return;
    }

    let sub_hdr = gtk4::Label::new(Some(tr(
        locale,
        "启动耗时前十服务单元",
        "Top 10 Slowest Startup Units",
    )));
    sub_hdr.add_css_class("nyx-overline");
    sub_hdr.set_halign(gtk4::Align::Start);
    container.append(&sub_hdr);

    let max_ms = top_units
        .iter()
        .map(|e| e.duration_ms)
        .max()
        .unwrap_or(1)
        .max(1);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    for entry in top_units {
        let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        row.add_css_class("nyx-subcard");

        let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let u_lbl = gtk4::Label::new(Some(&entry.unit));
        u_lbl.add_css_class("nyx-nav-title");
        u_lbl.add_css_class("nyx-user-content");
        u_lbl.set_halign(gtk4::Align::Start);
        u_lbl.set_hexpand(true);
        u_lbl.set_tooltip_text(Some(&entry.unit));
        configure_ellipsize(&u_lbl, 42);

        let dur_disp = format_duration_compact(entry.duration_ms, locale);
        let d_lbl = gtk4::Label::new(Some(&dur_disp));
        d_lbl.add_css_class("nyx-metric-sm");
        d_lbl.add_css_class("nyx-user-content");
        d_lbl.set_tooltip_text(Some(&entry.duration_label));

        let log_btn = make_pill_button(tr(locale, "查看日志", "View Logs"), false);
        log_btn.set_tooltip_text(Some(tr(
            locale,
            "跳转到日志检视器查看该启动单元的系统日志",
            "Jump to journalctl logs for this boot unit",
        )));
        {
            let u = entry.unit.clone();
            let jump_c = Rc::clone(jump_to_logs);
            log_btn.connect_clicked(move |_| jump_c(&u, false));
        }

        let def_btn = build_unit_inspector_button(
            &entry.unit,
            false,
            rt,
            coord,
            tr(locale, "查看定义", "Inspect Unit"),
            locale,
        );

        top_line.append(&u_lbl);
        top_line.append(&d_lbl);
        top_line.append(&log_btn);
        top_line.append(&def_btn);

        let pb = gtk4::ProgressBar::new();
        pb.add_css_class("nyx-meter");
        if entry.duration_ms >= 5_000 {
            pb.add_css_class("err");
        } else if entry.duration_ms >= 1_000 {
            pb.add_css_class("warn");
        }
        pb.set_fraction((entry.duration_ms as f64 / max_ms as f64).clamp(0.03, 1.0));

        row.append(&top_line);
        row.append(&pb);
        list_box.append(&row);
    }
    container.append(&list_box);
}

fn localize_snapper_type(snap_type: &str, locale: UiLocale) -> &'static str {
    match snap_type.trim() {
        "pre" => tr(locale, "变更前", "Pre"),
        "post" => tr(locale, "变更后", "Post"),
        "single" => tr(locale, "独立快照", "Single"),
        _ => tr(locale, "快照", "Snapshot"),
    }
}

fn populate_snapper_ui(
    container: &gtk4::Box,
    badge: &gtk4::Label,
    snapshots: &[SnapperSnapshotEntry],
    locale: UiLocale,
) {
    clear_box_children(container);

    if snapshots.is_empty() {
        set_badge_state(badge, BadgeKind::Neutral, tr(locale, "未启用", "None"));
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前未检测到可读的系统快照（非 Btrfs 分区或权限受限时将自动跳过）。",
            "No readable Snapper snapshots detected (skipped cleanly on ext4/non-Btrfs systems or restricted permissions).",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        container.append(&empty);
        return;
    }

    let badge_txt = match locale {
        UiLocale::ZhCn => format!("{} 条快照", snapshots.len()),
        UiLocale::EnUs => format!("{} Snapshots", snapshots.len()),
    };
    set_badge_state(badge, BadgeKind::Ok, &badge_txt);

    for snap in snapshots {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nyx-subcard");

        let id_lbl = gtk4::Label::new(Some(&format!("#{}", snap.id)));
        id_lbl.add_css_class("nyx-badge");
        id_lbl.add_css_class("nyx-badge-accent");
        id_lbl.add_css_class("nyx-tabular");
        id_lbl.add_css_class("nyx-user-content");

        let cfg_lbl = gtk4::Label::new(Some(&snap.config));
        cfg_lbl.add_css_class("nyx-badge");
        cfg_lbl.add_css_class("nyx-user-content");

        let type_lbl = gtk4::Label::new(Some(localize_snapper_type(&snap.snap_type, locale)));
        type_lbl.add_css_class("nyx-badge");

        let desc_txt = if snap.description.is_empty() {
            "-".to_string()
        } else {
            snap.description.clone()
        };
        let desc_lbl = gtk4::Label::new(Some(&desc_txt));
        desc_lbl.add_css_class("nyx-nav-title");
        desc_lbl.add_css_class("nyx-user-content");
        desc_lbl.set_halign(gtk4::Align::Start);
        desc_lbl.set_hexpand(true);
        desc_lbl.set_tooltip_text(Some(&desc_txt));
        configure_ellipsize(&desc_lbl, 44);

        let date_lbl = gtk4::Label::new(Some(&snap.date));
        date_lbl.add_css_class("nyx-metric-sm");
        date_lbl.add_css_class("nyx-user-content");

        row.append(&id_lbl);
        row.append(&cfg_lbl);
        row.append(&type_lbl);
        row.append(&desc_lbl);
        row.append(&date_lbl);
        container.append(&row);
    }
}

fn format_journal_entries(entries: &[JournalLogEntry], locale: UiLocale) -> String {
    if entries.is_empty() {
        return tr(
            locale,
            "-- 当前筛选条件下没有匹配的日志 --",
            "-- no journal entries matched current filter --",
        )
        .to_string();
    }
    let mut out = String::new();
    for e in entries {
        let secs = (e.timestamp_usec / 1_000_000) as i64;
        let ts = glib::DateTime::from_unix_local(secs)
            .and_then(|dt| dt.format("%H:%M:%S"))
            .map(|g| g.to_string())
            .unwrap_or_else(|_| "00:00:00".to_string());
        let prio_tag = match e.priority {
            0..=3 => "ERR ",
            4 => "WARN",
            5 => "NOTE",
            6 => "INFO",
            _ => "DBG ",
        };
        out.push_str(&format!("[{ts}] [{prio_tag}] {}: {}\n", e.unit, e.message));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn storage_cache_stat_and_journal_formatting_work_in_both_locales() {
        let zero_zh = format_cache_stat(0, 0, UiLocale::ZhCn);
        let zero_en = format_cache_stat(0, 0, UiLocale::EnUs);
        assert!(zero_zh.contains("0") && zero_zh.contains("个文件"));
        assert!(zero_en.contains("0") && zero_en.contains("files"));

        let empty_zh = format_journal_entries(&[], UiLocale::ZhCn);
        let empty_en = format_journal_entries(&[], UiLocale::EnUs);
        assert!(empty_zh.contains("没有匹配的日志"));
        assert!(empty_en.contains("no journal entries matched"));

        let logs = vec![
            JournalLogEntry {
                timestamp_usec: 1_700_000_000_000_000,
                unit: "selandia-shell.service".into(),
                priority: 3,
                pid: Some(1234),
                message: "GPU probe recovered".into(),
            },
            JournalLogEntry {
                timestamp_usec: 1_700_000_005_000_000,
                unit: "pipewire.service".into(),
                priority: 4,
                pid: None,
                message: "XRUN avoided".into(),
            },
        ];
        let rendered = format_journal_entries(&logs, UiLocale::EnUs);
        assert!(rendered.contains("[ERR ] selandia-shell.service: GPU probe recovered"));
        assert!(rendered.contains("[WARN] pipewire.service: XRUN avoided"));
    }

    #[test]
    fn all_new_systemd_profiler_and_snapper_copy_passes_single_language_audit() {
        for loc in UiLocale::ALL {
            for state in [
                Some("enabled"),
                Some("enabled-runtime"),
                Some("disabled"),
                Some("masked"),
                Some("static"),
                Some("indirect"),
                Some("unknown"),
                None,
            ] {
                for loaded in [true, false] {
                    let (_, label, _, tip_opt) = enablement_badge_spec(state, loaded, loc);
                    assert_eq!(validate_single_language_copy(loc, label), Ok(()));
                    if let Some(tip) = tip_opt {
                        assert_eq!(validate_single_language_copy(loc, tip), Ok(()));
                    }
                }
            }

            for action in [
                SystemdUnitAction::Start,
                SystemdUnitAction::Restart,
                SystemdUnitAction::Stop,
                SystemdUnitAction::Enable,
                SystemdUnitAction::Disable,
            ] {
                let unit_lbl = localize_systemd_unit_label("NetworkManager.service", loc);
                assert_eq!(validate_single_language_copy(loc, &unit_lbl), Ok(()));

                let toast = format_unit_action_toast(action, &unit_lbl, loc);
                assert_eq!(validate_single_language_copy(loc, &toast), Ok(()));

                for user_scope in [true, false] {
                    let (h, b, a) = build_systemd_confirm_copy(&unit_lbl, user_scope, action, loc);
                    assert_eq!(validate_single_language_copy(loc, &h), Ok(()));
                    assert_eq!(validate_single_language_copy(loc, b), Ok(()));
                    assert_eq!(validate_single_language_copy(loc, a), Ok(()));
                }
            }

            for ms in [Some(518), Some(25_464), Some(643_108), None] {
                let badge = format_boot_total_badge(ms, loc);
                assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
            }
            for raw_ms in [518, 2_733, 643_108] {
                let dur = format_duration_compact(raw_ms, loc);
                assert_eq!(validate_single_language_copy(loc, &dur), Ok(()));
            }
            for st in ["pre", "post", "single", "other"] {
                let s = localize_snapper_type(st, loc);
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
            let cnt = format_unit_count_badge(42, loc);
            assert_eq!(validate_single_language_copy(loc, &cnt), Ok(()));

            let static_copies = [
                tr(
                    loc,
                    "监控磁盘空间、NVMe 温度、移动存储与系统快照，统一控制用户与系统级 systemd 服务、开机自启、启动耗时及实时日志。",
                    "Monitor disk usage, NVMe thermals, removable drives, and snapshots; control user and system systemd units, boot enablement, startup impact, and live logs.",
                ),
                tr(loc, "systemd 服务与自启控制中心", "Systemd Service & Unit Control Center"),
                tr(
                    loc,
                    "统一检索用户会话与系统级 systemd 服务：支持启停重启、开机自启切换、单元文件检视及一键跳转日志。",
                    "Control user session and system-wide systemd units with Polkit elevation, boot enablement toggles, unit file inspection, and instant log jumping.",
                ),
                tr(loc, "核心保护", "Protected"),
                tr(
                    loc,
                    "关键系统或会话核心服务受保护，禁止停止或禁用以防系统崩溃。",
                    "Critical system/session unit is protected; Stop and Disable are blocked.",
                ),
                tr(
                    loc,
                    "重启消息总线或登录会话服务将立即中断当前图形桌面。",
                    "Restarting the core bus or login manager would immediately terminate the active desktop.",
                ),
                tr(
                    loc,
                    "通过 Polkit 管理员权限控制系统级服务单元",
                    "Control this system unit via Polkit administrator authentication",
                ),
                tr(
                    loc,
                    "查看该单元的完整配置定义与覆写片段",
                    "Inspect merged unit file definition and drop-in overrides",
                ),
                tr(loc, "启动耗时与服务影响分析", "Boot Speed & Startup Impact"),
                tr(
                    loc,
                    "统计固件、引导器、内核与用户空间启动阶段耗时，快速定位拖慢开机的后台服务。",
                    "Analyze firmware, bootloader, kernel, initrd, and userspace boot stages and rank the slowest startup units.",
                ),
                tr(
                    loc,
                    "当前环境暂不支持启动耗时分析（常见于容器环境或系统启动尚未完成）。",
                    "Boot timing breakdown is unavailable in this environment (common inside containers or while boot is in progress).",
                ),
                tr(loc, "启动耗时前十服务单元", "Top 10 Slowest Startup Units"),
                tr(loc, "Btrfs 系统快照与一键创建", "Btrfs Snapper Snapshots"),
                tr(
                    loc,
                    "检索最近的系统与主目录 Btrfs 快照记录，并在变更前一键创建带描述的新快照恢复点。",
                    "Browse recent Snapper Btrfs restore points across root and home subvolumes and create snapshots with one click.",
                ),
                tr(loc, "立即创建系统快照", "Create Snapshot Now"),
                tr(
                    loc,
                    "输入本次快照说明（留空则使用默认说明）",
                    "Snapshot description (optional)",
                ),
                tr(
                    loc,
                    "未检测到可用的 Snapper 配置，已安全禁用快照创建。",
                    "Snapper is not configured on this system; snapshot creation is disabled.",
                ),
                tr(loc, "磁盘与内存优化", "Disks & ZRAM"),
                tr(loc, "内核引导与快照", "Boot & Snapshots"),
                tr(loc, "系统服务与启动", "Services & Boot"),
                tr(loc, "实时系统日志", "System Logs"),
                tr(
                    loc,
                    "当前未检测到可读的系统快照（非 Btrfs 分区或权限受限时将自动跳过）。",
                    "No readable Snapper snapshots detected (skipped cleanly on ext4/non-Btrfs systems or restricted permissions).",
                ),
            ];
            for copy in static_copies {
                assert_eq!(validate_single_language_copy(loc, copy), Ok(()));
            }
        }
    }

    #[test]
    fn boot_blame_selector_prefers_services_over_device_noise() {
        let entries = vec![
            BootBlameEntry {
                duration_ms: 1825,
                duration_label: "1.825s".into(),
                unit: "dev-sda1.device".into(),
            },
            BootBlameEntry {
                duration_ms: 518,
                duration_label: "518ms".into(),
                unit: "docker.service".into(),
            },
            BootBlameEntry {
                duration_ms: 503,
                duration_label: "503ms".into(),
                unit: "NetworkManager.service".into(),
            },
        ];
        let picked = select_top_boot_blame_entries(&entries, 10);
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0].unit, "docker.service");
        assert_eq!(picked[1].unit, "NetworkManager.service");
    }
}
