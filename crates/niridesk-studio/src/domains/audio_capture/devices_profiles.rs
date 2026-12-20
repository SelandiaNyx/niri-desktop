//! Domain 4 Submodule (Sub-tab 1 `"devices"`) — Output/Input Device Routing, 150% Over-Amp,
//! Audio Card Profile Switcher (`LDAC`, `AAC`, `SBC-XQ`, Pro Audio, HDMI/DP), and PipeWire
//! Built-in WebRTC Echo-Cancel / Noise Suppression Guard.
//!
//! - **What this file owns**:
//!   1. Card `"audio-master"`: Side-by-side Output | Input `.nd-list` columns — pinned level rows
//!      (icon-only mute + slider + readout), radio-style default sink/source rows, `150%` over-amp.
//!   2. Card `"audio-card-profiles"`: Dynamic `pactl -f json list cards` profile inspector — one
//!      hairline row per card with a compact ellipsizing profile DropDown and, for Bluetooth cards,
//!      an indented `build_segmented` codec line (LDAC / aptX / AAC / SBC-XQ / SBC / HFP).
//!   3. Card `"audio-echo-cancel"`: Isolated `~/.config/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf`
//!      manager (`libpipewire-module-echo-cancel` + WebRTC NS/AGC/HPF/VAD + `monitor.mode`),
//!      graceful `systemctl --user try-restart pipewire.service`, and read-only `EasyEffects` status.
//! - **Does NOT own**: PipeWire clock quantum / USB anti-XRUN guard (`mixer_guard.rs`), per-app
//!   stream mixing (`mixer_guard.rs`), or screenshots/recording/OCR (`capture_record.rs`, `ocr_colors.rs`).
//! - **Fault-isolation boundaries**: Never probes `pactl` synchronously on the UI thread; never
//!   writes PipeWire drop-ins or runs `systemctl` in `read_only_mode` or unit tests; raw hardware
//!   descriptions carry `.nd-user-content` so strict single-language copy auditing stays 100% pure.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, AudioSnapshot, BluetoothCodecKind,
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus, SinkInfo, SourceInfo,
    apply_echo_cancel_guard, default_echo_cancel_conf_path, probe_audio_cards_status,
    probe_echo_cancel_status, set_card_profile,
};

use super::{
    AudioDomainShared, MuteKind, apply_mute_and_overamp_visuals, build_compact_dropdown,
    build_icon_pill, build_list_note_row, build_mute_button, clamp_volume_percent,
    clear_list_after, set_switch_pointer, sync_mute_button,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_disclosure, build_group_label,
    build_list, build_list_row, build_radio_dot, build_section_card, build_segmented,
    build_tile_grid, clear_box_children, make_pill_button, safe_icon, set_badge_state,
    set_pointer,
};
use crate::i18n_helpers::localize_audio_device_name;
use crate::runtime::{StudioInitialData, StudioRuntime};

// ============================================================================
// Card 1 ("audio-master"): Output & Input Device Routing + 150% Over-Amp
// ============================================================================

pub(super) fn build_devices_routing_card(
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
const PROFILE_DROPDOWN_MAX_CHARS: i32 = 24;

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

// ============================================================================
// Card 2 ("audio-card-profiles"): Audio Card Profiles & Bluetooth Codec Switcher
// ============================================================================

pub(super) fn format_card_count_badge(probe: &AudioCardsProbe, loc: UiLocale) -> (BadgeKind, String) {
    if !probe.pactl_available {
        (
            BadgeKind::Warn,
            tr(loc, "音频控制工具缺失", "pactl Unavailable").to_string(),
        )
    } else if !probe.pipewire_online {
        (
            BadgeKind::Warn,
            tr(loc, "PipeWire 离线", "PipeWire Offline").to_string(),
        )
    } else {
        let bt_count = probe.cards.iter().filter(|c| c.is_bluetooth()).count();
        let txt = match (loc, bt_count) {
            (UiLocale::ZhCn, 0) => format!("{} 张声卡", probe.cards.len()),
            (UiLocale::ZhCn, b) => format!("{} 张声卡 · {b} 蓝牙", probe.cards.len()),
            (UiLocale::EnUs, 0) => format!("{} Cards", probe.cards.len()),
            (UiLocale::EnUs, b) => format!("{} Cards · {b} BT", probe.cards.len()),
        };
        (BadgeKind::Accent, txt)
    }
}

/// Format an `AudioCardProfileInfo` strictly in the active single language.
/// Returns `(localized_label, needs_user_content_class)` so exotic vendor profile names still
/// pass strict `validate_single_language_copy` without leaking untranslated English words.
pub(super) fn localize_card_profile_label(
    profile: &AudioCardProfileInfo,
    loc: UiLocale,
) -> (String, bool) {
    let name_low = profile.name.trim().to_ascii_lowercase();
    if name_low == "off" {
        return (tr(loc, "已关闭", "Off").to_string(), false);
    }
    if name_low == "pro-audio" {
        return (
            tr(loc, "专业音频模式", "Pro Audio").to_string(),
            false,
        );
    }
    if let Some(codec) = profile.bluetooth_codec {
        let label = match (codec, loc) {
            (BluetoothCodecKind::Ldac, UiLocale::ZhCn) => "高解析音频 (A2DP · LDAC)",
            (BluetoothCodecKind::Ldac, UiLocale::EnUs) => "High Fidelity (A2DP · LDAC)",
            (BluetoothCodecKind::AptxHd, UiLocale::ZhCn) => "高清音频 (A2DP · aptX-HD)",
            (BluetoothCodecKind::AptxHd, UiLocale::EnUs) => "High Fidelity (A2DP · aptX-HD)",
            (BluetoothCodecKind::Aptx, UiLocale::ZhCn) => "低延迟音频 (A2DP · aptX)",
            (BluetoothCodecKind::Aptx, UiLocale::EnUs) => "High Fidelity (A2DP · aptX)",
            (BluetoothCodecKind::Aac, UiLocale::ZhCn) => "高品质音频 (A2DP · AAC)",
            (BluetoothCodecKind::Aac, UiLocale::EnUs) => "High Fidelity (A2DP · AAC)",
            (BluetoothCodecKind::SbcXq, UiLocale::ZhCn) => "增强带宽 (A2DP · SBC-XQ)",
            (BluetoothCodecKind::SbcXq, UiLocale::EnUs) => "High Fidelity (A2DP · SBC-XQ)",
            (BluetoothCodecKind::Sbc, UiLocale::ZhCn) => "标准兼容 (A2DP · SBC)",
            (BluetoothCodecKind::Sbc, UiLocale::EnUs) => "Standard Playback (A2DP · SBC)",
            (BluetoothCodecKind::HeadsetUnit, UiLocale::ZhCn) => "语音通话模式 (HFP/HSP)",
            (BluetoothCodecKind::HeadsetUnit, UiLocale::EnUs) => "Handsfree Headset (HFP/HSP)",
            (BluetoothCodecKind::Other, UiLocale::ZhCn) => "蓝牙立体声 (A2DP)",
            (BluetoothCodecKind::Other, UiLocale::EnUs) => "Bluetooth Stereo (A2DP)",
        };
        return (label.to_string(), false);
    }

    if name_low.contains("hdmi") {
        let has_in = name_low.contains("+input:");
        let txt = if name_low.contains("surround71") || name_low.contains("surround-71") {
            if has_in {
                tr(loc, "HDMI/DP 7.1 环绕输出 + 麦克风", "HDMI/DP Surround 7.1 + Input")
            } else {
                tr(loc, "HDMI/DP 7.1 环绕声输出", "HDMI/DP Surround 7.1")
            }
        } else if name_low.contains("surround") {
            if has_in {
                tr(loc, "HDMI/DP 5.1 环绕输出 + 麦克风", "HDMI/DP Surround 5.1 + Input")
            } else {
                tr(loc, "HDMI/DP 5.1 环绕声输出", "HDMI/DP Surround 5.1")
            }
        } else if has_in {
            tr(loc, "HDMI/DP 数字立体声 + 麦克风", "HDMI/DP Digital Stereo + Input")
        } else {
            tr(loc, "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo")
        };
        let suffix = name_low
            .split("extra")
            .nth(1)
            .and_then(|s| s.split('+').next())
            .and_then(|n| n.parse::<u32>().ok())
            .map(|n| n + 1);
        return match suffix {
            Some(port_num) => (format!("{txt} #{port_num}"), false),
            None => (txt.to_string(), false),
        };
    }

    if name_low.contains("iec958") || name_low.contains("spdif") {
        let txt = if name_low.contains("ac3") {
            tr(loc, "数字光纤 5.1 环绕输出", "Digital Optical 5.1 (IEC958)")
        } else if name_low.contains("+input:") {
            tr(loc, "数字光纤立体声双工", "Digital Optical Duplex (IEC958)")
        } else {
            tr(loc, "数字光纤立体声输出", "Digital Optical Output (IEC958)")
        };
        return (txt.to_string(), false);
    }

    if name_low == "output:analog-stereo+input:analog-stereo" {
        return (
            tr(loc, "模拟立体声双工 (输出 + 麦克风)", "Analog Stereo Duplex").to_string(),
            false,
        );
    }
    if name_low == "output:analog-stereo" {
        return (
            tr(loc, "模拟立体声输出", "Analog Stereo Output").to_string(),
            false,
        );
    }
    if name_low == "input:analog-stereo" {
        return (
            tr(loc, "模拟立体声麦克风输入", "Analog Stereo Input").to_string(),
            false,
        );
    }
    if name_low.contains("analog-surround") {
        let ch = if name_low.contains("51") {
            "5.1"
        } else if name_low.contains("41") {
            "4.1"
        } else if name_low.contains("40") {
            "4.0"
        } else if name_low.contains("21") {
            "2.1"
        } else {
            "5.1"
        };
        let txt = match (loc, name_low.contains("+input:")) {
            (UiLocale::ZhCn, true) => format!("模拟 {ch} 环绕输出 + 麦克风"),
            (UiLocale::ZhCn, false) => format!("模拟 {ch} 环绕声输出"),
            (UiLocale::EnUs, true) => format!("Analog Surround {ch} + Input"),
            (UiLocale::EnUs, false) => format!("Analog Surround {ch}"),
        };
        return (txt, false);
    }

    (profile.description.clone(), true)
}

pub(super) fn build_card_profiles_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "声卡配置与蓝牙编码器",
            "Audio Card Profiles & Bluetooth Codecs",
        ),
        Some(tr(
            loc,
            "切换每张声卡的输出输入工作模式，支持专业音频、HDMI/DP 环绕声及蓝牙 LDAC / aptX / AAC / SBC-XQ 编码。",
            "Switch active card profiles including Pro Audio, HDMI/DP surround, and Bluetooth LDAC / aptX / AAC / SBC-XQ codecs.",
        )),
    );

    let card_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    card_badge.add_css_class("nd-badge");
    card_badge.add_css_class("nd-tabular");

    let refresh_btn = build_icon_pill(
        "view-refresh-symbolic",
        "emblem-synchronizing-symbolic",
        tr(loc, "重新扫描声卡与蓝牙编码器", "Rescan audio cards and Bluetooth codecs"),
    );
    actions.append(&card_badge);
    actions.append(&refresh_btn);

    let list_box = build_list();
    body.append(&list_box);

    let last_sig: Rc<RefCell<Option<Vec<String>>>> = Rc::new(RefCell::new(None));
    let probed_once = Rc::new(Cell::new(false));
    let probe_seq = Rc::new(Cell::new(0_u64));

    let trigger_probe: Rc<dyn Fn()>;
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let badge_w = card_badge.clone();
        let list_w = list_box.clone();
        let probed_r = Rc::clone(&probed_once);
        let seq_r = Rc::clone(&probe_seq);

        let render_probe: Rc<dyn Fn(&AudioCardsProbe)> = {
            let rt_r = rt_c.clone();
            let coord_r = coord_c.clone();
            let shared_r = shared_c.clone();
            let bw = badge_w.clone();
            let lw = list_w.clone();

            Rc::new(move |probe: &AudioCardsProbe| {
                let (kind, b_txt) = format_card_count_badge(probe, loc);
                set_badge_state(&bw, kind, &b_txt);
                clear_box_children(&lw);

                if !probe.pactl_available {
                    lw.append(&build_list_note_row(tr(
                        loc,
                        "未检测到音频控制工具，无法读取声卡配置文件。",
                        "pactl was not found in PATH; card profile controls are unavailable.",
                    )));
                    return;
                }
                if !probe.pipewire_online {
                    lw.append(&build_list_note_row(tr(
                        loc,
                        "PipeWire 音频服务当前离线，请启动用户音频服务后刷新。",
                        "PipeWire daemon is currently offline; start PipeWire and refresh.",
                    )));
                    return;
                }
                if probe.cards.is_empty() {
                    lw.append(&build_list_note_row(tr(
                        loc,
                        "当前未发现可用的硬件或蓝牙声卡。",
                        "No hardware or Bluetooth audio cards were detected.",
                    )));
                    return;
                }

                for card_info in &probe.cards {
                    let row = build_single_card_profile_row(
                        card_info,
                        &rt_r,
                        &coord_r,
                        &shared_r,
                        loc,
                    );
                    lw.append(&row);
                }
            })
        };

        let render_for_probe = Rc::clone(&render_probe);
        trigger_probe = Rc::new(move || {
            if rt_c.read_only_mode {
                set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
                clear_box_children(&list_w);
                list_w.append(&build_list_note_row(tr(
                    loc,
                    "只读预览模式下不实时扫描音频声卡。",
                    "Audio card profile probing is paused in read-only preview mode.",
                )));
                return;
            }
            probed_r.set(true);
            let my_seq = seq_r.get().wrapping_add(1);
            seq_r.set(my_seq);
            let seq_check = Rc::clone(&seq_r);
            let render_done = Rc::clone(&render_for_probe);
            coord_c.spawn_scoped(&rt_c, probe_audio_cards_status(), move |probe| {
                if seq_check.get() == my_seq {
                    render_done(&probe);
                }
            });
        });
    }

    *shared.refresh_cards_hook.borrow_mut() = Some(Rc::clone(&trigger_probe));

    // Initial load
    trigger_probe();

    // Auto-refresh card profiles whenever sink/source list topology changes (e.g. Bluetooth plug/unplug)
    {
        let sig_ref = Rc::clone(&last_sig);
        let trig = Rc::clone(&trigger_probe);
        let probed_r = Rc::clone(&probed_once);
        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            let mut sig: Vec<String> = snap.sinks.iter().map(|s| s.name.clone()).collect();
            sig.extend(snap.sources.iter().filter(|s| !s.is_monitor).map(|s| s.name.clone()));
            let mut guard = sig_ref.borrow_mut();
            let changed = match &*guard {
                None => {
                    *guard = Some(sig);
                    false
                }
                Some(prev) => {
                    if *prev != sig {
                        *guard = Some(sig);
                        true
                    } else {
                        false
                    }
                }
            };
            if changed && probed_r.get() {
                trig();
            }
        }));
    }

    {
        let trig = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| {
            trig();
        });
    }

    card
}

fn build_single_card_profile_row(
    card_info: &AudioCardInfo,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    // One hairline-separated `.nd-row` unit per card: the headline line (icon | name + bus/profile
    // caption | compact profile DropDown) plus, for Bluetooth cards, an indented codec segmented line.
    let box_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    box_card.add_css_class("nd-row");

    let mut sub_parts: Vec<String> = vec![card_info.bus.label(loc.is_zh()).to_string()];
    let mut sub_is_user = false;
    if let Some(active_prof) = card_info.active_profile_info() {
        let (prof_txt, is_user) = localize_card_profile_label(active_prof, loc);
        sub_parts.push(prof_txt);
        sub_is_user |= is_user;
    }
    if let Some(ref bt_addr) = card_info.bluetooth_address {
        sub_parts.push(bt_addr.clone());
        sub_is_user = true;
    }
    let subtitle = sub_parts.join(" · ");

    let head = build_list_row(None, &card_info.description, Some(&subtitle), false);
    // The outer unit owns `.nd-row` padding + hairline; the inner headline line must not double it.
    head.root.remove_css_class("nd-row");
    head.title.add_css_class("nd-user-content");
    if sub_is_user && let Some(ref sub_lbl) = head.subtitle {
        sub_lbl.add_css_class("nd-user-content");
    }
    if let Some(inner) = head.root.downcast_ref::<gtk4::Box>() {
        let icon = safe_icon(card_info.icon_name.as_deref(), card_info.bus.icon_name());
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        icon.set_valign(gtk4::Align::Center);
        inner.prepend(&icon);
    }
    box_card.append(&head.root);

    // Quick Bluetooth Codec segmented switcher (only for Bluetooth cards with >=1 codec profile)
    let bt_codec_profiles: Vec<&AudioCardProfileInfo> = card_info
        .profiles
        .iter()
        .filter(|p| (p.available || p.active) && p.bluetooth_codec.is_some())
        .collect();
    if card_info.is_bluetooth() && !bt_codec_profiles.is_empty() {
        let codec_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        // Align under the card name (16px icon + 10px row spacing).
        codec_line.set_margin_start(26);
        let codec_lbl = gtk4::Label::new(Some(tr(loc, "蓝牙编码器", "Codec")));
        codec_lbl.add_css_class("nd-caption");
        codec_lbl.set_valign(gtk4::Align::Center);
        codec_line.append(&codec_lbl);

        // `(profile_name, short_label)` owned for the async apply closure.
        let codec_specs: Rc<Vec<(String, String)>> = Rc::new(
            bt_codec_profiles
                .iter()
                .map(|p| {
                    let short = match p.bluetooth_codec {
                        Some(BluetoothCodecKind::AptxHd) => "aptX HD".to_string(),
                        Some(kind) => kind.short_label().to_string(),
                        None => "A2DP".to_string(),
                    };
                    (p.name.clone(), short)
                })
                .collect(),
        );
        // Tooltips use the localized profile label (never raw vendor descriptions) so the strict
        // single-language audit stays clean.
        let codec_tips: Vec<Option<String>> = bt_codec_profiles
            .iter()
            .map(|p| {
                let (txt, is_user) = localize_card_profile_label(p, loc);
                (!is_user).then_some(txt)
            })
            .collect();
        let opts: Vec<(usize, &str, Option<&str>)> = codec_specs
            .iter()
            .zip(codec_tips.iter())
            .enumerate()
            .map(|(i, ((_, short), tip))| (i, short.as_str(), tip.as_deref()))
            .collect();
        let active_idx = bt_codec_profiles
            .iter()
            .position(|p| p.active)
            .unwrap_or(usize::MAX);

        let line_weak = codec_line.downgrade();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let c_name = card_info.name.clone();
        let specs_c = Rc::clone(&codec_specs);
        let seg = build_segmented(&opts, active_idx, move |idx| {
            if rt_c.read_only_mode {
                return;
            }
            let Some((p_name, short)) = specs_c.get(idx).cloned() else {
                return;
            };
            if let Some(line) = line_weak.upgrade() {
                line.set_sensitive(false);
            }
            let line_done = line_weak.clone();
            let audio_c = rt_c.audio.clone();
            let sh = shared_c.clone();
            let cd = coord_c.clone();
            let cn = c_name.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let res = set_card_profile(&cn, &p_name).await.map_err(|e| e.to_string());
                    let snap = audio_c.refresh_snapshot().await.ok();
                    (res, snap)
                },
                move |(res, snap_opt)| {
                    if let Some(line) = line_done.upgrade() {
                        line.set_sensitive(true);
                    }
                    match res {
                        Ok(()) => {
                            cd.toast(&match loc {
                                UiLocale::ZhCn => format!("已切换蓝牙编码器：{short}"),
                                UiLocale::EnUs => format!("Switched codec to {short}"),
                            });
                        }
                        Err(err) => {
                            cd.toast(&match loc {
                                UiLocale::ZhCn => format!("切换声卡配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed switching profile: {err}"),
                            });
                        }
                    }
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                    sh.trigger_cards_refresh();
                },
            );
        });
        // Codec identifiers (LDAC / aptX / SBC-XQ) are technical tokens, not UI copy.
        seg.container.add_css_class("nd-user-content");
        if rt.read_only_mode {
            seg.set_sensitive(false);
        }
        codec_line.append(&seg.container);
        box_card.append(&codec_line);
    }

    // Full Card Profile Selector (compact ellipsizing DropDown in the headline's trailing slot)
    let selectable_profiles: Vec<&AudioCardProfileInfo> = card_info
        .profiles
        .iter()
        .filter(|p| p.available || p.active)
        .collect();
    if !selectable_profiles.is_empty() {
        let mut labels: Vec<String> = Vec::with_capacity(selectable_profiles.len());
        let mut prof_names: Vec<String> = Vec::with_capacity(selectable_profiles.len());
        let mut active_idx = 0_u32;
        let mut any_unlocalized = false;
        for (i, p) in selectable_profiles.iter().enumerate() {
            let (lbl_txt, is_user) = localize_card_profile_label(p, loc);
            if is_user {
                any_unlocalized = true;
            }
            let safe_txt = if is_user && loc.is_zh() {
                format!("{} ({})", tr(loc, "声卡模式", "Profile"), p.name)
            } else {
                lbl_txt
            };
            labels.push(safe_txt);
            prof_names.push(p.name.clone());
            if p.active {
                active_idx = i as u32;
            }
        }
        let dd = build_compact_dropdown(&labels, PROFILE_DROPDOWN_MAX_CHARS);
        if any_unlocalized {
            dd.add_css_class("nd-user-content");
        }
        dd.set_tooltip_text(Some(tr(loc, "切换声卡工作模式", "Switch card profile")));
        dd.update_property(&[gtk4::accessible::Property::Label(tr(
            loc,
            "声卡工作模式",
            "Audio Card Profile",
        ))]);
        if rt.read_only_mode {
            dd.set_sensitive(false);
        }

        let sup = Rc::new(Cell::new(true));
        dd.set_selected(active_idx);
        sup.set(false);

        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let c_name = card_info.name.clone();
        let sup_c = Rc::clone(&sup);
        dd.connect_selected_notify(move |combo| {
            if sup_c.get() || rt_c.read_only_mode {
                return;
            }
            let pos = combo.selected() as usize;
            let Some(target_profile) = prof_names.get(pos).cloned() else {
                return;
            };
            combo.set_sensitive(false);
            let combo_done = combo.clone();
            let audio_c = rt_c.audio.clone();
            let sh = shared_c.clone();
            let cd = coord_c.clone();
            let cn = c_name.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let res = set_card_profile(&cn, &target_profile)
                        .await
                        .map_err(|e| e.to_string());
                    let snap = audio_c.refresh_snapshot().await.ok();
                    (res, snap)
                },
                move |(res, snap_opt)| {
                    combo_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            cd.toast(tr(
                                loc,
                                "已应用新的声卡配置文件。",
                                "Applied audio card profile.",
                            ));
                        }
                        Err(err) => {
                            cd.toast(&match loc {
                                UiLocale::ZhCn => format!("切换声卡配置文件失败：{err}"),
                                UiLocale::EnUs => format!("Failed setting card profile: {err}"),
                            });
                        }
                    }
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                    sh.trigger_cards_refresh();
                },
            );
        });

        head.trailing.append(&dd);
    }

    box_card
}

// ============================================================================
// Card 3 ("audio-echo-cancel"): PipeWire Echo-Cancel & Noise Suppression Guard
// ============================================================================

pub(super) fn format_echo_cancel_badge(
    st: &EchoCancelStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if !st.is_supported() {
        (BadgeKind::Warn, tr(loc, "模块缺失", "Module Missing"))
    } else if st.conf_installed && st.runtime_node_active {
        (BadgeKind::Ok, tr(loc, "已启用 · 运行中", "Active"))
    } else if st.conf_installed {
        (
            BadgeKind::Accent,
            tr(loc, "已配置 · 待重载", "Configured · Reload Pending"),
        )
    } else {
        (BadgeKind::Neutral, tr(loc, "未启用", "Disabled"))
    }
}

pub(super) fn format_easyeffects_badge(
    ee: &EasyEffectsStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if ee.running {
        (BadgeKind::Ok, tr(loc, "EasyEffects 运行中", "EasyEffects Running"))
    } else if ee.installed {
        (
            BadgeKind::Neutral,
            tr(loc, "EasyEffects 已安装", "EasyEffects Installed"),
        )
    } else {
        (
            BadgeKind::Neutral,
            tr(loc, "未安装 EasyEffects", "EasyEffects Not Installed"),
        )
    }
}

pub(super) fn build_echo_cancel_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "PipeWire 原生降噪与回声消除",
            "PipeWire Built-in Echo Cancellation & Noise Suppression",
        ),
        Some(tr(
            loc,
            "使用 PipeWire 内置 WebRTC 声学处理模块消除环境底噪与扬声器回声，无需任何第三方依赖或额外后台。",
            "Use PipeWire's native WebRTC AEC module for microphone noise suppression and echo cancellation with zero external dependencies.",
        )),
    );

    let status_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    status_badge.add_css_class("nd-badge");
    let main_switch = gtk4::Switch::new();
    main_switch.set_valign(gtk4::Align::Center);
    main_switch.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "PipeWire 降噪与回声消除开关",
        "PipeWire echo-cancel and noise suppression switch",
    ))]);
    set_switch_pointer(&main_switch);
    if runtime.read_only_mode {
        main_switch.set_sensitive(false);
        main_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    actions.append(&status_badge);
    actions.append(&main_switch);

    // WebRTC DSP tuning toggles (progressive disclosure: collapsed by default)
    let opts_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    let apply_btn = make_pill_button(
        tr(loc, "应用并重载 PipeWire", "Apply & Reload PipeWire"),
        false,
    );
    if runtime.read_only_mode {
        apply_btn.set_sensitive(false);
    }

    let make_opt_check = |label_zh: &'static str, label_en: &'static str, init: bool| {
        let chk = gtk4::CheckButton::with_label(tr(loc, label_zh, label_en));
        chk.set_active(init);
        set_pointer(&chk);
        chk
    };
    let chk_ns = make_opt_check(
        "背景噪声抑制 (消除风扇与键盘底噪)",
        "Background Noise Suppression",
        true,
    );
    let chk_monitor = make_opt_check(
        "监听主输出防回声 (不额外增加虚拟扬声器)",
        "Monitor Default Output (Avoid Duplicate Sink)",
        true,
    );
    let chk_agc = make_opt_check(
        "自动麦克风增益均衡",
        "Automatic Gain Control",
        true,
    );
    let chk_hpf_vad = make_opt_check(
        "高通低频滤波与人声活动检测",
        "High-Pass Filter & Voice Detection",
        true,
    );

    let checks_grid = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(14)
        .row_spacing(6)
        .hexpand(true)
        .build();
    for chk in [&chk_ns, &chk_monitor, &chk_agc, &chk_hpf_vad] {
        let fbc = gtk4::FlowBoxChild::new();
        fbc.set_focusable(false);
        fbc.set_child(Some(chk));
        checks_grid.insert(&fbc, -1);
    }
    opts_box.append(&checks_grid);

    let conf_path_text: Rc<RefCell<String>> = Rc::new(RefCell::new(
        default_echo_cancel_conf_path().display().to_string(),
    ));
    let conf_path_lbl = gtk4::Label::new(Some(&format!(
        "{} {}",
        tr(loc, "独立配置文件：", "Drop-in path:"),
        conf_path_text.borrow()
    )));
    conf_path_lbl.add_css_class("nd-caption");
    conf_path_lbl.add_css_class("nd-tabular");
    conf_path_lbl.add_css_class("nd-user-content");
    conf_path_lbl.set_halign(gtk4::Align::Fill);
    conf_path_lbl.set_hexpand(true);
    conf_path_lbl.set_xalign(0.0);
    conf_path_lbl.set_single_line_mode(true);
    conf_path_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
    conf_path_lbl.set_width_chars(1);

    let copy_path_btn = build_icon_pill(
        "edit-copy-symbolic",
        "edit-copy-symbolic",
        tr(loc, "复制配置文件路径", "Copy drop-in path"),
    );
    {
        let path_ref = Rc::clone(&conf_path_text);
        let coord_c = coord.clone();
        copy_path_btn.connect_clicked(move |_| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&path_ref.borrow());
            }
            coord_c.toast(tr(loc, "已复制配置文件路径。", "Copied drop-in path."));
        });
    }

    let path_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    path_row.append(&conf_path_lbl);
    path_row.append(&copy_path_btn);
    path_row.append(&apply_btn);
    opts_box.append(&path_row);

    let opts_disclosure = build_disclosure(
        tr(loc, "WebRTC 声学处理参数", "WebRTC Processing Options"),
        None,
        false,
        &opts_box,
    );
    body.append(&opts_disclosure);

    // EasyEffects read-only compatibility row (single calm list row, no nested subcard)
    let ee_list = build_list();
    let ee_row = build_list_row(
        Some("audio-x-generic-symbolic"),
        tr(
            loc,
            "EasyEffects 兼容检测（只读）",
            "EasyEffects Detection (Read-Only)",
        ),
        Some(tr(
            loc,
            "检测系统中是否安装了第三方 EasyEffects，避免双重降噪导致人声失真。",
            "Detects whether third-party EasyEffects is installed or running to avoid double noise suppression.",
        )),
        false,
    );
    let ee_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    ee_badge.add_css_class("nd-badge");
    ee_row.trailing.append(&ee_badge);
    ee_list.append(&ee_row.root);
    body.append(&ee_list);
    let ee_desc = ee_row
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));

    let suppress_sw = Rc::new(Cell::new(false));
    let render_status = {
        let sb = status_badge.clone();
        let sw = main_switch.clone();
        let sup = Rc::clone(&suppress_sw);
        let ns_w = chk_ns.clone();
        let mon_w = chk_monitor.clone();
        let agc_w = chk_agc.clone();
        let hv_w = chk_hpf_vad.clone();
        let grid_w = checks_grid;
        let app_btn = apply_btn.clone();
        let eb = ee_badge.clone();
        let ed = ee_desc;
        let path_w = conf_path_lbl;
        let path_txt = Rc::clone(&conf_path_text);
        let ro_mode = runtime.read_only_mode;

        Rc::new(move |st: &EchoCancelStatus| {
            sup.set(true);
            sw.set_active(st.conf_installed);
            ns_w.set_active(st.options.noise_suppression);
            mon_w.set_active(st.options.monitor_mode);
            agc_w.set_active(st.options.gain_control);
            hv_w.set_active(st.options.high_pass_filter || st.options.voice_detection);
            sup.set(false);

            let supported = st.is_supported();
            let controls_ok = !ro_mode && supported;
            sw.set_sensitive(controls_ok);
            grid_w.set_sensitive(controls_ok);
            if !supported {
                let miss_tip = tr(
                    loc,
                    "当前系统未检测到 PipeWire echo-cancel / WebRTC 模块，相关开关已禁用。",
                    "PipeWire echo-cancel / WebRTC module was not detected; controls are disabled.",
                );
                sw.set_tooltip_text(Some(miss_tip));
                grid_w.set_tooltip_text(Some(miss_tip));
            } else {
                sw.set_tooltip_text(None);
                grid_w.set_tooltip_text(None);
            }

            let (kind, b_txt) = format_echo_cancel_badge(st, loc);
            set_badge_state(&sb, kind, b_txt);
            app_btn.set_sensitive(controls_ok && st.conf_installed);
            *path_txt.borrow_mut() = st.conf_path.display().to_string();
            path_w.set_text(&format!(
                "{} {}",
                tr(loc, "独立配置文件：", "Drop-in path:"),
                st.conf_path.display()
            ));
            path_w.set_tooltip_text(Some(&st.conf_path.display().to_string()));

            let (ee_kind, ee_txt) = format_easyeffects_badge(&st.easyeffects, loc);
            set_badge_state(&eb, ee_kind, ee_txt);
            let ee_msg = if st.easyeffects.running && st.conf_installed {
                tr(
                    loc,
                    "EasyEffects 当前也在运行；建议只保留一种麦克风降噪方案以获得更清晰音质。",
                    "EasyEffects is also running; consider keeping only one active denoiser to preserve voice clarity.",
                )
            } else if st.easyeffects.installed {
                tr(
                    loc,
                    "已检测到 EasyEffects，当前无需改动即可与本机原生模块各自独立存在。",
                    "EasyEffects is installed; it stays isolated and untouched by NiriDesk's PipeWire drop-in.",
                )
            } else {
                tr(
                    loc,
                    "未检测到 EasyEffects，直接使用 PipeWire 原生 WebRTC 降噪与回声消除即可。",
                    "EasyEffects is not installed; PipeWire's built-in WebRTC engine handles noise suppression directly.",
                )
            };
            ed.set_text(ee_msg);
            ed.set_tooltip_text(Some(ee_msg));
        })
    };

    if !runtime.read_only_mode {
        let rt_init = runtime.clone();
        let render_init = Rc::clone(&render_status);
        coord.spawn_scoped(&rt_init, probe_echo_cancel_status(), move |st| {
            render_init(&st);
        });
    } else {
        set_badge_state(&status_badge, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
        set_badge_state(&ee_badge, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
    }

    let collect_opts = {
        let ns_w = chk_ns;
        let mon_w = chk_monitor;
        let agc_w = chk_agc;
        let hv_w = chk_hpf_vad;
        Rc::new(move || EchoCancelOptions {
            noise_suppression: ns_w.is_active(),
            gain_control: agc_w.is_active(),
            high_pass_filter: hv_w.is_active(),
            voice_detection: hv_w.is_active(),
            monitor_mode: mon_w.is_active(),
        })
    };

    let run_apply = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let render_fn = Rc::clone(&render_status);
        let sw_w = main_switch.clone();
        let app_w = apply_btn.clone();
        let opts_fn = Rc::clone(&collect_opts);

        Rc::new(move |enable: bool| {
            if rt.read_only_mode {
                return;
            }
            sw_w.set_sensitive(false);
            app_w.set_sensitive(false);
            let opts = opts_fn();
            let render_done = Rc::clone(&render_fn);
            let cd = coord_c.clone();
            let sh = shared_c.clone();
            let audio_c = rt.audio.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = apply_echo_cancel_guard(enable, opts)
                        .await
                        .map_err(|e| e.to_string());
                    let st = probe_echo_cancel_status().await;
                    let snap = audio_c.refresh_snapshot().await.ok();
                    (res, st, snap)
                },
                move |(res, st, snap_opt)| {
                    render_done(&st);
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                    match res {
                        Ok(outcome) => {
                            let msg = if outcome.enabled {
                                if outcome.service_restarted {
                                    tr(
                                        loc,
                                        "已启用 PipeWire 降噪与回声消除并重载服务。",
                                        "Enabled PipeWire noise suppression and reloaded pipewire.service.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "已保存 PipeWire 降噪配置；未检测到 systemd 用户会话，重新登录或重启 PipeWire 后生效。",
                                        "Saved PipeWire echo-cancel drop-in; systemd user session unavailable, restart PipeWire to apply.",
                                    )
                                }
                            } else if outcome.service_restarted {
                                tr(
                                    loc,
                                    "已关闭 PipeWire 降噪与回声消除并重载服务。",
                                    "Disabled PipeWire echo-cancel drop-in and reloaded pipewire.service.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已移除 PipeWire 降噪配置文件。",
                                    "Removed PipeWire echo-cancel drop-in configuration.",
                                )
                            };
                            cd.toast(msg);
                        }
                        Err(err) => {
                            // Keep `render_done(&st)` authoritative so switch/apply states reflect
                            // actual disk state even on partial failures.
                            cd.toast(&match loc {
                                UiLocale::ZhCn => format!("更新降噪配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating echo-cancel config: {err}"),
                            });
                        }
                    }
                },
            );
        })
    };

    {
        let sup = Rc::clone(&suppress_sw);
        let rt = runtime.clone();
        let apply_fn = Rc::clone(&run_apply);
        main_switch.connect_state_set(move |sw, active| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            let heading = if active {
                tr(loc, "启用降噪并重载 PipeWire", "Enable Echo-Cancel & Reload PipeWire")
            } else {
                tr(loc, "关闭降噪并重载 PipeWire", "Disable Echo-Cancel & Reload PipeWire")
            };
            let body = tr(
                loc,
                "应用 PipeWire 独立降噪配置将重启 pipewire.service，当前音频播放与通话会短暂中断 1–2 秒。",
                "Applying the PipeWire echo-cancel drop-in restarts pipewire.service and briefly interrupts active audio for 1-2 seconds.",
            );
            let accept = tr(loc, "应用并重载", "Apply & Reload");
            let apply_cf = Rc::clone(&apply_fn);
            crate::domains::confirm_action(Some(sw), heading, body, accept, move || {
                apply_cf(active);
            });
            glib::Propagation::Stop
        });
    }

    {
        let sw_w = main_switch;
        let apply_fn = Rc::clone(&run_apply);
        apply_btn.connect_clicked(move |_| {
            if sw_w.is_active() {
                apply_fn(true);
            }
        });
    }

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::AudioCardBus;
    use std::path::PathBuf;

    #[test]
    fn card_profile_labels_and_badges_pass_single_language_audit() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };

            for (pactl_ok, pw_ok, bt) in [
                (false, false, false),
                (true, false, false),
                (true, true, false),
                (true, true, true),
            ] {
                let probe = AudioCardsProbe {
                    pactl_available: pactl_ok,
                    pipewire_online: pw_ok,
                    cards: if pw_ok && bt {
                        vec![AudioCardInfo {
                            index: 1,
                            name: "bluez_card.11_22_33_44_55_66".into(),
                            description: "Test BT".into(),
                            driver: "bluez5".into(),
                            bus: AudioCardBus::Bluetooth,
                            bus_raw: Some("bluetooth".into()),
                            icon_name: None,
                            active_profile: Some("a2dp-sink-ldac".into()),
                            bluetooth_address: Some("11:22:33:44:55:66".into()),
                            profiles: vec![],
                        }]
                    } else {
                        vec![]
                    },
                    error: None,
                };
                let (_k, txt) = format_card_count_badge(&probe, loc);
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, &txt),
                    Ok(()),
                    "badge failed: {txt:?}"
                );
            }

            let sample_profiles = [
                ("off", None),
                ("pro-audio", None),
                ("a2dp-sink-ldac", Some(BluetoothCodecKind::Ldac)),
                ("a2dp-sink-aptx_hd", Some(BluetoothCodecKind::AptxHd)),
                ("a2dp-sink-aptx", Some(BluetoothCodecKind::Aptx)),
                ("a2dp-sink-aac", Some(BluetoothCodecKind::Aac)),
                ("a2dp-sink-sbc_xq", Some(BluetoothCodecKind::SbcXq)),
                ("a2dp-sink-sbc", Some(BluetoothCodecKind::Sbc)),
                ("headset-head-unit", Some(BluetoothCodecKind::HeadsetUnit)),
                ("output:hdmi-stereo", None),
                ("output:hdmi-surround71-extra1", None),
                ("output:analog-stereo+input:analog-stereo", None),
                ("output:iec958-ac3-surround-51", None),
            ];
            for (name, codec) in sample_profiles {
                let p = AudioCardProfileInfo {
                    name: name.into(),
                    description: name.into(),
                    sinks: 1,
                    sources: 0,
                    priority: 100,
                    available: true,
                    active: false,
                    bluetooth_codec: codec,
                };
                let (txt, is_user) = localize_card_profile_label(&p, loc);
                assert!(!is_user, "expected known profile {name} to be localized");
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, &txt),
                    Ok(()),
                    "profile label failed ({loc}): {txt:?}"
                );
            }

            for (installed, active, mod_ok) in [
                (false, false, false),
                (false, false, true),
                (true, false, true),
                (true, true, true),
            ] {
                let st = EchoCancelStatus {
                    conf_installed: installed,
                    conf_path: PathBuf::from("/tmp/52-niridesk-echo-cancel.conf"),
                    module_available: mod_ok,
                    webrtc_aec_available: mod_ok,
                    runtime_node_active: active,
                    options: EchoCancelOptions::default(),
                    easyeffects: EasyEffectsStatus {
                        installed: true,
                        binary_path: Some(PathBuf::from("/usr/bin/easyeffects")),
                        flatpak_installed: false,
                        running: active,
                    },
                };
                let (_ek, etxt) = format_echo_cancel_badge(&st, loc);
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, etxt),
                    Ok(())
                );
                let (_eek, eetxt) = format_easyeffects_badge(&st.easyeffects, loc);
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, eetxt),
                    Ok(())
                );
            }
        }
    }
}
