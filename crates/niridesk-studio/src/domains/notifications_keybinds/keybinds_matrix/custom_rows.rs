//! Saved custom keybinds list renderer and validated delete transaction handler.
//!
//! - **What this file owns**: Building rows for entries loaded from `conf/custom-binds.kdl`,
//!   handling destructive confirmation, async `save_custom_keybinds_validated`, live re-parsing,
//!   and Niri reload dispatch.
//! - **Explicitly does NOT touch**: Built-in shortcut matrix rendering (`matrix_render.rs`) or
//!   the create/edit form (`card.rs`).
//! - **Fault-isolation & safety boundaries**: Uses weak references to its refresh slot and card
//!   widgets; `card.rs` clears `custom_rows_slot` inside `connect_destroy` so no `Rc` cycles leak.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomKeybindEntry, NiriAction, NiriKeybind, parse_niri_keybinds,
    save_custom_keybinds_validated,
};

use super::helpers::{format_hero_shortcuts_badge, remove_custom_keybind_normalized};
use crate::domains::{
    DomainCoordinator, build_list, clear_box_children, configure_ellipsize, confirm_destructive,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) type RebuildCustomRowsFn = Rc<dyn Fn()>;

pub(super) struct CustomRowsCtx {
    pub(super) custom_list_box: gtk4::Box,
    pub(super) custom_binds_state: Rc<RefCell<Vec<CustomKeybindEntry>>>,
    pub(super) custom_loading: Rc<Cell<bool>>,
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) custom_status_lbl: gtk4::Label,
    pub(super) custom_save_busy: Rc<Cell<bool>>,
    pub(super) btn_save_custom: gtk4::Button,
    pub(super) all_binds_state: Rc<RefCell<Vec<NiriKeybind>>>,
    pub(super) hero_badge: gtk4::Label,
    pub(super) rebuild_cat_pills_fn: Rc<dyn Fn()>,
    pub(super) refresh_keybinds_fn: Rc<dyn Fn()>,
    pub(super) update_conflict_hint_fn: Rc<dyn Fn()>,
    pub(super) custom_rows_slot_weak: Weak<RefCell<Option<RebuildCustomRowsFn>>>,
    pub(super) niri_dir: PathBuf,
    pub(super) niri_root_cfg: PathBuf,
    pub(super) loc: UiLocale,
    pub(super) ro_tip: &'static str,
}

pub(super) fn build_rebuild_custom_rows_fn(ctx: CustomRowsCtx) -> RebuildCustomRowsFn {
    let list_weak = ctx.custom_list_box.downgrade();
    let custom_ref = ctx.custom_binds_state;
    let loading_ref = ctx.custom_loading;
    let rt_base = ctx.runtime;
    let coord_base = ctx.coord;
    let status_weak = ctx.custom_status_lbl.downgrade();
    let busy_base = ctx.custom_save_busy;
    let save_btn_weak = ctx.btn_save_custom.downgrade();
    let all_binds_base = ctx.all_binds_state;
    let hero_weak = ctx.hero_badge.downgrade();
    let pills_base = ctx.rebuild_cat_pills_fn;
    let refresh_base = ctx.refresh_keybinds_fn;
    let conflict_base = ctx.update_conflict_hint_fn;
    let slot_weak = ctx.custom_rows_slot_weak;
    let niri_dir_base = ctx.niri_dir;
    let niri_root_base = ctx.niri_root_cfg;
    let loc = ctx.loc;
    let ro_tip = ctx.ro_tip;

    Rc::new(move || {
        let Some(list_w) = list_weak.upgrade() else {
            return;
        };
        clear_box_children(&list_w);
        if loading_ref.get() {
            let loading_lbl = gtk4::Label::new(Some(tr(
                loc,
                "正在读取自定义快捷键配置…",
                "Loading custom keybinds…",
            )));
            loading_lbl.add_css_class("nd-caption");
            loading_lbl.set_halign(gtk4::Align::Start);
            list_w.append(&loading_lbl);
            return;
        }
        let snapshot = custom_ref.borrow().clone();
        if snapshot.is_empty() {
            let empty_lbl = gtk4::Label::new(Some(tr(
                loc,
                "当前尚未保存自定义快捷键，可在上方输入组合键与命令后点击校验并保存。",
                "No custom keybinds saved yet. Enter a chord and command above, then click Validate & Save.",
            )));
            empty_lbl.add_css_class("nd-caption");
            empty_lbl.set_halign(gtk4::Align::Start);
            empty_lbl.set_wrap(true);
            list_w.append(&empty_lbl);
            return;
        }

        let ro = rt_base.read_only_mode;
        let is_busy = busy_base.get();
        let custom_list = build_list();
        for entry in snapshot {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.add_css_class("nd-row");
            row.add_css_class("compact");
            row.set_hexpand(true);

            let kbd_lbl = gtk4::Label::new(Some(&entry.chord));
            kbd_lbl.add_css_class("nd-kbd");
            kbd_lbl.add_css_class("nd-tabular");
            kbd_lbl.add_css_class("nd-user-content");
            kbd_lbl.set_valign(gtk4::Align::Center);
            row.append(&kbd_lbl);

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            text_col.set_hexpand(true);

            if !entry.title.trim().is_empty() {
                let t_lbl = gtk4::Label::new(Some(entry.title.trim()));
                t_lbl.add_css_class("nd-row-title");
                t_lbl.add_css_class("nd-user-content");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 36);
                text_col.append(&t_lbl);
            }

            let cmd_text = entry.command.join(" ");
            let cmd_lbl = gtk4::Label::new(Some(&cmd_text));
            cmd_lbl.add_css_class("nd-caption");
            cmd_lbl.add_css_class("nd-tabular");
            cmd_lbl.add_css_class("nd-user-content");
            cmd_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&cmd_lbl, 52);
            text_col.append(&cmd_lbl);
            row.append(&text_col);

            if entry.allow_when_locked {
                let lock_badge = gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allowed Locked")));
                lock_badge.add_css_class("nd-badge");
                lock_badge.add_css_class("nd-badge-ok");
                lock_badge.set_valign(gtk4::Align::Center);
                row.append(&lock_badge);
            }

            let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
            del_btn.add_css_class("nd-action-danger");
            del_btn.set_valign(gtk4::Align::Center);
            let del_a11y = if loc.is_zh() {
                format!("删除自定义快捷键 {}", entry.chord)
            } else {
                format!("Delete custom keybind {}", entry.chord)
            };
            del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
            set_pointer(&del_btn);
            if ro || is_busy {
                del_btn.set_sensitive(false);
                if ro {
                    del_btn.set_tooltip_text(Some(ro_tip));
                }
            }

            let chord_del = entry.chord.clone();
            let rt_del = rt_base.clone();
            let coord_del = coord_base.clone();
            let custom_del = Rc::clone(&custom_ref);
            let loading_del = Rc::clone(&loading_ref);
            let busy_del = Rc::clone(&busy_base);
            let save_del = save_btn_weak.clone();
            let status_del = status_weak.clone();
            let all_binds_del = Rc::clone(&all_binds_base);
            let hero_del = hero_weak.clone();
            let pills_del = Rc::clone(&pills_base);
            let refresh_del = Rc::clone(&refresh_base);
            let conflict_del = Rc::clone(&conflict_base);
            let slot_del = slot_weak.clone();
            let dir_del = niri_dir_base.clone();
            let root_del = niri_root_base.clone();

            del_btn.connect_clicked(move |btn| {
                if rt_del.read_only_mode || loading_del.get() || busy_del.get() {
                    return;
                }
                let heading = tr(loc, "确认删除该自定义快捷键？", "Delete custom keybind?");
                let body = if loc.is_zh() {
                    format!(
                        "即将从 custom-binds.kdl 移除“{chord_del}”并校验重新加载 Niri 配置。"
                    )
                } else {
                    format!(
                        "Remove \"{chord_del}\" from custom-binds.kdl and validate/reload Niri config?"
                    )
                };
                let accept = tr(loc, "删除快捷键", "Delete Keybind");

                let chord_ok = chord_del.clone();
                let rt_ok = rt_del.clone();
                let coord_ok = coord_del.clone();
                let custom_ok = Rc::clone(&custom_del);
                let loading_ok = Rc::clone(&loading_del);
                let busy_ok = Rc::clone(&busy_del);
                let save_ok = save_del.clone();
                let status_ok = status_del.clone();
                let all_binds_ok = Rc::clone(&all_binds_del);
                let hero_ok = hero_del.clone();
                let pills_ok = Rc::clone(&pills_del);
                let refresh_ok = Rc::clone(&refresh_del);
                let conflict_ok = Rc::clone(&conflict_del);
                let slot_ok = slot_del.clone();
                let dir_ok = dir_del.clone();
                let root_ok = root_del.clone();

                confirm_destructive(Some(btn), heading, &body, accept, move || {
                    if rt_ok.read_only_mode || loading_ok.get() || busy_ok.get() {
                        return;
                    }
                    let mut next_entries = custom_ok.borrow().clone();
                    remove_custom_keybind_normalized(&mut next_entries, &chord_ok);
                    busy_ok.set(true);
                    if let Some(sb) = save_ok.upgrade() {
                        sb.set_sensitive(false);
                    }
                    if let Some(slot) = slot_ok.upgrade()
                        && let Some(ref cb) = *slot.borrow()
                    {
                        cb();
                    }
                    if let Some(st_lbl) = status_ok.upgrade() {
                        st_lbl.remove_css_class("error");
                        st_lbl.set_text(tr(
                            loc,
                            "正在校验并更新 custom-binds.kdl…",
                            "Validating and updating custom-binds.kdl…",
                        ));
                    }

                    let next_bg = next_entries.clone();
                    let dir_bg = dir_ok.clone();
                    let root_bg = root_ok.clone();
                    let niri_client = rt_ok.niri.clone();

                    let coord_done = coord_ok.clone();
                    let custom_done = Rc::clone(&custom_ok);
                    let busy_done = Rc::clone(&busy_ok);
                    let save_done = save_ok.clone();
                    let status_done = status_ok.clone();
                    let all_binds_done = Rc::clone(&all_binds_ok);
                    let hero_done = hero_ok.clone();
                    let pills_done = Rc::clone(&pills_ok);
                    let refresh_done = Rc::clone(&refresh_ok);
                    let conflict_done = Rc::clone(&conflict_ok);
                    let slot_done = slot_ok.clone();
                    let rt_done = rt_ok.clone();

                    coord_ok.spawn_scoped(
                        &rt_ok,
                        async move {
                            save_custom_keybinds_validated(&dir_bg, &next_bg)
                                .await
                                .map_err(|e| e.to_string())?;
                            let parse_res = tokio::task::spawn_blocking(move || {
                                parse_niri_keybinds(&root_bg).map_err(|e| e.to_string())
                            })
                            .await
                            .map_err(|e| format!("keybind parse task panicked: {e}"))
                            .and_then(|r| r);
                            let (reloaded_opt, parse_err) = match parse_res {
                                Ok(list) => (Some(list), None),
                                Err(err) => (None, Some(err)),
                            };
                            let reload_err = if let Some(client) = niri_client {
                                client
                                    .action(NiriAction::LoadConfigFile { path: None })
                                    .await
                                    .err()
                                    .map(|e| e.to_string())
                            } else {
                                None
                            };
                            Ok::<
                                (
                                    Vec<CustomKeybindEntry>,
                                    Option<Vec<NiriKeybind>>,
                                    Option<String>,
                                    Option<String>,
                                ),
                                String,
                            >((next_bg, reloaded_opt, parse_err, reload_err))
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Some(sb) = save_done.upgrade() {
                                sb.set_sensitive(!rt_done.read_only_mode);
                            }
                            match res {
                                Ok((saved_entries, reloaded_opt, parse_err, reload_err)) => {
                                    *custom_done.borrow_mut() = saved_entries;
                                    if let Some(reloaded) = reloaded_opt {
                                        let total = reloaded.len();
                                        *all_binds_done.borrow_mut() = reloaded;
                                        if let Some(hb) = hero_done.upgrade() {
                                            hb.set_text(&format_hero_shortcuts_badge(total, loc));
                                        }
                                    }
                                    let mut warns = Vec::new();
                                    if let Some(e) = parse_err {
                                        warns.push(format!("parse: {e}"));
                                    }
                                    if let Some(e) = reload_err {
                                        warns.push(format!("reload: {e}"));
                                    }
                                    if warns.is_empty() {
                                        let msg = tr(
                                            loc,
                                            "已删除自定义快捷键并更新 Niri 配置。",
                                            "Deleted custom keybind and updated Niri config.",
                                        );
                                        if let Some(st_lbl) = status_done.upgrade() {
                                            st_lbl.remove_css_class("error");
                                            st_lbl.set_text(msg);
                                        }
                                        coord_done.toast(msg);
                                    } else {
                                        let base = tr(
                                            loc,
                                            "已更新 custom-binds.kdl，但重载或解析出现异常",
                                            "Updated custom-binds.kdl, but reload or re-parse failed",
                                        );
                                        let msg = format!("{base} ({})", warns.join("; "));
                                        if let Some(st_lbl) = status_done.upgrade() {
                                            st_lbl.add_css_class("error");
                                            st_lbl.set_text(&msg);
                                        }
                                        coord_done.toast(&msg);
                                    }
                                    if let Some(slot) = slot_done.upgrade()
                                        && let Some(ref cb) = *slot.borrow()
                                    {
                                        cb();
                                    }
                                    pills_done();
                                    refresh_done();
                                    conflict_done();
                                }
                                Err(err) => {
                                    let base = tr(
                                        loc,
                                        "删除自定义快捷键失败，已保留原有 custom-binds.kdl。",
                                        "Failed to remove custom keybind; custom-binds.kdl unchanged.",
                                    );
                                    let msg = format!("{base} ({err})");
                                    if let Some(st_lbl) = status_done.upgrade() {
                                        st_lbl.add_css_class("error");
                                        st_lbl.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                    if let Some(slot) = slot_done.upgrade()
                                        && let Some(ref cb) = *slot.borrow()
                                    {
                                        cb();
                                    }
                                }
                            }
                        },
                    );
                });
            });

            row.append(&del_btn);
            custom_list.append(&row);
        }
        list_w.append(&custom_list);
    })
}
