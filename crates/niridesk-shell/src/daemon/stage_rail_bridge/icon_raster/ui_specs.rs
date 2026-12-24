//! Symbolic/brand UI icon specifications and FNV-1a slot hashing for `niridesk-stage`.
//!
//! # Responsibilities
//! - Maps live `ShellModel` audio, network, Bluetooth, perf mode, DND, battery, MPRIS, mic-mute,
//!   idle-inhibit, and telemetry state into tintable symbolic or bundled vector specs.

use niridesk_design::Rgb;
use niridesk_ipc::PerfMode;
use niridesk_sys::MprisPlaybackStatus;

use crate::daemon::stage_rail_bridge::state_projection::{FNV1A_OFFSET_BASIS, fnv1a_update};
use crate::state::ShellModel;
use crate::surfaces::rail::bundled_icons::TelemGlyph;
use crate::surfaces::{
    notification_bell_icon_name, perf_mode_icon_name, resolve_first_available_icon,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UiIconKind {
    ThemeSymbolic,
    /// Dual-color vector brand emblem (`miku-01-mark*.svg`, never monochrome tinted).
    BrandVector {
        vertical: bool,
        dark: bool,
    },
    /// Bundled pure-fill symbolic AI Assistant robot SVG.
    BundledAiRobot,
    /// Bundled pure-fill symbolic Quick Control Deck dual-slider SVG.
    BundledDeckSliders,
    /// Bundled pure-fill symbolic Instrument Strip telemetry glyph SVG.
    BundledTelemetry(TelemGlyph),
}

pub(in crate::daemon::stage_rail_bridge) struct UiIconSpec {
    pub(in crate::daemon::stage_rail_bridge) slot: &'static str,
    pub(super) icon_name: &'static str,
    /// `None` preserves full color (e.g. dual-color brand SVG); `Some(rgb)` tints symbolic SVG cleanly.
    pub(super) tint: Option<Rgb>,
    pub(super) kind: UiIconKind,
}

pub(in crate::daemon::stage_rail_bridge) fn compute_ui_slot_hash(spec: &UiIconSpec) -> u64 {
    let mut h = FNV1A_OFFSET_BASIS;
    h = fnv1a_update(h, b"stage-ui-icon-v2\0");
    h = fnv1a_update(h, spec.slot.as_bytes());
    h = fnv1a_update(h, &[0xff]);
    h = fnv1a_update(h, spec.icon_name.as_bytes());
    match spec.kind {
        UiIconKind::ThemeSymbolic => h = fnv1a_update(h, &[0xfe, 0]),
        UiIconKind::BrandVector { vertical, dark } => {
            h = fnv1a_update(h, &[0xfe, 1, u8::from(vertical), u8::from(dark)]);
        }
        UiIconKind::BundledAiRobot => h = fnv1a_update(h, &[0xfe, 2]),
        UiIconKind::BundledDeckSliders => h = fnv1a_update(h, &[0xfe, 3]),
        UiIconKind::BundledTelemetry(g) => h = fnv1a_update(h, &[0xfe, 4, g as u8]),
    }
    if let Some(rgb) = spec.tint {
        h = fnv1a_update(h, &[rgb.r, rgb.g, rgb.b, 0xff]);
    }
    if h == 0 { 1 } else { h }
}

pub(in crate::daemon::stage_rail_bridge) fn build_ui_icon_specs(
    model: &ShellModel,
) -> Vec<UiIconSpec> {
    let r = &model.theme.roles;
    let vol_icon = if model.snapshot.audio_muted || model.snapshot.audio_volume_percent == 0 {
        "audio-volume-muted-symbolic"
    } else if model.snapshot.audio_volume_percent < 34 {
        "audio-volume-low-symbolic"
    } else if model.snapshot.audio_volume_percent < 67 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    };
    let vol_tint = if model.snapshot.audio_muted {
        r.warning
    } else {
        r.ink
    };

    let (net_connected, net_wifi) = match model.network_status.as_ref() {
        Some(st) => (
            st.connected,
            st.primary_connection_type
                .to_ascii_lowercase()
                .contains("wireless")
                || st.active_ssid.is_some(),
        ),
        None => (true, false),
    };
    let (net_icon, net_tint) = if !net_connected {
        ("network-offline-symbolic", r.ink_muted)
    } else if net_wifi {
        (
            resolve_first_available_icon(&[
                "network-wireless-signal-excellent-symbolic",
                "network-wireless-symbolic",
            ]),
            r.ink,
        )
    } else {
        (
            resolve_first_available_icon(&[
                "network-wired-activated-symbolic",
                "network-wireless-signal-excellent-symbolic",
                "network-wireless-symbolic",
            ]),
            r.ink,
        )
    };

    let bt_enabled = model.bluetooth.adapter.as_ref().is_some_and(|a| a.powered);
    let bt_connected = model.bluetooth.devices.iter().any(|d| d.connected);
    let (bt_icon, bt_tint) = if bt_connected {
        (
            resolve_first_available_icon(&[
                "network-bluetooth-activated-symbolic",
                "bluetooth-active-symbolic",
                "network-bluetooth-symbolic",
            ]),
            r.accent,
        )
    } else {
        (
            resolve_first_available_icon(&[
                "network-bluetooth-symbolic",
                "bluetooth-active-symbolic",
                "bluetooth-disabled-symbolic",
            ]),
            if bt_enabled { r.ink } else { r.ink_muted },
        )
    };

    let perf_tint = match model.snapshot.perf_mode {
        PerfMode::Performance | PerfMode::Gaming => r.accent,
        PerfMode::Eco | PerfMode::Balanced => r.ink,
    };

    let notif_tint = if model.snapshot.dnd_enabled {
        r.warning
    } else {
        r.ink
    };

    let vertical = !model.snapshot.rail_edge.is_horizontal();
    let dark = model.theme.mode.is_dark();
    let ai_open = model
        .snapshot
        .open_surfaces
        .iter()
        .any(|s| s == "niridesk-ai");
    let deck_open = model
        .snapshot
        .open_surfaces
        .iter()
        .any(|s| s == "niridesk-deck");

    let mut specs = vec![
        UiIconSpec {
            slot: "brand",
            icon_name: "miku-01-mark",
            // `None` preserves the crisp dual-color #C21872 + #39C5BB/#0B746E brand lockup.
            tint: None,
            kind: UiIconKind::BrandVector { vertical, dark },
        },
        UiIconSpec {
            slot: "vol",
            icon_name: vol_icon,
            tint: Some(vol_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "net",
            icon_name: net_icon,
            tint: Some(net_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "bt",
            icon_name: bt_icon,
            tint: Some(bt_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "perf",
            icon_name: perf_mode_icon_name(model.snapshot.perf_mode),
            tint: Some(perf_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "notif",
            icon_name: notification_bell_icon_name(model.snapshot.dnd_enabled),
            tint: Some(notif_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "ai",
            icon_name: "niridesk-ai-assistant-symbolic",
            tint: Some(if ai_open { r.accent } else { r.ink }),
            kind: UiIconKind::BundledAiRobot,
        },
        UiIconSpec {
            slot: "deck",
            icon_name: "niridesk-deck-symbolic",
            tint: Some(if deck_open { r.accent } else { r.ink }),
            kind: UiIconKind::BundledDeckSliders,
        },
    ];

    if let Some(min_batt) = model
        .wireless_batteries
        .devices
        .iter()
        .filter_map(|d| d.percent)
        .min()
    {
        specs.push(UiIconSpec {
            slot: "batt",
            icon_name: "input-mouse-symbolic",
            tint: Some(if min_batt <= 20 { r.warning } else { r.ink }),
            kind: UiIconKind::ThemeSymbolic,
        });
    }

    if let Some(ref track) = model.mpris {
        let (icon_name, tint) = match track.status {
            MprisPlaybackStatus::Playing => ("audio-x-generic-symbolic", r.accent),
            MprisPlaybackStatus::Paused => ("media-playback-pause-symbolic", r.ink_muted),
            MprisPlaybackStatus::Stopped => ("media-playback-start-symbolic", r.ink_muted),
        };
        specs.push(UiIconSpec {
            slot: "media",
            icon_name,
            tint: Some(tint),
            kind: UiIconKind::ThemeSymbolic,
        });
    }

    if model.snapshot.mic_muted {
        specs.push(UiIconSpec {
            slot: "mic_muted",
            icon_name: "microphone-disabled-symbolic",
            tint: Some(r.error),
            kind: UiIconKind::ThemeSymbolic,
        });
    }

    if model.snapshot.idle_inhibited {
        specs.push(UiIconSpec {
            slot: "awake",
            icon_name: "weather-clear-symbolic",
            tint: Some(r.warning),
            kind: UiIconKind::ThemeSymbolic,
        });
    }

    if model.snapshot.rail_show_telemetry {
        specs.push(UiIconSpec {
            slot: "telem_cpu",
            icon_name: "niridesk-telem-cpu-symbolic",
            tint: Some(r.ink_secondary),
            kind: UiIconKind::BundledTelemetry(TelemGlyph::Cpu),
        });
        specs.push(UiIconSpec {
            slot: "telem_gpu",
            icon_name: "niridesk-telem-gpu-symbolic",
            tint: Some(r.ink_secondary),
            kind: UiIconKind::BundledTelemetry(TelemGlyph::Gpu),
        });
        specs.push(UiIconSpec {
            slot: "telem_mem",
            icon_name: "niridesk-telem-mem-symbolic",
            tint: Some(r.ink_secondary),
            kind: UiIconKind::BundledTelemetry(TelemGlyph::Mem),
        });
    }

    specs
}
