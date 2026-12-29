//! Settings draft wiring. Keep all edits local until the worker acknowledges
//! publication. Weak handles break the component -> callback -> component cycle.
//! Typing an address clears any previous environment key name immediately.
//! A preset may restore only the fields of its own saved recipient.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AiProviderPreset, AiWorkspaceConfig};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{UiEvent, WorkspaceEdit};

use super::CfgFeedback;
use super::format_and_validate::{
    apply_cfg_feedback, build_updated_workspace, preset_profile_id,
    validate_settings_inputs,
};
use super::widgets_build::{PanelWidgets, apply_expanded_state};

#[derive(Clone)]
struct Submission {
    panel: glib::WeakRef<gtk4::Revealer>,
    label: glib::WeakRef<gtk4::Label>,
    feedback: Rc<RefCell<Option<CfgFeedback>>>,
    locale: Rc<Cell<UiLocale>>,
    tx: UnboundedSender<UiEvent>,
}

impl Submission {
    fn report(&self, feedback: Option<CfgFeedback>) {
        *self.feedback.borrow_mut() = feedback;
        if let Some(label) = self.label.upgrade() {
            apply_cfg_feedback(&label, feedback.as_ref(), self.locale.get());
        }
    }

    fn send(&self, change: WorkspaceEdit) {
        let Some(panel) = self.panel.upgrade().filter(|p| p.is_sensitive()) else { return; };
        panel.set_sensitive(false);
        self.report(Some(CfgFeedback::Pending));
        if self.tx.send(UiEvent::AiSaveWorkspaceConfig(change)).is_err() {
            panel.set_sensitive(true);
            self.report(Some(CfgFeedback::Failed));
        }
    }
}

pub(super) struct PanelWireCtx<'a> {
    pub(super) ui: &'a PanelWidgets,
    pub(super) selected_preset: &'a Rc<Cell<AiProviderPreset>>,
    pub(super) cfg_feedback_state: &'a Rc<RefCell<Option<CfgFeedback>>>,
    pub(super) selected_id: &'a Rc<RefCell<String>>,
    pub(super) workspace_cache: &'a Rc<RefCell<AiWorkspaceConfig>>,
    pub(super) locale: &'a Rc<Cell<UiLocale>>,
    pub(super) ui_tx: &'a UnboundedSender<UiEvent>,
}

pub(super) fn wire_panel_signals(ctx: PanelWireCtx<'_>) {
    let ui = ctx.ui;
    {
        let rev_weak = ui.config_revealer.downgrade();
        let icon_weak = ui.config_toggle_icon.downgrade();
        let ep_weak = ui.endpoint_entry.downgrade();
        ui.config_toggle_btn.connect_clicked(move |btn| {
            let (Some(rev), Some(icon)) = (rev_weak.upgrade(), icon_weak.upgrade()) else {
                return;
            };
            let next = !rev.reveals_child();
            apply_expanded_state(&rev, btn, &icon, next);
            if next && let Some(ep) = ep_weak.upgrade() {
                let _ = ep.grab_focus();
            }
        });
    }

    // Keyboard Enter traversal: endpoint -> model -> api_env -> save.
    {
        let md_weak = ui.model_entry.downgrade();
        ui.endpoint_entry.connect_activate(move |_| {
            if let Some(md) = md_weak.upgrade() {
                let _ = md.grab_focus();
            }
        });
    }
    {
        let env_weak = ui.api_env_entry.downgrade();
        ui.model_entry.connect_activate(move |_| {
            if let Some(env) = env_weak.upgrade() {
                let _ = env.grab_focus();
            }
        });
    }
    {
        let save_weak = ui.save_cfg_btn.downgrade();
        ui.api_env_entry.connect_activate(move |_| {
            if let Some(save_c) = save_weak.upgrade() {
                save_c.emit_clicked();
            }
        });
    }

    let submit = Submission {
        panel: ui.config_revealer.downgrade(),
        label: ui.cfg_feedback_label.downgrade(),
        feedback: Rc::clone(ctx.cfg_feedback_state),
        locale: Rc::clone(ctx.locale),
        tx: ctx.ui_tx.clone(),
    };
    for field in [&ui.api_env_entry, &ui.model_entry] {
        let draft = submit.clone();
        field.connect_changed(move |_| draft.report(None));
    }
    {
        let draft = submit.clone();
        let env = ui.api_env_entry.downgrade();
        ui.endpoint_entry.connect_changed(move |_| {
            if let Some(env) = env.upgrade() {
                env.set_text("");
            }
            draft.report(Some(CfgFeedback::Changed));
        });
    }
    let weak_presets: [(AiProviderPreset, glib::WeakRef<gtk4::Button>); 5] = ui
        .preset_btns
        .each_ref()
        .map(|(p, b)| (*p, b.downgrade()));
    for (preset, btn) in &ui.preset_btns {
        let p = *preset;
        let sel_ref = Rc::clone(ctx.selected_preset);
        let ep_weak = ui.endpoint_entry.downgrade();
        let md_weak = ui.model_entry.downgrade();
        let env_weak = ui.api_env_entry.downgrade();
        let all_btns = weak_presets.clone();
        let id = Rc::clone(ctx.selected_id);
        let cache = Rc::clone(ctx.workspace_cache);
        let draft = submit.clone();
        btn.connect_clicked(move |_| {
            sel_ref.set(p);
            for (op, ob_weak) in &all_btns {
                if let Some(ob) = ob_weak.upgrade() {
                    if *op == p {
                        ob.add_css_class("active");
                    } else {
                        ob.remove_css_class("active");
                    }
                }
            }
            let profile_id = preset_profile_id(p);
            *id.borrow_mut() = profile_id.to_owned();
            let cfg = cache.borrow();
            let saved = cfg.profiles.iter().find(|pr| pr.id == profile_id)
                .map(|pr| &pr.settings).filter(|s| p != AiProviderPreset::Custom || !s.model.is_empty());
            let fallback = |value: &'static str| if p == AiProviderPreset::Custom { "" } else { value };
            if let Some(entry) = ep_weak.upgrade() {
                entry.set_text(saved.map_or(fallback(p.default_base_url()), |s| &s.endpoint));
            }
            if let Some(entry) = md_weak.upgrade() {
                entry.set_text(saved.map_or(fallback(p.default_model()), |s| &s.model));
            }
            if let Some(entry) = env_weak.upgrade() {
                entry.set_text(saved.map_or(fallback(p.default_api_key_env()), |s| &s.api_key_env));
            }
            draft.report(None);
        });
    }

    let undo = submit.clone();
    ui.undo_btn.connect_clicked(move |_| undo.send(WorkspaceEdit::Undo));
    let reload = submit.clone();
    ui.reload_btn.connect_clicked(move |_| reload.send(WorkspaceEdit::Reload));
    let endpoint = ui.endpoint_entry.downgrade();
    let model = ui.model_entry.downgrade();
    let env = ui.api_env_entry.downgrade();
    let preset = Rc::clone(ctx.selected_preset);
    let id = Rc::clone(ctx.selected_id);
    let cache = Rc::clone(ctx.workspace_cache);
    ui.save_cfg_btn.connect_clicked(move |_| {
        let (Some(ep), Some(md), Some(key)) = (endpoint.upgrade(), model.upgrade(), env.upgrade()) else {
            return;
        };
        let validated = match validate_settings_inputs(&ep.text(), &md.text(), &key.text()) {
            Ok(v) => v,
            Err(err) => {
                submit.report(Some(err));
                return;
            }
        };
        let ws = build_updated_workspace(&cache.borrow(), preset.get(), &id.borrow(), validated);
        submit.send(WorkspaceEdit::Save(Box::new(ws)));
    });
}
