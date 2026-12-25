//! Card `"niri-window-rules"` visual composer builder, `RulesComposerUi` bundle,
//! starter template wiring, and top-level `build_window_rules_cards` entry point.
//!
//! Decomposed into cohesive submodules:
//! - `weak_handles`: `WeakComposerWidgets`, non-finite ratio guard, and display text sanitizer.
//! - `form_rows`: Row 0-2 GTK widget builders (templates, matchers, switches).
//! - `sliders_actions`: Row 3-4 GTK widget builders (opacity/width sliders, action bar).
//! - `wiring`: Cycle-free weak signal wiring for reset, cancel, live regex, and templates.
//! - `tests`: Display sanitization and non-finite ratio clamping unit tests.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::CustomWindowRule;

use super::rules_list::wire_rules_list_builder;
use super::save_and_live::{build_live_windows_card, wire_rules_load_and_save};
use crate::domains::{DomainCoordinator, build_disclosure, build_section_card};
use crate::runtime::StudioRuntime;

mod form_rows;
mod sliders_actions;
mod weak_handles;
mod wiring;

#[cfg(test)]
mod tests;

use form_rows::{build_matchers_row, build_switches_row, build_templates_row};
use sliders_actions::{build_action_row, build_sliders_row};
use weak_handles::WeakComposerWidgets;
use wiring::{
    LiveValidationCtx, build_and_wire_live_validation, build_reset_form_fn, wire_cancel_button,
    wire_template_buttons,
};

pub(super) type RebuildFn = Rc<dyn Fn()>;

#[derive(Clone)]
pub(super) struct RulesComposerUi {
    pub(super) card: gtk4::Box,
    pub(super) builder_disc: gtk4::Box,
    pub(super) count_badge: gtk4::Label,
    pub(super) rules_list_box: gtk4::Box,
    pub(super) name_entry: gtk4::Entry,
    pub(super) app_id_entry: gtk4::Entry,
    pub(super) title_entry: gtk4::Entry,
    pub(super) workspace_entry: gtk4::Entry,
    pub(super) floating_sw: gtk4::Switch,
    pub(super) maximized_sw: gtk4::Switch,
    pub(super) fullscreen_sw: gtk4::Switch,
    pub(super) privacy_sw: gtk4::Switch,
    pub(super) opacity_sw: gtk4::Switch,
    pub(super) width_sw: gtk4::Switch,
    pub(super) opacity_scale: gtk4::Scale,
    pub(super) opacity_ro: gtk4::Label,
    pub(super) width_scale: gtk4::Scale,
    pub(super) width_ro: gtk4::Label,
    pub(super) status_lbl: gtk4::Label,
    pub(super) btn_save_rule: gtk4::Button,
    pub(super) btn_cancel_edit: gtk4::Button,
    pub(super) rules_state: Rc<RefCell<Vec<CustomWindowRule>>>,
    pub(super) rules_loading: Rc<Cell<bool>>,
    pub(super) editing_rule_id: Rc<RefCell<Option<String>>>,
    pub(super) save_busy: Rc<Cell<bool>>,
    pub(super) niri_dir: std::path::PathBuf,
    pub(super) rebuild_slot: Rc<RefCell<Option<RebuildFn>>>,
    pub(super) rebuild_slot_weak: std::rc::Weak<RefCell<Option<RebuildFn>>>,
    pub(super) reset_form_fn: Rc<dyn Fn()>,
    pub(super) validate_live: Rc<dyn Fn()>,
    pub(super) ro_tip: &'static str,
}

/// Build Cards `"niri-window-rules"` and `"niri-live-windows"` for Sub-Tab 3 (`"window-rules"`).
pub(in crate::domains::notifications_keybinds) fn build_window_rules_cards(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, gtk4::Box) {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, hdr, body) = build_section_card(
        tr(loc, "Niri 应用窗口规则可视化构建", "Visual Niri Custom Window Rules"),
        Some(tr(
            loc,
            "按应用标识与标题正则定制悬浮、最大化、全屏、透明度、列宽比例、目标工作区与防录屏隐私屏蔽，写入 custom-window-rules.kdl 前自动校验语法。",
            "Customize per-app floating, maximized, fullscreen, opacity, column width, workspace placement, and screencast privacy block-out in custom-window-rules.kdl with niri validate gating.",
        )),
    );

    let file_badge = gtk4::Label::new(Some("custom-window-rules.kdl"));
    file_badge.add_css_class("nd-badge");
    hdr.append(&file_badge);

    let niri_root_cfg = runtime.niri_root_config.clone();
    let niri_dir = niri_root_cfg
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    // Loaded asynchronously off the GTK main thread.
    let rules_state: Rc<RefCell<Vec<CustomWindowRule>>> = Rc::new(RefCell::new(Vec::new()));
    let rules_loading = Rc::new(Cell::new(true));
    let editing_rule_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let save_busy = Rc::new(Cell::new(false));

    let count_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading…")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-badge-accent");
    count_badge.add_css_class("nd-tabular");
    hdr.append(&count_badge);

    // Expanded by default so templates, matchers, and sliders are immediately actionable without
    // leaving empty space on tabs with only a few custom rules.
    let builder_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    builder_box.add_css_class("nd-inset");
    let builder_disc = build_disclosure(
        tr(
            loc,
            "新建或编辑应用窗口规则（含 4 套常用模板）",
            "Create or Edit Application Window Rule (4 Starter Templates)",
        ),
        None,
        true,
        &builder_box,
    );

    let ro = runtime.read_only_mode;
    let (templates_row, template_buttons) = build_templates_row(ro, ro_tip, loc);
    let matchers = build_matchers_row(ro, ro_tip, loc);
    let switches = build_switches_row(ro, ro_tip, loc);
    let sliders = build_sliders_row(ro, ro_tip, loc);
    let actions = build_action_row(ro, ro_tip, loc);

    builder_box.append(&templates_row);
    builder_box.append(&matchers.row);
    builder_box.append(&switches.row);
    builder_box.append(&sliders.row);
    builder_box.append(&actions.row);
    body.append(&builder_disc);

    // Rules List
    let rules_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    rules_list_box.set_hexpand(true);
    body.append(&rules_list_box);

    let weak_widgets = WeakComposerWidgets {
        name_entry: matchers.name_entry.downgrade(),
        app_id_entry: matchers.app_id_entry.downgrade(),
        title_entry: matchers.title_entry.downgrade(),
        workspace_entry: matchers.workspace_entry.downgrade(),
        floating_sw: switches.floating_sw.downgrade(),
        maximized_sw: switches.maximized_sw.downgrade(),
        fullscreen_sw: switches.fullscreen_sw.downgrade(),
        privacy_sw: switches.privacy_sw.downgrade(),
        opacity_sw: sliders.opacity_sw.downgrade(),
        opacity_scale: sliders.opacity_scale.downgrade(),
        opacity_ro: sliders.opacity_ro.downgrade(),
        width_sw: sliders.width_sw.downgrade(),
        width_scale: sliders.width_scale.downgrade(),
        width_ro: sliders.width_ro.downgrade(),
        status_lbl: actions.status_lbl.downgrade(),
        btn_save_rule: actions.btn_save_rule.downgrade(),
        btn_cancel_edit: actions.btn_cancel_edit.downgrade(),
    };

    let reset_form_fn = build_reset_form_fn(&weak_widgets, &editing_rule_id, loc);
    wire_cancel_button(
        &actions.btn_cancel_edit,
        &actions.status_lbl,
        &reset_form_fn,
        actions.default_hint,
    );
    let validate_live = build_and_wire_live_validation(
        &weak_widgets,
        &matchers.app_id_entry,
        &matchers.title_entry,
        LiveValidationCtx {
            save_busy: &save_busy,
            rules_loading: &rules_loading,
            read_only: ro,
            default_hint: actions.default_hint,
            loc,
        },
    );
    wire_template_buttons(
        template_buttons,
        &weak_widgets,
        &editing_rule_id,
        &validate_live,
        &save_busy,
        ro,
        loc,
    );

    let rebuild_slot: Rc<RefCell<Option<RebuildFn>>> = Rc::new(RefCell::new(None));
    let rebuild_slot_weak = Rc::downgrade(&rebuild_slot);

    let ui = RulesComposerUi {
        card,
        builder_disc,
        count_badge,
        rules_list_box,
        name_entry: matchers.name_entry,
        app_id_entry: matchers.app_id_entry,
        title_entry: matchers.title_entry,
        workspace_entry: matchers.workspace_entry,
        floating_sw: switches.floating_sw,
        maximized_sw: switches.maximized_sw,
        fullscreen_sw: switches.fullscreen_sw,
        privacy_sw: switches.privacy_sw,
        opacity_sw: sliders.opacity_sw,
        width_sw: sliders.width_sw,
        opacity_scale: sliders.opacity_scale,
        opacity_ro: sliders.opacity_ro,
        width_scale: sliders.width_scale,
        width_ro: sliders.width_ro,
        status_lbl: actions.status_lbl,
        btn_save_rule: actions.btn_save_rule,
        btn_cancel_edit: actions.btn_cancel_edit,
        rules_state,
        rules_loading,
        editing_rule_id,
        save_busy,
        niri_dir,
        rebuild_slot,
        rebuild_slot_weak,
        reset_form_fn,
        validate_live,
        ro_tip,
    };

    wire_rules_list_builder(&ui, runtime, coord, loc);
    wire_rules_load_and_save(&ui, runtime, coord, loc);
    let live_windows_card = build_live_windows_card(&ui, runtime, coord, loc);
    (ui.card, live_windows_card)
}
