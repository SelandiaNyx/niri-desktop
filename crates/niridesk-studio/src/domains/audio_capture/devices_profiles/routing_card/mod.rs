//! Domain 4 Card 1 (`"audio-master"`): Side-by-side Output | Input `.nd-list` columns,
//! pinned level rows, radio-style default sink/source selection, and 150% over-amplification.
//!
//! - **Owns**: [`build_devices_routing_card`] and [`PROFILE_DROPDOWN_MAX_CHARS`] facade exports,
//!   coordinating `device_rows`, `sanitize`, `weak_handles`, `wiring`, and `tests`.
//! - **Does NOT own**: Per-card profile/Bluetooth codec switching (`card_profiles`) or
//!   WebRTC echo-cancellation drop-in management (`echo_cancel`).
//! - **Safety & isolation**: All signal and snapshot closures use `glib::WeakRef` to prevent GTK
//!   reference cycles; volume/gain values clamp non-finite inputs while honoring the 100%/150%
//!   over-amp ceiling; device descriptions are sanitized at the display boundary while raw
//!   sink/source IDs stay intact for PipeWire/Pulse routing.

mod device_rows;
mod sanitize;
mod weak_handles;
mod wiring;

#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::{
    AudioDomainShared, MuteKind, apply_mute_and_overamp_visuals, build_icon_pill,
    build_mute_button, set_switch_pointer,
};
use self::device_rows::ROUTING_COLUMN_MIN_WIDTH;
use self::sanitize::{
    MASTER_BASE_MAX_PERCENT, MIC_MAX_PERCENT, clamp_level_percent, master_max_percent,
};
use self::weak_handles::WeakRoutingWidgets;
use self::wiring::{
    wire_master_controls, wire_mic_controls, wire_overamp_switch, wire_refresh_button,
    wire_snapshot_listener,
};
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_group_label, build_list, build_section_card,
    build_tile_grid, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Closed-state character budget of the per-card profile DropDown (popup still lists full labels).
pub(super) const PROFILE_DROPDOWN_MAX_CHARS: i32 = 24;

/// Build the `"audio-master"` routing card with Output/Input lists, level sliders, and over-amp.
pub(in crate::domains::audio_capture) fn build_devices_routing_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let raw_active_vol = initial
        .audio_snapshot
        .active_sink()
        .map_or(initial.shell_snapshot.audio_volume_percent, |s| {
            s.volume_percent
        });
    let init_overamp =
        initial.audio_snapshot.overamp_enabled || raw_active_vol > MASTER_BASE_MAX_PERCENT;
    let init_max_pct = master_max_percent(init_overamp);
    let active_vol = clamp_level_percent(f64::from(raw_active_vol), init_max_pct);
    let init_muted = initial
        .audio_snapshot
        .active_sink()
        .is_some_and(|s| s.muted);

    let (out_card, out_actions, out_body) = build_section_card(
        tr(loc, "输出与麦克风设备路由", "Output & Input Device Routing"),
        Some(tr(
            loc,
            "调节主输出与麦克风音量、开启 150% 增益上限，并点击设备切换默认播放或录音声卡。",
            "Adjust master and microphone levels, toggle 150% over-amplification, and switch default sinks and sources.",
        )),
    );

    let overamp_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let overamp_lbl = gtk4::Label::new(Some(tr(
        loc,
        "150% 音量增益",
        "150% Over-Amplification",
    )));
    overamp_lbl.add_css_class("nd-caption");
    let overamp_switch = gtk4::Switch::builder()
        .active(init_overamp)
        .valign(gtk4::Align::Center)
        .build();
    overamp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        overamp_lbl.upcast_ref(),
    ])]);
    overamp_switch.set_tooltip_text(Some(tr(
        loc,
        "超过 100% 音量可能产生音频削波失真",
        "Boost above 100% (may clip audio)",
    )));
    if runtime.read_only_mode {
        overamp_switch.set_sensitive(false);
        overamp_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_switch_pointer(&overamp_switch);
    overamp_box.append(&overamp_lbl);
    overamp_box.append(&overamp_switch);

    let refresh_btn = build_icon_pill(
        "view-refresh-symbolic",
        "emblem-synchronizing-symbolic",
        tr(
            loc,
            "重新读取输出设备、麦克风与声卡配置状态",
            "Refresh sinks, microphones, and audio card profiles",
        ),
    );
    out_actions.append(&overamp_box);
    out_actions.append(&refresh_btn);

    // Layout: two side-by-side `.nd-list` columns (Output | Input) inside a responsive tile grid
    // (auto-reflows to 1 column below ~700px). Row 1 of each list is the pinned level row
    // (icon-only mute + 4px slider + mono readout); device rows below are radio-style choices.
    let master_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    master_row.add_css_class("nd-row");
    let mute_btn = build_mute_button(MuteKind::Output, init_muted, loc);

    let vol_adj = gtk4::Adjustment::new(
        f64::from(active_vol),
        0.0,
        f64::from(init_max_pct),
        1.0,
        5.0,
        0.0,
    );
    let vol_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&vol_adj));
    vol_scale.add_css_class("nd-tactile-slider");
    vol_scale.set_draw_value(false);
    vol_scale.set_hexpand(true);
    set_pointer(&vol_scale);
    vol_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "主输出音量",
        "Master Output Volume",
    ))]);
    vol_scale.set_tooltip_text(Some(tr(
        loc,
        "调节默认输出设备音量",
        "Adjust master output volume",
    )));

    let vol_readout = gtk4::Label::new(Some(&format!("{active_vol}%")));
    vol_readout.add_css_class("nd-metric-sm");
    vol_readout.add_css_class("nd-tabular");
    vol_readout.set_width_chars(4);
    vol_readout.set_xalign(1.0);
    apply_mute_and_overamp_visuals(
        &mute_btn,
        &vol_scale,
        &vol_readout,
        active_vol,
        init_muted,
        true,
    );

    master_row.append(&mute_btn);
    master_row.append(&vol_scale);
    master_row.append(&vol_readout);

    let sinks_list_box = build_list();
    sinks_list_box.append(&master_row);

    // Microphone Input level row & sources list
    let active_src = initial.audio_snapshot.active_source();
    let raw_mic_vol = active_src.map_or(MASTER_BASE_MAX_PERCENT, |s| s.volume_percent);
    let init_mic_vol = clamp_level_percent(f64::from(raw_mic_vol), MIC_MAX_PERCENT);
    let init_mic_muted = active_src.is_some_and(|s| s.muted);

    let mic_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    mic_row.add_css_class("nd-row");
    let mic_mute_btn = build_mute_button(MuteKind::Microphone, init_mic_muted, loc);

    let mic_adj = gtk4::Adjustment::new(
        f64::from(init_mic_vol),
        0.0,
        f64::from(MIC_MAX_PERCENT),
        1.0,
        5.0,
        0.0,
    );
    let mic_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&mic_adj));
    mic_scale.add_css_class("nd-tactile-slider");
    mic_scale.set_draw_value(false);
    mic_scale.set_hexpand(true);
    set_pointer(&mic_scale);
    mic_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "麦克风增益",
        "Microphone Gain",
    ))]);
    mic_scale.set_tooltip_text(Some(tr(
        loc,
        "调节默认麦克风输入增益",
        "Adjust microphone input gain",
    )));

    let mic_readout = gtk4::Label::new(Some(&format!("{init_mic_vol}%")));
    mic_readout.add_css_class("nd-metric-sm");
    mic_readout.add_css_class("nd-tabular");
    mic_readout.set_width_chars(4);
    mic_readout.set_xalign(1.0);
    apply_mute_and_overamp_visuals(
        &mic_mute_btn,
        &mic_scale,
        &mic_readout,
        init_mic_vol,
        init_mic_muted,
        false,
    );

    mic_row.append(&mic_mute_btn);
    mic_row.append(&mic_scale);
    mic_row.append(&mic_readout);

    let sources_list_box = build_list();
    sources_list_box.append(&mic_row);

    let out_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    out_col.set_valign(gtk4::Align::Start);
    out_col.append(&build_group_label(tr(loc, "输出设备", "Output Devices")));
    out_col.append(&sinks_list_box);

    let in_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    in_col.set_valign(gtk4::Align::Start);
    in_col.append(&build_group_label(tr(loc, "输入设备", "Input Devices")));
    in_col.append(&sources_list_box);

    let routing_grid = build_tile_grid(2);
    append_tile_to_grid(&routing_grid, &out_col, ROUTING_COLUMN_MIN_WIDTH);
    append_tile_to_grid(&routing_grid, &in_col, ROUTING_COLUMN_MIN_WIDTH);
    out_body.append(&routing_grid);

    let weak = WeakRoutingWidgets::new(
        &overamp_switch,
        &mute_btn,
        &vol_scale,
        &vol_adj,
        &vol_readout,
        &mic_mute_btn,
        &mic_scale,
        &mic_adj,
        &mic_readout,
        &sinks_list_box,
        &sources_list_box,
    );
    wire_snapshot_listener(shared, weak, runtime, loc);
    wire_overamp_switch(&overamp_switch, &vol_adj, shared, runtime);
    wire_master_controls(
        &mute_btn,
        &vol_scale,
        &vol_readout,
        &overamp_switch,
        coord,
        shared,
        runtime,
    );
    wire_mic_controls(&mic_mute_btn, &mic_scale, &mic_readout, coord, shared, runtime);
    wire_refresh_button(&refresh_btn, coord, shared, runtime);

    out_card
}
