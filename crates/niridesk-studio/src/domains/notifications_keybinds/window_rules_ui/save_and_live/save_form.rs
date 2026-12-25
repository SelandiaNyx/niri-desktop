//! Weak GTK form handle bundle and candidate window-rule builder/validator for
//! `window_rules_ui::save_and_live::save_handler`.
//!
//! - **Lifecycle invariant**: [`WeakSaveFormHandles`] holds only `glib::WeakRef` handles so
//!   submit closures and async callbacks never retain strong widget references.
//! - **Safety boundary**: Raw regex inputs are validated untouched against
//!   `validate_window_rule_regex` and `validate_custom_window_rule` before any disk write.

use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, validate_custom_window_rule,
    validate_window_rule_regex,
};

use super::super::composer_ui::RulesComposerUi;
use super::super::templates_helpers::{resolve_window_rule_name, round_rule_ratio};
use crate::domains::DomainCoordinator;

/// Weak GTK handles to every composer form widget inspected during Add/Save submission.
#[derive(Clone)]
pub(super) struct WeakSaveFormHandles {
    name_entry: glib::WeakRef<gtk4::Entry>,
    app_id_entry: glib::WeakRef<gtk4::Entry>,
    title_entry: glib::WeakRef<gtk4::Entry>,
    workspace_entry: glib::WeakRef<gtk4::Entry>,
    floating_sw: glib::WeakRef<gtk4::Switch>,
    maximized_sw: glib::WeakRef<gtk4::Switch>,
    fullscreen_sw: glib::WeakRef<gtk4::Switch>,
    privacy_sw: glib::WeakRef<gtk4::Switch>,
    opacity_sw: glib::WeakRef<gtk4::Switch>,
    width_sw: glib::WeakRef<gtk4::Switch>,
    opacity_scale: glib::WeakRef<gtk4::Scale>,
    width_scale: glib::WeakRef<gtk4::Scale>,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
}

/// Upgraded strong handles valid for the duration of a single synchronous click callback.
pub(super) struct LiveSaveFormWidgets {
    name_entry: gtk4::Entry,
    app_id_entry: gtk4::Entry,
    title_entry: gtk4::Entry,
    workspace_entry: gtk4::Entry,
    floating_sw: gtk4::Switch,
    maximized_sw: gtk4::Switch,
    fullscreen_sw: gtk4::Switch,
    privacy_sw: gtk4::Switch,
    opacity_sw: gtk4::Switch,
    width_sw: gtk4::Switch,
    opacity_scale: gtk4::Scale,
    width_scale: gtk4::Scale,
    pub(super) status_lbl: gtk4::Label,
}

impl WeakSaveFormHandles {
    pub(super) fn from_composer_ui(ui: &RulesComposerUi) -> Self {
        Self {
            name_entry: ui.name_entry.downgrade(),
            app_id_entry: ui.app_id_entry.downgrade(),
            title_entry: ui.title_entry.downgrade(),
            workspace_entry: ui.workspace_entry.downgrade(),
            floating_sw: ui.floating_sw.downgrade(),
            maximized_sw: ui.maximized_sw.downgrade(),
            fullscreen_sw: ui.fullscreen_sw.downgrade(),
            privacy_sw: ui.privacy_sw.downgrade(),
            opacity_sw: ui.opacity_sw.downgrade(),
            width_sw: ui.width_sw.downgrade(),
            opacity_scale: ui.opacity_scale.downgrade(),
            width_scale: ui.width_scale.downgrade(),
            status_lbl: ui.status_lbl.downgrade(),
        }
    }

    pub(super) fn upgrade(&self) -> Option<LiveSaveFormWidgets> {
        Some(LiveSaveFormWidgets {
            name_entry: self.name_entry.upgrade()?,
            app_id_entry: self.app_id_entry.upgrade()?,
            title_entry: self.title_entry.upgrade()?,
            workspace_entry: self.workspace_entry.upgrade()?,
            floating_sw: self.floating_sw.upgrade()?,
            maximized_sw: self.maximized_sw.upgrade()?,
            fullscreen_sw: self.fullscreen_sw.upgrade()?,
            privacy_sw: self.privacy_sw.upgrade()?,
            opacity_sw: self.opacity_sw.upgrade()?,
            width_sw: self.width_sw.upgrade()?,
            opacity_scale: self.opacity_scale.upgrade()?,
            width_scale: self.width_scale.upgrade()?,
            status_lbl: self.status_lbl.upgrade()?,
        })
    }
}

fn report_validation_error(
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    field: Option<&gtk4::Entry>,
    msg: &str,
) {
    if let Some(entry) = field {
        entry.add_css_class("error");
    }
    status_lbl.add_css_class("error");
    status_lbl.set_text(msg);
    coord.toast(msg);
}

/// Read the composer form widgets, validate regexes & rule bounds, and return a normalized rule.
pub(super) fn build_validated_candidate(
    form: &LiveSaveFormWidgets,
    existing_rules: &[CustomWindowRule],
    editing_existing_id: Option<&str>,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Option<CustomWindowRule> {
    form.app_id_entry.remove_css_class("error");
    form.title_entry.remove_css_class("error");

    let app_pat = form.app_id_entry.text().trim().to_string();
    if app_pat.is_empty() || validate_window_rule_regex(&app_pat).is_err() {
        report_validation_error(
            &form.status_lbl,
            coord,
            Some(&form.app_id_entry),
            tr(
                loc,
                "请填写有效的应用标识正则表达式。",
                "Please enter a valid application ID regex.",
            ),
        );
        return None;
    }

    let title_pat_raw = form.title_entry.text().trim().to_string();
    if !title_pat_raw.is_empty() && validate_window_rule_regex(&title_pat_raw).is_err() {
        report_validation_error(
            &form.status_lbl,
            coord,
            Some(&form.title_entry),
            tr(
                loc,
                "窗口标题正则表达式语法无效。",
                "Window title regular expression is invalid.",
            ),
        );
        return None;
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let id = editing_existing_id
        .map(str::to_string)
        .unwrap_or_else(|| format!("winrule-{ts}"));
    let (existing_enabled, existing_name) = editing_existing_id
        .and_then(|eid| existing_rules.iter().find(|r| r.id == eid))
        .map_or((true, None), |r| (r.enabled, Some(r.name.as_str())));

    let raw_name = form.name_entry.text();
    let rule_name = resolve_window_rule_name(
        &raw_name,
        existing_name,
        &app_pat,
        existing_rules.len() + 1,
        loc,
    );

    let opacity = form.opacity_sw.is_active().then(|| {
        round_rule_ratio(
            form.opacity_scale.value(),
            MIN_WINDOW_RULE_OPACITY,
            MAX_WINDOW_RULE_OPACITY,
        )
    });
    let width_prop = form.width_sw.is_active().then(|| {
        round_rule_ratio(
            form.width_scale.value(),
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
        )
    });
    let ws_raw = form.workspace_entry.text().trim().to_string();

    let candidate = CustomWindowRule {
        id,
        name: rule_name,
        app_id_regex: app_pat,
        title_regex: (!title_pat_raw.is_empty()).then_some(title_pat_raw),
        open_floating: form.floating_sw.is_active(),
        open_maximized: form.maximized_sw.is_active(),
        open_fullscreen: form.fullscreen_sw.is_active(),
        opacity,
        block_out_from_screencast: form.privacy_sw.is_active(),
        default_column_width_proportion: width_prop,
        open_on_workspace: (!ws_raw.is_empty()).then_some(ws_raw),
        enabled: existing_enabled,
    };

    match validate_custom_window_rule(&candidate) {
        Ok(v) => Some(v),
        Err(_) => {
            report_validation_error(
                &form.status_lbl,
                coord,
                None,
                tr(
                    loc,
                    "窗口规则参数校验失败，请检查工作区名称或输入是否包含非法换行。",
                    "Window rule validation failed; check workspace name or remove control characters.",
                ),
            );
            None
        }
    }
}
