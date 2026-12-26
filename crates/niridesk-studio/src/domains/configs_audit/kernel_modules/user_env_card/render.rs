//! Row list renderer and destructive-delete confirmation wiring for `"configs-user-env"`.
//!
//! - **Owns**: [`build_render_fn`] and per-row construction (`.nd-row`, `.nd-badge-accent`,
//!   `.nd-user-content`, Edit/Delete buttons, and `confirm_destructive` dialog).
//! - **Does NOT own**: card scaffolding (`widgets.rs`), persistence (`state_and_persist.rs`), or
//!   form/refresh signal wiring (`wiring.rs`).
//! - **Safety**: Captures only [`WeakUserEnvWidgets`]. Display labels, tooltips, a11y labels,
//!   and delete dialog copy are sanitized (and secret-looking values masked), while Edit and
//!   Delete logic always operate on the raw key/value strings.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::UserEnvEntry;

use super::format_and_sanitize::{
    USER_ENV_KEY_MAX_CHARS, USER_ENV_VALUE_MAX_CHARS, format_env_value_display,
    format_user_env_count_badge, sanitize_user_env_display,
};
use super::state_and_persist::{PersistVarsFn, UserEnvState};
use super::widgets::WeakUserEnvWidgets;
use crate::domains::{
    build_list, clear_box_children, configure_ellipsize, confirm_destructive, make_pill_button,
};
use crate::runtime::StudioRuntime;

pub(super) fn build_render_fn(
    runtime: &StudioRuntime,
    loc: UiLocale,
    weak: WeakUserEnvWidgets,
    state: &UserEnvState,
    persist_r: PersistVarsFn,
) -> Rc<dyn Fn()> {
    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let st = state.clone();

    Rc::new(move || {
        let Some(lb) = weak.list_box.upgrade() else {
            return;
        };
        let is_busy = st.busy.get();
        let busy_tip = tr(
            loc,
            "正在保存会话环境变量，请稍候",
            "Saving session environment variables",
        );
        if let Some(ref_btn) = weak.refresh_btn.upgrade() {
            ref_btn.set_sensitive(!is_busy);
        }
        if let Some(k_in) = weak.key_entry.upgrade() {
            k_in.set_sensitive(!ro && !is_busy);
        }
        if let Some(v_in) = weak.val_entry.upgrade() {
            v_in.set_sensitive(!ro && !is_busy);
        }
        if let Some(btn_save) = weak.btn_save_var.upgrade() {
            btn_save.set_sensitive(!ro && !is_busy && st.loaded_ok.get());
        }
        for p_weak in &weak.preset_btns {
            if let Some(p_btn) = p_weak.upgrade() {
                p_btn.set_sensitive(!ro && !is_busy);
            }
        }

        clear_box_children(&lb);
        if !st.probed_once.get() {
            let lbl = gtk4::Label::new(Some(tr(
                loc,
                "正在读取 61-niridesk-user-env.conf…",
                "Reading $XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf...",
            )));
            lbl.add_css_class("nd-caption");
            lbl.set_halign(gtk4::Align::Start);
            lb.append(&lbl);
            return;
        }
        let list = st.vars.borrow().clone();
        if let Some(badge) = weak.count_badge.upgrade() {
            badge.set_text(&format_user_env_count_badge(list.len(), loc));
        }

        if list.is_empty() {
            let empty = gtk4::Label::new(Some(tr(
                loc,
                "当前尚未配置自定义会话环境变量，点击上方预设或直接输入键值即可添加。",
                "No custom session environment variables configured yet. Click a preset above or enter a KEY=VALUE pair.",
            )));
            empty.add_css_class("nd-caption");
            empty.set_halign(gtk4::Align::Start);
            lb.append(&empty);
            return;
        }

        let env_list = build_list();
        for item in &list {
            let row =
                build_env_row(item, &weak, &st, &persist_r, ro, is_busy, ro_tip, busy_tip, loc);
            env_list.append(&row);
        }
        lb.append(&env_list);
    })
}

// Single internal call site (`render.rs`); borrows 9 row/state/tooltip handles directly to avoid a one-off parameter struct.
#[allow(clippy::too_many_arguments)]
fn build_env_row(
    item: &UserEnvEntry,
    weak: &WeakUserEnvWidgets,
    st: &UserEnvState,
    persist_r: &PersistVarsFn,
    ro: bool,
    is_busy: bool,
    ro_tip: &'static str,
    busy_tip: &'static str,
    loc: UiLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let display_key = sanitize_user_env_display(&item.key, USER_ENV_KEY_MAX_CHARS);
    // Match against raw `item.key` (not truncated `display_key`) so long keys ending in `_TOKEN` etc. stay masked.
    let display_val = format_env_value_display(&item.key, &item.value, USER_ENV_VALUE_MAX_CHARS);

    let key_badge = gtk4::Label::new(Some(&display_key));
    key_badge.add_css_class("nd-badge");
    key_badge.add_css_class("nd-badge-accent");
    key_badge.add_css_class("nd-user-content");
    row.append(&key_badge);

    let eq_lbl = gtk4::Label::new(Some("="));
    eq_lbl.add_css_class("nd-caption");
    row.append(&eq_lbl);

    let val_lbl = gtk4::Label::new(Some(&display_val));
    val_lbl.add_css_class("nd-caption");
    val_lbl.add_css_class("nd-tabular");
    val_lbl.add_css_class("nd-user-content");
    val_lbl.set_halign(gtk4::Align::Start);
    val_lbl.set_hexpand(true);
    val_lbl.set_tooltip_text(Some(&display_val));
    configure_ellipsize(&val_lbl, 48);
    row.append(&val_lbl);

    let edit_btn = make_pill_button(tr(loc, "编辑", "Edit"), false);
    let edit_a11y = if loc.is_zh() {
        format!("编辑环境变量 {display_key}")
    } else {
        format!("Edit environment variable {display_key}")
    };
    edit_btn.update_property(&[gtk4::accessible::Property::Label(&edit_a11y)]);

    let del_btn = make_pill_button(tr(loc, "删除", "Delete"), false);
    del_btn.add_css_class("nd-action-danger");
    let del_a11y = if loc.is_zh() {
        format!("删除环境变量 {display_key}")
    } else {
        format!("Delete environment variable {display_key}")
    };
    del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);

    if ro {
        edit_btn.set_sensitive(false);
        del_btn.set_sensitive(false);
        edit_btn.set_tooltip_text(Some(ro_tip));
        del_btn.set_tooltip_text(Some(ro_tip));
    } else if is_busy {
        edit_btn.set_sensitive(false);
        del_btn.set_sensitive(false);
        edit_btn.set_tooltip_text(Some(busy_tip));
        del_btn.set_tooltip_text(Some(busy_tip));
    } else {
        let k_weak = weak.key_entry.clone();
        let v_weak = weak.val_entry.clone();
        let k_raw = item.key.clone();
        let v_raw = item.value.clone();
        edit_btn.connect_clicked(move |_| {
            // Preserve raw key/value (even if display is masked or truncated) for lossless edits.
            if let Some(k_in) = k_weak.upgrade() {
                k_in.set_text(&k_raw);
            }
            if let Some(v_in) = v_weak.upgrade() {
                v_in.set_text(&v_raw);
            }
        });

        let key_raw_del = item.key.clone();
        let display_key_del = display_key;
        let vars_del = Rc::clone(&st.vars);
        let busy_del = Rc::clone(&st.busy);
        let p_fn = Rc::clone(persist_r);
        del_btn.connect_clicked(move |btn| {
            if ro || busy_del.get() {
                return;
            }
            let key_owned = key_raw_del.clone();
            let vars_run = Rc::clone(&vars_del);
            let busy_run = Rc::clone(&busy_del);
            let p_run = Rc::clone(&p_fn);
            let body = if loc.is_zh() {
                format!(
                    "确定从 61-niridesk-user-env.conf 删除会话环境变量“{display_key_del}”吗？"
                )
            } else {
                format!(
                    "Delete session environment variable \"{display_key_del}\" from 61-niridesk-user-env.conf?"
                )
            };
            confirm_destructive(
                Some(btn),
                tr(loc, "删除会话环境变量", "Delete Environment Variable"),
                &body,
                tr(loc, "确认删除", "Delete"),
                move || {
                    if ro || busy_run.get() {
                        return;
                    }
                    let next: Vec<UserEnvEntry> = vars_run
                        .borrow()
                        .iter()
                        .filter(|e| e.key != key_owned)
                        .cloned()
                        .collect();
                    p_run(
                        next,
                        tr(
                            loc,
                            "已删除会话环境变量并更新 61-niridesk-user-env.conf。",
                            "Removed environment variable and updated 61-niridesk-user-env.conf.",
                        ),
                        None,
                    );
                },
            );
        });
    }

    row.append(&edit_btn);
    row.append(&del_btn);
    row
}
