//! Domain 4 Submodule (Sub-tab 1 `"devices"`) — Output/Input Device Routing, 150% Over-Amp,
//! Audio Card Profile Switcher (`LDAC`, `AAC`, `SBC-XQ`, Pro Audio, HDMI/DP), and PipeWire
//! Built-in WebRTC Echo-Cancel / Noise Suppression Guard.
//!
//! - **What this file owns**:
//!   1. Card `"audio-master"`: Master output volume/mute/`150%` over-amplification, default output
//!      sink cards, microphone input gain/mute, and default input source cards.
//!   2. Card `"audio-card-profiles"`: Dynamic `pactl -f json list cards` profile inspector with
//!      1-click Bluetooth A2DP/HFP codec pills and full per-card profile selector dropdowns.
//!   3. Card `"audio-echo-cancel"`: Isolated `~/.config/pipewire/pipewire.conf.d/52-selandia-echo-cancel.conf`
//!      manager (`libpipewire-module-echo-cancel` + WebRTC NS/AGC/HPF/VAD + `monitor.mode`),
//!      graceful `systemctl --user try-restart pipewire.service`, and read-only `EasyEffects` status.
//! - **Does NOT own**: PipeWire clock quantum / USB anti-XRUN guard (`mixer_guard.rs`), per-app
//!   stream mixing (`mixer_guard.rs`), or screenshots/recording/OCR (`capture_record.rs`, `ocr_colors.rs`).
//! - **Fault-isolation boundaries**: Never probes `pactl` synchronously on the UI thread; never
//!   writes PipeWire drop-ins or runs `systemctl` in `read_only_mode` or unit tests; raw hardware
//!   descriptions carry `.nyx-user-content` so strict single-language copy auditing stays 100% pure.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, AudioSnapshot, BluetoothCodecKind,
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus, SinkInfo, SourceInfo,
    apply_echo_cancel_guard, default_echo_cancel_conf_path, probe_audio_cards_status,
    probe_echo_cancel_status, set_card_profile,
};

use super::{
    AudioDomainShared, apply_mute_and_overamp_visuals, clamp_volume_percent,
    configure_flow_unfocusable, set_switch_pointer,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    make_pill_button, safe_icon, set_badge_state, set_pointer,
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
    overamp_lbl.add_css_class("nyx-caption");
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

    let refresh_btn = make_pill_button(tr(loc, "刷新设备", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新读取输出设备、麦克风与声卡配置状态",
        "Refresh sinks, microphones, and audio card profiles",
    )));
    out_actions.append(&overamp_box);
    out_actions.append(&refresh_btn);

    // Master Output slider & sinks list
    let master_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let mute_btn = gtk4::Button::with_label(if init_muted {
        tr(loc, "已静音", "Muted")
    } else {
        tr(loc, "主音量", "Master Volume")
    });
    mute_btn.add_css_class("nyx-pill-btn");
    set_pointer(&mute_btn);

    let init_max = if overamp_switch.is_active() {
        150.0
    } else {
        100.0
    };
    let vol_adj = gtk4::Adjustment::new(f64::from(active_vol), 0.0, init_max, 1.0, 5.0, 0.0);
    let vol_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&vol_adj));
    vol_scale.add_css_class("nyx-tactile-slider");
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
    vol_readout.add_css_class("nyx-metric-sm");
    vol_readout.set_width_chars(5);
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
    out_body.append(&master_row);

    let sinks_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    out_body.append(&sinks_list_box);

    // Microphone Input slider & sources list
    let mic_hdr = gtk4::Label::new(Some(tr(
        loc,
        "麦克风与录音输入设备",
        "Microphones & Recording Inputs",
    )));
    mic_hdr.add_css_class("nyx-nav-title");
    mic_hdr.set_halign(gtk4::Align::Start);
    mic_hdr.set_margin_top(6);
    out_body.append(&mic_hdr);

    let active_src = initial.audio_snapshot.active_source();
    let init_mic_vol = active_src.map_or(100, |s| s.volume_percent);
    let init_mic_muted = active_src.is_some_and(|s| s.muted);

    let mic_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let mic_mute_btn = gtk4::Button::with_label(if init_mic_muted {
        tr(loc, "麦克风已静音", "Mic Muted")
    } else {
        tr(loc, "麦克风增益", "Mic Gain")
    });
    mic_mute_btn.add_css_class("nyx-pill-btn");
    set_pointer(&mic_mute_btn);

    let mic_adj = gtk4::Adjustment::new(f64::from(init_mic_vol), 0.0, 120.0, 1.0, 5.0, 0.0);
    let mic_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&mic_adj));
    mic_scale.add_css_class("nyx-tactile-slider");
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
    mic_readout.add_css_class("nyx-metric-sm");
    mic_readout.set_width_chars(5);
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
    out_body.append(&mic_row);

    let sources_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    out_body.append(&sources_list_box);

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
                mute_b.set_label(if sink.muted {
                    tr(loc, "已静音", "Muted")
                } else {
                    tr(loc, "主音量", "Master Volume")
                });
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
                mic_b.set_label(if src.muted {
                    tr(loc, "麦克风已静音", "Mic Muted")
                } else {
                    tr(loc, "麦克风增益", "Mic Gain")
                });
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
                let app_path = selandia_sys::AppearanceConfigFile::default_path();
                let mut app_cfg = selandia_sys::AppearanceConfigFile::load_from(&app_path);
                app_cfg.audio_overamp = enabled;
                let _ = app_cfg.save_to(&app_path);
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(500),
                    selandia_ipc::IpcClient::send_oneshot(
                        &sock,
                        selandia_ipc::DaemonRequest::SetAudioOveramp { enabled },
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
                ro.add_css_class("nyx-badge-warn");
            } else {
                ro.remove_css_class("nyx-badge-warn");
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

fn rebuild_sink_cards(
    container: &gtk4::Box,
    sinks: &[SinkInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
    clear_box_children(container);
    if sinks.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前未检测到 PipeWire 输出设备。",
            "No active PipeWire output devices detected.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for (idx, sink) in sinks.iter().enumerate() {
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-subcard");
        if sink.is_default {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let icon = safe_icon(sink.icon_name.as_deref(), "audio-speakers-symbolic");

        let disp_name = localize_audio_device_name(&sink.description, false, idx, locale);
        let title = gtk4::Label::new(Some(&disp_name));
        title.add_css_class("nyx-nav-title");
        title.add_css_class("nyx-user-content");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);
        configure_ellipsize(&title, 48);

        let badge_txt = if sink.is_default {
            match locale {
                UiLocale::ZhCn => format!("默认输出 · {}%", sink.volume_percent),
                UiLocale::EnUs => format!("Default · {}%", sink.volume_percent),
            }
        } else {
            format!("{}%", sink.volume_percent)
        };
        let badge = gtk4::Label::new(Some(&badge_txt));
        badge.add_css_class("nyx-badge");
        if sink.is_default {
            badge.add_css_class("nyx-badge-accent");
        }

        row.append(&icon);
        row.append(&title);
        row.append(&badge);
        btn.set_child(Some(&row));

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

        container.append(&btn);
    }
}

fn rebuild_source_cards(
    container: &gtk4::Box,
    sources: &[SourceInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
    clear_box_children(container);
    let phys_sources: Vec<&SourceInfo> = sources.iter().filter(|s| !s.is_monitor).collect();
    let list_to_show: Vec<&SourceInfo> = if phys_sources.is_empty() {
        sources.iter().collect()
    } else {
        phys_sources
    };
    if list_to_show.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未检测到可用麦克风或音频输入设备。",
            "No microphone or audio input devices detected.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for (idx, src) in list_to_show.into_iter().enumerate() {
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-subcard");
        if src.is_default {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let icon = gtk4::Image::from_icon_name("audio-input-microphone-symbolic");

        let disp_name = localize_audio_device_name(&src.description, true, idx, locale);
        let title = gtk4::Label::new(Some(&disp_name));
        title.add_css_class("nyx-nav-title");
        title.add_css_class("nyx-user-content");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);
        configure_ellipsize(&title, 48);

        let badge = gtk4::Label::new(Some(if src.is_default {
            tr(locale, "默认麦克风", "Default Mic")
        } else {
            tr(locale, "输入源", "Input")
        }));
        badge.add_css_class("nyx-badge");
        if src.is_default {
            badge.add_css_class("nyx-badge-accent");
        }

        row.append(&icon);
        row.append(&title);
        row.append(&badge);
        btn.set_child(Some(&row));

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

        container.append(&btn);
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
    card_badge.add_css_class("nyx-badge");
    card_badge.add_css_class("nyx-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新声卡", "Refresh Cards"), false);
    actions.append(&card_badge);
    actions.append(&refresh_btn);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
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
                    let msg = gtk4::Label::new(Some(tr(
                        loc,
                        "未检测到音频控制工具，无法读取声卡配置文件。",
                        "pactl was not found in PATH; card profile controls are unavailable.",
                    )));
                    msg.add_css_class("nyx-caption");
                    msg.set_halign(gtk4::Align::Start);
                    lw.append(&msg);
                    return;
                }
                if !probe.pipewire_online {
                    let msg = gtk4::Label::new(Some(tr(
                        loc,
                        "PipeWire 音频服务当前离线，请启动用户音频服务后刷新。",
                        "PipeWire daemon is currently offline; start PipeWire and refresh.",
                    )));
                    msg.add_css_class("nyx-caption");
                    msg.set_halign(gtk4::Align::Start);
                    lw.append(&msg);
                    return;
                }
                if probe.cards.is_empty() {
                    let msg = gtk4::Label::new(Some(tr(
                        loc,
                        "当前未发现可用的硬件或蓝牙声卡。",
                        "No hardware or Bluetooth audio cards were detected.",
                    )));
                    msg.add_css_class("nyx-caption");
                    msg.set_halign(gtk4::Align::Start);
                    lw.append(&msg);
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
                let note = gtk4::Label::new(Some(tr(
                    loc,
                    "只读预览模式下不实时扫描音频声卡。",
                    "Audio card profile probing is paused in read-only preview mode.",
                )));
                note.add_css_class("nyx-caption");
                note.set_halign(gtk4::Align::Start);
                list_w.append(&note);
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
    let box_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    box_card.add_css_class("nyx-subcard");

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon = safe_icon(card_info.icon_name.as_deref(), card_info.bus.icon_name());

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.set_hexpand(true);

    let name_lbl = gtk4::Label::new(Some(&card_info.description));
    name_lbl.add_css_class("nyx-nav-title");
    name_lbl.add_css_class("nyx-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&name_lbl, 46);
    title_col.append(&name_lbl);

    let card_id_lbl = gtk4::Label::new(Some(&card_info.name));
    card_id_lbl.add_css_class("nyx-caption");
    card_id_lbl.add_css_class("nyx-user-content");
    card_id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&card_id_lbl, 52);
    title_col.append(&card_id_lbl);

    let bus_badge = gtk4::Label::new(Some(card_info.bus.label(loc.is_zh())));
    bus_badge.add_css_class("nyx-badge");
    if card_info.is_bluetooth() {
        bus_badge.add_css_class("nyx-badge-accent");
    }

    top.append(&icon);
    top.append(&title_col);
    top.append(&bus_badge);

    if let Some(ref bt_addr) = card_info.bluetooth_address {
        let mac_badge = gtk4::Label::new(Some(bt_addr));
        mac_badge.add_css_class("nyx-badge");
        mac_badge.add_css_class("nyx-tabular");
        mac_badge.add_css_class("nyx-user-content");
        top.append(&mac_badge);
    }

    if let Some(active_prof) = card_info.active_profile_info() {
        let (prof_txt, is_user) = localize_card_profile_label(active_prof, loc);
        let active_badge = gtk4::Label::new(Some(&prof_txt));
        active_badge.add_css_class("nyx-badge");
        active_badge.add_css_class("nyx-badge-ok");
        if is_user {
            active_badge.add_css_class("nyx-user-content");
        }
        top.append(&active_badge);
    }
    box_card.append(&top);

    // Quick Bluetooth Codec Pill Switcher (only for Bluetooth cards with >=1 codec profile)
    let bt_codec_profiles: Vec<&AudioCardProfileInfo> = card_info
        .profiles
        .iter()
        .filter(|p| (p.available || p.active) && p.bluetooth_codec.is_some())
        .collect();
    if card_info.is_bluetooth() && !bt_codec_profiles.is_empty() {
        let codec_flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(8)
            .column_spacing(6)
            .row_spacing(6)
            .homogeneous(false)
            .hexpand(true)
            .build();
        let codec_lbl = gtk4::Label::new(Some(tr(loc, "蓝牙编码器：", "Codec:")));
        codec_lbl.add_css_class("nyx-caption");
        codec_lbl.set_valign(gtk4::Align::Center);
        codec_flow.insert(&codec_lbl, -1);

        for prof in bt_codec_profiles {
            let short = prof
                .bluetooth_codec
                .map(BluetoothCodecKind::short_label)
                .unwrap_or("A2DP");
            let pill = make_pill_button(short, prof.active);
            pill.set_tooltip_text(Some(&prof.description));

            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let c_name = card_info.name.clone();
            let p_name = prof.name.clone();
            pill.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let audio_c = rt_c.audio.clone();
                let sh = shared_c.clone();
                let cd = coord_c.clone();
                let cn = c_name.clone();
                let pn = p_name.clone();
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        let res = set_card_profile(&cn, &pn).await.map_err(|e| e.to_string());
                        let snap = audio_c.refresh_snapshot().await.ok();
                        (res, snap)
                    },
                    move |(res, snap_opt)| {
                        btn_done.set_sensitive(true);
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
            codec_flow.insert(&pill, -1);
        }
        configure_flow_unfocusable(&codec_flow);
        box_card.append(&codec_flow);
    }

    // Full Card Profile Selector DropDown
    let selectable_profiles: Vec<&AudioCardProfileInfo> = card_info
        .profiles
        .iter()
        .filter(|p| p.available || p.active)
        .collect();
    if !selectable_profiles.is_empty() {
        let prof_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let prof_lbl = gtk4::Label::new(Some(tr(loc, "工作模式", "Profile")));
        prof_lbl.add_css_class("nyx-caption");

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
        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let dd = gtk4::DropDown::from_strings(&label_refs);
        if any_unlocalized {
            dd.add_css_class("nyx-user-content");
        }
        dd.set_hexpand(true);
        dd.update_property(&[gtk4::accessible::Property::Label(tr(
            loc,
            "声卡工作模式",
            "Audio Card Profile",
        ))]);
        set_pointer(&dd);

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

        prof_row.append(&prof_lbl);
        prof_row.append(&dd);
        box_card.append(&prof_row);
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
    status_badge.add_css_class("nyx-badge");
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

    // WebRTC DSP tuning toggles
    let opts_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    opts_box.add_css_class("nyx-subcard");

    let opts_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let opts_title = gtk4::Label::new(Some(tr(
        loc,
        "WebRTC 声学处理参数",
        "WebRTC Processing Options",
    )));
    opts_title.add_css_class("nyx-nav-title");
    opts_title.set_halign(gtk4::Align::Start);
    opts_title.set_hexpand(true);

    let apply_btn = make_pill_button(
        tr(loc, "应用并重载 PipeWire", "Apply & Reload PipeWire"),
        false,
    );
    if runtime.read_only_mode {
        apply_btn.set_sensitive(false);
    }
    opts_hdr.append(&opts_title);
    opts_hdr.append(&apply_btn);
    opts_box.append(&opts_hdr);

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

    let checks_grid = gtk4::Grid::builder()
        .column_spacing(14)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    checks_grid.attach(&chk_ns, 0, 0, 1, 1);
    checks_grid.attach(&chk_monitor, 1, 0, 1, 1);
    checks_grid.attach(&chk_agc, 0, 1, 1, 1);
    checks_grid.attach(&chk_hpf_vad, 1, 1, 1, 1);
    opts_box.append(&checks_grid);

    let conf_path_lbl = gtk4::Label::new(Some(&format!(
        "{} {}",
        tr(loc, "独立配置文件：", "Drop-in path:"),
        default_echo_cancel_conf_path().display()
    )));
    conf_path_lbl.add_css_class("nyx-caption");
    conf_path_lbl.add_css_class("nyx-user-content");
    conf_path_lbl.set_halign(gtk4::Align::Start);
    conf_path_lbl.set_wrap(true);
    conf_path_lbl.set_xalign(0.0);
    opts_box.append(&conf_path_lbl);
    body.append(&opts_box);

    // EasyEffects read-only compatibility row
    let ee_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    ee_row.add_css_class("nyx-subcard");
    let ee_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    ee_col.set_hexpand(true);
    let ee_title = gtk4::Label::new(Some(tr(
        loc,
        "EasyEffects 兼容检测（只读）",
        "EasyEffects Detection (Read-Only)",
    )));
    ee_title.add_css_class("nyx-nav-title");
    ee_title.set_halign(gtk4::Align::Start);
    let ee_desc = gtk4::Label::new(Some(tr(
        loc,
        "检测系统中是否安装了第三方 EasyEffects，避免双重降噪导致人声失真。",
        "Detects whether third-party EasyEffects is installed or running to avoid double noise suppression.",
    )));
    ee_desc.add_css_class("nyx-caption");
    ee_desc.set_halign(gtk4::Align::Start);
    ee_desc.set_wrap(true);
    ee_desc.set_xalign(0.0);
    ee_col.append(&ee_title);
    ee_col.append(&ee_desc);

    let ee_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    ee_badge.add_css_class("nyx-badge");
    ee_row.append(&ee_col);
    ee_row.append(&ee_badge);
    body.append(&ee_row);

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
            path_w.set_text(&format!(
                "{} {}",
                tr(loc, "独立配置文件：", "Drop-in path:"),
                st.conf_path.display()
            ));

            let (ee_kind, ee_txt) = format_easyeffects_badge(&st.easyeffects, loc);
            set_badge_state(&eb, ee_kind, ee_txt);
            if st.easyeffects.running && st.conf_installed {
                ed.set_text(tr(
                    loc,
                    "EasyEffects 当前也在运行；建议只保留一种麦克风降噪方案以获得更清晰音质。",
                    "EasyEffects is also running; consider keeping only one active denoiser to preserve voice clarity.",
                ));
            } else if st.easyeffects.installed {
                ed.set_text(tr(
                    loc,
                    "已检测到 EasyEffects，当前无需改动即可与本机原生模块各自独立存在。",
                    "EasyEffects is installed; it stays isolated and untouched by Selandia's PipeWire drop-in.",
                ));
            } else {
                ed.set_text(tr(
                    loc,
                    "未检测到 EasyEffects，直接使用 PipeWire 原生 WebRTC 降噪与回声消除即可。",
                    "EasyEffects is not installed; PipeWire's built-in WebRTC engine handles noise suppression directly.",
                ));
            }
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
        let sup = Rc::clone(&suppress_sw);

        Rc::new(move |enable: bool| {
            if rt.read_only_mode {
                return;
            }
            sw_w.set_sensitive(false);
            app_w.set_sensitive(false);
            let opts = opts_fn();
            let sw_done = sw_w.clone();
            let app_done = app_w.clone();
            let render_done = Rc::clone(&render_fn);
            let cd = coord_c.clone();
            let sh = shared_c.clone();
            let audio_c = rt.audio.clone();
            let sup_done = Rc::clone(&sup);
            let ro_done = rt.read_only_mode;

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
                            sup_done.set(true);
                            sw_done.set_active(!enable);
                            sup_done.set(false);
                            app_done.set_sensitive(
                                !ro_done && st.is_supported() && sw_done.is_active(),
                            );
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
    use selandia_sys::AudioCardBus;
    use std::path::PathBuf;

    #[test]
    fn card_profile_labels_and_badges_pass_single_language_audit() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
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
                    selandia_design::validate_single_language_copy(d_loc, &txt),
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
                    selandia_design::validate_single_language_copy(d_loc, &txt),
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
                    conf_path: PathBuf::from("/tmp/52-selandia-echo-cancel.conf"),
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
                    selandia_design::validate_single_language_copy(d_loc, etxt),
                    Ok(())
                );
                let (_eek, eetxt) = format_easyeffects_badge(&st.easyeffects, loc);
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, eetxt),
                    Ok(())
                );
            }
        }
    }
}
