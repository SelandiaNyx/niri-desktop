//! Collapsible GTK4 `.nd-bento-card` capsule (`FocusTimerSection`) and `Drop` timer cleanup.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gtk4::prelude::*;
use niridesk_design::tr;
use tokio::sync::mpsc::UnboundedSender;

use super::rail_bus::notify_rail_badge_listeners;
use super::runtime::FocusTimerRuntime;
use super::state::{FocusPreset, FocusTimerState};
use crate::state::{ShellModel, UiEvent};

/// Compact collapsible Focus / Pomodoro & 20-20-20 Eye-Break capsule for Quick Deck.
pub(crate) struct FocusTimerSection {
    pub card: gtk4::Box,
    pub preset_cycle_btn: gtk4::Button,
    pub play_pause_btn: gtk4::Button,
    pub expand_btn: gtk4::Button,
    pub controls_revealer: gtk4::Revealer,
    pub preset_btns: [gtk4::Button; 3],
    pub skip_btn: gtk4::Button,
    pub reset_btn: gtk4::Button,
    rt: Rc<FocusTimerRuntime>,
}

impl FocusTimerSection {
    pub(crate) fn build(model: &ShellModel, ui_tx: &UnboundedSender<UiEvent>) -> Self {
        Self::build_with_state(model, Rc::new(RefCell::new(FocusTimerState::new())), ui_tx)
    }

    pub(in crate::surfaces::quick_deck) fn build_with_state(
        model: &ShellModel,
        state: Rc<RefCell<FocusTimerState>>,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nd-bento-card");

        // Header / Primary Compact Row
        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let icon = gtk4::Image::from_icon_name(FocusPreset::default().icon_name());
        icon.set_pixel_size(16);
        icon.set_valign(gtk4::Align::Center);

        let meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        meta_col.set_hexpand(true);
        meta_col.set_valign(gtk4::Align::Center);
        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title_lbl = gtk4::Label::new(Some(tr(loc, "专注计时", "Focus Timer")));
        title_lbl.add_css_class("nd-overline");
        title_lbl.set_halign(gtk4::Align::Start);
        let status_lbl = gtk4::Label::new(None);
        status_lbl.add_css_class("nd-caption");
        status_lbl.set_halign(gtk4::Align::Start);
        status_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_row.append(&title_lbl);
        title_row.append(&status_lbl);

        let preset_cycle_btn = gtk4::Button::new();
        preset_cycle_btn.add_css_class("nd-chip");
        preset_cycle_btn.set_halign(gtk4::Align::Start);
        preset_cycle_btn.set_cursor_from_name(Some("pointer"));
        let preset_cycle_lbl = gtk4::Label::new(None);
        preset_cycle_lbl.add_css_class("nd-caption");
        preset_cycle_lbl.set_ellipsize(pango::EllipsizeMode::End);
        preset_cycle_btn.set_child(Some(&preset_cycle_lbl));

        meta_col.append(&title_row);
        meta_col.append(&preset_cycle_btn);

        let countdown_lbl = gtk4::Label::new(Some("25:00"));
        countdown_lbl.add_css_class("nd-section-title");
        countdown_lbl.add_css_class("nd-tabular");
        countdown_lbl.set_valign(gtk4::Align::Center);

        let play_pause_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        play_pause_btn.add_css_class("nd-action-btn");
        play_pause_btn.set_valign(gtk4::Align::Center);
        play_pause_btn.set_cursor_from_name(Some("pointer"));

        let expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
        expand_btn.add_css_class("nd-icon-btn");
        expand_btn.set_valign(gtk4::Align::Center);
        expand_btn.set_cursor_from_name(Some("pointer"));
        expand_btn.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);

        top_row.append(&icon);
        top_row.append(&meta_col);
        top_row.append(&countdown_lbl);
        top_row.append(&play_pause_btn);
        top_row.append(&expand_btn);
        card.append(&top_row);

        // Slim phase progress groove
        let progress_bar = gtk4::ProgressBar::new();
        progress_bar.set_hexpand(true);
        card.append(&progress_bar);

        // Collapsible Preset & Action Controls Drawer
        let controls_revealer = gtk4::Revealer::new();
        controls_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        controls_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        controls_revealer.set_reveal_child(false);

        let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let presets_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        presets_row.set_homogeneous(true);
        let preset_btns: [gtk4::Button; 3] = FocusPreset::ALL.map(|p| {
            let btn = gtk4::Button::with_label(p.label(loc));
            btn.add_css_class("nd-chip");
            btn.set_cursor_from_name(Some("pointer"));
            presets_row.append(&btn);
            btn
        });

        let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let sessions_lbl = gtk4::Label::new(None);
        sessions_lbl.add_css_class("nd-caption");
        sessions_lbl.add_css_class("nd-tabular");
        sessions_lbl.set_halign(gtk4::Align::Start);
        sessions_lbl.set_hexpand(true);

        let skip_btn = gtk4::Button::with_label(tr(loc, "跳过", "Skip"));
        skip_btn.add_css_class("nd-chip");
        skip_btn.set_cursor_from_name(Some("pointer"));

        let reset_btn = gtk4::Button::with_label(tr(loc, "重置", "Reset"));
        reset_btn.add_css_class("nd-chip");
        reset_btn.set_cursor_from_name(Some("pointer"));

        actions_row.append(&sessions_lbl);
        actions_row.append(&skip_btn);
        actions_row.append(&reset_btn);

        drawer.append(&presets_row);
        drawer.append(&actions_row);
        controls_revealer.set_child(Some(&drawer));
        card.append(&controls_revealer);

        let rt = Rc::new(FocusTimerRuntime {
            state,
            locale: Rc::new(Cell::new(loc)),
            is_mapped: Rc::new(Cell::new(false)),
            ui_tick_id: Rc::new(RefCell::new(None)),
            bg_oneshot_id: Rc::new(RefCell::new(None)),
            last_rail_badge: Rc::new(RefCell::new(None)),
            ui_tx: ui_tx.clone(),
            icon: icon.downgrade(),
            title_lbl: title_lbl.downgrade(),
            status_lbl: status_lbl.downgrade(),
            countdown_lbl: countdown_lbl.downgrade(),
            progress_bar: progress_bar.downgrade(),
            preset_cycle_btn: preset_cycle_btn.downgrade(),
            preset_cycle_lbl: preset_cycle_lbl.downgrade(),
            play_pause_btn: play_pause_btn.downgrade(),
            expand_btn: expand_btn.downgrade(),
            preset_btns: [
                preset_btns[0].downgrade(),
                preset_btns[1].downgrade(),
                preset_btns[2].downgrade(),
            ],
            skip_btn: skip_btn.downgrade(),
            reset_btn: reset_btn.downgrade(),
            sessions_lbl: sessions_lbl.downgrade(),
        });

        // Wire interactive buttons using weak runtime refs to avoid GTK<->Rust cycles.
        {
            let rt_weak = Rc::downgrade(&rt);
            preset_cycle_btn.connect_clicked(move |_| {
                let Some(r) = rt_weak.upgrade() else {
                    return;
                };
                r.state.borrow_mut().cycle_preset();
                r.render_at(Instant::now());
                r.reconcile_timers();
            });
        }
        {
            let rt_weak = Rc::downgrade(&rt);
            play_pause_btn.connect_clicked(move |_| {
                let Some(r) = rt_weak.upgrade() else {
                    return;
                };
                let now = Instant::now();
                r.state.borrow_mut().toggle_start_pause_at(now);
                r.render_at(now);
                r.reconcile_timers();
            });
        }
        for preset in FocusPreset::ALL {
            let rt_weak = Rc::downgrade(&rt);
            preset_btns[preset.index()].connect_clicked(move |_| {
                let Some(r) = rt_weak.upgrade() else {
                    return;
                };
                r.state.borrow_mut().set_preset(preset);
                r.render_at(Instant::now());
                r.reconcile_timers();
            });
        }
        {
            let rt_weak = Rc::downgrade(&rt);
            skip_btn.connect_clicked(move |_| {
                let Some(r) = rt_weak.upgrade() else {
                    return;
                };
                let now = Instant::now();
                r.state.borrow_mut().skip_phase_at(now);
                r.render_at(now);
                r.reconcile_timers();
            });
        }
        {
            let rt_weak = Rc::downgrade(&rt);
            reset_btn.connect_clicked(move |_| {
                let Some(r) = rt_weak.upgrade() else {
                    return;
                };
                r.state.borrow_mut().reset();
                r.render_at(Instant::now());
                r.reconcile_timers();
            });
        }

        rt.render_at(Instant::now());

        Self {
            card,
            preset_cycle_btn,
            play_pause_btn,
            expand_btn,
            controls_revealer,
            preset_btns,
            skip_btn,
            reset_btn,
            rt,
        }
    }

    pub(in crate::surfaces::quick_deck) fn bind_window_lifecycle(
        &self,
        window: &gtk4::ApplicationWindow,
    ) {
        {
            let rt_weak = Rc::downgrade(&self.rt);
            window.connect_map(move |_| {
                let Some(r) = rt_weak.upgrade() else {
                    return;
                };
                r.is_mapped.set(true);
                r.reconcile_timers();
                r.render_at(Instant::now());
            });
        }
        {
            let rt_weak = Rc::downgrade(&self.rt);
            window.connect_unmap(move |_| {
                let Some(r) = rt_weak.upgrade() else {
                    return;
                };
                r.is_mapped.set(false);
                r.reconcile_timers();
            });
        }
        {
            let rt_weak = Rc::downgrade(&self.rt);
            window.connect_unrealize(move |_| {
                let Some(r) = rt_weak.upgrade() else {
                    return;
                };
                // `Instant` state MUST remain untouched across `unrealize`; swap the 1 Hz UI tick
                // for a single one-shot background timeout only if a session is actively running.
                r.is_mapped.set(false);
                r.reconcile_timers();
            });
        }
    }

    pub(in crate::surfaces::quick_deck) fn set_expanded(&self, open: bool) {
        super::super::apply_expander_pair(&self.controls_revealer, &self.expand_btn, open);
    }

    pub(in crate::surfaces::quick_deck) fn set_reduced_motion(&self, reduced: bool) {
        self.controls_revealer
            .set_transition_duration(if reduced { 0 } else { 150 });
    }

    pub(in crate::surfaces::quick_deck) fn sync_from_model(&self, model: &ShellModel) {
        self.rt.locale.set(model.locale());
        self.set_reduced_motion(model.theme.reduced_motion);
        self.rt.render_at(Instant::now());
        self.rt.reconcile_timers();
    }

    #[cfg(test)]
    pub(crate) fn has_ui_tick(&self) -> bool {
        self.rt.ui_tick_id.borrow().is_some()
    }

    #[cfg(test)]
    pub(crate) fn has_bg_oneshot(&self) -> bool {
        self.rt.bg_oneshot_id.borrow().is_some()
    }

    #[cfg(test)]
    pub(in crate::surfaces::quick_deck) fn countdown_text(&self) -> String {
        self.rt
            .countdown_lbl
            .upgrade()
            .map(|lbl| lbl.text().to_string())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(in crate::surfaces::quick_deck) fn status_text(&self) -> String {
        self.rt
            .status_lbl
            .upgrade()
            .map(|lbl| lbl.text().to_string())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(in crate::surfaces::quick_deck) fn sessions_text(&self) -> String {
        self.rt
            .sessions_lbl
            .upgrade()
            .map(|lbl| lbl.text().to_string())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(in crate::surfaces::quick_deck) fn set_mapped_for_test(&self, mapped: bool) {
        self.rt.is_mapped.set(mapped);
        self.rt.reconcile_timers();
        self.rt.render_at(Instant::now());
    }

    #[cfg(test)]
    pub(in crate::surfaces::quick_deck) fn state_handle(&self) -> Rc<RefCell<FocusTimerState>> {
        Rc::clone(&self.rt.state)
    }
}

impl Drop for FocusTimerSection {
    fn drop(&mut self) {
        self.rt.stop_ui_tick();
        self.rt.stop_bg_oneshot();
        let had_badge = self.rt.last_rail_badge.borrow_mut().take().is_some();
        if had_badge {
            notify_rail_badge_listeners(None);
        }
    }
}
