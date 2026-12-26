//! Row 2 of the Dynamic Island: interactive progress scrubber scale, tabular elapsed/total
//! labels, capture-phase drag/pin-promotion gesture, and debounced MPRIS seek emission.
//!
//! - **Does NOT own**: 1 Hz playback ticker (`runtime_sync`) or D-Bus seek calls (`niridesk-sys`).
//! - **Cycle safety**: `connect_value_changed` holds only a `WeakRef` to `elapsed_label`, and the
//!   90 ms debounce timer holds a `Weak` reference to the `seek_debounce_id` slot.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_sys::dbus_services::clamp_mpris_seek_position_us;
use tokio::sync::mpsc::UnboundedSender;

use super::state::IslandUiState;
use crate::state::UiEvent;
use crate::surfaces::mpris_shared::format_mpris_time_us;

/// Debounce window applied to rapid scrubber drags before dispatching `UiEvent::MprisSeek`.
const SEEK_DEBOUNCE_MS: u64 = 90;

/// Constructed Row 2 widgets mounted into the Dynamic Island card and stored on the surface.
pub(super) struct ScrubberWidgets {
    pub(super) scrubber_box: gtk4::Box,
    pub(super) seek_scale: gtk4::Scale,
    pub(super) elapsed_label: gtk4::Label,
    pub(super) total_label: gtk4::Label,
}

/// Converts a slider value (in seconds) into a clamped microsecond seek position, returning `None`
/// when the active track has no valid positive duration. `NaN` and negative values (including
/// `-∞`) clamp to `0`; `+∞` and values beyond the track duration clamp to `len_us`.
pub(super) fn compute_scrub_target_us(scale_value_secs: f64, length_us: Option<i64>) -> Option<i64> {
    let len_us = length_us.filter(|&l| l > 0)?;
    if scale_value_secs.is_nan() || scale_value_secs <= 0.0 {
        return Some(0);
    }
    if !scale_value_secs.is_finite() {
        return Some(len_us);
    }
    let max_secs = (len_us as f64) / 1_000_000.0;
    if scale_value_secs >= max_secs {
        return Some(len_us);
    }
    let raw_us = (scale_value_secs * 1_000_000.0).round() as i64;
    Some(clamp_mpris_seek_position_us(raw_us, Some(len_us)))
}

/// Builds the progress scrubber scale, tabular time readout, scrubbing gesture, and seek debounce.
pub(super) fn build_scrubber_section(
    state: &IslandUiState,
    ui_tx: &UnboundedSender<UiEvent>,
) -> ScrubberWidgets {
    let scrubber_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    scrubber_box.set_visible(false);

    let seek_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 1.0);
    seek_scale.add_css_class("nd-tactile-slider");
    seek_scale.add_css_class("nd-island-scrubber");
    seek_scale.set_draw_value(false);
    seek_scale.set_hexpand(true);
    seek_scale.set_cursor_from_name(Some("pointer"));

    let time_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let elapsed_label = gtk4::Label::new(Some("00:00"));
    elapsed_label.add_css_class("nd-caption");
    elapsed_label.add_css_class("nd-tabular");
    elapsed_label.set_halign(gtk4::Align::Start);
    elapsed_label.set_hexpand(true);
    let total_label = gtk4::Label::new(Some("00:00"));
    total_label.add_css_class("nd-caption");
    total_label.add_css_class("nd-tabular");
    total_label.set_halign(gtk4::Align::End);
    time_row.append(&elapsed_label);
    time_row.append(&total_label);

    install_scrub_gesture(&seek_scale, state, ui_tx);
    install_seek_debounce(&seek_scale, &elapsed_label, state, ui_tx);

    scrubber_box.append(&seek_scale);
    scrubber_box.append(&time_row);

    ScrubberWidgets {
        scrubber_box,
        seek_scale,
        elapsed_label,
        total_label,
    }
}

/// Tracks pointer scrubbing state and promotes a hover-opened island to pinned mode on drag start.
fn install_scrub_gesture(
    seek_scale: &gtk4::Scale,
    state: &IslandUiState,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    let drag = gtk4::GestureClick::new();
    drag.set_propagation_phase(gtk4::PropagationPhase::Capture);

    let scrub_down = Rc::clone(&state.is_scrubbing);
    let tx_pin = ui_tx.clone();
    drag.connect_pressed(move |_, _, _, _| {
        scrub_down.set(true);
        let _ = tx_pin.send(UiEvent::DynamicIslandPromotePin);
    });
    let scrub_up = Rc::clone(&state.is_scrubbing);
    drag.connect_released(move |_, _, _, _| {
        scrub_up.set(false);
    });
    let scrub_cancel = Rc::clone(&state.is_scrubbing);
    drag.connect_stopped(move |_| {
        scrub_cancel.set(false);
    });
    seek_scale.add_controller(drag);
}

/// Debounces interactive slider changes into a single `UiEvent::MprisSeek` IPC event.
fn install_seek_debounce(
    seek_scale: &gtk4::Scale,
    elapsed_label: &gtk4::Label,
    state: &IslandUiState,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    let tx = ui_tx.clone();
    let sup = Rc::clone(&state.suppress_seek_signals);
    let deb = Rc::clone(&state.seek_debounce_id);
    let len_ref = Rc::clone(&state.active_length_us);
    let pos_ref = Rc::clone(&state.base_pos_us);
    let at_ref = Rc::clone(&state.base_pos_at);
    let bus_ref = Rc::clone(&state.active_bus);
    let elapsed_lbl_weak = elapsed_label.downgrade();

    seek_scale.connect_value_changed(move |sc| {
        if sup.get() {
            return;
        }
        let Some(target_us) = compute_scrub_target_us(sc.value(), len_ref.get()) else {
            return;
        };
        pos_ref.set(target_us);
        *at_ref.borrow_mut() = Some(Instant::now());
        if let Some(el) = elapsed_lbl_weak.upgrade() {
            el.set_text(&format_mpris_time_us(target_us));
        }

        let prev = deb.borrow_mut().take();
        if let Some(prev) = prev {
            prev.remove();
        }
        let tx_d = tx.clone();
        let bus_d = bus_ref.borrow().clone();
        let deb_clear = Rc::downgrade(&deb);
        let src = glib::timeout_add_local_once(Duration::from_millis(SEEK_DEBOUNCE_MS), move || {
            if let Some(slot) = deb_clear.upgrade() {
                slot.borrow_mut().take();
            }
            let _ = tx_d.send(UiEvent::MprisSeek {
                bus_name: bus_d,
                position_us: target_us,
            });
        });
        *deb.borrow_mut() = Some(src);
    });
}
