//! Convert controls into typed proposals. Never commit optimistic values to
//! the displayed baseline, launch Fcitx5, or read files on the GTK thread.
//! Segmented button callbacks update draft fields only on real clicks.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_sys::fcitx5_manager::{Fcitx5Edit as Edit, Fcitx5ProfileAction};

use super::handles::Fcitx5Ui;

pub(super) fn wire_tier2_actions(ui: &Fcitx5Ui) {
    {
        let changes = ui.changes.clone();
        let options = Rc::clone(&ui.add_im_candidates);
        let selected = ui.add_im_dd.downgrade();
        let state = Rc::clone(&ui.current_state);
        ui.add_im_btn.connect_clicked(move |_| {
            let Some(dropdown) = selected.upgrade() else {
                return;
            };
            let Some(id) = options.borrow().get(dropdown.selected() as usize).cloned() else {
                return;
            };
            let state = state.borrow();
            let Some(current) = state.as_ref() else {
                return;
            };
            let profile = &current.diagnostics.profile;
            if profile.configured_ims.contains(&id) {
                return;
            }
            changes.save(Edit::Method {
                group: profile.active_group.clone(),
                id,
                action: Fcitx5ProfileAction::Add,
            });
        });
    }

    {
        let changes = ui.changes.clone();
        let state = Rc::clone(&ui.core_state);
        let preedit = ui.preedit_sw.downgrade();
        let notice = ui.focus_info_sw.downgrade();
        let active = ui.active_default_sw.downgrade();
        ui.save_core_btn.connect_clicked(move |_| {
            let (Some(preedit), Some(notice), Some(active)) =
                (preedit.upgrade(), notice.upgrade(), active.upgrade())
            else {
                return;
            };
            let mut draft = state.borrow().clone();
            draft.preedit_enabled_by_default = preedit.is_active();
            draft.show_im_info_on_focus = notice.is_active();
            draft.active_by_default = active.is_active();
            changes.save(Edit::Core(draft));
        });
    }
    {
        let themes = Rc::clone(&ui.theme_options);
        let updating = Rc::clone(&ui.updating_ui);
        let dropdown = ui.theme_dd.downgrade();
        let ro = ui.ro;
        ui.follow_theme_sw.connect_active_notify(move |switch| {
            if updating.get() || ro {
                return;
            }
            if let Some(list) = dropdown.upgrade() {
                let choices = themes.borrow();
                let active = switch.is_active();
                list.set_sensitive(!active && !choices.is_empty());
                let selected = choices.get(list.selected() as usize).map(String::as_str);
                // Turning follow OFF must actually stop following even when
                // the only previously selected entry was NiriDesk itself.
                if !active
                    && selected == Some("niridesk")
                    && let Some(index) = choices.iter().position(|t| t == "default")
                {
                    list.set_selected(index as u32);
                }
            }
        });
    }

    {
        let changes = ui.changes.clone();
        let state = Rc::clone(&ui.ui_state);
        let themes = Rc::clone(&ui.theme_options);
        let dropdown = ui.theme_dd.downgrade();
        let follow = ui.follow_theme_sw.downgrade();
        let dpi = ui.per_dpi_sw.downgrade();
        let fractional = ui.frac_scale_sw.downgrade();
        let text = ui.tray_text_sw.downgrade();
        let size = ui.page_size_spin.downgrade();
        ui.save_ui_btn.connect_clicked(move |_| {
            let (Some(dropdown), Some(follow), Some(dpi), Some(fractional), Some(text), Some(size)) =
                (dropdown.upgrade(), follow.upgrade(), dpi.upgrade(), fractional.upgrade(),
                    text.upgrade(), size.upgrade())
            else {
                return;
            };
            let mut draft = state.borrow().clone();
            let options = themes.borrow();
            let selected = if follow.is_active() {
                Some("niridesk")
            } else {
                options.get(dropdown.selected() as usize).map(String::as_str)
            };
            // Dropdown entries are trimmed for display. Saving another
            // switch must not rewrite the original quoted theme value.
            if let Some(id) = selected
                && id != draft.theme.trim()
            {
                draft.theme = id.to_owned();
            }
            drop(options);
            draft.per_screen_dpi = dpi.is_active();
            draft.enable_fractional_scale = fractional.is_active();
            draft.prefer_text_icon = text.is_active();
            let page_size = size.is_sensitive().then(|| size.value_as_int().clamp(1, 10) as u8);
            changes.save(Edit::Panel { ui: draft, page_size });
        });
    }

    {
        let choices = ui.cloud_backend_seg.downgrade();
        let updating = Rc::clone(&ui.updating_ui);
        ui.cloud_sw.connect_active_notify(move |switch| {
            if !updating.get() {
                choices.set_sensitive(switch.is_active() && switch.is_sensitive());
            }
        });
        let changes = ui.changes.clone();
        let state = Rc::clone(&ui.pinyin_state);
        let cloud = ui.cloud_sw.downgrade();
        let fuzzy = ui.fuzzy_sw.downgrade();
        let predict = ui.predict_sw.downgrade();
        let symbols = ui.emoji_sw.downgrade();
        ui.save_pinyin_btn.connect_clicked(move |_| {
            let (Some(cloud), Some(fuzzy), Some(predict), Some(symbols)) = (
                cloud.upgrade(),
                fuzzy.upgrade(),
                predict.upgrade(),
                symbols.upgrade(),
            ) else {
                return;
            };
            let mut draft = state.borrow().clone();
            draft.cloud_pinyin_enabled = cloud.is_active();
            draft.fuzzy_pinyin = fuzzy.is_active();
            draft.prediction_enabled = predict.is_active();
            draft.emoji_enabled = symbols.is_active();
            changes.save(Edit::Pinyin(draft));
        });
    }

    let changes = ui.changes.clone();
    let updating = Rc::clone(&ui.updating_ui);
    let state = Rc::clone(&ui.current_state);
    ui.electron_sw.connect_state_set(move |switch, enabled| {
        if updating.get() {
            return glib::Propagation::Proceed;
        }
        let previous = state
            .borrow()
            .as_ref()
            .is_some_and(|s| s.electron_ime_flags_enabled);
        if previous != enabled {
            updating.set(true);
            switch.set_active(previous);
            updating.set(false);
            changes.save(Edit::Electron(enabled));
        }
        glib::Propagation::Stop
    });
}
