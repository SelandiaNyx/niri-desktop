//! Validated async save handler for custom keybinds (`conf/custom-binds.kdl`).
//!
//! - **What this file owns**: Validating raw chord/command inputs, staging and saving custom
//!   keybinds via `save_custom_keybinds_validated`, offloading `parse_niri_keybinds` onto
//!   `spawn_blocking`, issuing `NiriAction::LoadConfigFile`, and updating UI status/badges with
//!   sanitized error details.
//! - **Explicitly does NOT touch**: Widget construction (`form_widgets.rs`), delete rows
//!   (`custom_rows.rs`), or core `conf/binds/*.kdl` files.
//! - **Safety boundaries**: Raw chords/commands are validated and persisted untouched for KDL;
//!   only backend error text passes through `sanitize_keybind_display_text`. Captures
//!   [`WeakKeybindFormWidgets`] only so `btn_save` never forms a strong self-cycle.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomKeybindEntry, NiriAction, NiriKeybind, parse_niri_keybinds,
    save_custom_keybinds_validated, split_command_args, validate_custom_keybind_chord,
};

use super::super::custom_rows::RebuildCustomRowsFn;
use super::super::helpers::{format_hero_shortcuts_badge, upsert_custom_keybind_normalized};
use super::form_widgets::WeakKeybindFormWidgets;
use super::sanitize::{format_save_error_message, format_save_warnings_message};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

type SaveOutcome = (
    Vec<CustomKeybindEntry>,
    Option<Vec<NiriKeybind>>,
    Option<String>,
    Option<String>,
);

pub(super) struct SaveHandlerCtx {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) widgets: WeakKeybindFormWidgets,
    pub(super) custom_binds_state: Rc<RefCell<Vec<CustomKeybindEntry>>>,
    pub(super) custom_loading: Rc<Cell<bool>>,
    pub(super) custom_save_busy: Rc<Cell<bool>>,
    pub(super) all_binds_state: Rc<RefCell<Vec<NiriKeybind>>>,
    pub(super) rebuild_cat_pills_fn: Rc<dyn Fn()>,
    pub(super) refresh_keybinds_fn: Rc<dyn Fn()>,
    pub(super) update_conflict_hint_fn: Rc<dyn Fn()>,
    pub(super) custom_rows_slot_weak: Weak<RefCell<Option<RebuildCustomRowsFn>>>,
    pub(super) niri_dir: PathBuf,
    pub(super) niri_root_cfg: PathBuf,
    pub(super) loc: UiLocale,
}

fn invoke_custom_rows_slot(slot_weak: &Weak<RefCell<Option<RebuildCustomRowsFn>>>) {
    // Clone callback and drop `RefCell` borrow before calling so re-entrant teardown never panics.
    let cb = slot_weak.upgrade().and_then(|s| s.borrow().clone());
    if let Some(cb) = cb {
        cb();
    }
}

/// Attach the cycle-free validated-save click handler to `save_btn`.
pub(super) fn wire_save_custom_handler(save_btn: &gtk4::Button, ctx: SaveHandlerCtx) {
    let SaveHandlerCtx {
        runtime: rt_save,
        coord: coord_save,
        widgets,
        custom_binds_state: custom_ref,
        custom_loading: loading_ref,
        custom_save_busy: busy_ref,
        all_binds_state: all_binds_s,
        rebuild_cat_pills_fn: pills_s,
        refresh_keybinds_fn: refresh_s,
        update_conflict_hint_fn: conflict_s,
        custom_rows_slot_weak: rows_s,
        niri_dir: dir_s,
        niri_root_cfg: root_s,
        loc,
    } = ctx;

    save_btn.connect_clicked(move |_| {
        if rt_save.read_only_mode || loading_ref.get() || busy_ref.get() {
            return;
        }
        let Some((raw_chord, raw_cmd, title, allow_when_locked)) = widgets.read_inputs() else {
            return;
        };
        widgets.clear_validation_errors();

        // Preserve raw chord/command verbatim for KDL validation & persistence.
        let chord = match validate_custom_keybind_chord(&raw_chord) {
            Ok(c) => c,
            Err(_) => {
                widgets.mark_chord_error();
                let msg = tr(
                    loc,
                    "按键组合格式无效，请使用如 Mod+Shift+T 的按键组合且勿包含空格或引号。",
                    "Invalid key chord; use '+'-separated key tokens (e.g. Mod+Shift+T) without spaces or quotes.",
                );
                widgets.set_status(msg, true);
                coord_save.toast(msg);
                return;
            }
        };

        let command = match split_command_args(&raw_cmd) {
            Ok(argv) => argv,
            Err(_) => {
                widgets.mark_command_error();
                let msg = tr(
                    loc,
                    "启动命令不能为空，且引号须成对闭合。",
                    "Command cannot be empty and any quotes must be properly closed.",
                );
                widgets.set_status(msg, true);
                coord_save.toast(msg);
                return;
            }
        };

        let new_entry = CustomKeybindEntry {
            chord,
            command,
            allow_when_locked,
            title,
        };

        let mut next_entries = custom_ref.borrow().clone();
        upsert_custom_keybind_normalized(&mut next_entries, new_entry);

        busy_ref.set(true);
        widgets.set_save_sensitive(false);
        invoke_custom_rows_slot(&rows_s);
        widgets.set_status(
            tr(
                loc,
                "正在执行 Niri 配置语法校验并写入 custom-binds.kdl…",
                "Validating Niri configuration and writing custom-binds.kdl…",
            ),
            false,
        );

        let next_bg = next_entries;
        let dir_bg = dir_s.clone();
        let root_bg = root_s.clone();
        let niri_client = rt_save.niri.clone();

        let coord_done = coord_save.clone();
        let custom_done = Rc::clone(&custom_ref);
        let busy_done = Rc::clone(&busy_ref);
        let widgets_done = widgets.clone();
        let all_binds_done = Rc::clone(&all_binds_s);
        let pills_done = Rc::clone(&pills_s);
        let refresh_done = Rc::clone(&refresh_s);
        let conflict_done = Rc::clone(&conflict_s);
        let rows_done = rows_s.clone();
        let rt_done = rt_save.clone();

        coord_save.spawn_scoped(
            &rt_save,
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
                Ok::<SaveOutcome, String>((next_bg, reloaded_opt, parse_err, reload_err))
            },
            move |res| {
                busy_done.set(false);
                widgets_done.set_save_sensitive(!rt_done.read_only_mode);
                match res {
                    Ok((saved_entries, reloaded_opt, parse_err, reload_err)) => {
                        *custom_done.borrow_mut() = saved_entries;
                        if let Some(reloaded) = reloaded_opt {
                            let total = reloaded.len();
                            *all_binds_done.borrow_mut() = reloaded;
                            widgets_done.set_hero_badge(&format_hero_shortcuts_badge(total, loc));
                        }
                        widgets_done.clear_form_inputs();
                        if let Some(warn_msg) = format_save_warnings_message(
                            parse_err.as_deref(),
                            reload_err.as_deref(),
                            loc,
                        ) {
                            widgets_done.set_status(&warn_msg, true);
                            coord_done.toast(&warn_msg);
                        } else {
                            let msg = tr(
                                loc,
                                "自定义快捷键已通过 Niri 配置校验并保存至 custom-binds.kdl。",
                                "Custom keybind validated and saved to custom-binds.kdl.",
                            );
                            widgets_done.set_status(msg, false);
                            coord_done.toast(msg);
                        }
                        invoke_custom_rows_slot(&rows_done);
                        pills_done();
                        refresh_done();
                        conflict_done();
                    }
                    Err(err) => {
                        let msg = format_save_error_message(&err, loc);
                        widgets_done.set_status(&msg, true);
                        coord_done.toast(&msg);
                        invoke_custom_rows_slot(&rows_done);
                    }
                }
            },
        );
    });
}
