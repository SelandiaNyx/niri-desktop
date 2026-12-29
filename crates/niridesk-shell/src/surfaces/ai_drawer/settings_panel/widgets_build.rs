//! GTK widget tree construction and reveal state helper for `settings_panel`.
//!
//! ## What This Module Owns
//! - [`PanelWidgets`]: constructed GTK widgets for the provider status strip, expandable
//!   `Revealer`, 5 preset chips, endpoint/model/env-var entries, feedback label, and save button.
//! - [`build_panel_widgets`]: lays out widgets with exact CSS classes, tooltips, and ARIA labels.
//! - [`apply_expanded_state`]: keeps `Revealer`, chevron icon, CSS `active` class, and ARIA
//!   `Expanded` state strictly synchronized across all expand/collapse paths.
//!
//! ## What This Module Does NOT Own
//! - Signal wiring or deferred timers (`widgets_wire.rs`).
//! - Validation rules, workspace patching, or text sanitization (`format_and_validate.rs`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::AiProviderPreset;

use super::format_and_validate::preset_single_lang_label;

pub(super) struct PanelWidgets {
    pub(super) status_row: gtk4::Box,
    pub(super) provider_status_label: gtk4::Label,
    pub(super) config_toggle_btn: gtk4::Button,
    pub(super) config_toggle_lbl: gtk4::Label,
    pub(super) config_toggle_icon: gtk4::Image,
    pub(super) config_revealer: gtk4::Revealer,
    pub(super) preset_btns: [(AiProviderPreset, gtk4::Button); 5],
    pub(super) endpoint_label: gtk4::Label,
    pub(super) endpoint_entry: gtk4::Entry,
    pub(super) model_label: gtk4::Label,
    pub(super) model_entry: gtk4::Entry,
    pub(super) api_env_label: gtk4::Label,
    pub(super) api_env_entry: gtk4::Entry,
    pub(super) save_cfg_btn: gtk4::Button,
    pub(super) undo_btn: gtk4::Button,
    pub(super) reload_btn: gtk4::Button,
    pub(super) cfg_feedback_label: gtk4::Label,
}

/// Apply revealer visibility, chevron direction, `active` class, and accessible expanded state.
pub(super) fn apply_expanded_state(
    revealer: &gtk4::Revealer,
    toggle_btn: &gtk4::Button,
    toggle_icon: &gtk4::Image,
    expanded: bool,
) {
    revealer.set_reveal_child(expanded);
    toggle_icon.set_icon_name(Some(if expanded {
        "pan-up-symbolic"
    } else {
        "pan-down-symbolic"
    }));
    toggle_btn.update_state(&[gtk4::accessible::State::Expanded(Some(expanded))]);
    if expanded {
        toggle_btn.add_css_class("active");
    } else {
        toggle_btn.remove_css_class("active");
    }
}

pub(super) fn build_panel_widgets(loc: UiLocale, reduced_motion: bool) -> PanelWidgets {
    let status_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    status_row.add_css_class("nd-ai-status-strip");
    let provider_status_label =
        gtk4::Label::new(Some(tr(loc, "推理服务：Ollama", "Provider: Ollama")));
    provider_status_label.add_css_class("nd-caption");
    provider_status_label.add_css_class("nd-user-content");
    provider_status_label.set_hexpand(true);
    provider_status_label.set_halign(gtk4::Align::Start);
    provider_status_label.set_ellipsize(pango::EllipsizeMode::End);

    let config_toggle_btn = gtk4::Button::new();
    config_toggle_btn.add_css_class("nd-chip");
    config_toggle_btn.set_cursor_from_name(Some("pointer"));
    config_toggle_btn.set_focus_on_click(false);
    let cfg_tip = tr(loc, "展开或收起接口配置", "Toggle endpoint configuration");
    config_toggle_btn.set_tooltip_text(Some(cfg_tip));
    config_toggle_btn.update_property(&[gtk4::accessible::Property::Label(cfg_tip)]);
    let cfg_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let config_toggle_lbl = gtk4::Label::new(Some(tr(loc, "接口配置", "Endpoint")));
    let config_toggle_icon = gtk4::Image::from_icon_name("pan-down-symbolic");
    config_toggle_icon.set_pixel_size(16);
    cfg_btn_box.append(&config_toggle_lbl);
    cfg_btn_box.append(&config_toggle_icon);
    config_toggle_btn.set_child(Some(&cfg_btn_box));

    status_row.append(&provider_status_label);
    status_row.append(&config_toggle_btn);

    let config_revealer = gtk4::Revealer::new();
    config_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
    config_revealer.set_transition_duration(if reduced_motion { 0 } else { 150 });
    config_revealer.set_reveal_child(false);

    let cfg_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    cfg_card.add_css_class("nd-bento-card");

    let preset_flow = gtk4::FlowBox::new();
    preset_flow.set_selection_mode(gtk4::SelectionMode::None);
    preset_flow.set_column_spacing(4);
    preset_flow.set_row_spacing(4);
    preset_flow.set_max_children_per_line(5);
    preset_flow.set_homogeneous(false);
    let preset_btns = AiProviderPreset::ALL.map(|p| {
        let b = gtk4::Button::with_label(preset_single_lang_label(p, loc));
        b.add_css_class("nd-chip");
        b.set_cursor_from_name(Some("pointer"));
        b.set_focus_on_click(false);
        preset_flow.insert(&b, -1);
        // Keep keyboard Tab traversal directly on the preset chip button rather than FlowBoxChild.
        if let Some(child) = b.parent() {
            child.set_focusable(false);
        }
        (p, b)
    });
    cfg_card.append(&preset_flow);

    let endpoint_label = gtk4::Label::new(Some(tr(loc, "接口地址 URL", "Endpoint URL")));
    endpoint_label.add_css_class("nd-overline");
    endpoint_label.set_halign(gtk4::Align::Start);
    let endpoint_entry = gtk4::Entry::new();
    endpoint_entry.add_css_class("nd-omniray-entry");
    endpoint_entry.set_placeholder_text(Some(tr(
        loc,
        "输入 HTTP 或 HTTPS 接口地址…",
        "Enter HTTP(S) endpoint URL…",
    )));

    let model_label = gtk4::Label::new(Some(tr(loc, "模型标识", "Model")));
    model_label.add_css_class("nd-overline");
    model_label.set_halign(gtk4::Align::Start);
    let model_entry = gtk4::Entry::new();
    model_entry.add_css_class("nd-omniray-entry");
    model_entry.set_placeholder_text(Some(tr(
        loc,
        "输入推理模型名称…",
        "Enter model identifier…",
    )));

    let api_env_label = gtk4::Label::new(Some(tr(loc, "密钥环境变量名", "API Key Variable")));
    api_env_label.add_css_class("nd-overline");
    api_env_label.set_halign(gtk4::Align::Start);
    let api_env_entry = gtk4::Entry::new();
    api_env_entry.add_css_class("nd-omniray-entry");
    api_env_entry.set_placeholder_text(Some(tr(
        loc,
        "本地 Ollama 可留空，云端填环境变量名…",
        "Leave empty for Ollama or enter env var name…",
    )));

    let cfg_feedback_label = gtk4::Label::new(None);
    cfg_feedback_label.add_css_class("nd-caption");
    cfg_feedback_label.set_halign(gtk4::Align::Start);
    cfg_feedback_label.set_wrap(true);
    cfg_feedback_label.set_visible(false);

    let save_cfg_btn = gtk4::Button::with_label(tr(loc, "保存接口配置", "Save Configuration"));
    save_cfg_btn.add_css_class("nd-action-btn");
    save_cfg_btn.add_css_class("primary");
    save_cfg_btn.set_cursor_from_name(Some("pointer"));
    save_cfg_btn.set_focus_on_click(false);

    for entry in [&endpoint_entry, &model_entry, &api_env_entry] {
        entry.add_css_class("nd-user-content");
    }
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let undo_btn = gtk4::Button::with_label(tr(loc, "撤销", "Undo"));
    let reload_btn = gtk4::Button::with_label(tr(loc, "重新读取", "Reload"));
    for button in [&reload_btn, &undo_btn] {
        button.add_css_class("nd-action-btn");
        button.set_cursor_from_name(Some("pointer"));
        actions.append(button);
    }
    save_cfg_btn.set_hexpand(true);
    actions.append(&save_cfg_btn);
    cfg_card.append(&endpoint_label);
    cfg_card.append(&endpoint_entry);
    cfg_card.append(&model_label);
    cfg_card.append(&model_entry);
    cfg_card.append(&api_env_label);
    cfg_card.append(&api_env_entry);
    cfg_card.append(&cfg_feedback_label);
    cfg_card.append(&actions);
    config_revealer.set_child(Some(&cfg_card));

    PanelWidgets {
        status_row,
        provider_status_label,
        config_toggle_btn,
        config_toggle_lbl,
        config_toggle_icon,
        config_revealer,
        preset_btns,
        endpoint_label,
        endpoint_entry,
        model_label,
        model_entry,
        api_env_label,
        api_env_entry,
        save_cfg_btn,
        undo_btn,
        reload_btn,
        cfg_feedback_label,
    }
}
