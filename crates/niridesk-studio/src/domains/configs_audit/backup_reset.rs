//! Domain 10 Sub-Tab 4 (`"backup"`) — KDL Config Snapshots, Transactional Factory Defaults
//! (`"kdl-snapshots"`), Local Config Backup Archive Inspector (`"config-backups-history"`), and
//! Portable Machine Migration Bundle (`"configs-portable-bundle"`).
//!
//! - **What this file owns**:
//!   1. Card `"kdl-snapshots"`: Point-in-time KDL configuration snapshot creation, syntax-validated
//!      atomic restoration (`NiriSnapshotManager`), deletion, and two-step transactional Factory
//!      Defaults (`restore_factory_defaults_transactional`) that preserves monitor & hardware guards.
//!   2. Card `"config-backups-history"`: Read/preview/prune browser over `.bak` archives in
//!      `$XDG_STATE_HOME/niridesk/config-backups/` created by the Config Editor, Kernel Tunables,
//!      Kernel Modules Drop-In, and Arch `.pacnew` resolver.
//!   3. Card `"configs-portable-bundle"`: Portable `.tar.gz` migration bundle export (strictly
//!      excluding machine-specific monitor/render guards, secrets, and `/etc`), tar-slip-proof
//!      preview (`preview_portable_bundle`), and `niri validate -c` + backup-protected import
//!      (`import_portable_bundle_transactional`).
//! - **Explicitly does NOT touch**: Never deletes snapshot or backup directories outside
//!   `state_root_dir()`, never modifies monitor/hardware guard KDL files during factory reset or
//!   bundle import, and never executes blocking I/O on the GTK main thread.
//!   *(Note: snapshot deletion uses the local symlink-safe `validate_and_delete_snapshot_dir`
//!   helper inside this module until `niridesk-sys` exposes `NiriSnapshotManager::delete_snapshot`.)*
//! - **Fault-isolation & safety boundaries**: Restores and imports update `hooks.reload_active_editor`
//!   and `hooks.refresh_backup_archive` and broadcast theme/locale updates cleanly; all raw backup
//!   spec IDs, bundle file paths, and filenames carry `.nd-user-content` to keep single-language UI
//!   audits 100% pure.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppearanceConfigFile, ConfigSnapshotMeta, LanguageConfigFile, NiriAction,
    PortableBundlePreview, PortableFileCategory, StoredConfigBackupItem,
    default_bundle_export_path, delete_stored_config_backup, export_portable_bundle,
    import_portable_bundle_transactional, list_all_config_backups, load_user_desktop_state,
    preview_portable_bundle, read_stored_config_backup, restore_factory_defaults_transactional,
    state_root_dir,
};

use super::{BoolTriggerSlot, ConfigsAuditHooks};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    confirm_destructive, configure_ellipsize, make_pill_button, set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

const INITIAL_SNAPSHOT_CAP: usize = 12;
const INITIAL_BACKUP_CAP: usize = 40;
const MAX_FETCH_BACKUPS: usize = 1000;

/// Strict local snapshot deletion guard (kept inside `configs_audit` until `niridesk-sys`
/// exposes `NiriSnapshotManager::delete_snapshot`). Rejects symlinks, traversal, wrong parent
/// directories, and mismatched folder names before calling `remove_dir_all`.
fn validate_and_delete_snapshot_dir(
    state_root: &Path,
    snapshot_id: &str,
    snapshot_dir: &Path,
) -> Result<(), String> {
    if snapshot_id.is_empty()
        || snapshot_id == "."
        || snapshot_id == ".."
        || snapshot_id.contains('/')
        || snapshot_id.contains('\\')
        || snapshot_id.contains('\0')
        || snapshot_id.contains("..")
    {
        return Err("invalid snapshot identifier".to_string());
    }
    let meta = std::fs::symlink_metadata(snapshot_dir)
        .map_err(|e| format!("snapshot path inaccessible: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("refusing to delete symlink or non-directory snapshot".to_string());
    }
    let canon_state = std::fs::canonicalize(state_root)
        .map_err(|e| format!("state root unavailable: {e}"))?;
    let expected_parent = std::fs::canonicalize(canon_state.join("recovery-snapshots"))
        .map_err(|e| format!("recovery-snapshots dir unavailable: {e}"))?;
    let canon_dir = std::fs::canonicalize(snapshot_dir)
        .map_err(|e| format!("snapshot dir canonicalization failed: {e}"))?;
    if canon_dir.parent() != Some(expected_parent.as_path())
        || canon_dir.file_name().and_then(|s| s.to_str()) != Some(snapshot_id)
    {
        return Err("snapshot directory escapes recovery-snapshots root".to_string());
    }
    std::fs::remove_dir_all(&canon_dir).map_err(|e| e.to_string())
}

fn format_reload_warning_suffix(reload_err: Option<&str>, loc: UiLocale) -> String {
    match (reload_err, loc) {
        (Some(err), UiLocale::ZhCn) => format!("（但 Niri 重载失败：{err}）"),
        (Some(err), UiLocale::EnUs) => format!(" (but Niri reload failed: {err})"),
        (None, _) => String::new(),
    }
}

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
    snap_count_badge.add_css_class("nd-badge");
    snap_count_badge.add_css_class("nd-tabular");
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
    snap_status_lbl.add_css_class("nd-caption");
    snap_status_lbl.set_halign(gtk4::Align::Start);
    snap_status_lbl.set_wrap(true);
    snap_status_lbl.set_xalign(0.0);
    snap_body.append(&snap_status_lbl);

    let snaps_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    snaps_list_box.set_hexpand(true);
    snap_body.append(&snaps_list_box);

    let snaps_state: Rc<RefCell<Vec<ConfigSnapshotMeta>>> =
        Rc::new(RefCell::new(initial.snapshots.clone()));
    let show_all_snaps = Rc::new(Cell::new(false));
    let op_busy = Rc::new(Cell::new(false));
    type RebuildSnapsFn = Rc<dyn Fn()>;
    let rebuild_snaps_slot: Rc<RefCell<Option<RebuildSnapsFn>>> = Rc::new(RefCell::new(None));
    let weak_rebuild_slot = Rc::downgrade(&rebuild_snaps_slot);

    let btn_factory = make_pill_button(
        tr(loc, "恢复出厂默认设置", "Restore Factory Defaults"),
        false,
    );
    btn_factory.add_css_class("nd-action-danger");
    if runtime.read_only_mode {
        btn_factory.set_sensitive(false);
        btn_factory.set_tooltip_text(Some(ro_tip));
    }

    let rebuild_snaps_fn: RebuildSnapsFn = {
        let list_w = snaps_list_box;
        let state_ref = Rc::clone(&snaps_state);
        let show_all_r = Rc::clone(&show_all_snaps);
        let busy_r = Rc::clone(&op_busy);
        let entry_w = snap_entry.clone();
        let btn_create_w = btn_create_snap.clone();
        let btn_factory_w = btn_factory.clone();
        let badge_w = snap_count_badge;
        let status_w = snap_status_lbl.clone();
        let rt_base = runtime.clone();
        let hooks_base = hooks.clone();
        let coord_base = coord.clone();
        let slot_weak = weak_rebuild_slot.clone();

        Rc::new(move || {
            clear_box_children(&list_w);
            let ro = rt_base.read_only_mode;
            let is_busy = busy_r.get();
            entry_w.set_sensitive(!ro && !is_busy);
            btn_create_w.set_sensitive(!ro && !is_busy);
            btn_factory_w.set_sensitive(!ro && !is_busy);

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
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            let expanded = show_all_r.get();
            let display_cap = if expanded {
                list.len()
            } else {
                INITIAL_SNAPSHOT_CAP
            };
            let busy_tip = tr(loc, "正在执行另一项快照操作，请稍候", "Another snapshot operation is in progress");

            let snaps_list = build_list();
            for (idx, snap) in list.iter().take(display_cap).enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let disp_title = localize_snapshot_title(snap, idx, loc);
                let t_lbl = gtk4::Label::new(Some(&disp_title));
                t_lbl.add_css_class("nd-row-title");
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
                m_lbl.add_css_class("nd-caption");
                m_lbl.add_css_class("nd-tabular");
                m_lbl.set_halign(gtk4::Align::Start);

                col.append(&t_lbl);
                col.append(&m_lbl);

                let btn_restore =
                    make_pill_button(tr(loc, "校验并恢复", "Validate & Restore"), false);
                let restore_a11y = if loc.is_zh() {
                    format!("校验并恢复快照 {disp_title}")
                } else {
                    format!("Validate and restore snapshot {disp_title}")
                };
                btn_restore.update_property(&[gtk4::accessible::Property::Label(&restore_a11y)]);
                if ro {
                    btn_restore.set_sensitive(false);
                    btn_restore.set_tooltip_text(Some(ro_tip));
                } else if is_busy {
                    btn_restore.set_sensitive(false);
                    btn_restore.set_tooltip_text(Some(busy_tip));
                } else {
                    let snap_id = snap.id.clone();
                    let rt_r = rt_base.clone();
                    let status_r = status_w.clone();
                    let hooks_r = hooks_base.clone();
                    let coord_r = coord_base.clone();
                    let busy_act = Rc::clone(&busy_r);
                    let slot_act = slot_weak.clone();
                    let snap_title_confirm = disp_title.clone();
                    btn_restore.connect_clicked(move |btn_clicked| {
                        if rt_r.read_only_mode || busy_act.get() {
                            return;
                        }
                        let rt_c = rt_r.clone();
                        let id_bg = snap_id.clone();
                        let st_done = status_r.clone();
                        let hooks_done = hooks_r.clone();
                        let coord_done = coord_r.clone();
                        let busy_run = Rc::clone(&busy_act);
                        let slot_run = slot_act.clone();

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
                                if busy_run.get() {
                                    return;
                                }
                                busy_run.set(true);
                                if let Some(rc) = slot_run.upgrade()
                                    && let Some(ref f) = *rc.borrow()
                                {
                                    f();
                                }
                                st_done.remove_css_class("error");
                                st_done.set_text(tr(
                                    loc,
                                    "正在校验语法并恢复所选快照…",
                                    "Validating syntax and restoring selected snapshot...",
                                ));
                                let mgr = rt_c.snapshot_mgr.clone();
                                let niri_c = rt_c.niri.clone();
                                let st_cb = st_done.clone();
                                let coord_cb = coord_done.clone();
                                let hooks_cb = hooks_done.clone();
                                let busy_cb = Rc::clone(&busy_run);
                                let slot_cb = slot_run.clone();
                                coord_done.spawn_scoped(
                                    &rt_c,
                                    async move {
                                        let res = mgr
                                            .restore_snapshot(&id_bg)
                                            .await
                                            .map_err(|e| e.to_string());
                                        let reload_err = if res.is_ok()
                                            && let Some(client) = niri_c
                                        {
                                            client
                                                .action(NiriAction::LoadConfigFile { path: None })
                                                .await
                                                .err()
                                                .map(|e| e.to_string())
                                        } else {
                                            None
                                        };
                                        (res, reload_err)
                                    },
                                    move |(res, reload_err)| {
                                        busy_cb.set(false);
                                        if let Some(rc) = slot_cb.upgrade()
                                            && let Some(ref f) = *rc.borrow()
                                        {
                                            f();
                                        }
                                        match res {
                                            Ok(count) => {
                                                hooks_cb.trigger_reload_active_editor();
                                                let suffix = format_reload_warning_suffix(
                                                    reload_err.as_deref(),
                                                    loc,
                                                );
                                                if reload_err.is_some() {
                                                    st_cb.add_css_class("error");
                                                } else {
                                                    st_cb.remove_css_class("error");
                                                }
                                                let msg = if loc.is_zh() {
                                                    format!(
                                                        "已通过校验并成功恢复 {count} 个 .kdl 模块文件{suffix}。"
                                                    )
                                                } else {
                                                    format!(
                                                        "Validated and restored {count} .kdl module files{suffix}."
                                                    )
                                                };
                                                st_cb.set_text(&msg);
                                                coord_cb.toast(&msg);
                                            }
                                            Err(err) => {
                                                st_cb.add_css_class("error");
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("快照恢复失败：{err}")
                                                    }
                                                    UiLocale::EnUs => {
                                                        format!("Snapshot restore failed: {err}")
                                                    }
                                                };
                                                st_cb.set_text(&msg);
                                                coord_cb.toast(&msg);
                                            }
                                        }
                                    },
                                );
                            },
                        );
                    });
                }

                let btn_del_snap = make_pill_button(tr(loc, "删除", "Delete"), false);
                btn_del_snap.add_css_class("nd-action-danger");
                let del_a11y = if loc.is_zh() {
                    format!("删除配置快照 {disp_title}")
                } else {
                    format!("Delete snapshot {disp_title}")
                };
                btn_del_snap.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
                if ro {
                    btn_del_snap.set_sensitive(false);
                    btn_del_snap.set_tooltip_text(Some(ro_tip));
                } else if is_busy {
                    btn_del_snap.set_sensitive(false);
                    btn_del_snap.set_tooltip_text(Some(busy_tip));
                } else {
                    let del_id = snap.id.clone();
                    let del_dir = snap.snapshot_dir.clone();
                    let del_title = disp_title.clone();
                    let rt_d = rt_base.clone();
                    let st_d = status_w.clone();
                    let list_d = Rc::clone(&state_ref);
                    let slot_d = slot_weak.clone();
                    let busy_d = Rc::clone(&busy_r);
                    let coord_d = coord_base.clone();
                    btn_del_snap.connect_clicked(move |btn_clicked| {
                        if rt_d.read_only_mode || busy_d.get() {
                            return;
                        }
                        let rt_c = rt_d.clone();
                        let st_done = st_d.clone();
                        let list_done = Rc::clone(&list_d);
                        let slot_done = slot_d.clone();
                        let busy_run = Rc::clone(&busy_d);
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
                                if busy_run.get() {
                                    return;
                                }
                                busy_run.set(true);
                                if let Some(rc) = slot_done.upgrade()
                                    && let Some(ref f) = *rc.borrow()
                                {
                                    f();
                                }
                                let mgr = rt_c.snapshot_mgr.clone();
                                let st_cb = st_done.clone();
                                let list_cb = Rc::clone(&list_done);
                                let slot_cb = slot_done.clone();
                                let busy_cb = Rc::clone(&busy_run);
                                let coord_cb = coord_done.clone();
                                coord_done.spawn_scoped(
                                    &rt_c,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            validate_and_delete_snapshot_dir(
                                                &state_root_dir(),
                                                &id_bg,
                                                &dir_bg,
                                            )?;
                                            mgr.list_snapshots().map_err(|e| e.to_string())
                                        })
                                        .await
                                        .map_err(|e| e.to_string())?
                                    },
                                    move |res| {
                                        busy_cb.set(false);
                                        match res {
                                            Ok(updated) => {
                                                *list_cb.borrow_mut() = updated;
                                                if let Some(rc) = slot_cb.upgrade()
                                                    && let Some(ref f) = *rc.borrow()
                                                {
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
                                            Err(err) => {
                                                if let Some(rc) = slot_cb.upgrade()
                                                    && let Some(ref f) = *rc.borrow()
                                                {
                                                    f();
                                                }
                                                st_cb.add_css_class("error");
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("删除配置快照失败：{err}")
                                                    }
                                                    UiLocale::EnUs => {
                                                        format!("Failed deleting configuration snapshot: {err}")
                                                    }
                                                };
                                                st_cb.set_text(&msg);
                                                coord_cb.toast(&msg);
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
                snaps_list.append(&row);
            }
            list_w.append(&snaps_list);

            if list.len() > INITIAL_SNAPSHOT_CAP {
                let foot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let note = gtk4::Label::new(Some(&if expanded {
                    if loc.is_zh() {
                        format!("已展开全部 {} 份配置快照。", list.len())
                    } else {
                        format!("Showing all {} snapshots.", list.len())
                    }
                } else if loc.is_zh() {
                    format!(
                        "仅展示最新 {INITIAL_SNAPSHOT_CAP} 份（共 {} 份）。",
                        list.len()
                    )
                } else {
                    format!(
                        "Showing latest {INITIAL_SNAPSHOT_CAP} of {} snapshots.",
                        list.len()
                    )
                }));
                note.add_css_class("nd-caption");
                note.set_hexpand(true);
                note.set_halign(gtk4::Align::Start);
                let toggle_btn = make_pill_button(
                    if expanded {
                        tr(loc, "收起列表", "Show Less")
                    } else {
                        tr(loc, "显示全部", "Show All")
                    },
                    false,
                );
                let sa = Rc::clone(&show_all_r);
                let sl = slot_weak.clone();
                toggle_btn.connect_clicked(move |_| {
                    sa.set(!sa.get());
                    if let Some(rc) = sl.upgrade()
                        && let Some(ref f) = *rc.borrow()
                    {
                        f();
                    }
                });
                foot.append(&note);
                foot.append(&toggle_btn);
                list_w.append(&foot);
            }
        })
    };

    *rebuild_snaps_slot.borrow_mut() = Some(Rc::clone(&rebuild_snaps_fn));
    {
        let slot_clear = Rc::clone(&rebuild_snaps_slot);
        snap_card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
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
        let busy_cs = Rc::clone(&op_busy);
        let status_w = snap_status_lbl.clone();
        let btn_cs = btn_create_snap;
        let coord_cs = coord.clone();

        btn_cs.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode || busy_cs.get() {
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
            busy_cs.set(true);
            rebuild_c();
            btn_clicked.set_label(tr(loc, "创建中…", "Creating…"));
            status_w.remove_css_class("error");

            let mgr = rt.snapshot_mgr.clone();
            let entry_done = entry_w.clone();
            let st_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let busy_done = Rc::clone(&busy_cs);
            let msg_done = status_w.clone();
            let btn_done = btn_clicked.clone();
            let coord_done = coord_cs.clone();

            coord_cs.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let created = mgr.create_snapshot(&label).map_err(|e| e.to_string())?;
                        let list = mgr.list_snapshots().map_err(|e| e.to_string())?;
                        Ok::<_, String>((created, list))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_label(tr(loc, "创建配置快照", "Create Snapshot"));
                    match res {
                        Ok((_, updated_list)) => {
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
                        }
                        Err(err) => {
                            rb_done();
                            msg_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("创建配置快照失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed creating configuration snapshot: {err}")
                                }
                            };
                            msg_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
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
    factory_desc.add_css_class("nd-caption");
    factory_desc.set_halign(gtk4::Align::Start);
    factory_desc.set_hexpand(true);
    factory_desc.set_wrap(true);
    factory_desc.set_xalign(0.0);

    {
        let rt = runtime.clone();
        let status_w = snap_status_lbl;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);
        let busy_f = Rc::clone(&op_busy);
        let hooks_f = hooks.clone();
        let coord_c = coord.clone();

        btn_factory.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode || busy_f.get() {
                return;
            }
            let btn_action = btn_clicked.clone();
            let rt_c = rt.clone();
            let st_done = status_w.clone();
            let list_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let busy_run = Rc::clone(&busy_f);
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
                    if busy_run.get() {
                        return;
                    }
                    busy_run.set(true);
                    rb_done();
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
                    let busy_cb = Rc::clone(&busy_run);
                    let coord_cb = coord_done.clone();
                    let hooks_cb = hooks_done.clone();

                    coord_done.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = restore_factory_defaults_transactional(&niri_dir, &state_dir)
                                .await
                                .map_err(|e| e.to_string());
                            let reload_err = if res.is_ok()
                                && let Some(client) = niri_c
                            {
                                client
                                    .action(NiriAction::LoadConfigFile { path: None })
                                    .await
                                    .err()
                                    .map(|e| e.to_string())
                            } else {
                                None
                            };
                            let (snaps_opt, disk_state, app_file, lang_file) =
                                tokio::task::spawn_blocking(move || {
                                    let snaps = mgr.list_snapshots().ok();
                                    let disk_state = load_user_desktop_state();
                                    let app_file = AppearanceConfigFile::load_from(
                                        &AppearanceConfigFile::default_path(),
                                    );
                                    let lang_file = LanguageConfigFile::load_from(
                                        &LanguageConfigFile::default_path(),
                                    );
                                    (snaps, disk_state, app_file, lang_file)
                                })
                                .await
                                .map_err(|_| ())
                                .unwrap_or_else(|()| {
                                    (
                                        None,
                                        load_user_desktop_state(),
                                        AppearanceConfigFile::load_from(
                                            &AppearanceConfigFile::default_path(),
                                        ),
                                        LanguageConfigFile::load_from(
                                            &LanguageConfigFile::default_path(),
                                        ),
                                    )
                                });
                            (res, reload_err, snaps_opt, disk_state, app_file, lang_file)
                        },
                        move |(res, reload_err, snaps_opt, disk_state, app_file, lang_file)| {
                            busy_cb.set(false);
                            btn_done.set_label(tr(
                                loc,
                                "恢复出厂默认设置",
                                "Restore Factory Defaults",
                            ));
                            match res {
                                Ok(outcome) => {
                                    if let Some(snaps) = snaps_opt {
                                        *list_done.borrow_mut() = snaps;
                                    }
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
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadPowerTimers,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadPerformancePolicy,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadNotificationRules,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::SetNightLight {
                                            enabled: disk_state.night_light.enabled,
                                            kelvin: Some(u32::from(disk_state.night_light.kelvin)),
                                        },
                                    );
                                    if new_cfg.locale != prev_locale {
                                        coord_cb.request_locale_switch(new_cfg.locale);
                                    }

                                    let suffix =
                                        format_reload_warning_suffix(reload_err.as_deref(), loc);
                                    if reload_err.is_some() {
                                        st_cb.add_css_class("error");
                                    } else {
                                        st_cb.remove_css_class("error");
                                    }
                                    let msg = if loc.is_zh() {
                                        format!(
                                            "已事务级恢复 {} 份默认配置，并完好保留 {} 份显示器与硬件防护文件{suffix}。",
                                            outcome.reset_files.len(),
                                            outcome.preserved_guards.len()
                                        )
                                    } else {
                                        format!(
                                            "Reset {} managed files to factory defaults while preserving {} hardware guard files{suffix}.",
                                            outcome.reset_files.len(),
                                            outcome.preserved_guards.len()
                                        )
                                    };
                                    st_cb.set_text(&msg);
                                    coord_cb.toast(&msg);
                                }
                                Err(err) => {
                                    rb_done();
                                    st_cb.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("恢复出厂默认失败（已尝试原子回滚）：{err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Factory reset failed (rolled back): {err}")
                                        }
                                    };
                                    st_cb.set_text(&msg);
                                    coord_cb.toast(&msg);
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

/// Build Card `"config-backups-history"` inspecting `$XDG_STATE_HOME/niridesk/config-backups/`.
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
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新备份", "Refresh"), false);
    actions.append(&count_badge);
    actions.append(&refresh_btn);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取本地配置备份目录…",
        "Loading local configuration backup archive...",
    )));
    init_lbl.add_css_class("nd-caption");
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
    preview_panel.add_css_class("nd-inset");
    preview_panel.set_visible(false);

    let prev_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(loc, "备份内容预览", "Backup Content Preview")));
    prev_title.add_css_class("nd-row-title");
    let prev_path_lbl = gtk4::Label::new(None);
    prev_path_lbl.add_css_class("nd-caption");
    prev_path_lbl.add_css_class("nd-user-content");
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
    prev_view.add_css_class("nd-code-editor");
    let prev_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(140)
        .max_content_height(220)
        .hexpand(true)
        .child(&prev_view)
        .build();
    prev_scroll.add_css_class("nd-code-scroll");
    preview_panel.append(&prev_scroll);
    body.append(&preview_panel);

    {
        let pp = preview_panel.clone();
        btn_close_prev.connect_clicked(move |_| pp.set_visible(false));
    }

    let items_state: Rc<RefCell<Vec<StoredConfigBackupItem>>> = Rc::new(RefCell::new(Vec::new()));
    let load_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let show_all_backups = Rc::new(Cell::new(false));
    let probed_once = Rc::new(Cell::new(false));
    let trigger_slot: BoolTriggerSlot = Rc::new(RefCell::new(None));
    let weak_trigger_slot = Rc::downgrade(&trigger_slot);
    type WeakRenderSlot = Rc<RefCell<Option<std::rc::Weak<dyn Fn()>>>>;
    let self_render_slot: WeakRenderSlot = Rc::new(RefCell::new(None));

    let render_fn: Rc<dyn Fn()> = {
        let items_ref = Rc::clone(&items_state);
        let err_ref = Rc::clone(&load_error);
        let show_all_r = Rc::clone(&show_all_backups);
        let probed_r = Rc::clone(&probed_once);
        let lb = list_box;
        let cnt_b = count_badge;
        let pp = preview_panel;
        let pp_lbl = prev_path_lbl;
        let pp_buf = prev_buf;
        let rt = runtime.clone();
        let coord_r = coord.clone();
        let trig_weak = weak_trigger_slot.clone();
        let self_r = Rc::clone(&self_render_slot);

        let render_rc: Rc<dyn Fn()> = Rc::new(move || {
            clear_box_children(&lb);
            if !probed_r.get() {
                return;
            }
            if let Some(ref err_msg) = *err_ref.borrow() {
                pp.set_visible(false);
                set_badge_state(&cnt_b, BadgeKind::Err, tr(loc, "读取失败", "Load Failed"));
                let msg = match loc {
                    UiLocale::ZhCn => format!("读取本地配置备份目录失败：{err_msg}"),
                    UiLocale::EnUs => format!("Failed loading config backup archive: {err_msg}"),
                };
                let err_lbl = gtk4::Label::new(Some(&msg));
                err_lbl.add_css_class("nd-caption");
                err_lbl.add_css_class("nd-user-content");
                err_lbl.add_css_class("error");
                err_lbl.set_halign(gtk4::Align::Start);
                err_lbl.set_wrap(true);
                err_lbl.set_xalign(0.0);
                lb.append(&err_lbl);
                return;
            }

            let list = items_ref.borrow().clone();
            let capped_at_fetch = list.len() >= MAX_FETCH_BACKUPS;
            cnt_b.set_text(&match (loc.is_zh(), capped_at_fetch) {
                (true, true) => format!("{} 份备份以上", list.len()),
                (true, false) => format!("{} 份备份", list.len()),
                (false, true) => format!("{}+ Backups", list.len()),
                (false, false) => format!("{} Backups", list.len()),
            });

            if list.is_empty() {
                pp.set_visible(false);
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无单文件配置备份记录，修改配置或处理 pacnew 后将自动留存于此。",
                    "No single-file config backups recorded yet; edits and .pacnew actions archive here automatically.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            let expanded = show_all_r.get();
            let display_cap = if expanded {
                list.len()
            } else {
                INITIAL_BACKUP_CAP
            };

            let backups_list = build_list();
            for item in list.iter().take(display_cap) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let title_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let spec_lbl = gtk4::Label::new(Some(&item.spec_id));
                spec_lbl.add_css_class("nd-row-title");
                spec_lbl.add_css_class("nd-user-content");
                spec_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&spec_lbl, 34);
                let id_lbl = gtk4::Label::new(Some(&item.backup_id));
                id_lbl.add_css_class("nd-badge");
                id_lbl.add_css_class("nd-user-content");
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
                meta_lbl.add_css_class("nd-caption");
                meta_lbl.add_css_class("nd-tabular");
                meta_lbl.set_halign(gtk4::Align::Start);
                col.append(&meta_lbl);

                let full_label = format!("{}/{}", item.spec_id, item.backup_id);
                let btn_prev = make_pill_button(tr(loc, "预览内容", "Preview"), false);
                let prev_a11y = if loc.is_zh() {
                    format!("预览备份内容 {full_label}")
                } else {
                    format!("Preview backup {full_label}")
                };
                btn_prev.update_property(&[gtk4::accessible::Property::Label(&prev_a11y)]);
                {
                    let p_bg = item.backup_path.clone();
                    let label_txt = full_label.clone();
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
                                    read_stored_config_backup(&path_c).map_err(|e| e.to_string())
                                })
                                .await
                                .map_err(|e| e.to_string())?
                            },
                            move |res| match res {
                                Ok(content) => {
                                    ppl_d.set_text(&lbl_c);
                                    ppb_d.set_text(&content);
                                    pp_d.set_visible(true);
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("无法读取该备份文件内容：{err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Unable to preview backup file: {err}")
                                        }
                                    };
                                    coord_d.toast(&msg);
                                }
                            },
                        );
                    });
                }

                let btn_del = make_pill_button(tr(loc, "删除", "Delete"), false);
                btn_del.add_css_class("nd-action-danger");
                let del_a11y = if loc.is_zh() {
                    format!("删除备份 {full_label}")
                } else {
                    format!("Delete backup {full_label}")
                };
                btn_del.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
                if rt.read_only_mode {
                    btn_del.set_sensitive(false);
                    btn_del.set_tooltip_text(Some(ro_tip));
                } else {
                    let p_bg = item.backup_path.clone();
                    let spec_n = item.spec_id.clone();
                    let bak_n = item.backup_id.clone();
                    let rt_d = rt.clone();
                    let coord_d = coord_r.clone();
                    let trig_d = trig_weak.clone();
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
                        let trig_run = trig_d.clone();
                        confirm_destructive(
                            Some(b),
                            tr(loc, "删除本地配置备份", "Delete Config Backup"),
                            &body,
                            tr(loc, "确认删除", "Delete"),
                            move || {
                                let coord_done = coord_run.clone();
                                let trig_done = trig_run.clone();
                                coord_run.spawn_scoped(
                                    &rt_run,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            delete_stored_config_backup(&path_run)
                                                .map_err(|e| e.to_string())
                                        })
                                        .await
                                        .map_err(|e| e.to_string())?
                                    },
                                    move |res| match res {
                                        Ok(()) => {
                                            if let Some(trig_rc) = trig_done.upgrade()
                                                && let Some(ref f) = *trig_rc.borrow()
                                            {
                                                f(false);
                                            }
                                            coord_done.toast(tr(
                                                loc,
                                                "已清理所选配置备份。",
                                                "Deleted selected config backup.",
                                            ));
                                        }
                                        Err(err) => {
                                            let msg = match loc {
                                                UiLocale::ZhCn => {
                                                    format!("删除配置备份失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed deleting config backup: {err}")
                                                }
                                            };
                                            coord_done.toast(&msg);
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
                backups_list.append(&row);
            }
            lb.append(&backups_list);

            if list.len() > INITIAL_BACKUP_CAP || capped_at_fetch {
                let foot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let note_txt = if expanded {
                    if loc.is_zh() {
                        if capped_at_fetch {
                            format!("已展开最新 {} 份（达到单次加载上限）。", list.len())
                        } else {
                            format!("已展开全部 {} 份历史备份。", list.len())
                        }
                    } else if capped_at_fetch {
                        format!("Showing newest {} backups (fetch cap reached).", list.len())
                    } else {
                        format!("Showing all {} backups.", list.len())
                    }
                } else if loc.is_zh() {
                    if capped_at_fetch {
                        format!(
                            "仅展示最新 {INITIAL_BACKUP_CAP} 份（至少 {} 份）。",
                            list.len()
                        )
                    } else {
                        format!(
                            "仅展示最新 {INITIAL_BACKUP_CAP} 份（共 {} 份）。",
                            list.len()
                        )
                    }
                } else if capped_at_fetch {
                    format!(
                        "Showing latest {INITIAL_BACKUP_CAP} of {}+ backups.",
                        list.len()
                    )
                } else {
                    format!(
                        "Showing latest {INITIAL_BACKUP_CAP} of {} backups.",
                        list.len()
                    )
                };
                let note = gtk4::Label::new(Some(&note_txt));
                note.add_css_class("nd-caption");
                note.set_hexpand(true);
                note.set_halign(gtk4::Align::Start);
                foot.append(&note);
                if list.len() > INITIAL_BACKUP_CAP {
                    let toggle_btn = make_pill_button(
                        if expanded {
                            tr(loc, "收起列表", "Show Less")
                        } else {
                            tr(loc, "显示全部", "Show All")
                        },
                        false,
                    );
                    let sa = Rc::clone(&show_all_r);
                    let sr = Rc::clone(&self_r);
                    toggle_btn.connect_clicked(move |_| {
                        sa.set(!sa.get());
                        if let Some(f) = sr.borrow().as_ref().and_then(|w| w.upgrade()) {
                            f();
                        }
                    });
                    foot.append(&toggle_btn);
                }
                lb.append(&foot);
            }
        });
        *self_render_slot.borrow_mut() = Some(Rc::downgrade(&render_rc));
        render_rc
    };

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let items_r = Rc::clone(&items_state);
        let err_r = Rc::clone(&load_error);
        let probed_r = Rc::clone(&probed_once);
        let r_fn = Rc::clone(&render_fn);
        let btn_l = refresh_btn.clone();

        Rc::new(move |notify_toast: bool| {
            btn_l.set_sensitive(false);
            let items_done = Rc::clone(&items_r);
            let err_done = Rc::clone(&err_r);
            let probed_done = Rc::clone(&probed_r);
            let r_done = Rc::clone(&r_fn);
            let btn_done = btn_l.clone();
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| list_all_config_backups(MAX_FETCH_BACKUPS))
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    probed_done.set(true);
                    match res {
                        Ok(items) => {
                            *err_done.borrow_mut() = None;
                            *items_done.borrow_mut() = items;
                            r_done();
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新本地配置备份历史列表。",
                                    "Refreshed config backup archive.",
                                ));
                            }
                        }
                        Err(err) => {
                            *err_done.borrow_mut() = Some(err.clone());
                            r_done();
                            let msg = match loc {
                                UiLocale::ZhCn => format!("刷新本地配置备份失败：{err}"),
                                UiLocale::EnUs => format!("Failed refreshing backup archive: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };
    *trigger_slot.borrow_mut() = Some(Rc::clone(&trigger_load));
    {
        let slot_clear = Rc::clone(&trigger_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    {
        let tl_hook = Rc::clone(&trigger_load);
        *hooks.refresh_backup_archive.borrow_mut() = Some(Rc::new(move || tl_hook(false)));
    }

    {
        let tl = Rc::clone(&trigger_load);
        refresh_btn.connect_clicked(move |_| tl(true));
    }
    trigger_load(false);

    card
}

pub(super) fn format_bundle_category_badge(
    cat: Option<PortableFileCategory>,
    loc: UiLocale,
) -> &'static str {
    match cat {
        Some(PortableFileCategory::NiriConfig) => tr(loc, "Niri 配置", "Niri KDL"),
        Some(PortableFileCategory::DesktopConfig) => tr(loc, "桌面偏好", "Desktop Config"),
        Some(PortableFileCategory::NiriDeskState) => tr(loc, "系统状态", "Studio State"),
        None => tr(loc, "清单文件", "Manifest"),
    }
}

pub(super) fn format_bundle_preview_summary(
    count: usize,
    total_bytes: u64,
    has_kdl: bool,
    loc: UiLocale,
) -> String {
    let size_str = format_bytes_compact(total_bytes);
    match (loc, has_kdl) {
        (UiLocale::ZhCn, true) => {
            format!("已校验迁移包清单：包含 {count} 份可移植配置（共 {size_str}），导入前将自动校验 Niri KDL 语法。")
        }
        (UiLocale::ZhCn, false) => {
            format!("已校验迁移包清单：包含 {count} 份可移植配置（共 {size_str}）。")
        }
        (UiLocale::EnUs, true) => {
            format!("Verified bundle manifest: {count} portable files ({size_str}); bundled Niri KDL will be validated before applying.")
        }
        (UiLocale::EnUs, false) => {
            format!("Verified bundle manifest: {count} portable files ({size_str}).")
        }
    }
}

/// Build Card `"configs-portable-bundle"` for Portable Machine Migration `.tar.gz` Export,
/// Tar-Slip-Safe Preview, and Transactional Import.
pub(super) fn build_portable_bundle_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "跨机便携迁移包与恢复", "Portable Machine Migration Bundle"),
        Some(tr(
            loc,
            "将可移植的用户级 Niri 模块、环境变量与桌面偏好打包为 tar.gz 迁移包（严格排除显示器、显卡渲染守护、隐私数据库与 /etc 主机配置），支持安全预览与校验后事务导入。",
            "Export portable user-level Niri, env, and desktop configs into a .tar.gz bundle (strictly excluding display/render guards, secrets, and /etc), with tar-slip-safe preview and KDL-validated import.",
        )),
    );

    let mode_badge = gtk4::Label::new(Some(tr(loc, "跨机可移植", "Portable")));
    mode_badge.add_css_class("nd-badge");
    mode_badge.add_css_class("nd-badge-accent");
    actions.append(&mode_badge);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let btn_export = make_pill_button(
        tr(loc, "导出 tar.gz 迁移包", "Export .tar.gz Bundle"),
        true,
    );
    let btn_preview = make_pill_button(
        tr(loc, "选择并预览迁移包", "Choose & Preview Bundle"),
        false,
    );
    let btn_import = make_pill_button(
        tr(loc, "确认事务性导入", "Apply Transactional Import"),
        false,
    );
    btn_import.add_css_class("nd-action-primary");
    btn_import.set_sensitive(false);

    if runtime.read_only_mode {
        btn_export.set_sensitive(false);
        btn_export.set_tooltip_text(Some(ro_tip));
        btn_import.set_tooltip_text(Some(ro_tip));
    }

    btn_row.append(&btn_export);
    btn_row.append(&btn_preview);
    btn_row.append(&btn_import);
    body.append(&btn_row);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "导入过程严格校验压缩包内路径，自动保留本机显示器布局、显卡渲染防护与系统级配置不被覆盖。",
        "Imports reject any unsafe tar paths and strictly preserve host display, render-guard, secret DB, and /etc configs.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    // Preview panel (hidden until a bundle is previewed)
    let preview_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    preview_panel.add_css_class("nd-inset");
    preview_panel.set_visible(false);

    let prev_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(loc, "迁移包内容清单预览", "Bundle Manifest Preview")));
    prev_title.add_css_class("nd-row-title");
    let prev_path_lbl = gtk4::Label::new(None);
    prev_path_lbl.add_css_class("nd-caption");
    prev_path_lbl.add_css_class("nd-user-content");
    prev_path_lbl.set_halign(gtk4::Align::Start);
    prev_path_lbl.set_hexpand(true);
    configure_ellipsize(&prev_path_lbl, 52);
    let prev_count_badge = gtk4::Label::new(None);
    prev_count_badge.add_css_class("nd-badge");
    prev_count_badge.add_css_class("nd-tabular");
    prev_hdr.append(&prev_title);
    prev_hdr.append(&prev_path_lbl);
    prev_hdr.append(&prev_count_badge);
    preview_panel.append(&prev_hdr);

    let prev_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let prev_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(100)
        .max_content_height(220)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&prev_list_box)
        .build();
    preview_panel.append(&prev_scroll);
    body.append(&preview_panel);

    let loaded_preview: Rc<RefCell<Option<PortableBundlePreview>>> = Rc::new(RefCell::new(None));
    let busy_flag = Rc::new(Cell::new(false));
    let sync_bundle_buttons: Rc<dyn Fn()> = {
        let exp_w = btn_export.clone();
        let prv_w = btn_preview.clone();
        let imp_w = btn_import.clone();
        let busy_r = Rc::clone(&busy_flag);
        let prev_r = Rc::clone(&loaded_preview);
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let busy = busy_r.get();
            exp_w.set_sensitive(!ro && !busy);
            prv_w.set_sensitive(!busy);
            imp_w.set_sensitive(!ro && !busy && prev_r.borrow().is_some());
        })
    };

    // Wire Export `.tar.gz` button via GTK FileDialog::save (defaulting to ~/Documents)
    {
        let rt = runtime.clone();
        let coord_e = coord.clone();
        let busy_r = Rc::clone(&busy_flag);
        let sync_e = Rc::clone(&sync_bundle_buttons);
        let st_lbl = status_lbl.clone();

        btn_export.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_r.get() {
                return;
            }
            let def_path = default_bundle_export_path();
            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "导出 NiriDesk 跨机便携迁移包 (.tar.gz)",
                    "Export NiriDesk Portable Bundle (.tar.gz)",
                ))
                .modal(true)
                .build();
            if let Some(parent_dir) = def_path.parent() {
                dialog.set_initial_folder(Some(&gtk4::gio::File::for_path(parent_dir)));
            }
            if let Some(fname) = def_path.file_name().and_then(|s| s.to_str()) {
                dialog.set_initial_name(Some(fname));
            }
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let rt_c = rt.clone();
            let coord_c = coord_e.clone();
            let busy_c = Rc::clone(&busy_r);
            let sync_c = Rc::clone(&sync_e);
            let st_c = st_lbl.clone();

            dialog.save(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if busy_c.get() {
                    return;
                }
                let Ok(file) = res else {
                    return;
                };
                let Some(mut dest_path) = file.path() else {
                    return;
                };
                if !dest_path.to_string_lossy().ends_with(".tar.gz")
                    && !dest_path.to_string_lossy().ends_with(".tgz")
                {
                    let mut os = dest_path.into_os_string();
                    os.push(".tar.gz");
                    dest_path = PathBuf::from(os);
                }

                busy_c.set(true);
                sync_c();
                st_c.remove_css_class("error");
                st_c.set_text(tr(
                    loc,
                    "正在筛选可移植配置并打包 tar.gz 迁移包…",
                    "Collecting portable configs and building .tar.gz archive...",
                ));

                let busy_done = Rc::clone(&busy_c);
                let sync_done = Rc::clone(&sync_c);
                let st_done = st_c.clone();
                let coord_done = coord_c.clone();

                coord_c.spawn_scoped(
                    &rt_c,
                    async move { export_portable_bundle(&dest_path).await },
                    move |exp_res| {
                        busy_done.set(false);
                        sync_done();
                        match exp_res {
                            Ok(outcome) => {
                                let size_txt = format_bytes_compact(outcome.archive_bytes);
                                let fcnt = outcome.manifest.files.len();
                                let msg = if loc.is_zh() {
                                    format!(
                                        "导出成功：已打包 {fcnt} 份可移植配置（归档体积 {size_txt}），保存至 {}。",
                                        outcome.archive_path.display()
                                    )
                                } else {
                                    format!(
                                        "Exported {fcnt} portable configs ({size_txt}) to {}",
                                        outcome.archive_path.display()
                                    )
                                };
                                st_done.remove_css_class("error");
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            Err(err) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("导出迁移包失败：{err}"),
                                    UiLocale::EnUs => format!("Failed exporting bundle: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }

    // Wire Select & Preview Bundle button (read-only tar-slip-safe inspection)
    {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let busy_r = Rc::clone(&busy_flag);
        let sync_p = Rc::clone(&sync_bundle_buttons);
        let prev_r = Rc::clone(&loaded_preview);
        let st_lbl = status_lbl.clone();
        let pp = preview_panel;
        let ppl = prev_path_lbl;
        let pcb = prev_count_badge;
        let plb = prev_list_box;

        btn_preview.connect_clicked(move |btn| {
            if busy_r.get() {
                return;
            }
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(
                loc,
                "NiriDesk 便携迁移包 (*.tar.gz / *.tgz)",
                "NiriDesk Portable Bundles (*.tar.gz, *.tgz)",
            )));
            filter.add_pattern("*.tar.gz");
            filter.add_pattern("*.tgz");
            let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "选择并安全预览便携迁移包",
                    "Select & Preview Portable Migration Bundle",
                ))
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            if let Some(def_dir) = default_bundle_export_path().parent() {
                dialog.set_initial_folder(Some(&gtk4::gio::File::for_path(def_dir)));
            }
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let rt_c = rt.clone();
            let coord_c = coord_p.clone();
            let busy_c = Rc::clone(&busy_r);
            let sync_c = Rc::clone(&sync_p);
            let prev_c = Rc::clone(&prev_r);
            let st_c = st_lbl.clone();
            let pp_c = pp.clone();
            let ppl_c = ppl.clone();
            let pcb_c = pcb.clone();
            let plb_c = plb.clone();

            dialog.open(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if busy_c.get() {
                    return;
                }
                let Ok(file) = res else {
                    return;
                };
                let Some(archive_path) = file.path() else {
                    return;
                };
                busy_c.set(true);
                sync_c();
                st_c.remove_css_class("error");
                st_c.set_text(tr(
                    loc,
                    "正在执行路径穿越防线检查并解析迁移包内容…",
                    "Running tar-slip safety audit and inspecting bundle manifest...",
                ));

                let busy_done = Rc::clone(&busy_c);
                let sync_done = Rc::clone(&sync_c);
                let prev_done = Rc::clone(&prev_c);
                let st_done = st_c.clone();
                let pp_done = pp_c.clone();
                let ppl_done = ppl_c.clone();
                let pcb_done = pcb_c.clone();
                let plb_done = plb_c.clone();
                let coord_done = coord_c.clone();

                coord_c.spawn_scoped(
                    &rt_c,
                    async move { preview_portable_bundle(&archive_path).await },
                    move |res| {
                        busy_done.set(false);
                        clear_box_children(&plb_done);

                        match res {
                            Ok(preview) => {
                                let count = preview.archive_entries.len();
                                let summary = format_bundle_preview_summary(
                                    count,
                                    preview.total_uncompressed_bytes,
                                    preview.has_niri_kdl,
                                    loc,
                                );
                                ppl_done.set_text(&preview.archive_path.to_string_lossy());
                                let badge_txt = if loc.is_zh() {
                                    format!("{count} 项文件")
                                } else {
                                    format!("{count} Files")
                                };
                                set_badge_state(&pcb_done, BadgeKind::Ok, &badge_txt);

                                for entry in &preview.archive_entries {
                                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                                    let cat_lbl = gtk4::Label::new(Some(
                                        format_bundle_category_badge(entry.category, loc),
                                    ));
                                    cat_lbl.add_css_class("nd-badge");
                                    row.append(&cat_lbl);

                                    let path_lbl = gtk4::Label::new(Some(&entry.archive_path));
                                    path_lbl.add_css_class("nd-caption");
                                    path_lbl.add_css_class("nd-user-content");
                                    path_lbl.set_halign(gtk4::Align::Start);
                                    path_lbl.set_hexpand(true);
                                    configure_ellipsize(&path_lbl, 52);
                                    row.append(&path_lbl);

                                    let sz_lbl =
                                        gtk4::Label::new(Some(&format_bytes_compact(entry.byte_len)));
                                    sz_lbl.add_css_class("nd-caption");
                                    sz_lbl.add_css_class("nd-tabular");
                                    row.append(&sz_lbl);

                                    let ow_badge = gtk4::Label::new(Some(
                                        if entry.existing_target_will_overwrite {
                                            tr(loc, "覆盖本地", "Overwrite")
                                        } else {
                                            tr(loc, "新增配置", "New")
                                        },
                                    ));
                                    ow_badge.add_css_class("nd-badge");
                                    if entry.existing_target_will_overwrite {
                                        ow_badge.add_css_class("nd-badge-warn");
                                    } else {
                                        ow_badge.add_css_class("nd-badge-ok");
                                    }
                                    row.append(&ow_badge);
                                    plb_done.append(&row);
                                }

                                *prev_done.borrow_mut() = Some(preview);
                                pp_done.set_visible(true);
                                sync_done();
                                st_done.remove_css_class("error");
                                st_done.set_text(&summary);
                                coord_done.toast(&summary);
                            }
                            Err(err) => {
                                *prev_done.borrow_mut() = None;
                                pp_done.set_visible(false);
                                sync_done();
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("安全校验已拦截该压缩包：{err}")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Bundle rejected by safety audit: {err}")
                                    }
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }

    // Wire Confirmed Transactional Import button
    {
        let rt = runtime.clone();
        let coord_i = coord.clone();
        let hooks_i = hooks.clone();
        let busy_r = Rc::clone(&busy_flag);
        let sync_i = sync_bundle_buttons;
        let prev_r = Rc::clone(&loaded_preview);
        let st_lbl = status_lbl;

        btn_import.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_r.get() {
                return;
            }
            let Some(preview) = prev_r.borrow().clone() else {
                coord_i.toast(tr(
                    loc,
                    "请先选择并预览有效迁移包。",
                    "Select and preview a valid bundle first.",
                ));
                return;
            };

            let fcnt = preview.archive_entries.len();
            let body = if loc.is_zh() {
                format!(
                    "将执行事务性导入 {fcnt} 份可移植配置：先验证 KDL 语法并将将被覆盖的本地文件自动留存至备份归档，严格保留本机显示器、渲染守护与系统级配置。是否继续？"
                )
            } else {
                format!(
                    "Transactionally import {fcnt} portable config files? Existing targets will be backed up first, bundled Niri KDL validated via niri validate -c, and local display/render-guard/etc files preserved."
                )
            };

            let rt_run = rt.clone();
            let coord_run = coord_i.clone();
            let hooks_run = hooks_i.clone();
            let busy_run = Rc::clone(&busy_r);
            let sync_run = Rc::clone(&sync_i);
            let st_run = st_lbl.clone();
            let archive_path = preview.archive_path.clone();

            confirm_destructive(
                Some(btn),
                tr(loc, "确认事务性导入迁移包", "Confirm Transactional Bundle Import"),
                &body,
                tr(loc, "校验并导入", "Validate & Import"),
                move || {
                    if busy_run.get() {
                        return;
                    }
                    busy_run.set(true);
                    sync_run();
                    st_run.remove_css_class("error");
                    st_run.set_text(tr(
                        loc,
                        "正在暂存校验 KDL、备份本地配置并原子导入迁移包…",
                        "Validating KDL in 0700 stage, backing up local configs, and importing atomically...",
                    ));

                    let busy_done = Rc::clone(&busy_run);
                    let sync_done = Rc::clone(&sync_run);
                    let st_done = st_run.clone();
                    let coord_done = coord_run.clone();
                    let hooks_done = hooks_run.clone();
                    let niri_c = rt_run.niri.clone();
                    let rt_done = rt_run.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let res = import_portable_bundle_transactional(&archive_path).await;
                            let reload_err = if res.is_ok()
                                && let Some(client) = niri_c
                            {
                                client
                                    .action(NiriAction::LoadConfigFile { path: None })
                                    .await
                                    .err()
                                    .map(|e| e.to_string())
                            } else {
                                None
                            };
                            let disk_state = load_user_desktop_state();
                            let app_file =
                                AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
                            let lang_file =
                                LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
                            (res, reload_err, disk_state, app_file, lang_file)
                        },
                        move |(res, reload_err, disk_state, app_file, lang_file)| {
                            busy_done.set(false);
                            sync_done();

                            match res {
                                Ok(outcome) => {
                                    hooks_done.trigger_reload_active_editor();
                                    hooks_done.trigger_refresh_backup_archive();
                                    hooks_done.trigger_refresh_editor_catalog();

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
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadPowerTimers,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadPerformancePolicy,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadNotificationRules,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::SetNightLight {
                                            enabled: disk_state.night_light.enabled,
                                            kelvin: Some(u32::from(disk_state.night_light.kelvin)),
                                        },
                                    );
                                    if new_cfg.locale != prev_locale {
                                        coord_done.request_locale_switch(new_cfg.locale);
                                    }

                                    let cnt = outcome.imported_files.len();
                                    let baks = outcome.backup_count;
                                    let suffix =
                                        format_reload_warning_suffix(reload_err.as_deref(), loc);
                                    let msg = if loc.is_zh() {
                                        format!(
                                            "事务性导入成功：已恢复 {cnt} 份可移植配置，并自动备份了 {baks} 份原有文件{suffix}。"
                                        )
                                    } else {
                                        format!(
                                            "Transactional import complete: restored {cnt} portable files and backed up {baks} existing files{suffix}."
                                        )
                                    };
                                    if reload_err.is_some() {
                                        st_done.add_css_class("error");
                                    } else {
                                        st_done.remove_css_class("error");
                                    }
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                                Err(err) => {
                                    st_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("导入未应用（已安全拦截或回滚）：{err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Import aborted cleanly (no changes applied): {err}")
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

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn portable_bundle_ui_copy_passes_strict_single_language_audit() {
        for loc in UiLocale::ALL {
            for cat in [
                Some(PortableFileCategory::NiriConfig),
                Some(PortableFileCategory::DesktopConfig),
                Some(PortableFileCategory::NiriDeskState),
                None,
            ] {
                validate_single_language_copy(loc, format_bundle_category_badge(cat, loc))
                    .unwrap();
            }
            for has_kdl in [true, false] {
                let summary = format_bundle_preview_summary(12, 48_120, has_kdl, loc);
                validate_single_language_copy(loc, &summary).unwrap();
            }
            for static_copy in [
                tr(loc, "跨机便携迁移包与恢复", "Portable Machine Migration Bundle"),
                tr(
                    loc,
                    "将可移植的用户级 Niri 模块、环境变量与桌面偏好打包为 tar.gz 迁移包（严格排除显示器、显卡渲染守护、隐私数据库与 /etc 主机配置），支持安全预览与校验后事务导入。",
                    "Export portable user-level Niri, env, and desktop configs into a .tar.gz bundle (strictly excluding display/render guards, secrets, and /etc), with tar-slip-safe preview and KDL-validated import.",
                ),
                tr(loc, "导出 tar.gz 迁移包", "Export .tar.gz Bundle"),
                tr(loc, "选择并预览迁移包", "Choose & Preview Bundle"),
                tr(loc, "确认事务性导入", "Apply Transactional Import"),
            ] {
                validate_single_language_copy(loc, static_copy).unwrap();
            }
        }
    }

    #[test]
    fn snapshot_delete_guard_rejects_traversal_symlinks_and_escapes() {
        let base = std::env::temp_dir().join(format!(
            "niridesk-snap-guard-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let state_root = base.join("state");
        let snaps_root = state_root.join("recovery-snapshots");
        let valid_snap = snaps_root.join("manual-01");
        let outside_dir = base.join("outside-dir");
        std::fs::create_dir_all(&valid_snap).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        // Reject traversal / invalid IDs
        assert!(validate_and_delete_snapshot_dir(&state_root, "../outside-dir", &outside_dir).is_err());
        assert!(validate_and_delete_snapshot_dir(&state_root, "a/b", &valid_snap).is_err());
        assert!(validate_and_delete_snapshot_dir(&state_root, "", &valid_snap).is_err());
        // Reject mismatched directory name
        assert!(validate_and_delete_snapshot_dir(&state_root, "other-id", &valid_snap).is_err());
        // Reject directory outside `recovery-snapshots`
        assert!(validate_and_delete_snapshot_dir(&state_root, "outside-dir", &outside_dir).is_err());

        // Reject symlink pointing outside `recovery-snapshots`
        #[cfg(unix)]
        {
            let link_snap = snaps_root.join("link-01");
            std::os::unix::fs::symlink(&outside_dir, &link_snap).unwrap();
            assert!(validate_and_delete_snapshot_dir(&state_root, "link-01", &link_snap).is_err());
            assert!(outside_dir.is_dir());
            let _ = std::fs::remove_file(&link_snap);
        }

        // Accept legitimate child directory under `<state_root>/recovery-snapshots/<id>`
        assert!(validate_and_delete_snapshot_dir(&state_root, "manual-01", &valid_snap).is_ok());
        assert!(!valid_snap.exists());

        let _ = std::fs::remove_dir_all(&base);
    }
}
