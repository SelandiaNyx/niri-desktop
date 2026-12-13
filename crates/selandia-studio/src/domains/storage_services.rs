//! Domain 7 — Storage, Systemd Services & Logs (`StudioTab::StorageServices`):
//! - Disk partition mounts & NVMe thermals + `UDisks2` removable drive mount/eject
//! - Symlink-safe Thumbnail Cache & Trash Cleaner (`inspect_user_caches` / `clean_user_cache`)
//! - Systemd User & System Service Manager (`list_systemd_services` / `control_systemd_user_unit`)
//! - Live `journalctl` Structured Log Viewer (unit / severity / keyword filter)

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    JournalLogEntry, JournalLogFilter, SafeCacheTarget, StorageOverview, SystemdServiceInfo,
    SystemdUnitAction, clean_user_cache, control_systemd_user_unit, inspect_user_caches,
    list_systemd_services, probe_storage_overview, query_journalctl_logs, udisks2_mount_removable,
    udisks2_unmount_removable,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    confirm_destructive, configure_ellipsize, create_domain_scroller, make_pill_button,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{
    format_bytes_compact, localize_systemd_description, localize_systemd_unit_label,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_storage_services_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let mount_cnt = initial.storage_overview.mounts.len();
    let svc_cnt = initial.systemd_services.len();
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("{mount_cnt} 个分区 · {svc_cnt} 项服务"),
        UiLocale::EnUs => format!("{mount_cnt} Mounts · {svc_cnt} Units"),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "存储、服务与系统日志", "STORAGE, SERVICES & JOURNAL"),
        tr(loc, "存储与服务", "Storage & Services"),
        tr(
            loc,
            "管理磁盘挂载空间、NVMe 温度、UDisks2 移动设备、缓存清理、systemd 服务启停与 journalctl 日志检索。",
            "Monitor disk usage, NVMe thermals, UDisks2 removable drives, cache cleanup, systemd units, and journalctl logs.",
        ),
        &hero_badge_txt,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: Disk Mounts, NVMe Thermals & UDisks2 Removable Drives
    // ========================================================================
    let (disk_card, disk_actions, disk_body) = build_section_card(
        tr(loc, "磁盘分区、NVMe 温度与移动存储", "Disk Partitions, NVMe Thermals & Removable Drives"),
        Some(tr(
            loc,
            "实时监控各文件系统空间使用率与固态硬盘温度，安全挂载或弹出 UDisks2 外接设备。",
            "Track partition capacity and NVMe temperatures, and mount or eject removable USB/NVMe media via UDisks2.",
        )),
    );
    coord.register_card("storage-mounts", &scroller, &disk_card);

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
    page.append(&disk_card);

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
        let h_badge = hero_badge.clone();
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
    // Card 2: Safe Thumbnail Cache & Trash Cleaner
    // ========================================================================
    let (clean_card, clean_actions, clean_body) = build_section_card(
        tr(loc, "缓存与回收站清理", "Cache & Trash Cleaner"),
        Some(tr(
            loc,
            "不跟随符号链接安全统计并释放用户缩略图缓存与回收站空间。",
            "Safely measure and reclaim space from user thumbnail cache and trash directories.",
        )),
    );
    coord.register_card("storage-cleaner", &scroller, &clean_card);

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
    let thumb_title = gtk4::Label::new(Some(tr(loc, "缩略图缓存 (~/.cache/thumbnails)", "Thumbnail Cache")));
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
    let trash_title = gtk4::Label::new(Some(tr(loc, "用户回收站 (~/.local/share/Trash)", "Recycle Trash")));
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
    page.append(&clean_card);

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
    // Card 3: Systemd User & System Service Manager
    // ========================================================================
    let (svc_card, svc_actions, svc_body) = build_section_card(
        tr(loc, "systemd 服务单元管理", "Systemd Service Manager"),
        Some(tr(
            loc,
            "检索用户会话与系统级 systemd 服务，支持对用户级服务执行启动、停止与重启操作。",
            "Inspect user session and system systemd units, with direct start, stop, and restart controls for user services.",
        )),
    );
    coord.register_card("services-systemd", &scroller, &svc_card);

    let user_scope_flag = Rc::new(Cell::new(true));
    let btn_user_svcs = make_pill_button(tr(loc, "用户会话服务", "User Services"), true);
    let btn_sys_svcs = make_pill_button(tr(loc, "系统级服务", "System Services"), false);
    let btn_svc_refresh = gtk4::Button::with_label(tr(loc, "刷新服务", "Refresh"));
    btn_svc_refresh.add_css_class("nyx-pill-btn");
    set_pointer(&btn_svc_refresh);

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
        .min_content_height(180)
        .max_content_height(240)
        .hexpand(true)
        .build();
    svc_scroll.add_css_class("nyx-code-scroll");
    let svc_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    svc_list_box.set_margin_top(6);
    svc_list_box.set_margin_bottom(6);
    svc_list_box.set_margin_start(6);
    svc_list_box.set_margin_end(6);
    svc_scroll.set_child(Some(&svc_list_box));
    svc_body.append(&svc_scroll);
    page.append(&svc_card);

    let svc_reload_slot: RefreshSlot = Rc::new(RefCell::new(None));
    populate_systemd_rows(
        &svc_list_box,
        &initial.systemd_services,
        runtime,
        coord,
        &svc_reload_slot,
        loc,
    );

    let svc_search_seq = Rc::new(Cell::new(0_u64));
    let reload_services: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let scope_ref = Rc::clone(&user_scope_flag);
        let search_w = svc_search.clone();
        let list_w = svc_list_box;
        let seq_ref = Rc::clone(&svc_search_seq);
        let slot_r = Rc::clone(&svc_reload_slot);

        Rc::new(move || {
            let user_scope = scope_ref.get();
            let kw = search_w.text().to_string();
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let list_done = list_w.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot_r);
            rt.spawn_on_main(
                async move {
                    let filt = if kw.trim().is_empty() {
                        None
                    } else {
                        Some(kw.as_str())
                    };
                    list_systemd_services(user_scope, filt).await.unwrap_or_default()
                },
                move |units| {
                    if seq_check.get() != seq {
                        return;
                    }
                    populate_systemd_rows(&list_done, &units, &rt_done, &coord_done, &slot_done, loc);
                },
            );
        })
    };
    *svc_reload_slot.borrow_mut() = Some(Rc::clone(&reload_services));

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
    // Card 4: Live `journalctl` Structured Log Viewer
    // ========================================================================
    let (log_card, log_actions, log_body) = build_section_card(
        tr(loc, "journalctl 系统与会话日志", "Live journalctl Log Viewer"),
        Some(tr(
            loc,
            "按服务单元、严重级别与关键词实时筛选结构化系统日志。",
            "Filter live structured journalctl entries by unit name, severity priority, and keyword.",
        )),
    );
    coord.register_card("services-journal", &scroller, &log_card);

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
        .placeholder_text(tr(loc, "输入日志关键词过滤…", "Filter log messages by keyword..."))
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
    log_view
        .buffer()
        .set_text(&format_journal_entries(&initial.journal_logs, loc));
    log_scroll.set_child(Some(&log_view));
    log_body.append(&log_scroll);

    page.append(&log_card);

    let run_log_query: Rc<dyn Fn()> = {
        let rt = runtime.clone();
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
            rt.spawn_on_main(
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

    scroller
}

fn format_cache_stat(bytes: u64, files: usize, locale: UiLocale) -> String {
    let sz = format_bytes_compact(bytes);
    match locale {
        UiLocale::ZhCn => format!("当前占用：{sz}（共 {files} 个文件）"),
        UiLocale::EnUs => format!("Size: {sz} ({files} files)"),
    }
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

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

fn populate_systemd_rows(
    container: &gtk4::Box,
    services: &[SystemdServiceInfo],
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    reload_slot: &RefreshSlot,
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

    for svc in services.iter().take(24) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nyx-subcard");

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);
        let unit_disp = localize_systemd_unit_label(&svc.unit, locale);
        let u_lbl = gtk4::Label::new(Some(&unit_disp));
        u_lbl.add_css_class("nyx-nav-title");
        u_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&u_lbl, 38);

        let desc_txt = localize_systemd_description(&svc.unit, &svc.description, locale);
        let d_lbl = gtk4::Label::new(Some(&desc_txt));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&d_lbl, 48);

        col.append(&u_lbl);
        col.append(&d_lbl);
        row.append(&col);

        let is_active = svc.active_state == "active";
        let state_badge = gtk4::Label::new(None);
        if is_active {
            set_badge_state(&state_badge, BadgeKind::Ok, tr(locale, "运行中", "Active"));
        } else {
            set_badge_state(
                &state_badge,
                BadgeKind::Neutral,
                tr(locale, "未运行", "Inactive"),
            );
        }
        row.append(&state_badge);

        if svc.user_scope {
            let valid_actions: &[SystemdUnitAction] = if is_active {
                &[SystemdUnitAction::Restart, SystemdUnitAction::Stop]
            } else {
                &[SystemdUnitAction::Start]
            };
            for &action in valid_actions {
                let (zh_t, en_t) = match action {
                    SystemdUnitAction::Start => ("启动", "Start"),
                    SystemdUnitAction::Restart => ("重启", "Restart"),
                    SystemdUnitAction::Stop => ("停止", "Stop"),
                    SystemdUnitAction::Enable => ("启用", "Enable"),
                    SystemdUnitAction::Disable => ("禁用", "Disable"),
                };
                let b = gtk4::Button::with_label(tr(locale, zh_t, en_t));
                if action == SystemdUnitAction::Stop {
                    b.add_css_class("nyx-action-danger");
                } else {
                    b.add_css_class("nyx-pill-btn");
                }
                if rt.read_only_mode {
                    b.set_sensitive(false);
                    b.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
                }
                set_pointer(&b);
                let unit_name = svc.unit.clone();
                let unit_label = unit_disp.clone();
                let unit_for_confirm = unit_disp.clone();
                let rt_c = rt.clone();
                let rt_click = rt.clone();
                let badge_c = state_badge.clone();
                let coord_c = coord.clone();
                let slot_c = Rc::clone(reload_slot);

                let run_unit_action: Rc<dyn Fn(gtk4::Button)> = Rc::new(move |btn_w: gtk4::Button| {
                    btn_w.set_sensitive(false);
                    let u = unit_name.clone();
                    let ul = unit_label.clone();
                    let badge_done = badge_c.clone();
                    let btn_done = btn_w.clone();
                    let coord_done = coord_c.clone();
                    let slot_done = Rc::clone(&slot_c);
                    rt_c.spawn_on_main(
                        async move {
                            control_systemd_user_unit(&u, action)
                                .await
                                .map_err(|e| e.to_string())
                        },
                        move |res| {
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(()) => {
                                    match action {
                                        SystemdUnitAction::Stop => set_badge_state(
                                            &badge_done,
                                            BadgeKind::Neutral,
                                            tr(locale, "已停止", "Stopped"),
                                        ),
                                        _ => set_badge_state(
                                            &badge_done,
                                            BadgeKind::Ok,
                                            tr(locale, "运行中", "Active"),
                                        ),
                                    }
                                    coord_done.toast(&match (action, locale) {
                                        (SystemdUnitAction::Start, UiLocale::ZhCn) => {
                                            format!("已启动服务：{ul}")
                                        }
                                        (SystemdUnitAction::Restart, UiLocale::ZhCn) => {
                                            format!("已重启服务：{ul}")
                                        }
                                        (SystemdUnitAction::Stop, UiLocale::ZhCn) => {
                                            format!("已停止服务：{ul}")
                                        }
                                        (_, UiLocale::ZhCn) => format!("已更新服务：{ul}"),
                                        (SystemdUnitAction::Start, UiLocale::EnUs) => {
                                            format!("Started {ul}")
                                        }
                                        (SystemdUnitAction::Restart, UiLocale::EnUs) => {
                                            format!("Restarted {ul}")
                                        }
                                        (SystemdUnitAction::Stop, UiLocale::EnUs) => {
                                            format!("Stopped {ul}")
                                        }
                                        (_, UiLocale::EnUs) => format!("Updated {ul}"),
                                    });
                                    if let Some(ref f) = *slot_done.borrow() {
                                        f();
                                    }
                                }
                                Err(err) => {
                                    set_badge_state(
                                        &badge_done,
                                        BadgeKind::Err,
                                        tr(locale, "失败", "Failed"),
                                    );
                                    badge_done.set_tooltip_text(Some(&err));
                                    coord_done.toast(&match locale {
                                        UiLocale::ZhCn => {
                                            format!("服务控制失败 ({ul})：{err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Service control failed ({ul}): {err}")
                                        }
                                    });
                                }
                            }
                        },
                    );
                });

                b.connect_clicked(move |btn| {
                    if rt_click.read_only_mode {
                        return;
                    }
                    if action == SystemdUnitAction::Stop {
                        let btn_c = btn.clone();
                        let run_c = Rc::clone(&run_unit_action);
                        let heading = match locale {
                            UiLocale::ZhCn => format!("停止用户服务 {unit_for_confirm}？"),
                            UiLocale::EnUs => format!("Stop User Service {unit_for_confirm}?"),
                        };
                        let body = tr(
                            locale,
                            "停止关键会话或音频守护进程可能中断当前桌面功能。",
                            "Stopping core session or audio services may interrupt active desktop features.",
                        );
                        confirm_destructive(
                            Some(btn),
                            &heading,
                            body,
                            tr(locale, "停止服务", "Stop Service"),
                            move || run_c(btn_c),
                        );
                    } else {
                        run_unit_action(btn.clone());
                    }
                });
                row.append(&b);
            }
        }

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
}
