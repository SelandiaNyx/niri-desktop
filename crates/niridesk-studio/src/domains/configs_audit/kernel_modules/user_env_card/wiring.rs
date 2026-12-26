//! Signal wiring, preset quick-fills, form validation, and async refresh loader for
//! `"configs-user-env"`.
//!
//! - **Owns**: connecting preset clicks, Add/Update validation, Entry `activate` handlers,
//!   `trigger_load` (`spawn_blocking`), `connect_destroy` hook cleanup, and the initial load.
//! - **Does NOT own**: widget creation (`widgets.rs`), list rendering (`render.rs`), or copy
//!   sanitization (`format_and_sanitize.rs`).
//! - **Safety**: Every signal handler and async callback captures only [`WeakUserEnvWidgets`]
//!   and a weak `render_slot` — breaking the old `refresh_btn -> trigger_load -> render_fn ->
//!   refresh_btn` cycle. Stale reads are ignored via `UserEnvState::load_gen`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, UserEnvEntry, load_user_env_vars, validate_env_value, validate_posix_env_key,
};

use super::super::super::VoidSyncHook;
use super::format_and_sanitize::{default_user_env_status_copy, format_user_env_io_error};
use super::state_and_persist::{PersistVarsFn, UserEnvState, invoke_render_weak};
use super::widgets::{UserEnvWidgets, WeakUserEnvWidgets};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

// Single internal call site (`user_env_card::mod`); wires 9 distinct widget/runtime/callback handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_user_env_actions(
    card: &gtk4::Box,
    widgets: UserEnvWidgets,
    weak: WeakUserEnvWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    state: UserEnvState,
    render_slot: VoidSyncHook,
    persist_vars: PersistVarsFn,
) {
    let r_weak_for_load = Rc::downgrade(&render_slot);
    // Clear `render_slot` eagerly on destroy so captured Rc state drops immediately.
    {
        let slot_clear = render_slot;
        card.connect_destroy(move |_| {
            if let Ok(mut slot) = slot_clear.try_borrow_mut() {
                *slot = None;
            }
        });
    }

    if !runtime.read_only_mode {
        for (p_btn, preset) in &widgets.preset_btns {
            let k_w = weak.key_entry.clone();
            let v_w = weak.val_entry.clone();
            let k_str = preset.key;
            let v_str = preset.suggested_value;
            p_btn.connect_clicked(move |_| {
                if let Some(k) = k_w.upgrade() {
                    k.set_text(k_str);
                }
                if let Some(v) = v_w.upgrade() {
                    v.set_text(v_str);
                }
            });
        }
    }

    // Wire Add / Update button (clear inputs ONLY after save succeeds!)
    {
        let rt_ro = runtime.read_only_mode;
        let k_w = weak.key_entry.clone();
        let v_w = weak.val_entry.clone();
        let st_lbl_w = weak.status_lbl.clone();
        let vars_r = Rc::clone(&state.vars);
        let busy_a = Rc::clone(&state.busy);
        let loaded_ok_a = Rc::clone(&state.loaded_ok);
        let coord_a = coord.clone();

        widgets.btn_save_var.connect_clicked(move |_| {
            if rt_ro || busy_a.get() || !loaded_ok_a.get() {
                return;
            }
            let (Some(k_in), Some(v_in)) = (k_w.upgrade(), v_w.upgrade()) else {
                return;
            };
            let raw_k = k_in.text();
            let raw_v = v_in.text();
            let key = match validate_posix_env_key(&raw_k) {
                Ok(k) => k,
                Err(_) => {
                    let msg = tr(
                        loc,
                        "变量名无效：仅允许 1 至 64 位大写字母、数字或下划线，且不能以数字开头。",
                        "Invalid key: must match ^[A-Z_][A-Z0-9_]{0,63}$.",
                    );
                    if let Some(st_lbl) = st_lbl_w.upgrade() {
                        st_lbl.add_css_class("error");
                        st_lbl.set_text(msg);
                    }
                    coord_a.toast(msg);
                    return;
                }
            };
            let value = match validate_env_value(&raw_v) {
                Ok(v) => v,
                Err(_) => {
                    let msg = tr(
                        loc,
                        "变量值无效：不能为空且禁止包含换行符或控制字符。",
                        "Invalid value: must be non-empty without newlines or control chars.",
                    );
                    if let Some(st_lbl) = st_lbl_w.upgrade() {
                        st_lbl.add_css_class("error");
                        st_lbl.set_text(msg);
                    }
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
            persist_vars(
                next,
                tr(
                    loc,
                    "已保存会话环境变量至 61-niridesk-user-env.conf。",
                    "Saved session environment variable to 61-niridesk-user-env.conf.",
                ),
                Some((k_w.clone(), v_w.clone())),
            );
        });

        let v_focus = weak.val_entry.clone();
        let btn_sv_k = weak.btn_save_var.clone();
        widgets.key_entry.connect_activate(move |_| {
            let Some(v_in) = v_focus.upgrade() else {
                return;
            };
            if v_in.text().trim().is_empty() {
                let _ = v_in.grab_focus();
            } else if let Some(btn_sv) = btn_sv_k.upgrade()
                && btn_sv.is_sensitive()
            {
                btn_sv.emit_clicked();
            }
        });

        let btn_sv_v = weak.btn_save_var.clone();
        widgets.val_entry.connect_activate(move |_| {
            if let Some(btn_sv) = btn_sv_v.upgrade()
                && btn_sv.is_sensitive()
            {
                btn_sv.emit_clicked();
            }
        });
    }

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let r_weak = r_weak_for_load;

        Rc::new(move |notify_toast: bool| {
            if state.busy.get() {
                return;
            }
            let my_gen = state.next_gen();
            if let Some(ref_btn) = weak.refresh_btn.upgrade() {
                ref_btn.set_sensitive(false);
            }
            let st_done = state.clone();
            let weak_done = weak.clone();
            let r_done = r_weak.clone();
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(load_user_env_vars)
                        .await
                        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))?
                },
                move |res| {
                    // Drop stale results superseded by a newer refresh or save operation.
                    if st_done.load_gen.get() != my_gen {
                        return;
                    }
                    if let Some(ref_btn) = weak_done.refresh_btn.upgrade() {
                        ref_btn.set_sensitive(!st_done.busy.get());
                    }
                    st_done.probed_once.set(true);
                    match res {
                        Ok(loaded) => {
                            *st_done.vars.borrow_mut() = loaded;
                            st_done.loaded_ok.set(true);
                            invoke_render_weak(&r_done);
                            if let Some(st_lbl) = weak_done.status_lbl.upgrade()
                                && st_lbl.has_css_class("error")
                            {
                                st_lbl.remove_css_class("error");
                                st_lbl.set_text(default_user_env_status_copy(loc));
                            }
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新会话环境变量配置。",
                                    "Refreshed session environment variables.",
                                ));
                            }
                        }
                        Err(err) => {
                            invoke_render_weak(&r_done);
                            let msg = format_user_env_io_error(loc, false, &err.to_string());
                            if let Some(st_lbl) = weak_done.status_lbl.upgrade() {
                                st_lbl.add_css_class("error");
                                st_lbl.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let tl = Rc::clone(&trigger_load);
        widgets.refresh_btn.connect_clicked(move |_| tl(true));
    }
    trigger_load(false);
}
