//! Signal wiring, preset quick-fills, form validation, and guarded refresh/undo for
//! `"configs-user-env"`.
//!
//! - **Owns**: connecting preset clicks, Add/Update validation, Entry `activate` handlers,
//!   `connect_destroy` hook cleanup, confirmation dialogs and the initial load.
//! - **Does NOT own**: widget creation (`widgets.rs`), list rendering (`render.rs`), or copy
//!   sanitization (`format_and_sanitize.rs`).
//! - **Safety**: Only weak widget handles are captured. Confirmation dialogs
//!   bind to the revision that opened them via `UserEnvState::load_gen`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::arch_mirrors_bundle::UserEnvironment;
use niridesk_sys::{UserEnvEntry, validate_env_value, validate_posix_env_key};

use super::super::super::VoidSyncHook;
use super::format_and_sanitize::is_sensitive_env_key;
use super::state_and_persist::{Action, PersistVarsFn, UserEnvState};
use super::widgets::{UserEnvWidgets, WeakUserEnvWidgets};
use crate::domains::{DomainCoordinator, confirm_destructive};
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
        let val = weak.val_entry.clone();
        widgets.key_entry.connect_changed(move |key| {
            if let Some(entry) = val.upgrade() {
                let secret = is_sensitive_env_key(&key.text())
                    || UserEnvironment::reserved(key.text().trim());
                // Changing the key must never expose an old secret for a frame.
                if !secret
                    && !gtk4::prelude::EntryExt::is_visible(&entry)
                    && !entry.text().is_empty()
                {
                    entry.set_text("");
                }
                entry.set_visibility(!secret);
            }
        });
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
        let persist = persist_vars.clone();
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
            if UserEnvironment::reserved(&key) {
                let msg = tr(loc, "代理变量由系统代理卡片管理，现有手写项会保留。", "Manage proxy variables on the proxy card. Existing manual entries are preserved.");
                if let Some(label) = st_lbl_w.upgrade() {
                    label.add_css_class("error");
                    label.set_text(msg);
                }
                coord_a.toast(msg);
                return;
            }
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

            persist(Action::Update(UserEnvEntry { key, value }));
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

    // Bind both dialogs to the revision that opened the confirmation, so a
    // later refresh cannot accidentally approve a different undo record.
    let persist = persist_vars.clone();
    let st = state.clone();
    let key = weak.key_entry.clone();
    let value = weak.val_entry.clone();
    widgets.refresh_btn.connect_clicked(move |button| {
        if st.busy.get() {
            return;
        }
        if ![&key, &value]
            .into_iter()
            .any(|w| w.upgrade().is_some_and(|entry| !entry.text().is_empty()))
        {
            persist(Action::Refresh);
            return;
        }
        let generation = st.load_gen.get();
        let current = st.load_gen.clone();
        let run = persist.clone();
        confirm_destructive(
            Some(button),
            tr(loc, "舍弃未保存的输入？", "Discard unsaved input?"),
            tr(
                loc,
                "刷新后会清空当前输入，重新读取文件。",
                "Refreshing reloads the file and clears your current input.",
            ),
            tr(loc, "刷新", "Refresh"),
            move || {
                if current.get() == generation {
                    run(Action::Refresh);
                }
            },
        );
    });
    let persist = persist_vars.clone();
    let ro = runtime.read_only_mode;
    widgets.undo_btn.connect_clicked(move |button| {
        if ro || state.busy.get() || !state.can_undo() {
            return;
        }
        let generation = state.load_gen.get();
        let current = state.load_gen.clone();
        let run = persist.clone();
        confirm_destructive(
            Some(button),
            tr(loc, "撤销上次环境变量更改？", "Undo the last environment change?"),
            tr(loc, "恢复先前的文件与权限，清空未保存的输入。若文件已变化，撤销会停止。", "Restore the previous file and permissions and clear unsaved input. Changes made since then block undo."),
            tr(loc, "撤销", "Undo"),
            move || {
                if current.get() == generation {
                    run(Action::Undo);
                }
            },
        );
    });
    persist_vars(Action::Load);
}
