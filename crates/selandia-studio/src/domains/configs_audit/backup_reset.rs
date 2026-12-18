//! Domain 10 Sub-Tab 4 (`"backup"`) — KDL Config Snapshots, Transactional Factory Defaults
//! (`"kdl-snapshots"`) & Local Config Backup Archive Inspector (`"config-backups-history"`).
//!
//! - **What this file owns**:
//!   1. Card `"kdl-snapshots"`: Point-in-time KDL configuration snapshot creation, syntax-validated
//!      atomic restoration (`NiriSnapshotManager`), deletion, and two-step transactional Factory
//!      Defaults (`restore_factory_defaults_transactional`) that preserves monitor & hardware guards.
//!   2. Card `"config-backups-history"`: Read/preview/prune browser over `.bak` archives in
//!      `$XDG_STATE_HOME/selandia-niri/config-backups/` created by the Config Editor, Kernel Tunables,
//!      Kernel Modules Drop-In, and Arch `.pacnew` resolver.
//! - **Explicitly does NOT touch**: Never deletes snapshot or backup directories outside
//!   `state_root_dir()`, never modifies monitor/hardware guard KDL files during factory reset, and
//!   never executes blocking I/O on the GTK main thread.
//! - **Fault-isolation & safety boundaries**: Restores update `hooks.reload_active_editor` and
//!   broadcast theme/locale updates cleanly; all raw backup spec IDs and filenames carry
//!   `.nyx-user-content` to keep single-language UI audits 100% pure.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use selandia_ipc::UiLocale;
use selandia_sys::{
    AppearanceConfigFile, ConfigSnapshotMeta, LanguageConfigFile, NiriAction,
    StoredConfigBackupItem, delete_stored_config_backup, list_all_config_backups,
    load_user_desktop_state, read_stored_config_backup, restore_factory_defaults_transactional,
    state_root_dir,
};

use super::{BoolTriggerSlot, ConfigsAuditHooks};
use crate::domains::{
    DomainCoordinator, build_section_card, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

pub(super) fn localize_snapshot_title(
    snap: &ConfigSnapshotMeta,
    idx: usize,
    loc: UiLocale,
) -> String {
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

/// Build Card `"kdl-snapshots"` (KDL Snapshots & Transactional Factory Defaults) for Sub-Tab 4.
pub(super) fn build_snapshots_and_factory_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (snap_card, snap_hdr, snap_body) = build_section_card(
        tr(loc, "配置时间点快照与出厂默认恢复", "Config Snapshots & Factory Defaults"),
        Some(tr(
            loc,
            "创建与恢复完整 KDL 模块快照；恢复出厂默认将严格保留显示器分辨率与显卡环境防闪烁参数。",
            "Create and restore full KDL module snapshots; factory reset preserves monitor layout and hardware display stability guards.",
        )),
    );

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
        let hooks_base = hooks.clone();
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
                let hooks_r = hooks_base.clone();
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
                    let hooks_done = hooks_r.clone();
                    let coord_done = coord_r.clone();

                    let confirm_body = if loc.is_zh() {
                        format!(
                            "确定将整套配置回滚到快照“{snap_title_confirm}”吗？恢复前会自动校验语法。"
                        )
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
                            let hooks_cb = hooks_done.clone();
                            coord_done.spawn_scoped(
                                &rt_c,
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
                                            hooks_cb.trigger_reload_active_editor();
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
                            format!(
                                "Permanently delete snapshot \"{del_title}\"? This cannot be undone."
                            )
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
                                coord_done.spawn_scoped(
                                    &rt_c,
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

            coord_cs.spawn_scoped(
                &rt,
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
        let hooks_f = hooks.clone();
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
            let hooks_done = hooks_f.clone();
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
                    let hooks_cb = hooks_done.clone();

                    coord_done.spawn_scoped(
                        &rt_c,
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
                                    hooks_cb.trigger_reload_active_editor();
                                    hooks_cb.trigger_refresh_backup_archive();

                                    let scale = rt_done.theme_state.borrow().output_scale;
                                    let prev_locale = rt_done.theme_state.borrow().locale;
                                    let new_cfg = ActiveThemeConfig::from_files(
                                        &disk_state,
                                        &app_file,
                                        &lang_file,
                                        scale,
                                    );
                                    *rt_done.theme_state.borrow_mut() = new_cfg.clone();
                                    coord_cb.notify_theme_changed(&new_cfg);
                                    rt_done.persist_and_broadcast_theme(&new_cfg);
                                    if new_cfg.locale != prev_locale {
                                        coord_cb.request_locale_switch(new_cfg.locale);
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

    snap_card
}

/// Build Card `"config-backups-history"` inspecting `$XDG_STATE_HOME/selandia-niri/config-backups/`.
pub(super) fn build_config_backups_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "单文件配置历史备份归档", "Config Backup History Archive"),
        Some(tr(
            loc,
            "集中浏览编辑器保存、内核调优、模块策略与 pacnew 处理前自动留存的历史备份，支持内容预览与按需清理。",
            "Browse local .bak backups created before config edits, kernel tuning, module updates, and .pacnew resolutions.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "扫描中…", "Loading...")));
    count_badge.add_css_class("nyx-badge");
    count_badge.add_css_class("nyx-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新备份", "Refresh"), false);
    actions.append(&count_badge);
    actions.append(&refresh_btn);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取本地配置备份目录…",
        "Loading local configuration backup archive...",
    )));
    init_lbl.add_css_class("nyx-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&init_lbl);

    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(150)
        .max_content_height(260)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    // Collapsible Backup Content Preview Panel
    let preview_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    preview_panel.add_css_class("nyx-subcard");
    preview_panel.set_visible(false);

    let prev_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(loc, "备份内容预览", "Backup Content Preview")));
    prev_title.add_css_class("nyx-nav-title");
    let prev_path_lbl = gtk4::Label::new(None);
    prev_path_lbl.add_css_class("nyx-caption");
    prev_path_lbl.add_css_class("nyx-user-content");
    prev_path_lbl.set_halign(gtk4::Align::Start);
    prev_path_lbl.set_hexpand(true);
    configure_ellipsize(&prev_path_lbl, 52);
    let btn_close_prev = make_pill_button(tr(loc, "收起预览", "Hide Preview"), false);
    prev_hdr.append(&prev_title);
    prev_hdr.append(&prev_path_lbl);
    prev_hdr.append(&btn_close_prev);
    preview_panel.append(&prev_hdr);

    let prev_buf = gtk4::TextBuffer::new(None);
    let prev_view = gtk4::TextView::with_buffer(&prev_buf);
    prev_view.set_monospace(true);
    prev_view.set_editable(false);
    prev_view.set_top_margin(6);
    prev_view.set_bottom_margin(6);
    prev_view.set_left_margin(10);
    prev_view.set_right_margin(10);
    prev_view.add_css_class("nyx-code-editor");
    let prev_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(140)
        .max_content_height(220)
        .hexpand(true)
        .child(&prev_view)
        .build();
    prev_scroll.add_css_class("nyx-code-scroll");
    preview_panel.append(&prev_scroll);
    body.append(&preview_panel);

    {
        let pp = preview_panel.clone();
        btn_close_prev.connect_clicked(move |_| pp.set_visible(false));
    }

    let items_state: Rc<RefCell<Vec<StoredConfigBackupItem>>> = Rc::new(RefCell::new(Vec::new()));
    let probed_once = Rc::new(Cell::new(false));
    let trigger_slot: BoolTriggerSlot = Rc::new(RefCell::new(None));

    let render_fn: Rc<dyn Fn()> = {
        let items_ref = Rc::clone(&items_state);
        let probed_r = Rc::clone(&probed_once);
        let lb = list_box;
        let cnt_b = count_badge;
        let pp = preview_panel;
        let pp_lbl = prev_path_lbl;
        let pp_buf = prev_buf;
        let rt = runtime.clone();
        let coord_r = coord.clone();
        let trig_r = Rc::clone(&trigger_slot);

        Rc::new(move || {
            clear_box_children(&lb);
            if !probed_r.get() {
                return;
            }
            let list = items_ref.borrow().clone();
            cnt_b.set_text(&if loc.is_zh() {
                format!("{} 份备份", list.len())
            } else {
                format!("{} Backups", list.len())
            });

            if list.is_empty() {
                pp.set_visible(false);
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无单文件配置备份记录，修改配置或处理 pacnew 后将自动留存于此。",
                    "No single-file config backups recorded yet; edits and .pacnew actions archive here automatically.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            for item in &list {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let title_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let spec_lbl = gtk4::Label::new(Some(&item.spec_id));
                spec_lbl.add_css_class("nyx-nav-title");
                spec_lbl.add_css_class("nyx-user-content");
                spec_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&spec_lbl, 34);
                let id_lbl = gtk4::Label::new(Some(&item.backup_id));
                id_lbl.add_css_class("nyx-badge");
                id_lbl.add_css_class("nyx-user-content");
                title_line.append(&spec_lbl);
                title_line.append(&id_lbl);
                col.append(&title_line);

                let ts_secs = (item.created_at_ms / 1000) as i64;
                let ts_txt = glib::DateTime::from_unix_local(ts_secs)
                    .ok()
                    .and_then(|dt| dt.format("%Y-%m-%d %H:%M:%S").ok())
                    .map(|g| g.to_string())
                    .unwrap_or_default();
                let size_txt = format_bytes_compact(item.byte_len);
                let meta_txt = if ts_txt.is_empty() {
                    size_txt
                } else {
                    format!("{ts_txt} · {size_txt}")
                };
                let meta_lbl = gtk4::Label::new(Some(&meta_txt));
                meta_lbl.add_css_class("nyx-caption");
                meta_lbl.add_css_class("nyx-tabular");
                meta_lbl.set_halign(gtk4::Align::Start);
                col.append(&meta_lbl);

                let btn_prev = make_pill_button(tr(loc, "预览内容", "Preview"), false);
                {
                    let p_bg = item.backup_path.clone();
                    let label_txt = format!("{}/{}", item.spec_id, item.backup_id);
                    let rt_p = rt.clone();
                    let coord_p = coord_r.clone();
                    let pp_c = pp.clone();
                    let ppl_c = pp_lbl.clone();
                    let ppb_c = pp_buf.clone();
                    btn_prev.connect_clicked(move |_| {
                        let path_c = p_bg.clone();
                        let lbl_c = label_txt.clone();
                        let pp_d = pp_c.clone();
                        let ppl_d = ppl_c.clone();
                        let ppb_d = ppb_c.clone();
                        let coord_d = coord_p.clone();
                        coord_p.spawn_scoped(
                            &rt_p,
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    read_stored_config_backup(&path_c)
                                })
                                .await
                                .map_err(|e| e.to_string())
                            },
                            move |res| match res {
                                Ok(Ok(content)) => {
                                    ppl_d.set_text(&lbl_c);
                                    ppb_d.set_text(&content);
                                    pp_d.set_visible(true);
                                }
                                _ => {
                                    coord_d.toast(tr(
                                        loc,
                                        "无法读取该备份文件内容（可能为二进制或权限受限）。",
                                        "Unable to preview backup file (binary or unreadable).",
                                    ));
                                }
                            },
                        );
                    });
                }

                let btn_del = make_pill_button(tr(loc, "删除", "Delete"), false);
                btn_del.add_css_class("nyx-action-danger");
                if rt.read_only_mode {
                    btn_del.set_sensitive(false);
                    btn_del.set_tooltip_text(Some(ro_tip));
                } else {
                    let p_bg = item.backup_path.clone();
                    let spec_n = item.spec_id.clone();
                    let bak_n = item.backup_id.clone();
                    let rt_d = rt.clone();
                    let coord_d = coord_r.clone();
                    let trig_d = Rc::clone(&trig_r);
                    btn_del.connect_clicked(move |b| {
                        if rt_d.read_only_mode {
                            return;
                        }
                        let body = if loc.is_zh() {
                            format!("确定删除本地历史备份 {spec_n}/{bak_n} 吗？")
                        } else {
                            format!("Delete local backup archive {spec_n}/{bak_n}?")
                        };
                        let path_run = p_bg.clone();
                        let rt_run = rt_d.clone();
                        let coord_run = coord_d.clone();
                        let trig_run = Rc::clone(&trig_d);
                        confirm_destructive(
                            Some(b),
                            tr(loc, "删除本地配置备份", "Delete Config Backup"),
                            &body,
                            tr(loc, "确认删除", "Delete"),
                            move || {
                                let coord_done = coord_run.clone();
                                let trig_done = Rc::clone(&trig_run);
                                coord_run.spawn_scoped(
                                    &rt_run,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            delete_stored_config_backup(&path_run)
                                        })
                                        .await
                                        .map_err(|e| e.to_string())
                                    },
                                    move |res| match res {
                                        Ok(Ok(())) => {
                                            if let Some(ref f) = *trig_done.borrow() {
                                                f(false);
                                            }
                                            coord_done.toast(tr(
                                                loc,
                                                "已清理所选配置备份。",
                                                "Deleted selected config backup.",
                                            ));
                                        }
                                        _ => {
                                            coord_done.toast(tr(
                                                loc,
                                                "删除配置备份失败。",
                                                "Failed deleting config backup.",
                                            ));
                                        }
                                    },
                                );
                            },
                        );
                    });
                }

                row.append(&col);
                row.append(&btn_prev);
                row.append(&btn_del);
                lb.append(&row);
            }
        })
    };

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let items_r = Rc::clone(&items_state);
        let probed_r = Rc::clone(&probed_once);
        let r_fn = Rc::clone(&render_fn);
        let btn_l = refresh_btn.clone();

        Rc::new(move |notify_toast: bool| {
            btn_l.set_sensitive(false);
            let items_done = Rc::clone(&items_r);
            let probed_done = Rc::clone(&probed_r);
            let r_done = Rc::clone(&r_fn);
            let btn_done = btn_l.clone();
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| list_all_config_backups(40))
                        .await
                        .unwrap_or_default()
                },
                move |items| {
                    btn_done.set_sensitive(true);
                    probed_done.set(true);
                    *items_done.borrow_mut() = items;
                    r_done();
                    if notify_toast {
                        coord_done.toast(tr(
                            loc,
                            "已刷新本地配置备份历史列表。",
                            "Refreshed config backup archive.",
                        ));
                    }
                },
            );
        })
    };
    *trigger_slot.borrow_mut() = Some(Rc::clone(&trigger_load));
    {
        let tl_hook = Rc::clone(&trigger_load);
        *hooks.refresh_backup_archive.borrow_mut() = Some(Rc::new(move || tl_hook(false)));
    }

    {
        let tl = Rc::clone(&trigger_load);
        refresh_btn.connect_clicked(move |_| tl(true));
    }
    trigger_load(false);

    let _ = &trigger_load;
    card
}
