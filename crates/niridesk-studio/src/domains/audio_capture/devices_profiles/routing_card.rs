//! Domain 4 Card 1 (`"audio-master"`): Side-by-side Output | Input `.nd-list` columns,
//! pinned level rows, radio-style default sink/source selection, and 150% over-amplification.
//!
//! - **Owns**: `build_devices_routing_card`, `ROUTING_COLUMN_MIN_WIDTH`, `DEVICE_TITLE_MAX_CHARS`,
//!   `PROFILE_DROPDOWN_MAX_CHARS`, `build_device_choice_row`, `rebuild_sink_cards`, and
//!   `rebuild_source_cards`.
//! - **Does NOT own**: Per-card profile/Bluetooth codec switching (`card_profiles`) or
//!   WebRTC echo-cancellation drop-in management (`echo_cancel`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioSnapshot, SinkInfo, SourceInfo};

use super::super::{
    AudioDomainShared, MuteKind, apply_mute_and_overamp_visuals, build_icon_pill,
    build_list_note_row, build_mute_button, clamp_volume_percent, clear_list_after,
    set_switch_pointer, sync_mute_button,
};
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_group_label, build_list, build_list_row,
    build_radio_dot, build_section_card, build_tile_grid, safe_icon, set_pointer,
};
use crate::i18n_helpers::localize_audio_device_name;
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::audio_capture) fn build_devices_routing_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let active_vol = initial
        .audio_snapshot
        .active_sink()
        .map_or(initial.shell_snapshot.audio_volume_percent, |s| {
            s.volume_percent
        });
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
        .active(initial.audio_snapshot.overamp_enabled || active_vol > 100)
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

    let init_max = if overamp_switch.is_active() {
        150.0
    } else {
        100.0
    };
    let vol_adj = gtk4::Adjustment::new(f64::from(active_vol), 0.0, init_max, 1.0, 5.0, 0.0);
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
    let init_mic_vol = active_src.map_or(100, |s| s.volume_percent);
    let init_mic_muted = active_src.is_some_and(|s| s.muted);

    let mic_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    mic_row.add_css_class("nd-row");
    let mic_mute_btn = build_mute_button(MuteKind::Microphone, init_mic_muted, loc);

    let mic_adj = gtk4::Adjustment::new(f64::from(init_mic_vol), 0.0, 120.0, 1.0, 5.0, 0.0);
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

    // Snapshot listener for devices/routing card
    {
        let rt_c = runtime.clone();
        let mute_b = mute_btn.clone();
        let vol_s = vol_scale.clone();
        let vol_a = vol_adj.clone();
        let vol_r = vol_readout.clone();
        let mic_b = mic_mute_btn.clone();
        let mic_s = mic_scale.clone();
        let mic_a = mic_adj.clone();
        let mic_r = mic_readout.clone();
        let sinks_b = sinks_list_box;
        let sources_b = sources_list_box;

        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            if let Some(sink) = snap.active_sink() {
                sync_mute_button(&mute_b, MuteKind::Output, sink.muted, loc);
                let displayed_vol = if !vol_s.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                    vol_a.set_value(f64::from(sink.volume_percent));
                    vol_r.set_text(&format!("{}%", sink.volume_percent));
                    sink.volume_percent
                } else {
                    clamp_volume_percent(vol_a.value())
                };
                apply_mute_and_overamp_visuals(
                    &mute_b,
                    &vol_s,
                    &vol_r,
                    displayed_vol,
                    sink.muted,
                    true,
                );
            }

            if let Some(src) = snap.active_source() {
                sync_mute_button(&mic_b, MuteKind::Microphone, src.muted, loc);
                let displayed_mic = if !mic_s.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                    mic_a.set_value(f64::from(src.volume_percent));
                    mic_r.set_text(&format!("{}%", src.volume_percent));
                    src.volume_percent
                } else {
                    clamp_volume_percent(mic_a.value())
                };
                apply_mute_and_overamp_visuals(
                    &mic_b,
                    &mic_s,
                    &mic_r,
                    displayed_mic,
                    src.muted,
                    false,
                );
            }

            rebuild_sink_cards(&sinks_b, &snap.sinks, &rt_c, loc);
            rebuild_source_cards(&sources_b, &snap.sources, &rt_c, loc);
        }));
    }

    // Wire Over-Amp toggle -> updates local slider + notifies Stream Mixer card
    {
        let rt = runtime.clone();
        let adj = vol_adj;
        let shared_c = shared.clone();
        overamp_switch.connect_state_set(move |_, enabled| {
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            rt.audio.set_overamp_enabled(enabled);
            let max_v = if enabled { 150.0 } else { 100.0 };
            if adj.value() > max_v {
                adj.set_value(max_v);
            }
            adj.set_upper(max_v);
            shared_c.notify_overamp(enabled);
            let write_lock = std::sync::Arc::clone(&rt.theme_write_lock);
            let sock = rt.socket_path.clone();
            rt.tokio_rt.spawn(async move {
                let _guard = write_lock.lock().await;
                let app_path = niridesk_sys::AppearanceConfigFile::default_path();
                let mut app_cfg = niridesk_sys::AppearanceConfigFile::load_from(&app_path);
                app_cfg.audio_overamp = enabled;
                let _ = app_cfg.save_to(&app_path);
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(500),
                    niridesk_ipc::IpcClient::send_oneshot(
                        &sock,
                        niridesk_ipc::DaemonRequest::SetAudioOveramp { enabled },
                    ),
                )
                .await;
            });
            glib::Propagation::Proceed
        });
    }

    // Wire Master Volume slider (150ms debounce)
    {
        let rt = runtime.clone();
        let fb = Rc::clone(&shared.suppress_feedback);
        let ro = vol_readout;
        let vol_seq = Rc::new(Cell::new(0_u64));
        vol_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 150.0) as u16;
            ro.set_text(&format!("{pct}%"));
            if pct > 100 {
                ro.add_css_class("nd-badge-warn");
            } else {
                ro.remove_css_class("nd-badge-warn");
            }
            if fb.get() || rt.read_only_mode {
                return;
            }
            let seq = vol_seq.get().wrapping_add(1);
            vol_seq.set(seq);
            let seq_check = Rc::clone(&vol_seq);
            let rt_c = rt.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    let audio_c = rt_c.audio.clone();
                    rt_c.tokio_rt.spawn(async move {
                        let _ = audio_c.set_sink_volume(None, pct).await;
                    });
                }
            });
        });
    }

    // Wire Master Mute toggle
    {
        let rt = runtime.clone();
        let shared_c = shared.clone();
        let coord_c = coord.clone();
        mute_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _ = audio_c.toggle_default_mute().await;
                    audio_c.refresh_snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                },
            );
        });
    }

    // Wire Mic Volume slider (150ms debounce)
    {
        let rt = runtime.clone();
        let fb = Rc::clone(&shared.suppress_feedback);
        let ro = mic_readout;
        let mic_seq = Rc::new(Cell::new(0_u64));
        mic_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 120.0) as u16;
            ro.set_text(&format!("{pct}%"));
            if fb.get() || rt.read_only_mode {
                return;
            }
            let seq = mic_seq.get().wrapping_add(1);
            mic_seq.set(seq);
            let seq_check = Rc::clone(&mic_seq);
            let rt_c = rt.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    let audio_c = rt_c.audio.clone();
                    rt_c.tokio_rt.spawn(async move {
                        let _ = audio_c.set_source_volume(None, pct).await;
                    });
                }
            });
        });
    }

    // Wire Mic Mute toggle
    {
        let rt = runtime.clone();
        let shared_c = shared.clone();
        let coord_c = coord.clone();
        mic_mute_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _ = audio_c.toggle_default_mic_mute().await;
                    audio_c.refresh_snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                },
            );
        });
    }

    // Wire Refresh Devices button
    {
        let rt = runtime.clone();
        let shared_c = shared.clone();
        let coord_c = coord.clone();
        refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { audio_c.refresh_snapshot().await.ok() },
                move |snap_opt| {
                    btn_done.set_sensitive(true);
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                    sh.trigger_cards_refresh();
                },
            );
        });
    }

    out_card
}

/// Minimum width of each Output / Input routing column before the tile grid reflows to 1 column.
const ROUTING_COLUMN_MIN_WIDTH: i32 = 340;

/// Natural-width cap (chars) for device titles so the 2-column routing grid can form.
const DEVICE_TITLE_MAX_CHARS: i32 = 26;

/// Closed-state character budget of the per-card profile DropDown (popup still lists full labels).
pub(super) const PROFILE_DROPDOWN_MAX_CHARS: i32 = 24;

/// Build one radio-style device choice row: `[● dot] [device icon] [name …] → [mono volume%]`.
/// The default device carries `.selected` (accent tint + spine) instead of a full outline box.
fn build_device_choice_row(
    icon: &gtk4::Image,
    name: &str,
    is_default: bool,
    volume_percent: u16,
) -> crate::domains::ListRow {
    let row = build_list_row(None, name, None, true);
    row.title.add_css_class("nd-user-content");
    // Cap the title's *natural* width: `FlowBox` picks its column count from children's natural
    // widths, so an uncapped ellipsizing title (natural == full text) would collapse the
    // Output | Input grid to one column on roomy windows. Long names still ellipsize + tooltip.
    row.title.set_max_width_chars(DEVICE_TITLE_MAX_CHARS);
    if let Some(inner) = row
        .button
        .as_ref()
        .and_then(|b| b.child())
        .and_downcast::<gtk4::Box>()
    {
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        icon.set_valign(gtk4::Align::Center);
        inner.prepend(icon);
        inner.prepend(&build_radio_dot(is_default));
    }
    if is_default {
        row.root.add_css_class("selected");
    }
    let vol = gtk4::Label::new(Some(&format!("{volume_percent}%")));
    vol.add_css_class("nd-metric-sm");
    vol.add_css_class("nd-tabular");
    row.trailing.append(&vol);
    row
}

fn rebuild_sink_cards(
    container: &gtk4::Box,
    sinks: &[SinkInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
    // Row 0 is the pinned master level row; rebuild only the device rows below it.
    clear_list_after(container, 1);
    if sinks.is_empty() {
        container.append(&build_list_note_row(tr(
            locale,
            "当前未检测到 PipeWire 输出设备。",
            "No active PipeWire output devices detected.",
        )));
        return;
    }

    for (idx, sink) in sinks.iter().enumerate() {
        let icon = safe_icon(sink.icon_name.as_deref(), "audio-speakers-symbolic");
        let disp_name = localize_audio_device_name(&sink.description, false, idx, locale);
        let row = build_device_choice_row(&icon, &disp_name, sink.is_default, sink.volume_percent);
        let Some(btn) = row.button else {
            continue;
        };
        btn.update_property(&[gtk4::accessible::Property::Label(&disp_name)]);

        let sink_name = sink.name.clone();
        let rt_c = rt.clone();
        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let audio_c = rt_c.audio.clone();
            let target = sink_name.clone();
            rt_c.tokio_rt.spawn(async move {
                if let Err(err) = audio_c.set_default_sink(&target).await {
                    tracing::warn!(%err, sink = %target, "failed setting default audio sink");
                }
            });
        });

        container.append(&row.root);
    }
}

fn rebuild_source_cards(
    container: &gtk4::Box,
    sources: &[SourceInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
    clear_list_after(container, 1);
    let phys_sources: Vec<&SourceInfo> = sources.iter().filter(|s| !s.is_monitor).collect();
    let list_to_show: Vec<&SourceInfo> = if phys_sources.is_empty() {
        sources.iter().collect()
    } else {
        phys_sources
    };
    if list_to_show.is_empty() {
        container.append(&build_list_note_row(tr(
            locale,
            "未检测到可用麦克风或音频输入设备。",
            "No microphone or audio input devices detected.",
        )));
        return;
    }

    for (idx, src) in list_to_show.into_iter().enumerate() {
        let icon = safe_icon(
            Some("audio-input-microphone-symbolic"),
            "audio-input-microphone-symbolic",
        );
        let disp_name = localize_audio_device_name(&src.description, true, idx, locale);
        let row = build_device_choice_row(&icon, &disp_name, src.is_default, src.volume_percent);
        let Some(btn) = row.button else {
            continue;
        };
        btn.update_property(&[gtk4::accessible::Property::Label(&disp_name)]);

        let src_name = src.name.clone();
        let rt_c = rt.clone();
        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let audio_c = rt_c.audio.clone();
            let target = src_name.clone();
            rt_c.tokio_rt.spawn(async move {
                if let Err(err) = audio_c.set_default_source(&target).await {
                    tracing::warn!(%err, source = %target, "failed setting default audio source");
                }
            });
        });

        container.append(&row.root);
    }
}
