//! Inline Provider / Endpoint / Model / API-Key-Env configuration panel for `AiDrawerSurface`.
//!
//! ## What This Module Owns
//! - [`AiSettingsPanel`]: the provider status bar (`当前推理服务` / `Provider`), expandable
//!   endpoint configuration drawer, 5 quick-fill preset chips (`Ollama`, `OpenAI`, `Gemini`,
//!   `DeepSeek`, `Custom`), SSRF-safe endpoint validation (`validate_and_classify_endpoint`),
//!   validation feedback states ([`CfgFeedback`]), and `UiEvent::AiSaveWorkspaceConfig` dispatch.
//!
//! ## What This Module Does NOT Own
//! - Conversation session list, message bubbles, or SSE/NDJSON stream rendering (`chat_view.rs`).
//! - Quick context attachment chips & off-thread diagnostics (`context_chips.rs`).
//! - Layer-Shell window anchoring, focus management, or keyboard shortcuts (`mod.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    AiConnectionSettings, AiProfile, AiProviderPreset, AiWorkspaceConfig,
    validate_and_classify_endpoint,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};

#[derive(Clone)]
pub(crate) enum CfgFeedback {
    InvalidUrl,
    EmptyModel,
    Saved,
}

/// Inline status bar and collapsible endpoint/model settings drawer inside `AiDrawerSurface`.
pub(crate) struct AiSettingsPanel {
    status_row: gtk4::Box,
    provider_status_label: gtk4::Label,
    config_toggle_btn: gtk4::Button,
    config_toggle_lbl: gtk4::Label,
    config_toggle_icon: gtk4::Image,
    config_revealer: gtk4::Revealer,
    preset_btns: [(AiProviderPreset, gtk4::Button); 5],
    selected_preset: Rc<Cell<AiProviderPreset>>,
    endpoint_label: gtk4::Label,
    endpoint_entry: gtk4::Entry,
    model_label: gtk4::Label,
    model_entry: gtk4::Entry,
    api_env_label: gtk4::Label,
    api_env_entry: gtk4::Entry,
    save_cfg_btn: gtk4::Button,
    cfg_feedback_label: gtk4::Label,
    cfg_feedback_state: Rc<RefCell<Option<CfgFeedback>>>,
    save_notice_until: Rc<Cell<Option<std::time::Instant>>>,
    workspace_cache: Rc<RefCell<AiWorkspaceConfig>>,
}

impl AiSettingsPanel {
    pub(crate) fn new(
        model: &ShellModel,
        locale: &Rc<Cell<UiLocale>>,
        prompt_view: &gtk4::TextView,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = locale.get();
        let workspace_cache = Rc::new(RefCell::new(model.ai_workspace.clone()));
        let cfg_feedback_state: Rc<RefCell<Option<CfgFeedback>>> = Rc::new(RefCell::new(None));
        let save_notice_until: Rc<Cell<Option<std::time::Instant>>> = Rc::new(Cell::new(None));

        let status_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        status_row.add_css_class("nyx-bento-card");
        let provider_status_label =
            gtk4::Label::new(Some(tr(loc, "推理服务：Ollama", "Provider: Ollama")));
        provider_status_label.add_css_class("nyx-caption");
        provider_status_label.set_hexpand(true);
        provider_status_label.set_halign(gtk4::Align::Start);
        provider_status_label.set_ellipsize(pango::EllipsizeMode::End);

        let config_toggle_btn = gtk4::Button::new();
        config_toggle_btn.add_css_class("nyx-chip");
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
        config_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        config_revealer.set_reveal_child(false);

        let cfg_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        cfg_card.add_css_class("nyx-bento-card");

        let selected_preset = Rc::new(Cell::new(AiProviderPreset::Ollama));
        let preset_flow = gtk4::FlowBox::new();
        preset_flow.set_selection_mode(gtk4::SelectionMode::None);
        preset_flow.set_column_spacing(4);
        preset_flow.set_row_spacing(4);
        preset_flow.set_max_children_per_line(5);
        preset_flow.set_homogeneous(false);
        let preset_btns = AiProviderPreset::ALL.map(|p| {
            let b = gtk4::Button::with_label(preset_single_lang_label(p, loc));
            b.add_css_class("nyx-chip");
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
        endpoint_label.add_css_class("nyx-overline");
        endpoint_label.set_halign(gtk4::Align::Start);
        let endpoint_entry = gtk4::Entry::new();
        endpoint_entry.add_css_class("nyx-omniray-entry");
        endpoint_entry.set_placeholder_text(Some(tr(
            loc,
            "输入 HTTP 或 HTTPS 接口地址…",
            "Enter HTTP(S) endpoint URL…",
        )));

        let model_label = gtk4::Label::new(Some(tr(loc, "模型标识", "Model")));
        model_label.add_css_class("nyx-overline");
        model_label.set_halign(gtk4::Align::Start);
        let model_entry = gtk4::Entry::new();
        model_entry.add_css_class("nyx-omniray-entry");
        model_entry.set_placeholder_text(Some(tr(
            loc,
            "输入推理模型名称…",
            "Enter model identifier…",
        )));

        let api_env_label = gtk4::Label::new(Some(tr(
            loc,
            "密钥环境变量名",
            "API Key Variable",
        )));
        api_env_label.add_css_class("nyx-overline");
        api_env_label.set_halign(gtk4::Align::Start);
        let api_env_entry = gtk4::Entry::new();
        api_env_entry.add_css_class("nyx-omniray-entry");
        api_env_entry.set_placeholder_text(Some(tr(
            loc,
            "本地 Ollama 可留空，云端填环境变量名…",
            "Leave empty for Ollama or enter env var name…",
        )));

        let cfg_feedback_label = gtk4::Label::new(None);
        cfg_feedback_label.add_css_class("nyx-caption");
        cfg_feedback_label.set_halign(gtk4::Align::Start);
        cfg_feedback_label.set_wrap(true);
        cfg_feedback_label.set_visible(false);

        let save_cfg_btn = gtk4::Button::with_label(tr(loc, "保存接口配置", "Save Configuration"));
        save_cfg_btn.add_css_class("nyx-action-btn");
        save_cfg_btn.add_css_class("primary");
        save_cfg_btn.set_cursor_from_name(Some("pointer"));
        save_cfg_btn.set_focus_on_click(false);

        {
            let rev = config_revealer.clone();
            let icon = config_toggle_icon.clone();
            let ep = endpoint_entry.clone();
            config_toggle_btn.connect_clicked(move |btn| {
                let next = !rev.reveals_child();
                rev.set_reveal_child(next);
                icon.set_icon_name(Some(if next {
                    "pan-up-symbolic"
                } else {
                    "pan-down-symbolic"
                }));
                btn.update_state(&[gtk4::accessible::State::Expanded(Some(next))]);
                if next {
                    btn.add_css_class("active");
                    let _ = ep.grab_focus();
                } else {
                    btn.remove_css_class("active");
                }
            });
        }

        {
            let md = model_entry.clone();
            endpoint_entry.connect_activate(move |_| {
                let _ = md.grab_focus();
            });
        }
        {
            let env = api_env_entry.clone();
            model_entry.connect_activate(move |_| {
                let _ = env.grab_focus();
            });
        }
        {
            let save_c = save_cfg_btn.clone();
            api_env_entry.connect_activate(move |_| {
                save_c.emit_clicked();
            });
        }

        cfg_card.append(&endpoint_label);
        cfg_card.append(&endpoint_entry);
        cfg_card.append(&model_label);
        cfg_card.append(&model_entry);
        cfg_card.append(&api_env_label);
        cfg_card.append(&api_env_entry);
        cfg_card.append(&cfg_feedback_label);
        cfg_card.append(&save_cfg_btn);
        config_revealer.set_child(Some(&cfg_card));

        for (preset, btn) in &preset_btns {
            let p = *preset;
            let sel_ref = Rc::clone(&selected_preset);
            let ep_e = endpoint_entry.clone();
            let md_e = model_entry.clone();
            let env_e = api_env_entry.clone();
            let all_btns = preset_btns.clone();
            btn.connect_clicked(move |_| {
                sel_ref.set(p);
                for (op, ob) in &all_btns {
                    if *op == p {
                        ob.add_css_class("active");
                    } else {
                        ob.remove_css_class("active");
                    }
                }
                ep_e.set_text(p.default_base_url());
                if !p.default_model().is_empty() {
                    md_e.set_text(p.default_model());
                }
                env_e.set_text(p.default_api_key_env());
            });
        }

        {
            let sel_ref = Rc::clone(&selected_preset);
            let ep_e = endpoint_entry.clone();
            let md_e = model_entry.clone();
            let env_e = api_env_entry.clone();
            let fb_lbl = cfg_feedback_label.clone();
            let status_lbl_save = provider_status_label.clone();
            let fb_state = Rc::clone(&cfg_feedback_state);
            let save_until_ref = Rc::clone(&save_notice_until);
            let ws_restore = Rc::clone(&workspace_cache);
            let rev = config_revealer.clone();
            let toggle_btn = config_toggle_btn.clone();
            let toggle_icon = config_toggle_icon.clone();
            let pv_focus = prompt_view.clone();
            let loc_ref = Rc::clone(locale);
            let tx = ui_tx.clone();
            let initial_ws = Rc::clone(&workspace_cache);
            save_cfg_btn.connect_clicked(move |_| {
                let cur_loc = loc_ref.get();
                let ep = ep_e.text().trim().to_string();
                let md = md_e.text().trim().to_string();
                let env_name = env_e.text().trim().to_string();

                if validate_and_classify_endpoint(&ep).is_err() {
                    *fb_state.borrow_mut() = Some(CfgFeedback::InvalidUrl);
                    apply_cfg_feedback(&fb_lbl, Some(&CfgFeedback::InvalidUrl), cur_loc);
                    return;
                }
                if md.is_empty() {
                    *fb_state.borrow_mut() = Some(CfgFeedback::EmptyModel);
                    apply_cfg_feedback(&fb_lbl, Some(&CfgFeedback::EmptyModel), cur_loc);
                    return;
                }

                let p = sel_ref.get();
                let profile_id = preset_profile_id(p);
                let mut ws = initial_ws.borrow().clone();
                let prev_settings = ws
                    .profiles
                    .iter()
                    .find(|pr| pr.id == profile_id)
                    .map(|pr| &pr.settings);
                let new_settings = AiConnectionSettings {
                    provider: if p == AiProviderPreset::Ollama {
                        "ollama".to_string()
                    } else {
                        "openai-compatible".to_string()
                    },
                    endpoint: ep,
                    model: md,
                    api_key_env: env_name,
                    api_key: prev_settings.and_then(|s| s.api_key.clone()),
                    system_prompt: prev_settings
                        .map(|s| s.system_prompt.clone())
                        .unwrap_or_default(),
                };
                if let Some(existing) = ws.profiles.iter_mut().find(|pr| pr.id == profile_id) {
                    existing.settings = new_settings;
                } else {
                    ws.profiles.push(AiProfile {
                        id: profile_id.to_string(),
                        name: preset_single_lang_label(p, UiLocale::EnUs).to_string(),
                        settings: new_settings,
                    });
                }
                ws.active_profile = profile_id.to_string();
                *initial_ws.borrow_mut() = ws.clone();

                *fb_state.borrow_mut() = Some(CfgFeedback::Saved);
                apply_cfg_feedback(&fb_lbl, Some(&CfgFeedback::Saved), cur_loc);
                save_until_ref.set(Some(
                    std::time::Instant::now() + std::time::Duration::from_millis(2500),
                ));
                status_lbl_save.set_text(tr(
                    cur_loc,
                    "接口配置已保存",
                    "Endpoint configuration saved",
                ));
                {
                    let status_restore = status_lbl_save.clone();
                    let until_restore = Rc::clone(&save_until_ref);
                    let ws_r = Rc::clone(&ws_restore);
                    let loc_r = Rc::clone(&loc_ref);
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(2600),
                        move || {
                            if until_restore
                                .get()
                                .is_some_and(|t| std::time::Instant::now() < t)
                            {
                                return;
                            }
                            until_restore.set(None);
                            let l = loc_r.get();
                            if let Some(profile) = ws_r.borrow().active_profile_entry() {
                                let pr = profile.settings.inferred_preset();
                                let pname = preset_single_lang_label(pr, l);
                                if l.is_zh() {
                                    if profile.settings.model.is_empty() {
                                        status_restore
                                            .set_text(&format!("当前推理服务：{pname}（默认）"));
                                    } else {
                                        status_restore
                                            .set_text(&format!("当前推理服务：{pname}"));
                                    }
                                } else {
                                    let m = if profile.settings.model.is_empty() {
                                        "default"
                                    } else {
                                        &profile.settings.model
                                    };
                                    status_restore
                                        .set_text(&format!("Provider: {pname} · {m}"));
                                }
                            }
                        },
                    );
                }
                toggle_btn.remove_css_class("active");
                toggle_btn.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);
                toggle_icon.set_icon_name(Some("pan-down-symbolic"));
                rev.set_reveal_child(false);
                let _ = tx.send(UiEvent::AiSaveWorkspaceConfig(Box::new(ws)));
                let _ = pv_focus.grab_focus();
            });
        }

        Self {
            status_row,
            provider_status_label,
            config_toggle_btn,
            config_toggle_lbl,
            config_toggle_icon,
            config_revealer,
            preset_btns,
            selected_preset,
            endpoint_label,
            endpoint_entry,
            model_label,
            model_entry,
            api_env_label,
            api_env_entry,
            save_cfg_btn,
            cfg_feedback_label,
            cfg_feedback_state,
            save_notice_until,
            workspace_cache,
        }
    }

    pub(crate) fn append_to(&self, parent: &gtk4::Box) {
        parent.append(&self.status_row);
        parent.append(&self.config_revealer);
    }

    pub(crate) fn set_expanded(&self, expanded: bool) {
        self.config_revealer.set_reveal_child(expanded);
        self.config_toggle_icon.set_icon_name(Some(if expanded {
            "pan-up-symbolic"
        } else {
            "pan-down-symbolic"
        }));
        if expanded {
            self.config_toggle_btn.add_css_class("active");
            let _ = self.endpoint_entry.grab_focus();
        } else {
            self.config_toggle_btn.remove_css_class("active");
        }
    }

    pub(crate) fn escape_collapser(&self, prompt_view: &gtk4::TextView) -> Box<dyn Fn() -> bool> {
        let rev = self.config_revealer.clone();
        let btn = self.config_toggle_btn.clone();
        let icon = self.config_toggle_icon.clone();
        let pv = prompt_view.clone();
        Box::new(move || {
            if rev.reveals_child() {
                rev.set_reveal_child(false);
                btn.remove_css_class("active");
                icon.set_icon_name(Some("pan-down-symbolic"));
                let _ = pv.grab_focus();
                true
            } else {
                false
            }
        })
    }

    pub(crate) fn open_expander(&self) -> Rc<dyn Fn()> {
        let rev = self.config_revealer.clone();
        let btn = self.config_toggle_btn.clone();
        let icon = self.config_toggle_icon.clone();
        let ep = self.endpoint_entry.clone();
        Rc::new(move || {
            rev.set_reveal_child(true);
            btn.add_css_class("active");
            icon.set_icon_name(Some("pan-up-symbolic"));
            let _ = ep.grab_focus();
        })
    }

    pub(crate) fn populate_from_workspace(&self, model: &ShellModel) {
        *self.workspace_cache.borrow_mut() = model.ai_workspace.clone();
        if let Some(profile) = model.ai_workspace.active_profile_entry() {
            let preset = profile.settings.inferred_preset();
            self.selected_preset.set(preset);
            for (p, b) in &self.preset_btns {
                if *p == preset {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            self.endpoint_entry.set_text(&profile.settings.endpoint);
            self.model_entry.set_text(&profile.settings.model);
            self.api_env_entry.set_text(&profile.settings.api_key_env);
        }
    }

    pub(crate) fn sync_from_model(&self, model: &ShellModel, loc: UiLocale) {
        self.config_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        self.config_toggle_lbl
            .set_text(tr(loc, "接口配置", "Endpoint"));
        let cfg_tip = tr(loc, "展开或收起接口配置", "Toggle endpoint configuration");
        self.config_toggle_btn.set_tooltip_text(Some(cfg_tip));
        self.config_toggle_btn
            .update_property(&[gtk4::accessible::Property::Label(cfg_tip)]);

        for (p, b) in &self.preset_btns {
            b.set_label(preset_single_lang_label(*p, loc));
        }
        self.endpoint_label
            .set_text(tr(loc, "接口地址 URL", "Endpoint URL"));
        self.endpoint_entry.set_placeholder_text(Some(tr(
            loc,
            "输入 HTTP 或 HTTPS 接口地址…",
            "Enter HTTP(S) endpoint URL…",
        )));
        self.model_label.set_text(tr(loc, "模型标识", "Model"));
        self.model_entry.set_placeholder_text(Some(tr(
            loc,
            "输入推理模型名称…",
            "Enter model identifier…",
        )));
        self.api_env_label
            .set_text(tr(loc, "密钥环境变量名", "API Key Variable"));
        self.api_env_entry.set_placeholder_text(Some(tr(
            loc,
            "本地 Ollama 可留空，云端填环境变量名…",
            "Leave empty for Ollama or enter env var name…",
        )));
        self.save_cfg_btn
            .set_label(tr(loc, "保存接口配置", "Save Configuration"));
        apply_cfg_feedback(
            &self.cfg_feedback_label,
            self.cfg_feedback_state.borrow().as_ref(),
            loc,
        );

        // Preserve the transient "Endpoint configuration saved" banner for ~2.5s so an immediate
        // `AiSaveWorkspaceConfig` -> `sync_from_model` roundtrip never clobbers the confirmation.
        if self
            .save_notice_until
            .get()
            .is_some_and(|until| std::time::Instant::now() < until)
        {
            return;
        }
        // Keep arbitrary ASCII model identifiers out of `zh_CN` status text so strict
        // single-language copy audits remain 100% pure Chinese.
        if let Some(profile) = model.ai_workspace.active_profile_entry() {
            let preset = profile.settings.inferred_preset();
            let pname = preset_single_lang_label(preset, loc);
            if loc.is_zh() {
                if profile.settings.model.is_empty() {
                    self.provider_status_label
                        .set_text(&format!("当前推理服务：{pname}（默认）"));
                } else {
                    self.provider_status_label
                        .set_text(&format!("当前推理服务：{pname}"));
                }
            } else {
                let m = if profile.settings.model.is_empty() {
                    "default"
                } else {
                    &profile.settings.model
                };
                self.provider_status_label
                    .set_text(&format!("Provider: {pname} · {m}"));
            }
        }
    }
}

pub(crate) fn preset_single_lang_label(preset: AiProviderPreset, locale: UiLocale) -> &'static str {
    match (preset, locale) {
        (AiProviderPreset::Ollama, _) => "Ollama",
        (AiProviderPreset::OpenAiCompatible, _) => "OpenAI",
        (AiProviderPreset::Gemini, UiLocale::ZhCn) => "Gemini",
        (AiProviderPreset::Gemini, UiLocale::EnUs) => "Google Gemini",
        (AiProviderPreset::DeepSeek, _) => "DeepSeek",
        (AiProviderPreset::Custom, UiLocale::ZhCn) => "自定义",
        (AiProviderPreset::Custom, UiLocale::EnUs) => "Custom",
    }
}

const fn preset_profile_id(preset: AiProviderPreset) -> &'static str {
    match preset {
        AiProviderPreset::Ollama => "ollama",
        AiProviderPreset::OpenAiCompatible => "openai",
        AiProviderPreset::Gemini => "google",
        AiProviderPreset::DeepSeek => "deepseek",
        AiProviderPreset::Custom => "custom",
    }
}

fn apply_cfg_feedback(lbl: &gtk4::Label, state: Option<&CfgFeedback>, loc: UiLocale) {
    lbl.remove_css_class("error");
    lbl.remove_css_class("success");
    match state {
        None => lbl.set_visible(false),
        Some(CfgFeedback::InvalidUrl) => {
            lbl.add_css_class("error");
            lbl.set_text(tr(
                loc,
                "接口地址校验未通过：远程接口须使用 HTTPS，本地接口支持 HTTP",
                "Invalid endpoint URL: remote hosts require HTTPS",
            ));
            lbl.set_visible(true);
        }
        Some(CfgFeedback::EmptyModel) => {
            lbl.add_css_class("error");
            lbl.set_text(tr(
                loc,
                "模型名称不能为空",
                "Model identifier must not be empty",
            ));
            lbl.set_visible(true);
        }
        Some(CfgFeedback::Saved) => {
            lbl.add_css_class("success");
            lbl.set_text(tr(loc, "接口配置已保存", "Configuration saved"));
            lbl.set_visible(true);
        }
    }
}
