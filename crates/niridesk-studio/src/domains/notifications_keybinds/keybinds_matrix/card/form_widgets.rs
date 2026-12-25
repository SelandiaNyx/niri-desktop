//! Custom keybind editor form widget builder and cycle-free [`WeakKeybindFormWidgets`] bundle
//! for Card `"keybinds-table"`.
//!
//! - **What this file owns**: Constructing the collapsible custom-keybind editor form (entries,
//!   allow-locked switch, save button, conflict hint badge, status label, saved-list container)
//!   and exposing weak-reference helpers so signal/async closures never hold strong GTK cycles.
//! - **Explicitly does NOT touch**: Async persistence (`save_handler.rs`), built-in shortcut
//!   matrix rendering (`matrix_render.rs`), or KDL file I/O (`niridesk-sys`).
//! - **Lifecycle safety**: Every closure produced here captures `glib::WeakRef` only.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CustomKeybindEntry, NiriKeybind};

use super::super::helpers::format_chord_conflict_hint;
use crate::domains::notifications_keybinds::set_flow_children_unfocusable;
use crate::domains::{make_pill_button, set_pointer};

/// Live widget handles produced by [`build_custom_keybind_form`] for layout assembly and signal
/// registration inside `card/mod.rs`.
pub(super) struct CustomKeybindForm {
    pub(super) expander: gtk4::Expander,
    pub(super) chord_entry: gtk4::Entry,
    pub(super) cmd_entry: gtk4::Entry,
    pub(super) title_entry: gtk4::Entry,
    pub(super) lock_switch: gtk4::Switch,
    pub(super) btn_save: gtk4::Button,
    pub(super) conflict_hint_lbl: gtk4::Label,
    pub(super) status_lbl: gtk4::Label,
    pub(super) custom_list_box: gtk4::Box,
}

/// Weak widget handles for the custom-keybind editor form and card hero badge.
///
/// Signal closures (`connect_changed`, `connect_clicked`) and `spawn_scoped` completion callbacks
/// clone this weak bundle instead of strong widgets, eliminating self-referential GTK cycles such
/// as `btn_save -> connect_clicked -> btn_save` and `chord_entry -> connect_changed -> chord_entry`.
#[derive(Clone)]
pub(super) struct WeakKeybindFormWidgets {
    pub(super) chord_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) cmd_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) title_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) lock_switch: glib::WeakRef<gtk4::Switch>,
    pub(super) conflict_hint_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) save_btn: glib::WeakRef<gtk4::Button>,
    pub(super) hero_badge: glib::WeakRef<gtk4::Label>,
}

impl WeakKeybindFormWidgets {
    pub(super) fn from_form(form: &CustomKeybindForm, hero_badge: &gtk4::Label) -> Self {
        Self {
            chord_entry: form.chord_entry.downgrade(),
            cmd_entry: form.cmd_entry.downgrade(),
            title_entry: form.title_entry.downgrade(),
            lock_switch: form.lock_switch.downgrade(),
            conflict_hint_lbl: form.conflict_hint_lbl.downgrade(),
            status_lbl: form.status_lbl.downgrade(),
            save_btn: form.btn_save.downgrade(),
            hero_badge: hero_badge.downgrade(),
        }
    }

    /// Read raw form values for KDL validation/persistence (returns `None` if destroyed).
    pub(super) fn read_inputs(&self) -> Option<(String, String, String, bool)> {
        let ce = self.chord_entry.upgrade()?;
        let cmde = self.cmd_entry.upgrade()?;
        let te = self.title_entry.upgrade()?;
        let lsw = self.lock_switch.upgrade()?;
        Some((
            ce.text().trim().to_string(),
            cmde.text().trim().to_string(),
            te.text().trim().to_string(),
            lsw.is_active(),
        ))
    }

    pub(super) fn clear_validation_errors(&self) {
        if let Some(ce) = self.chord_entry.upgrade() {
            ce.remove_css_class("error");
        }
        if let Some(cmde) = self.cmd_entry.upgrade() {
            cmde.remove_css_class("error");
        }
    }

    pub(super) fn mark_chord_error(&self) {
        if let Some(ce) = self.chord_entry.upgrade() {
            ce.add_css_class("error");
        }
    }

    pub(super) fn mark_command_error(&self) {
        if let Some(cmde) = self.cmd_entry.upgrade() {
            cmde.add_css_class("error");
        }
    }

    pub(super) fn set_status(&self, msg: &str, is_error: bool) {
        if let Some(status_lbl) = self.status_lbl.upgrade() {
            if is_error {
                status_lbl.add_css_class("error");
            } else {
                status_lbl.remove_css_class("error");
            }
            status_lbl.set_text(msg);
        }
    }

    pub(super) fn set_save_sensitive(&self, sensitive: bool) {
        if let Some(btn) = self.save_btn.upgrade() {
            btn.set_sensitive(sensitive);
        }
    }

    pub(super) fn clear_form_inputs(&self) {
        if let Some(ce) = self.chord_entry.upgrade() {
            ce.set_text("");
        }
        if let Some(cmde) = self.cmd_entry.upgrade() {
            cmde.set_text("");
        }
        if let Some(te) = self.title_entry.upgrade() {
            te.set_text("");
        }
        if let Some(lsw) = self.lock_switch.upgrade() {
            lsw.set_active(false);
        }
    }

    pub(super) fn set_hero_badge(&self, text: &str) {
        if let Some(hb) = self.hero_badge.upgrade() {
            hb.set_text(text);
        }
    }

    pub(super) fn apply_conflict_hint(&self, hint: Option<(String, bool)>) {
        let Some(hint_lbl) = self.conflict_hint_lbl.upgrade() else {
            return;
        };
        match hint {
            Some((msg, is_builtin_conflict)) => {
                hint_lbl.remove_css_class("nd-badge-warn");
                hint_lbl.remove_css_class("nd-badge-accent");
                hint_lbl.add_css_class(if is_builtin_conflict {
                    "nd-badge-warn"
                } else {
                    "nd-badge-accent"
                });
                hint_lbl.set_text(&msg);
                hint_lbl.set_visible(true);
            }
            None => {
                hint_lbl.set_visible(false);
            }
        }
    }
}

/// Build the collapsible custom-keybind editor form matching the exact widget tree, CSS classes,
/// tooltips, and pure single-language copy of Card `"keybinds-table"`.
pub(super) fn build_custom_keybind_form(
    loc: UiLocale,
    read_only_mode: bool,
    ro_tip: &'static str,
) -> CustomKeybindForm {
    let custom_expander = gtk4::Expander::builder()
        .label(tr(loc, "管理自定义快捷键", "Manage Custom Keybinds"))
        .expanded(false)
        .hexpand(true)
        .build();
    custom_expander.add_css_class("nd-disclosure");
    set_pointer(&custom_expander);

    let custom_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    custom_panel.add_css_class("nd-inset");

    // Responsive 2-row form prevents clipping at `tightening_threshold(880)` in `en_US`.
    let custom_entries_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let custom_chord_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "按键组合（如：Mod+Shift+T）",
            "Chord (e.g. Mod+Shift+T)",
        ))
        .width_chars(18)
        .hexpand(true)
        .build();
    custom_chord_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "自定义按键组合",
        "Custom key chord",
    ))]);

    let custom_cmd_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "启动命令（如：Alacritty）",
            "Command (e.g. alacritty)",
        ))
        .hexpand(true)
        .build();
    custom_cmd_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "自定义启动命令",
        "Custom launch command",
    ))]);

    let custom_title_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "快捷键说明（可选）", "Title (optional)"))
        .hexpand(true)
        .build();
    custom_title_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "自定义快捷键说明",
        "Custom shortcut title",
    ))]);

    let custom_actions_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(12)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let custom_lock_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let custom_lock_lbl = gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allow Locked")));
    custom_lock_lbl.add_css_class("nd-caption");
    let custom_lock_switch = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    custom_lock_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        custom_lock_lbl.upcast_ref(),
    ])]);
    custom_lock_switch.set_tooltip_text(Some(tr(
        loc,
        "允许在锁屏状态下触发此自定义快捷键",
        "Allow triggering this custom keybind while the screen is locked",
    )));
    set_pointer(&custom_lock_switch);
    custom_lock_box.append(&custom_lock_lbl);
    custom_lock_box.append(&custom_lock_switch);

    let btn_save_custom = make_pill_button(tr(loc, "校验并保存", "Validate & Save"), true);
    // Keep save disabled until async initial load finishes (and permanently in read-only mode).
    btn_save_custom.set_sensitive(false);
    if read_only_mode {
        custom_chord_entry.set_sensitive(false);
        custom_cmd_entry.set_sensitive(false);
        custom_title_entry.set_sensitive(false);
        custom_lock_switch.set_sensitive(false);
        custom_chord_entry.set_tooltip_text(Some(ro_tip));
        custom_cmd_entry.set_tooltip_text(Some(ro_tip));
        custom_title_entry.set_tooltip_text(Some(ro_tip));
        custom_lock_switch.set_tooltip_text(Some(ro_tip));
        btn_save_custom.set_tooltip_text(Some(ro_tip));
    }

    custom_entries_flow.insert(&custom_chord_entry, -1);
    custom_entries_flow.insert(&custom_cmd_entry, -1);
    custom_entries_flow.insert(&custom_title_entry, -1);
    set_flow_children_unfocusable(&custom_entries_flow);

    custom_actions_flow.insert(&custom_lock_box, -1);
    custom_actions_flow.insert(&btn_save_custom, -1);
    set_flow_children_unfocusable(&custom_actions_flow);

    custom_panel.append(&custom_entries_flow);
    custom_panel.append(&custom_actions_flow);

    let conflict_hint_lbl = gtk4::Label::new(None);
    conflict_hint_lbl.add_css_class("nd-badge");
    conflict_hint_lbl.set_halign(gtk4::Align::Start);
    conflict_hint_lbl.set_wrap(true);
    conflict_hint_lbl.set_visible(false);
    custom_panel.append(&conflict_hint_lbl);

    let default_custom_hint = tr(
        loc,
        "写入 custom-binds.kdl 前将自动执行 Niri 配置语法校验，不会影响既有内置快捷键。",
        "Validated against Niri config syntax before saving to custom-binds.kdl; built-in shortcuts stay intact.",
    );
    let custom_status_lbl = gtk4::Label::new(Some(default_custom_hint));
    custom_status_lbl.add_css_class("nd-caption");
    custom_status_lbl.set_halign(gtk4::Align::Start);
    custom_status_lbl.set_wrap(true);
    custom_panel.append(&custom_status_lbl);

    let custom_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    custom_list_box.set_hexpand(true);
    custom_panel.append(&custom_list_box);

    custom_expander.set_child(Some(&custom_panel));

    CustomKeybindForm {
        expander: custom_expander,
        chord_entry: custom_chord_entry,
        cmd_entry: custom_cmd_entry,
        title_entry: custom_title_entry,
        lock_switch: custom_lock_switch,
        btn_save: btn_save_custom,
        conflict_hint_lbl,
        status_lbl: custom_status_lbl,
        custom_list_box,
    }
}

/// Build the live built-in conflict hint callback using weak widget refs only.
pub(super) fn build_update_conflict_hint_fn(
    widgets: WeakKeybindFormWidgets,
    all_binds_state: Rc<RefCell<Vec<NiriKeybind>>>,
    custom_binds_state: Rc<RefCell<Vec<CustomKeybindEntry>>>,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    Rc::new(move || {
        let Some(ce) = widgets.chord_entry.upgrade() else {
            return;
        };
        let binds = all_binds_state.borrow();
        let customs = custom_binds_state.borrow();
        let hint = format_chord_conflict_hint(&binds, &customs, &ce.text(), loc);
        widgets.apply_conflict_hint(hint);
    })
}
