//! Notification rule row builder, pure raw-ID mutation helpers, and toggle/reorder/delete wiring
//! for `notifications_keybinds::notif_rules::rules_list`.
//!
//! - **Owns**: Exact `.nd-row` GTK widget tree, CSS classes (incl. `.nd-user-content`), tooltips,
//!   accessible labels, confirmation dialog copy, and state-mutation helpers keyed by raw `rule.id`.
//! - **Does NOT own**: Empty-state container rendering (`mod.rs`), add-rule form (`add_form.rs`), or
//!   SQLite/JSON persistence implementation (`helpers.rs`).
//! - **Safety**: All rule lookups use raw unmodified `rule.id`; display/a11y/dialog titles pass
//!   through `sanitize_rule_title_for_display`; row closures capture weak widget/slot handles only.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::NotificationRule;

use super::super::helpers::{localize_rule_title_and_pattern, rule_action_label};
use super::sanitize::{
    RULE_PATTERN_MAX_CHARS, RuleListCtx, sanitize_rule_display_text,
    sanitize_rule_title_for_display,
};
use crate::domains::{configure_ellipsize, confirm_destructive, set_pointer};

/// Pure helper: toggle `enabled` on the rule matching raw `rule_id`. Returns `true` if found.
pub(super) fn toggle_rule_by_id(
    rules: &mut [NotificationRule],
    rule_id: &str,
    enabled: bool,
) -> bool {
    if let Some(target) = rules.iter_mut().find(|r| r.id == rule_id) {
        target.enabled = enabled;
        true
    } else {
        false
    }
}

/// Pure helper: swap the rule matching raw `rule_id` one slot higher (toward index 0).
pub(super) fn move_rule_up_by_id(rules: &mut [NotificationRule], rule_id: &str) -> bool {
    if let Some(pos) = rules.iter().position(|r| r.id == rule_id)
        && pos > 0
    {
        rules.swap(pos, pos - 1);
        true
    } else {
        false
    }
}

/// Pure helper: swap the rule matching raw `rule_id` one slot lower (toward the end).
pub(super) fn move_rule_down_by_id(rules: &mut [NotificationRule], rule_id: &str) -> bool {
    if let Some(pos) = rules.iter().position(|r| r.id == rule_id)
        && pos + 1 < rules.len()
    {
        rules.swap(pos, pos + 1);
        true
    } else {
        false
    }
}

/// Pure helper: remove the first rule matching raw `rule_id` (matching `toggle`/`move_up`/
/// `move_down`). Returns `true` if a rule was removed.
pub(super) fn delete_rule_by_id(rules: &mut Vec<NotificationRule>, rule_id: &str) -> bool {
    if let Some(pos) = rules.iter().position(|r| r.id == rule_id) {
        rules.remove(pos);
        true
    } else {
        false
    }
}

/// Build one notification rule row and connect its toggle, move-up, move-down, and delete actions.
pub(super) fn build_rule_row(
    idx: usize,
    total: usize,
    rule: &NotificationRule,
    ctx: &RuleListCtx,
    ro_tip: &'static str,
) -> gtk4::Box {
    let loc = ctx.loc;
    let ro = ctx.runtime.read_only_mode;
    let is_busy = ctx.busy.get();

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let (raw_title, raw_title_is_user, raw_pattern, pat_is_user) =
        localize_rule_title_and_pattern(rule, idx, loc);
    let (disp_title, title_is_user) =
        sanitize_rule_title_for_display(&raw_title, raw_title_is_user, idx, loc);
    let disp_pattern = sanitize_rule_display_text(&raw_pattern, RULE_PATTERN_MAX_CHARS);

    let sw = gtk4::Switch::new();
    sw.set_active(rule.enabled);
    sw.set_valign(gtk4::Align::Center);
    let sw_a11y = if loc.is_zh() {
        format!("启用通知规则 {disp_title}")
    } else {
        format!("Enable notification rule {disp_title}")
    };
    sw.update_property(&[gtk4::accessible::Property::Label(&sw_a11y)]);
    set_pointer(&sw);
    if ro || is_busy {
        sw.set_sensitive(false);
        if ro {
            sw.set_tooltip_text(Some(ro_tip));
        }
    }

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    text_col.set_hexpand(true);

    let t_lbl = gtk4::Label::new(Some(&disp_title));
    t_lbl.add_css_class("nd-row-title");
    if title_is_user {
        t_lbl.add_css_class("nd-user-content");
    }
    t_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&t_lbl, 40);

    let p_lbl = gtk4::Label::new(Some(&disp_pattern));
    p_lbl.add_css_class("nd-caption");
    if pat_is_user {
        p_lbl.add_css_class("nd-user-content");
    }
    p_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&p_lbl, 56);

    text_col.append(&t_lbl);
    text_col.append(&p_lbl);

    let act_badge = gtk4::Label::new(Some(rule_action_label(rule.action, loc)));
    act_badge.add_css_class("nd-badge");
    act_badge.add_css_class("nd-badge-accent");
    act_badge.set_valign(gtk4::Align::Center);

    let up_tip = tr(loc, "上移规则优先级", "Move rule up");
    let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
    up_btn.add_css_class("nd-icon-btn");
    up_btn.set_valign(gtk4::Align::Center);
    up_btn.set_tooltip_text(Some(if ro { ro_tip } else { up_tip }));
    let up_a11y = if loc.is_zh() {
        format!("上移通知规则 {disp_title}")
    } else {
        format!("Move notification rule {disp_title} up")
    };
    up_btn.update_property(&[gtk4::accessible::Property::Label(&up_a11y)]);
    up_btn.set_sensitive(!ro && !is_busy && idx > 0);
    set_pointer(&up_btn);

    let down_tip = tr(loc, "下移规则优先级", "Move rule down");
    let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
    down_btn.add_css_class("nd-icon-btn");
    down_btn.set_valign(gtk4::Align::Center);
    down_btn.set_tooltip_text(Some(if ro { ro_tip } else { down_tip }));
    let down_a11y = if loc.is_zh() {
        format!("下移通知规则 {disp_title}")
    } else {
        format!("Move notification rule {disp_title} down")
    };
    down_btn.update_property(&[gtk4::accessible::Property::Label(&down_a11y)]);
    down_btn.set_sensitive(!ro && !is_busy && idx + 1 < total);
    set_pointer(&down_btn);

    let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
    del_btn.add_css_class("nd-action-danger");
    del_btn.set_valign(gtk4::Align::Center);
    let del_a11y = if loc.is_zh() {
        format!("删除通知规则 {disp_title}")
    } else {
        format!("Delete notification rule {disp_title}")
    };
    del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
    set_pointer(&del_btn);
    if ro || is_busy {
        del_btn.set_sensitive(false);
        if ro {
            del_btn.set_tooltip_text(Some(ro_tip));
        }
    }

    wire_toggle_switch(&sw, rule.id.clone(), ctx.clone());
    wire_move_button(
        &up_btn,
        rule.id.clone(),
        ctx.clone(),
        move_rule_up_by_id,
        tr(
            loc,
            "已上移通知规则优先级。",
            "Moved notification rule higher in priority.",
        ),
    );
    wire_move_button(
        &down_btn,
        rule.id.clone(),
        ctx.clone(),
        move_rule_down_by_id,
        tr(
            loc,
            "已下移通知规则优先级。",
            "Moved notification rule lower in priority.",
        ),
    );
    wire_delete_button(&del_btn, rule.id.clone(), disp_title, ctx.clone());

    row.append(&sw);
    row.append(&text_col);
    row.append(&act_badge);
    row.append(&up_btn);
    row.append(&down_btn);
    row.append(&del_btn);
    row
}

fn wire_toggle_switch(sw: &gtk4::Switch, rule_id: String, ctx: RuleListCtx) {
    sw.connect_state_set(move |sw_ref, enabled| {
        if ctx.runtime.read_only_mode || ctx.busy.get() {
            return glib::Propagation::Stop;
        }
        let Some(status_lbl) = ctx.status_lbl.upgrade() else {
            return glib::Propagation::Stop;
        };
        let mut candidate = ctx.state.borrow().clone();
        if !toggle_rule_by_id(&mut candidate, &rule_id, enabled) {
            return glib::Propagation::Stop;
        }
        // Disable switch in-place without destroying it inside its own `state-set` handler.
        ctx.busy.set(true);
        sw_ref.set_sensitive(false);
        ctx.validate_if_alive();
        ctx.persist_candidate(candidate, &status_lbl, None, || {});
        glib::Propagation::Proceed
    });
}

fn wire_move_button(
    btn: &gtk4::Button,
    rule_id: String,
    ctx: RuleListCtx,
    mutate: fn(&mut [NotificationRule], &str) -> bool,
    success_msg: &'static str,
) {
    btn.connect_clicked(move |_| {
        if ctx.runtime.read_only_mode || ctx.busy.get() {
            return;
        }
        let Some(status_lbl) = ctx.status_lbl.upgrade() else {
            return;
        };
        let mut candidate = ctx.state.borrow().clone();
        if !mutate(&mut candidate, &rule_id) {
            return;
        }
        ctx.busy.set(true);
        ctx.validate_if_alive();
        ctx.rebuild_if_alive();
        ctx.persist_candidate(candidate, &status_lbl, Some(success_msg), || {});
    });
}

fn wire_delete_button(btn: &gtk4::Button, rule_id: String, disp_title: String, ctx: RuleListCtx) {
    let loc = ctx.loc;
    btn.connect_clicked(move |btn_ref| {
        if ctx.runtime.read_only_mode || ctx.busy.get() {
            return;
        }
        let heading = tr(loc, "确认删除该通知规则？", "Delete notification rule?");
        let body = if loc.is_zh() {
            format!("即将永久删除规则“{disp_title}”，删除后将立即刷新通知守护进程。")
        } else {
            format!("Permanently delete rule \"{disp_title}\" and reload the notification daemon?")
        };
        let accept = tr(loc, "删除规则", "Delete Rule");
        let rule_id_ok = rule_id.clone();
        let ctx_ok = ctx.clone();
        confirm_destructive(Some(btn_ref), heading, &body, accept, move || {
            if ctx_ok.runtime.read_only_mode || ctx_ok.busy.get() {
                return;
            }
            let Some(status_lbl) = ctx_ok.status_lbl.upgrade() else {
                return;
            };
            let mut candidate = ctx_ok.state.borrow().clone();
            if !delete_rule_by_id(&mut candidate, &rule_id_ok) {
                return;
            }
            ctx_ok.busy.set(true);
            ctx_ok.validate_if_alive();
            ctx_ok.rebuild_if_alive();
            ctx_ok.persist_candidate(
                candidate,
                &status_lbl,
                Some(tr(
                    loc,
                    "已删除通知过滤规则。",
                    "Deleted notification rule.",
                )),
                || {},
            );
        });
    });
}
