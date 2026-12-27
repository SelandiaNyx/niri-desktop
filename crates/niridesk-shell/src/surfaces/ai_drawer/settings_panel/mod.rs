//! Inline Provider / Endpoint / Model / API-Key-Env configuration panel for `AiDrawerSurface`.
//!
//! ## What This Module Owns
//! - [`AiSettingsPanel`]: the provider status bar (`当前推理服务` / `Provider`), expandable
//!   endpoint configuration drawer, 5 quick-fill preset chips (`Ollama`, `OpenAI`, `Gemini`,
//!   `DeepSeek`, `Custom`), SSRF-safe endpoint validation (`validate_and_classify_endpoint`),
//!   validation feedback states ([`CfgFeedback`]), and `UiEvent::AiSaveWorkspaceConfig` dispatch.
//! - Coordinates cohesive submodules:
//!   - [`format_and_validate`]: pure validation, workspace patching, Bidi/control display
//!     sanitization, secret-token masking, and single-language label formatting
//!   - [`widgets_build`]: GTK widget tree construction and consistent reveal/ARIA helper
//!   - [`widgets_wire`]: cycle-free weak-ref signal wiring and deferred save-banner restore timer
//!
//! ## What This Module Does NOT Own
//! - Conversation session list, message bubbles, or SSE/NDJSON stream rendering (`chat_view/`).
//! - Quick context attachment chips & off-thread diagnostics (`context_chips/`).
//! - Layer-Shell window anchoring, focus management, or keyboard shortcuts (`mod.rs`).
//!
//! ## Safety & Cycle-Free Invariants
//! - **Zero strong GTK widget cycles**: Every signal closure, `escape_collapser`, `open_expander`,
//!   and deferred restore timer holds `glib::WeakRef` handles rather than strong widget clones.
//! - **Raw-vs-display separation**: Form `Entry` widgets and `AiSaveWorkspaceConfig` always hold
//!   verbatim trimmed values; only display labels pass through Bidi/control sanitization and
//!   secret redaction.

mod format_and_validate;
mod widgets_build;
mod widgets_wire;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AiProviderPreset, AiWorkspaceConfig};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};

pub(crate) use format_and_validate::preset_single_lang_label;
use format_and_validate::{apply_cfg_feedback, format_provider_status_text};
use widgets_build::{apply_expanded_state, build_panel_widgets};
use widgets_wire::{PanelWireCtx, wire_panel_signals};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CfgFeedback {
    InvalidUrl,
    EmptyModel,
    InvalidApiKeyEnv,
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
        let selected_preset = Rc::new(Cell::new(AiProviderPreset::Ollama));

        let ui = build_panel_widgets(loc, model.theme.reduced_motion);
        wire_panel_signals(PanelWireCtx {
            ui: &ui,
            selected_preset: &selected_preset,
            cfg_feedback_state: &cfg_feedback_state,
            save_notice_until: &save_notice_until,
            workspace_cache: &workspace_cache,
            prompt_view,
            locale,
            ui_tx,
        });

        Self {
            status_row: ui.status_row,
            provider_status_label: ui.provider_status_label,
            config_toggle_btn: ui.config_toggle_btn,
            config_toggle_lbl: ui.config_toggle_lbl,
            config_toggle_icon: ui.config_toggle_icon,
            config_revealer: ui.config_revealer,
            preset_btns: ui.preset_btns,
            selected_preset,
            endpoint_label: ui.endpoint_label,
            endpoint_entry: ui.endpoint_entry,
            model_label: ui.model_label,
            model_entry: ui.model_entry,
            api_env_label: ui.api_env_label,
            api_env_entry: ui.api_env_entry,
            save_cfg_btn: ui.save_cfg_btn,
            cfg_feedback_label: ui.cfg_feedback_label,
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
        apply_expanded_state(
            &self.config_revealer,
            &self.config_toggle_btn,
            &self.config_toggle_icon,
            expanded,
        );
        if expanded {
            let _ = self.endpoint_entry.grab_focus();
        }
    }

    pub(crate) fn escape_collapser(&self, prompt_view: &gtk4::TextView) -> Box<dyn Fn() -> bool> {
        // Weak handles break `Window -> EventControllerKey -> escape_collapser -> Drawer widgets`.
        let rev_weak = self.config_revealer.downgrade();
        let btn_weak = self.config_toggle_btn.downgrade();
        let icon_weak = self.config_toggle_icon.downgrade();
        let pv_weak = prompt_view.downgrade();
        Box::new(move || {
            let (Some(rev), Some(btn), Some(icon)) =
                (rev_weak.upgrade(), btn_weak.upgrade(), icon_weak.upgrade())
            else {
                return false;
            };
            if rev.reveals_child() {
                apply_expanded_state(&rev, &btn, &icon, false);
                if let Some(pv) = pv_weak.upgrade() {
                    let _ = pv.grab_focus();
                }
                true
            } else {
                false
            }
        })
    }

    pub(crate) fn open_expander(&self) -> Rc<dyn Fn()> {
        let rev_weak = self.config_revealer.downgrade();
        let btn_weak = self.config_toggle_btn.downgrade();
        let icon_weak = self.config_toggle_icon.downgrade();
        let ep_weak = self.endpoint_entry.downgrade();
        Rc::new(move || {
            if let (Some(rev), Some(btn), Some(icon)) =
                (rev_weak.upgrade(), btn_weak.upgrade(), icon_weak.upgrade())
            {
                apply_expanded_state(&rev, &btn, &icon, true);
            }
            if let Some(ep) = ep_weak.upgrade() {
                let _ = ep.grab_focus();
            }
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
            // Populate entries with raw config values so saving never corrupts or truncates them.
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
        if let Some(profile) = model.ai_workspace.active_profile_entry() {
            let text = format_provider_status_text(
                profile.settings.inferred_preset(),
                &profile.settings.model,
                profile.settings.api_key.as_deref(),
                loc,
            );
            self.provider_status_label.set_text(&text);
        }
    }
}
