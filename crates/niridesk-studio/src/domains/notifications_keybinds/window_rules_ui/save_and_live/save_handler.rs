//! Async initial custom window rules loader and Add/Save validated persistence wiring for
//! `window_rules_ui::save_and_live`.
//!
//! - **Lifecycle invariant**: Every widget captured by `entry.connect_activate`,
//!   `btn_save_rule.connect_clicked`, and `spawn_scoped` completion callbacks is downgraded to
//!   `glib::WeakRef` so destroying the card never leaks via strong reference cycles.
//! - **Safety boundary**: Enforces `read_only_mode`, `rules_loading`, and `save_busy` guards
//!   before validating candidates and invoking `save_custom_window_rules_validated`.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, NiriAction, load_custom_window_rules, save_custom_window_rules_validated,
};

use super::super::composer_ui::{RebuildFn, RulesComposerUi};
use super::sanitize::{format_save_error_message, upsert_window_rule};
use super::save_form::{WeakSaveFormHandles, build_validated_candidate};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

fn invoke_rebuild(slot_weak: &Weak<RefCell<Option<RebuildFn>>>) {
    // Clone callback and drop `RefCell` borrow before invoking so re-entrant teardown never panics.
    let cb = slot_weak.upgrade().and_then(|slot| slot.borrow().clone());
    if let Some(cb) = cb {
        cb();
    }
}

/// Attach async initial rule loading, `Enter`-key submission, and validated Add/Save persistence.
pub(in super::super) fn wire_rules_load_and_save(
    ui: &RulesComposerUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let rules_state = Rc::clone(&ui.rules_state);
    let rules_loading = Rc::clone(&ui.rules_loading);
    let editing_rule_id = Rc::clone(&ui.editing_rule_id);
    let save_busy = Rc::clone(&ui.save_busy);
    let niri_dir = ui.niri_dir.clone();
    let rebuild_slot_weak = ui.rebuild_slot_weak.clone();
    let reset_form_fn = Rc::clone(&ui.reset_form_fn);
    let validate_live = Rc::clone(&ui.validate_live);

    // Load custom window rules asynchronously off the GTK main thread.
    {
        let dir_init = niri_dir.clone();
        let st_init = Rc::clone(&rules_state);
        let loading_init = Rc::clone(&rules_loading);
        let slot_init = rebuild_slot_weak.clone();
        let val_init = Rc::clone(&validate_live);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || load_custom_window_rules(&dir_init))
                    .await
                    .unwrap_or_default()
            },
            move |loaded| {
                loading_init.set(false);
                *st_init.borrow_mut() = loaded;
                val_init();
                invoke_rebuild(&slot_init);
            },
        );
    }

    for entry in [
        &ui.name_entry,
        &ui.app_id_entry,
        &ui.title_entry,
        &ui.workspace_entry,
    ] {
        let btn_weak = ui.btn_save_rule.downgrade();
        entry.connect_activate(move |_| {
            if let Some(b) = btn_weak.upgrade()
                && b.is_sensitive()
            {
                b.emit_clicked();
            }
        });
    }

    // Add / Save Rule handler holding only weak GTK handles.
    let rt_s = runtime.clone();
    let coord_s = coord.clone();
    let weak_form = WeakSaveFormHandles::from_composer_ui(ui);
    ui.btn_save_rule.connect_clicked(move |_| {
        if rt_s.read_only_mode || rules_loading.get() || save_busy.get() {
            return;
        }
        let Some(form) = weak_form.upgrade() else {
            return;
        };
        let editing_existing_id = editing_rule_id.borrow().clone();
        let validated = {
            let guard = rules_state.borrow();
            build_validated_candidate(
                &form,
                &guard,
                editing_existing_id.as_deref(),
                &coord_s,
                loc,
            )
        };
        let Some(validated) = validated else {
            return;
        };

        let next_bg = {
            let guard = rules_state.borrow();
            upsert_window_rule(&guard, validated)
        };

        save_busy.set(true);
        validate_live();
        invoke_rebuild(&rebuild_slot_weak);
        form.status_lbl.remove_css_class("error");
        form.status_lbl.set_text(tr(
            loc,
            "正在执行 Niri 配置语法校验并写入 custom-window-rules.kdl…",
            "Validating Niri configuration and writing custom-window-rules.kdl…",
        ));

        let dir_bg = niri_dir.clone();
        let niri_client = rt_s.niri.clone();
        let state_done = Rc::clone(&rules_state);
        let busy_done = Rc::clone(&save_busy);
        let val_done = Rc::clone(&validate_live);
        let st_done = weak_form.status_lbl.clone();
        let coord_done = coord_s.clone();
        let rst_done = Rc::clone(&reset_form_fn);
        let rows_done = rebuild_slot_weak.clone();
        let was_edit = editing_existing_id.is_some();

        coord_s.spawn_scoped(
            &rt_s,
            async move {
                save_custom_window_rules_validated(&dir_bg, &next_bg)
                    .await
                    .map_err(|e| e.to_string())?;
                let reload_err = if let Some(client) = niri_client {
                    client
                        .action(NiriAction::LoadConfigFile { path: None })
                        .await
                        .err()
                        .map(|e| e.to_string())
                } else {
                    None
                };
                Ok::<(Vec<CustomWindowRule>, Option<String>), String>((next_bg, reload_err))
            },
            move |res| {
                busy_done.set(false);
                match res {
                    Ok((saved, reload_err)) => {
                        *state_done.borrow_mut() = saved;
                        rst_done();
                        val_done();
                        if let Some(re) = reload_err {
                            let base = tr(
                                loc,
                                "窗口规则已保存至 custom-window-rules.kdl，但 Niri 热重载失败",
                                "Window rule saved to custom-window-rules.kdl, but Niri reload failed",
                            );
                            let msg = format_save_error_message(base, &re);
                            if let Some(st) = st_done.upgrade() {
                                st.add_css_class("error");
                                st.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        } else {
                            let msg = if was_edit {
                                tr(
                                    loc,
                                    "窗口规则修改已通过校验并保存至 custom-window-rules.kdl。",
                                    "Window rule updated, validated, and saved to custom-window-rules.kdl.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "新窗口规则已通过校验并保存至 custom-window-rules.kdl。",
                                    "Custom window rule validated and saved to custom-window-rules.kdl.",
                                )
                            };
                            if let Some(st) = st_done.upgrade() {
                                st.remove_css_class("error");
                                st.set_text(msg);
                            }
                            coord_done.toast(msg);
                        }
                    }
                    Err(err) => {
                        val_done();
                        let base = tr(
                            loc,
                            "Niri 配置校验失败，已拦截写入并保留原有 custom-window-rules.kdl。",
                            "Niri config validation failed; custom-window-rules.kdl left unchanged.",
                        );
                        let msg = format_save_error_message(base, &err);
                        if let Some(st) = st_done.upgrade() {
                            st.add_css_class("error");
                            st.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
                invoke_rebuild(&rows_done);
            },
        );
    });
}
