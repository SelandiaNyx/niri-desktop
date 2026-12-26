//! Snapper config selector, snapshot list, diff loader, and single-file Polkit restore UI
//! for `snapper_coredump_ui`.
//!
//! - **What this file owns**:
//!   - Updating the Snapper stat tile, config `DropDown` (mapping sanitized display labels back
//!     to raw config names by index via `config_names`), and up to 10 snapshot rows.
//!   - Fetching `query_snapper_diff` off the GTK main thread and rendering up to 30 diff rows.
//!   - Wiring per-file restore buttons gated by `read_only_mode` and `confirm_destructive`.
//! - **Explicitly does NOT own**: Coredump inspection (`coredump_list.rs`), cleanup/vacuum
//!   buttons (`actions.rs`), or Polkit privilege/path checks (`niridesk-sys`).
//! - **Safety & degradation boundaries**: All widget references captured by async callbacks
//!   use `gtk4::glib::WeakRef` to prevent reference cycles; all untrusted text displayed in
//!   labels or confirmation dialogs passes through `sanitize_display_text` while raw paths are
//!   preserved for backend validation.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::glib::WeakRef;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    SnapperInventory, query_snapper_diff, restore_snapper_file_via_polkit,
};

use crate::domains::{
    DomainCoordinator, build_empty_state, build_list_row, clear_box_children, confirm_destructive,
    make_pill_button,
};
use crate::runtime::StudioRuntime;

use super::sanitize::{
    LABEL_DISPLAY_MAX_CHARS, format_diff_header, format_error_toast, format_restore_confirm_body,
    format_snapper_tile, sanitize_display_text,
};

/// Weak GTK widget handles owned by the Snapper section of the card.
#[derive(Clone)]
pub(super) struct SnapperViewWidgets {
    pub(super) cfg_row: WeakRef<gtk4::Box>,
    pub(super) cfg_dropdown: WeakRef<gtk4::DropDown>,
    pub(super) snap_val: WeakRef<gtk4::Label>,
    pub(super) snap_list: WeakRef<gtk4::Box>,
    pub(super) diff_header: WeakRef<gtk4::Label>,
    pub(super) diff_list: WeakRef<gtk4::Box>,
}

/// Shared config selection state separating raw backend config IDs from sanitized labels.
#[derive(Clone)]
pub(super) struct SnapperConfigState {
    pub(super) active_cfg: Rc<RefCell<String>>,
    pub(super) config_names: Rc<RefCell<Vec<String>>>,
    pub(super) suppress_cfg_cb: Rc<RefCell<bool>>,
}

/// Render the Snapper summary tile, config dropdown, and snapshot list from a fresh probe.
pub(super) fn render_snapper_section(
    snapper: &SnapperInventory,
    widgets: &SnapperViewWidgets,
    state: &SnapperConfigState,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let (Some(sv), Some(sl), Some(cr), Some(dd), Some(dh), Some(dl)) = (
        widgets.snap_val.upgrade(),
        widgets.snap_list.upgrade(),
        widgets.cfg_row.upgrade(),
        widgets.cfg_dropdown.upgrade(),
        widgets.diff_header.upgrade(),
        widgets.diff_list.upgrade(),
    ) else {
        return;
    };

    clear_box_children(&sl);

    if !snapper.snapper_installed || snapper.configs.is_empty() {
        state.active_cfg.borrow_mut().clear();
        state.config_names.borrow_mut().clear();
        sv.set_text(tr(loc, "未配置", "Unavailable"));
        cr.set_visible(false);
        dh.set_visible(false);
        dl.set_visible(false);
        sl.append(&build_empty_state(
            "system-reboot-symbolic",
            tr(loc, "未检测到 Snapper 快照配置", "No Snapper configs detected"),
            tr(
                loc,
                "在 Btrfs 上配置 Snapper 后可在此查看快照差异并恢复单文件。",
                "Configure Snapper on Btrfs to inspect diffs and restore individual files.",
            ),
        ));
        return;
    }

    let prev_cfg = state.active_cfg.borrow().clone();
    let sel_cfg = if prev_cfg.is_empty() || !snapper.configs.contains(&prev_cfg) {
        snapper.configs[0].clone()
    } else {
        prev_cfg
    };
    *state.active_cfg.borrow_mut() = sel_cfg.clone();
    *state.config_names.borrow_mut() = snapper.configs.clone();

    if snapper.configs.len() > 1 {
        *state.suppress_cfg_cb.borrow_mut() = true;
        let sanitized_labels: Vec<String> = snapper
            .configs
            .iter()
            .map(|c| sanitize_display_text(c, 64))
            .collect();
        let label_refs: Vec<&str> = sanitized_labels.iter().map(String::as_str).collect();
        let model = gtk4::StringList::new(&label_refs);
        dd.set_model(Some(&model));
        if let Some(pos) = snapper.configs.iter().position(|c| c == &sel_cfg) {
            dd.set_selected(pos as u32);
        }
        dd.set_visible(true);
        cr.set_visible(true);
        *state.suppress_cfg_cb.borrow_mut() = false;
    } else {
        cr.set_visible(false);
    }

    sv.set_text(&format_snapper_tile(loc, &sel_cfg, snapper.snapshots.len()));

    let rows: Vec<_> = snapper.snapshots.iter().filter(|s| s.id > 0).take(10).collect();
    if rows.is_empty() {
        sl.append(&build_empty_state(
            "document-revert-symbolic",
            tr(loc, "暂无可对比的历史快照", "No snapshots available"),
            tr(
                loc,
                "创建快照后可在此对比差异。",
                "Create a snapshot to diff against live files.",
            ),
        ));
        return;
    }

    for s in rows {
        let safe_desc = sanitize_display_text(&s.description, LABEL_DISPLAY_MAX_CHARS);
        let safe_kind = sanitize_display_text(&s.kind, 48);
        let safe_date = sanitize_display_text(&s.date, 64);
        let title = format!("#{} · {safe_desc}", s.id);
        let sub = format!("{safe_kind} · {safe_date}");
        let row = build_list_row(Some("document-revert-symbolic"), &title, Some(&sub), false);
        row.title.add_css_class("nd-user-content");
        if let Some(sub_lbl) = &row.subtitle {
            sub_lbl.add_css_class("nd-user-content");
        }

        let diff_btn = make_pill_button(tr(loc, "查看差异", "View Diff"), false);
        bind_diff_button(
            &diff_btn,
            s.id,
            &sel_cfg,
            runtime,
            coord,
            widgets.diff_header.clone(),
            widgets.diff_list.clone(),
            loc,
        );
        row.trailing.append(&diff_btn);
        sl.append(&row.root);
    }
}

// Single internal call site (`snapper_list.rs`); captures 8 distinct snapshot/runtime/weak-widget handles in the diff handler.
#[allow(clippy::too_many_arguments)]
fn bind_diff_button(
    diff_btn: &gtk4::Button,
    snap_id: u32,
    cfg: &str,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    dh_weak: WeakRef<gtk4::Label>,
    dl_weak: WeakRef<gtk4::Box>,
    loc: UiLocale,
) {
    let cfg_c = cfg.to_string();
    let rt_d = runtime.clone();
    let cd_d = coord.clone();
    let ro = runtime.read_only_mode;

    diff_btn.connect_clicked(move |_| {
        let cfg_bg = cfg_c.clone();
        let cfg_restore = cfg_c.clone();
        let dh_in = dh_weak.clone();
        let dl_in = dl_weak.clone();
        let rt_r = rt_d.clone();
        let cd_r = cd_d.clone();
        cd_d.spawn_scoped(
            &rt_d,
            async move {
                tokio::task::spawn_blocking(move || query_snapper_diff(&cfg_bg, snap_id, 0)).await
            },
            move |diff_res| {
                let (Some(dh), Some(dl)) = (dh_in.upgrade(), dl_in.upgrade()) else {
                    return;
                };
                clear_box_children(&dl);
                dh.set_visible(true);
                dl.set_visible(true);
                match diff_res {
                    Ok(Ok(changes)) => {
                        dh.set_text(&format_diff_header(loc, snap_id, changes.len()));
                        if changes.is_empty() {
                            dl.append(&build_empty_state(
                                "object-select-symbolic",
                                tr(loc, "无文件差异", "No file differences"),
                                tr(loc, "该快照与当前系统一致。", "Matches the live filesystem."),
                            ));
                            return;
                        }
                        for ch in changes.iter().take(30) {
                            let row = build_diff_row(
                                &ch.path,
                                &ch.flags,
                                &cfg_restore,
                                snap_id,
                                ro,
                                &rt_r,
                                &cd_r,
                                loc,
                            );
                            dl.append(&row);
                        }
                    }
                    Ok(Err(e)) => dh.set_text(&format_error_toast(&e.to_string(), loc)),
                    Err(e) => dh.set_text(&format_error_toast(&e.to_string(), loc)),
                }
            },
        );
    });
}

// Single internal call site (`snapper_list.rs`); builds a diff row from 8 explicit path/snapshot/runtime args.
#[allow(clippy::too_many_arguments)]
fn build_diff_row(
    raw_path: &str,
    raw_flags: &str,
    cfg: &str,
    snap_id: u32,
    read_only_mode: bool,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Widget {
    let safe_path = sanitize_display_text(raw_path, LABEL_DISPLAY_MAX_CHARS);
    let safe_flags = sanitize_display_text(raw_flags, 48);
    let r = build_list_row(
        Some("text-x-generic-symbolic"),
        &safe_path,
        Some(&safe_flags),
        false,
    );
    r.title.add_css_class("nd-user-content");
    if let Some(sub) = &r.subtitle {
        sub.add_css_class("nd-user-content");
    }

    let restore_btn = make_pill_button(tr(loc, "单文件恢复", "Restore File"), false);
    restore_btn.set_sensitive(!read_only_mode);
    let target = raw_path.to_string();
    let cfg_f = cfg.to_string();
    let rt_f = runtime.clone();
    let cd_f = coord.clone();

    restore_btn.connect_clicked(move |btn| {
        if read_only_mode {
            return;
        }
        let body_txt = format_restore_confirm_body(loc, snap_id, &target);
        let cfg_go = cfg_f.clone();
        let t_go = target.clone();
        let rt_go = rt_f.clone();
        let cd_go = cd_f.clone();
        confirm_destructive(
            Some(btn),
            tr(loc, "恢复单个系统文件", "Restore Single File"),
            &body_txt,
            tr(loc, "恢复", "Restore"),
            move || {
                let cd_end = cd_go.clone();
                cd_go.spawn_scoped(
                    &rt_go,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            restore_snapper_file_via_polkit(&cfg_go, snap_id, &t_go)
                        })
                        .await
                    },
                    move |r| match r {
                        Ok(Ok(())) => cd_end.toast(tr(
                            loc,
                            "单文件恢复已完成。",
                            "File restored from snapshot.",
                        )),
                        Ok(Err(e)) => cd_end.toast(&format_error_toast(&e.to_string(), loc)),
                        Err(e) => cd_end.toast(&format_error_toast(&e.to_string(), loc)),
                    },
                );
            },
        );
    });

    r.trailing.append(&restore_btn);
    r.root
}
