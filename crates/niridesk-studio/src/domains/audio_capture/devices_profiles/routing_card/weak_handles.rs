//! Weak GTK widget handles and synchronous snapshot sync for `routing_card`.
//!
//! - **Owns**: [`WeakRoutingWidgets`], [`RoutingWidgets`], and [`sync_snapshot_widgets`].
//! - **Does NOT own**: Widget construction, signal wiring, or async IPC dispatch.
//! - **Lifecycle safety**: `AudioDomainShared` retains snapshot listeners for the lifetime of
//!   Domain 4; storing only `glib::WeakRef` handles guarantees destroyed routing cards are freed
//!   immediately without reference cycles or stale widget updates.

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioSnapshot,
    audio::{AudioAction, AudioIssue},
};

use super::super::super::routing_action::{AudioDispatch, audio_issue};
use super::super::super::{MuteKind, apply_mute_and_overamp_visuals, sync_mute_button};
use super::device_rows::{rebuild_sink_cards, rebuild_source_cards};
use super::sanitize::{MIC_MAX_PERCENT, clamp_level_percent, master_max_percent};

/// Weak references to every widget mutated by incoming [`AudioSnapshot`] updates.
#[derive(Clone)]
pub(super) struct WeakRoutingWidgets {
    overamp_switch: glib::WeakRef<gtk4::Switch>,
    mute_btn: glib::WeakRef<gtk4::Button>,
    vol_scale: glib::WeakRef<gtk4::Scale>,
    vol_adj: glib::WeakRef<gtk4::Adjustment>,
    vol_readout: glib::WeakRef<gtk4::Label>,
    mic_mute_btn: glib::WeakRef<gtk4::Button>,
    mic_scale: glib::WeakRef<gtk4::Scale>,
    mic_adj: glib::WeakRef<gtk4::Adjustment>,
    mic_readout: glib::WeakRef<gtk4::Label>,
    sinks_list_box: glib::WeakRef<gtk4::Box>,
    sources_list_box: glib::WeakRef<gtk4::Box>,
}

/// Short-lived upgraded widget bundle held strictly for one synchronous snapshot update.
pub(super) struct RoutingWidgets {
    overamp_switch: gtk4::Switch,
    mute_btn: gtk4::Button,
    vol_scale: gtk4::Scale,
    vol_adj: gtk4::Adjustment,
    vol_readout: gtk4::Label,
    mic_mute_btn: gtk4::Button,
    mic_scale: gtk4::Scale,
    mic_adj: gtk4::Adjustment,
    mic_readout: gtk4::Label,
    sinks_list_box: gtk4::Box,
    sources_list_box: gtk4::Box,
}

impl WeakRoutingWidgets {
    // Single internal call site (`routing_card::mod`); downgrades 11 routing widgets into `WeakRoutingWidgets` fields.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        overamp_switch: &gtk4::Switch,
        mute_btn: &gtk4::Button,
        vol_scale: &gtk4::Scale,
        vol_adj: &gtk4::Adjustment,
        vol_readout: &gtk4::Label,
        mic_mute_btn: &gtk4::Button,
        mic_scale: &gtk4::Scale,
        mic_adj: &gtk4::Adjustment,
        mic_readout: &gtk4::Label,
        sinks_list_box: &gtk4::Box,
        sources_list_box: &gtk4::Box,
    ) -> Self {
        Self {
            overamp_switch: overamp_switch.downgrade(),
            mute_btn: mute_btn.downgrade(),
            vol_scale: vol_scale.downgrade(),
            vol_adj: vol_adj.downgrade(),
            vol_readout: vol_readout.downgrade(),
            mic_mute_btn: mic_mute_btn.downgrade(),
            mic_scale: mic_scale.downgrade(),
            mic_adj: mic_adj.downgrade(),
            mic_readout: mic_readout.downgrade(),
            sinks_list_box: sinks_list_box.downgrade(),
            sources_list_box: sources_list_box.downgrade(),
        }
    }

    pub(super) fn upgrade(&self) -> Option<RoutingWidgets> {
        Some(RoutingWidgets {
            overamp_switch: self.overamp_switch.upgrade()?,
            mute_btn: self.mute_btn.upgrade()?,
            vol_scale: self.vol_scale.upgrade()?,
            vol_adj: self.vol_adj.upgrade()?,
            vol_readout: self.vol_readout.upgrade()?,
            mic_mute_btn: self.mic_mute_btn.upgrade()?,
            mic_scale: self.mic_scale.upgrade()?,
            mic_adj: self.mic_adj.upgrade()?,
            mic_readout: self.mic_readout.upgrade()?,
            sinks_list_box: self.sinks_list_box.upgrade()?,
            sources_list_box: self.sources_list_box.upgrade()?,
        })
    }
}

/// Apply an incoming [`AudioSnapshot`] to the routing card widgets without fighting active drags.
pub(super) fn sync_snapshot_widgets(
    w: &RoutingWidgets,
    snap: &AudioSnapshot,
    dispatch: &AudioDispatch,
    loc: UiLocale,
) {
    let max_master_pct = master_max_percent(w.overamp_switch.is_active());
    let can = |action| dispatch.writable() && snap.prepare_audio(action).is_ok();
    w.mute_btn.set_sensitive(can(AudioAction::ToggleOutput));
    w.mic_mute_btn.set_sensitive(can(AudioAction::ToggleInput));
    w.vol_scale.set_sensitive(can(AudioAction::OutputVolume(0)));
    w.mic_scale.set_sensitive(can(AudioAction::InputVolume(0)));

    if let Some(sink) = snap.active_sink() {
        sync_mute_button(&w.mute_btn, MuteKind::Output, sink.muted, loc);
        let displayed_vol = if !w.vol_scale.state_flags().contains(gtk4::StateFlags::ACTIVE) {
            let clamped = sink.volume_percent.min(max_master_pct);
            w.vol_adj.set_value(f64::from(clamped));
            w.vol_readout.set_text(&format!("{}%", sink.volume_percent));
            sink.volume_percent
        } else {
            clamp_level_percent(w.vol_adj.value(), max_master_pct)
        };
        apply_mute_and_overamp_visuals(
            &w.mute_btn,
            &w.vol_scale,
            &w.vol_readout,
            displayed_vol,
            sink.muted,
            true,
        );
    } else {
        unavailable(
            &w.vol_scale,
            &w.vol_readout,
            &w.mute_btn,
            audio_issue(loc, AudioIssue::NoOutput),
        );
    }

    if let Some(src) = snap.active_source() {
        sync_mute_button(&w.mic_mute_btn, MuteKind::Microphone, src.muted, loc);
        let displayed_mic = if !w.mic_scale.state_flags().contains(gtk4::StateFlags::ACTIVE) {
            let clamped = src.volume_percent.min(MIC_MAX_PERCENT);
            w.mic_adj.set_value(f64::from(clamped));
            w.mic_readout.set_text(&format!("{}%", src.volume_percent));
            src.volume_percent
        } else {
            clamp_level_percent(w.mic_adj.value(), MIC_MAX_PERCENT)
        };
        apply_mute_and_overamp_visuals(
            &w.mic_mute_btn,
            &w.mic_scale,
            &w.mic_readout,
            displayed_mic,
            src.muted,
            false,
        );
    } else {
        unavailable(
            &w.mic_scale,
            &w.mic_readout,
            &w.mic_mute_btn,
            audio_issue(loc, AudioIssue::NoInput),
        );
    }

    rebuild_sink_cards(&w.sinks_list_box, snap, dispatch, loc);
    rebuild_source_cards(&w.sources_list_box, snap, dispatch, loc);
}

fn unavailable(scale: &gtk4::Scale, label: &gtk4::Label, button: &gtk4::Button, reason: &str) {
    scale.set_value(0.0);
    label.set_text("—");
    apply_mute_and_overamp_visuals(button, scale, label, 0, false, false);
    button.set_icon_name("dialog-question-symbolic");
    button.set_tooltip_text(Some(reason));
    button.update_property(&[gtk4::accessible::Property::Label(reason)]);
}
