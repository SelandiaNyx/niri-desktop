//! Edit, toggle, and delete action handlers with shared `persist_rules_and_reload` helper
//! for `window_rules_ui::rules_list`.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, NiriAction,
    save_custom_window_rules_validated,
};

use super::weak_editor::{WeakRuleEditorHandles, clamp_rule_ratio, format_error_with_detail};
use crate::domains::notifications_keybinds::window_rules_ui::composer_ui::RebuildFn;
use crate::domains::{DomainCoordinator, confirm_destructive, set_disclosure_expanded};
use crate::runtime::StudioRuntime;

pub(super) const DEFAULT_EDIT_OPACITY_RATIO: f64 = 0.90;
pub(super) const DEFAULT_EDIT_WIDTH_RATIO: f64 = 0.50;

pub(super) fn resolve_ratio_editor_state(
    value: Option<f32>,
    min: f32,
    max: f32,
    default_ratio: f64,
) -> (bool, f64, String) {
    match value {
        Some(raw) => {
            let clamped = clamp_rule_ratio(raw, min, max);
            (true, clamped, format!("{clamped:.2}"))
        }
        None => (false, default_ratio, format!("{default_ratio:.2}")),
    }
}

fn apply_ratio_editor_state(
    sw_w: &glib::WeakRef<gtk4::Switch>,
    sc_w: &glib::WeakRef<gtk4::Scale>,
    ro_w: &glib::WeakRef<gtk4::Label>,
    value: Option<f32>,
    min: f32,
    max: f32,
    default_ratio: f64,
) {
    let (active, scale_val, text) = resolve_ratio_editor_state(value, min, max, default_ratio);
    if let Some(w) = sw_w.upgrade() {
        w.set_active(active);
    }
    if let Some(w) = sc_w.upgrade() {
        w.set_value(scale_val);
        w.set_sensitive(active);
    }
    if let Some(w) = ro_w.upgrade() {
        w.set_text(&text);
    }
}

fn invoke_rebuild(slot_weak: &Weak<RefCell<Option<RebuildFn>>>) {
    // Clone callback and drop `RefCell` borrow before invoking so re-entrant teardown never panics.
    let cb = slot_weak.upgrade().and_then(|slot| slot.borrow().clone());
    if let Some(cb) = cb {
        cb();
    }
}

pub(super) fn wire_edit_button(
    edit_btn: &gtk4::Button,
    rule: &CustomWindowRule,
    editor: &WeakRuleEditorHandles,
    editing_rule_id: &Rc<RefCell<Option<String>>>,
    ro: bool,
    loc: UiLocale,
) {
    let rule_c = rule.clone();
    let eid = Rc::clone(editing_rule_id);
    let ed = editor.clone();

    edit_btn.connect_clicked(move |_| {
        if ro {
            return;
        }
        if let Some(d) = ed.builder_disc.upgrade() {
            set_disclosure_expanded(&d, true);
        }
        *eid.borrow_mut() = Some(rule_c.id.clone());
        if let Some(w) = ed.name_entry.upgrade() {
            w.set_text(&rule_c.name);
        }
        if let Some(w) = ed.app_id_entry.upgrade() {
            w.set_text(&rule_c.app_id_regex);
            let _ = w.grab_focus();
        }
        if let Some(w) = ed.title_entry.upgrade() {
            w.set_text(rule_c.title_regex.as_deref().unwrap_or(""));
        }
        if let Some(w) = ed.workspace_entry.upgrade() {
            w.set_text(rule_c.open_on_workspace.as_deref().unwrap_or(""));
        }
        if let Some(w) = ed.floating_sw.upgrade() {
            w.set_active(rule_c.open_floating);
        }
        if let Some(w) = ed.maximized_sw.upgrade() {
            w.set_active(rule_c.open_maximized);
        }
        if let Some(w) = ed.fullscreen_sw.upgrade() {
            w.set_active(rule_c.open_fullscreen);
        }
        if let Some(w) = ed.privacy_sw.upgrade() {
            w.set_active(rule_c.block_out_from_screencast);
        }

        apply_ratio_editor_state(
            &ed.opacity_sw,
            &ed.opacity_scale,
            &ed.opacity_ro,
            rule_c.opacity,
            MIN_WINDOW_RULE_OPACITY,
            MAX_WINDOW_RULE_OPACITY,
            DEFAULT_EDIT_OPACITY_RATIO,
        );
        apply_ratio_editor_state(
            &ed.width_sw,
            &ed.width_scale,
            &ed.width_ro,
            rule_c.default_column_width_proportion,
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
            DEFAULT_EDIT_WIDTH_RATIO,
        );

        if let Some(w) = ed.btn_save_rule.upgrade() {
            w.set_label(tr(loc, "校验并保存修改", "Validate & Save Changes"));
            w.set_sensitive(true);
        }
        if let Some(w) = ed.btn_cancel_edit.upgrade() {
            w.set_visible(true);
        }
        if let Some(w) = ed.status_lbl.upgrade() {
            w.remove_css_class("error");
            w.set_text(tr(
                loc,
                "正在编辑已选窗口规则，完成后点击校验并保存修改。",
                "Editing selected window rule; click Validate & Save Changes when ready.",
            ));
        }
    });
}

// 2 internal call sites (`actions.rs`); threads 17 state/callback/localized message args without a throwaway context struct.
#[allow(clippy::too_many_arguments)]
fn persist_rules_and_reload(
    next_rules: Vec<CustomWindowRule>,
    dir_bg: PathBuf,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    rules_state: Rc<RefCell<Vec<CustomWindowRule>>>,
    save_busy: Rc<Cell<bool>>,
    validate_live_weak: Weak<dyn Fn()>,
    status_weak: glib::WeakRef<gtk4::Label>,
    rebuild_slot_weak: Weak<RefCell<Option<RebuildFn>>>,
    reload_fail_zh: &'static str,
    reload_fail_en: &'static str,
    ok_zh: &'static str,
    ok_en: &'static str,
    save_fail_zh: &'static str,
    save_fail_en: &'static str,
    on_saved: impl FnOnce() + 'static,
    loc: UiLocale,
) {
    let niri_client = rt.niri.clone();
    let coord_done = coord.clone();

    coord.spawn_scoped(
        rt,
        async move {
            save_custom_window_rules_validated(&dir_bg, &next_rules)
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
            Ok::<(Vec<CustomWindowRule>, Option<String>), String>((next_rules, reload_err))
        },
        move |res| {
            save_busy.set(false);
            if let Some(v) = validate_live_weak.upgrade() {
                v();
            }
            match res {
                Ok((saved, reload_err)) => {
                    *rules_state.borrow_mut() = saved;
                    on_saved();
                    if let Some(re) = reload_err {
                        let base = tr(loc, reload_fail_zh, reload_fail_en);
                        let msg = format_error_with_detail(base, &re);
                        if let Some(sl) = status_weak.upgrade() {
                            sl.add_css_class("error");
                            sl.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    } else {
                        let msg = tr(loc, ok_zh, ok_en);
                        if let Some(sl) = status_weak.upgrade() {
                            sl.remove_css_class("error");
                            sl.set_text(msg);
                        }
                        coord_done.toast(msg);
                    }
                }
                Err(err) => {
                    let base = tr(loc, save_fail_zh, save_fail_en);
                    let msg = format_error_with_detail(base, &err);
                    if let Some(sl) = status_weak.upgrade() {
                        sl.add_css_class("error");
                        sl.set_text(&msg);
                    }
                    coord_done.toast(&msg);
                }
            }
            invoke_rebuild(&rebuild_slot_weak);
        },
    );
}

// Single internal call site (`row_build.rs`); wires 11 distinct rule/runtime/reload handles into the toggle closure.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_toggle_switch(
    sw: &gtk4::Switch,
    rule_id: &str,
    rules_state: &Rc<RefCell<Vec<CustomWindowRule>>>,
    rt_base: &StudioRuntime,
    coord_base: &DomainCoordinator,
    status_weak: &glib::WeakRef<gtk4::Label>,
    save_busy: &Rc<Cell<bool>>,
    validate_live_weak: &Weak<dyn Fn()>,
    rebuild_slot_weak: &Weak<RefCell<Option<RebuildFn>>>,
    niri_dir: &Path,
    loc: UiLocale,
) {
    let rule_id = rule_id.to_string();
    let st_tg = Rc::clone(rules_state);
    let rt_tg = rt_base.clone();
    let coord_tg = coord_base.clone();
    let status_tg = status_weak.clone();
    let busy_tg = Rc::clone(save_busy);
    let val_tg = validate_live_weak.clone();
    let slot_tg = rebuild_slot_weak.clone();
    let dir_tg = niri_dir.to_path_buf();

    sw.connect_state_set(move |sw_ref, enabled| {
        if rt_tg.read_only_mode || busy_tg.get() {
            return glib::Propagation::Stop;
        }
        let mut next_rules = st_tg.borrow().clone();
        let Some(target) = next_rules.iter_mut().find(|r| r.id == rule_id) else {
            return glib::Propagation::Stop;
        };
        target.enabled = enabled;
        busy_tg.set(true);
        sw_ref.set_sensitive(false);
        if let Some(v) = val_tg.upgrade() {
            v();
        }
        let (ok_zh, ok_en) = if enabled {
            (
                "已启用应用窗口规则并刷新 Niri 配置。",
                "Enabled window rule and reloaded Niri config.",
            )
        } else {
            (
                "已停用应用窗口规则并刷新 Niri 配置。",
                "Disabled window rule and reloaded Niri config.",
            )
        };
        persist_rules_and_reload(
            next_rules,
            dir_tg.clone(),
            &rt_tg,
            &coord_tg,
            Rc::clone(&st_tg),
            Rc::clone(&busy_tg),
            val_tg.clone(),
            status_tg.clone(),
            slot_tg.clone(),
            "窗口规则已保存，但 Niri 热重载失败",
            "Window rule saved, but Niri reload failed",
            ok_zh,
            ok_en,
            "更新窗口规则失败，已保留原有 custom-window-rules.kdl。",
            "Failed updating window rule; custom-window-rules.kdl unchanged.",
            || {},
            loc,
        );
        glib::Propagation::Proceed
    });
}

// Single internal call site (`row_build.rs`); wires 14 distinct rule/editor/runtime/reload handles into the delete dialog.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_delete_button(
    del_btn: &gtk4::Button,
    rule_id: &str,
    rule_title_del: &str,
    editing_rule_id: &Rc<RefCell<Option<String>>>,
    reset_form_fn: &Rc<dyn Fn()>,
    rules_state: &Rc<RefCell<Vec<CustomWindowRule>>>,
    rt_base: &StudioRuntime,
    coord_base: &DomainCoordinator,
    status_weak: &glib::WeakRef<gtk4::Label>,
    save_busy: &Rc<Cell<bool>>,
    validate_live_weak: &Weak<dyn Fn()>,
    rebuild_slot_weak: &Weak<RefCell<Option<RebuildFn>>>,
    niri_dir: &Path,
    loc: UiLocale,
) {
    let rule_id = rule_id.to_string();
    let rule_title_del = rule_title_del.to_string();
    let eid_del = Rc::clone(editing_rule_id);
    let rst_del = Rc::clone(reset_form_fn);
    let st_del = Rc::clone(rules_state);
    let rt_del = rt_base.clone();
    let coord_del = coord_base.clone();
    let status_del = status_weak.clone();
    let busy_del = Rc::clone(save_busy);
    let val_del = validate_live_weak.clone();
    let slot_del = rebuild_slot_weak.clone();
    let dir_del = niri_dir.to_path_buf();

    del_btn.connect_clicked(move |btn| {
        if rt_del.read_only_mode || busy_del.get() {
            return;
        }
        let heading = tr(loc, "确认删除该窗口规则？", "Delete window rule?");
        let body = if loc.is_zh() {
            format!(
                "即将从 custom-window-rules.kdl 删除“{rule_title_del}”并校验热重载 Niri 配置。"
            )
        } else {
            format!(
                "Remove \"{rule_title_del}\" from custom-window-rules.kdl and validate/reload Niri config?"
            )
        };
        let accept = tr(loc, "删除规则", "Delete Rule");

        let rule_id_ok = rule_id.clone();
        let eid_ok = Rc::clone(&eid_del);
        let rst_ok = Rc::clone(&rst_del);
        let st_ok = Rc::clone(&st_del);
        let rt_ok = rt_del.clone();
        let coord_ok = coord_del.clone();
        let status_ok = status_del.clone();
        let busy_ok = Rc::clone(&busy_del);
        let val_ok = val_del.clone();
        let slot_ok = slot_del.clone();
        let dir_ok = dir_del.clone();

        confirm_destructive(Some(btn), heading, &body, accept, move || {
            if rt_ok.read_only_mode || busy_ok.get() {
                return;
            }
            let mut next_rules = st_ok.borrow().clone();
            next_rules.retain(|r| r.id != rule_id_ok);

            busy_ok.set(true);
            if let Some(v) = val_ok.upgrade() {
                v();
            }
            invoke_rebuild(&slot_ok);
            if let Some(sl) = status_ok.upgrade() {
                sl.remove_css_class("error");
                sl.set_text(tr(
                    loc,
                    "正在校验并更新 custom-window-rules.kdl…",
                    "Validating and updating custom-window-rules.kdl…",
                ));
            }

            let deleted_id = rule_id_ok;
            persist_rules_and_reload(
                next_rules,
                dir_ok.clone(),
                &rt_ok,
                &coord_ok,
                st_ok,
                busy_ok,
                val_ok,
                status_ok,
                slot_ok,
                "已删除窗口规则，但 Niri 热重载失败",
                "Deleted window rule, but Niri reload failed",
                "已删除窗口规则并热重载 Niri 配置。",
                "Deleted window rule and reloaded Niri config.",
                "删除窗口规则失败，已保留原有 custom-window-rules.kdl。",
                "Failed removing window rule; custom-window-rules.kdl unchanged.",
                move || {
                    if eid_ok.borrow().as_deref() == Some(deleted_id.as_str()) {
                        rst_ok();
                    }
                },
                loc,
            );
        });
    });
}
