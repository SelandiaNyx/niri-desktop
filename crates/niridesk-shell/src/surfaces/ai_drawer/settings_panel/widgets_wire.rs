//! Cycle-free GTK signal wiring and transient save-notice timer for `settings_panel`.
//!
//! ## What This Module Owns
//! - Wiring the expander toggle, `Enter` focus traversal (`endpoint -> model -> api_env -> save`),
//!   5 preset quick-fill chips, and save button validation/dispatch ([`wire_panel_signals`]).
//! - Scheduling the 2.6s deferred provider status restoration timer ([`schedule_status_restore`]).
//!
//! ## Cycle-Safety Boundary
//! - Every closure captures only `glib::WeakRef` widget handles so neither preset buttons, entry
//!   fields, save handlers, nor delayed GLib timers can retain strong GTK reference cycles.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AiProviderPreset, AiWorkspaceConfig};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

use super::CfgFeedback;
use super::format_and_validate::{
    apply_cfg_feedback, build_updated_workspace, format_provider_status_text,
    validate_settings_inputs,
};
use super::widgets_build::{PanelWidgets, apply_expanded_state};

/// Weak widget handles captured by the save handler to prevent strong GTK reference cycles.
#[derive(Clone)]
struct WeakSaveWidgets {
    endpoint_entry: glib::WeakRef<gtk4::Entry>,
    model_entry: glib::WeakRef<gtk4::Entry>,
    api_env_entry: glib::WeakRef<gtk4::Entry>,
    feedback_label: glib::WeakRef<gtk4::Label>,
    status_label: glib::WeakRef<gtk4::Label>,
    revealer: glib::WeakRef<gtk4::Revealer>,
    toggle_btn: glib::WeakRef<gtk4::Button>,
    toggle_icon: glib::WeakRef<gtk4::Image>,
    prompt_view: glib::WeakRef<gtk4::TextView>,
}

pub(super) struct PanelWireCtx<'a> {
    pub(super) ui: &'a PanelWidgets,
    pub(super) selected_preset: &'a Rc<Cell<AiProviderPreset>>,
    pub(super) cfg_feedback_state: &'a Rc<RefCell<Option<CfgFeedback>>>,
    pub(super) save_notice_until: &'a Rc<Cell<Option<Instant>>>,
    pub(super) workspace_cache: &'a Rc<RefCell<AiWorkspaceConfig>>,
    pub(super) prompt_view: &'a gtk4::TextView,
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
            if let Some(ep_e) = ep_weak.upgrade() {
                ep_e.set_text(p.default_base_url());
            }
            if !p.default_model().is_empty()
                && let Some(md_e) = md_weak.upgrade()
            {
                md_e.set_text(p.default_model());
            }
            if let Some(env_e) = env_weak.upgrade() {
                env_e.set_text(p.default_api_key_env());
            }
        });
    }

    let weak = WeakSaveWidgets {
        endpoint_entry: ui.endpoint_entry.downgrade(),
        model_entry: ui.model_entry.downgrade(),
        api_env_entry: ui.api_env_entry.downgrade(),
        feedback_label: ui.cfg_feedback_label.downgrade(),
        status_label: ui.provider_status_label.downgrade(),
        revealer: ui.config_revealer.downgrade(),
        toggle_btn: ui.config_toggle_btn.downgrade(),
        toggle_icon: ui.config_toggle_icon.downgrade(),
        prompt_view: ctx.prompt_view.downgrade(),
    };
    let status_restore_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let timer_destroy = Rc::clone(&status_restore_timer);
        ui.provider_status_label.connect_destroy(move |_| {
            let pending = timer_destroy.borrow_mut().take();
            if let Some(src) = pending {
                src.remove();
            }
        });
    }
    let sel_ref = Rc::clone(ctx.selected_preset);
    let fb_state = Rc::clone(ctx.cfg_feedback_state);
    let save_until_ref = Rc::clone(ctx.save_notice_until);
    let ws_cache = Rc::clone(ctx.workspace_cache);
    let loc_ref = Rc::clone(ctx.locale);
    let tx = ctx.ui_tx.clone();
    ui.save_cfg_btn.connect_clicked(move |_| {
        let (Some(ep_e), Some(md_e), Some(env_e), Some(fb_lbl)) = (
            weak.endpoint_entry.upgrade(),
            weak.model_entry.upgrade(),
            weak.api_env_entry.upgrade(),
            weak.feedback_label.upgrade(),
        ) else {
            return;
        };
        let cur_loc = loc_ref.get();
        let validated = match validate_settings_inputs(&ep_e.text(), &md_e.text(), &env_e.text()) {
            Ok(v) => v,
            Err(err_state) => {
                *fb_state.borrow_mut() = Some(err_state);
                apply_cfg_feedback(&fb_lbl, Some(&err_state), cur_loc);
                return;
            }
        };

        let ws = build_updated_workspace(&ws_cache.borrow(), sel_ref.get(), validated);
        *ws_cache.borrow_mut() = ws.clone();

        *fb_state.borrow_mut() = Some(CfgFeedback::Saved);
        apply_cfg_feedback(&fb_lbl, Some(&CfgFeedback::Saved), cur_loc);
        save_until_ref.set(Some(Instant::now() + Duration::from_millis(2500)));
        if let Some(status_lbl) = weak.status_label.upgrade() {
            status_lbl.set_text(tr(
                cur_loc,
                "接口配置已保存",
                "Endpoint configuration saved",
            ));
        }
        schedule_status_restore(
            &weak.status_label,
            &save_until_ref,
            &ws_cache,
            &loc_ref,
            &status_restore_timer,
        );
        if let (Some(rev), Some(toggle_btn), Some(toggle_icon)) = (
            weak.revealer.upgrade(),
            weak.toggle_btn.upgrade(),
            weak.toggle_icon.upgrade(),
        ) {
            apply_expanded_state(&rev, &toggle_btn, &toggle_icon, false);
        }
        let _ = tx.send(UiEvent::AiSaveWorkspaceConfig(Box::new(ws)));
        if let Some(pv_focus) = weak.prompt_view.upgrade() {
            let _ = pv_focus.grab_focus();
        }
    });
}

fn schedule_status_restore(
    status_weak: &glib::WeakRef<gtk4::Label>,
    save_notice_until: &Rc<Cell<Option<Instant>>>,
    ws_cache: &Rc<RefCell<AiWorkspaceConfig>>,
    locale: &Rc<Cell<UiLocale>>,
    restore_timer: &Rc<RefCell<Option<glib::SourceId>>>,
) {
    let prev = restore_timer.borrow_mut().take();
    if let Some(src) = prev {
        src.remove();
    }
    let status_restore = status_weak.clone();
    let until_restore = Rc::clone(save_notice_until);
    let ws_r = Rc::clone(ws_cache);
    let loc_r = Rc::clone(locale);
    let timer_cb = Rc::clone(restore_timer);
    let src = glib::timeout_add_local_once(Duration::from_millis(2600), move || {
        *timer_cb.borrow_mut() = None;
        if until_restore
            .get()
            .is_some_and(|t| Instant::now() < t)
        {
            return;
        }
        until_restore.set(None);
        let Some(status_lbl) = status_restore.upgrade() else {
            return;
        };
        let l = loc_r.get();
        if let Some(profile) = ws_r.borrow().active_profile_entry() {
            let text = format_provider_status_text(
                profile.settings.inferred_preset(),
                &profile.settings.model,
                profile.settings.api_key.as_deref(),
                l,
            );
            status_lbl.set_text(&text);
        }
    });
    *restore_timer.borrow_mut() = Some(src);
}
