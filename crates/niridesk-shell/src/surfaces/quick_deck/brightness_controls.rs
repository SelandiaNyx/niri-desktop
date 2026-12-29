//! Quick Deck brightness row. Keep display selection in Studio, alongside
//! all connectors. A refresh is an explicit read. Only worker receipts are
//! shown in the level label and a drag stays pinned to its starting screen.

use super::{audio_brightness::clamp_deck_brightness_pct, set_accessible_tooltip};
use crate::state::{ShellModel, UiEvent, brightness_issue};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::StudioTab;
use niridesk_sys::{BrightnessError, BrightnessKey};
use std::{cell::Cell, rc::Rc};
use tokio::sync::mpsc::UnboundedSender;

pub(super) struct Controls {
    pub read: gtk4::Button,
    pub scale: gtk4::Scale,
    pub label: gtk4::Label,
    pub key: Rc<Cell<Option<BrightnessKey>>>,
    choose: Rc<Cell<bool>>,
}

impl Controls {
    pub(super) fn build(tx: &UnboundedSender<UiEvent>, suppress: &Rc<Cell<bool>>) -> Self {
        let read = gtk4::Button::from_icon_name("display-brightness-symbolic");
        read.add_css_class("nd-icon-btn");
        read.set_cursor_from_name(Some("pointer"));
        let choose = Rc::new(Cell::new(false));
        {
            let choose = choose.clone();
            let tx = tx.clone();
            read.connect_clicked(move |_| {
                let event = if choose.get() {
                    UiEvent::OpenStudioCard {
                        tab: StudioTab::DisplayInput,
                        card_id: "display-luminance".into(),
                    }
                } else {
                    UiEvent::RefreshBrightness
                };
                let _ = tx.send(event);
            });
        }
        let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 100.0, 1.0);
        scale.add_css_class("nd-tactile-slider");
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.set_cursor_from_name(Some("pointer"));
        scale.set_sensitive(false);
        let key = Rc::new(Cell::new(None));
        let drag = Rc::new(Cell::new(None));
        {
            let key = key.clone();
            let drag = drag.clone();
            scale.connect_state_flags_changed(move |scale, old| {
                let active = gtk4::StateFlags::ACTIVE;
                if old.contains(active) != scale.state_flags().contains(active) {
                    drag.set((!old.contains(active)).then(|| key.get()));
                }
            });
        }
        {
            let tx = tx.clone();
            let sup = suppress.clone();
            let key = key.clone();
            scale.connect_value_changed(move |s| {
                if sup.get() || !s.is_sensitive() || !s.value().is_finite() {
                    return;
                }
                let target = drag.get().unwrap_or_else(|| key.get());
                if target == key.get() {
                    let pct = clamp_deck_brightness_pct(s.value());
                    let _ = tx.send(UiEvent::SetBrightnessPercent(target, pct));
                }
            });
        }
        let label = gtk4::Label::new(Some("—"));
        label.add_css_class("nd-telemetry-value");
        label.set_width_chars(4);
        Self {
            read,
            scale,
            label,
            key,
            choose,
        }
    }

    /// Called under the section's signal guard. Native 0% is a valid
    /// reading even though the slider deliberately never requests zero.
    pub(super) fn sync(&self, model: &ShellModel) {
        let loc = model.locale();
        let state = &model.brightness_live;
        let percent = model.snapshot.brightness_percent;
        let known = model.brightness_available && percent <= 100;
        let changed = self.key.replace(state.target) != state.target;
        self.scale.set_sensitive(known);
        if changed || !known || !self.scale.state_flags().contains(gtk4::StateFlags::ACTIVE) {
            self.scale.set_value(if known {
                f64::from(percent.max(1))
            } else {
                1.0
            });
        }
        let problem = state
            .result
            .as_ref()
            .err()
            .copied()
            .unwrap_or(BrightnessError::NotRead);
        let choose = !known
            && matches!(
                problem,
                BrightnessError::Ambiguous | BrightnessError::Changed
            );
        self.choose.set(choose);
        self.read.set_sensitive(!model.ephemeral);
        if known {
            self.label.set_text(&format!("{percent}%"));
            set_accessible_tooltip(&self.read, tr(loc, "重新读取亮度", "Refresh brightness"));
            set_accessible_tooltip(
                &self.scale,
                tr(loc, "调节屏幕亮度", "Adjust display brightness"),
            );
        } else {
            self.label.set_text("—");
            let hint = brightness_issue(loc, problem);
            let message = if choose || problem == BrightnessError::NotRead {
                hint.to_string()
            } else {
                format!("{hint} · {}", tr(loc, "重试", "Retry"))
            };
            set_accessible_tooltip(&self.read, &message);
            set_accessible_tooltip(&self.scale, hint);
        }
    }
}
