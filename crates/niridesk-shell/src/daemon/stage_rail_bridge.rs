//! Bridge between `niridesk-shell` and `niridesk-stage --role full`'s optical Spatial Rail,
//! plus [`StageUiResidencePolicy`] memory-governance scheduling.
//!
//! ## What This Module Owns
//! - Pure metadata projection [`build_stage_rail_state`] transforming [`ShellModel`] into a
//!   compact [`StageRailState`] (strictly zero pixel arrays; only deterministic 64-bit FNV-1a
//!   `icon_hash` per active SNI tray item).
//! - Hash-incremental HiDPI SNI tray icon rasterization ([`resolve_sni_tray_icon_rgba8`] and
//!   [`resize_rgba8_bilinear`]) invoked strictly when `niridesk-stage` emits
//!   `StageEvent::NeedTrayIcon { item_id, icon_hash, target_px }`.
//! - Interactive action dispatcher [`handle_stage_rail_action`] forwarding Stage pointer/wheel
//!   events back into `ShellCoordinator` (including native `DBusMenu` standalone menus when
//!   GTK4's 5-island rail is suspended).
//! - [`StageUiResidencePolicy`] runtime enforcement (`BalancedResident`, `EcoOnDemand` 30 s idle
//!   deep reclaim keeping IPC/D-Bus/hotkeys live, and `UltraLowLatency` overlay surface retention).
//!
//! ## What This Module Does NOT Own
//! - Low-level Stage NDJSON socket I/O or process spawning (`niridesk_sys::wallpaper_engine`).
//! - GTK4 5-island Layer-Shell host widgets (`surfaces/rail/`).
//! - Shader/EGL rendering (`crates/niridesk-stage`).
//!
//! ## Fault-Isolation & Idle 0 FPS Invariants
//! - `ShellCoordinator::sync_stage_rail_if_changed` deduplicates against `last_stage_rail_state`,
//!   guaranteeing zero redundant `SyncRailState` messages when state has not mutated (preserving
//!   Stage's Idle 0 FPS contract).
//! - If `niridesk-stage` is absent, disabled, or crashes, `stage_rail_active` reverts to `false`
//!   and GTK4 `SpatialRailSurface` resumes immediately with zero downtime.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::telemetry_policy::{NET_ACTIVE_BPS, format_compact_gib, format_compact_rate};
use niridesk_design::{Rgb, StageUiResidencePolicy};
use niridesk_ipc::stage::{
    MAX_STAGE_RAIL_APPS, MAX_STAGE_RAIL_CAPSULES, MAX_STAGE_RAIL_TRAY_ITEMS,
    MAX_STAGE_RAIL_WORKSPACES, MAX_STAGE_TRAY_ICON_PX, StageRailAction, StageRailApp,
    StageRailCapsule, StageRailState, StageRailTrayItem, StageRailUiIcon, StageRailWorkspace,
    StageRequest, encode_rgba_base64,
};
use niridesk_ipc::{MediaCommand, PerfMode, ShellSurface, StudioTab, SurfaceAction};
use niridesk_sys::{
    DesktopAppEntry, MprisPlaybackStatus, SniItemSnapshot, SniItemStatus, SystemTelemetrySnapshot,
};

use super::ShellCoordinator;
use super::theme_engine::{CssCacheKey, trim_allocator_memory};
use super::ui_events::handle_ui_event;
use crate::state::{
    BackendCommand, QuickDeckSection, ShellModel, UiEvent, local_clock_parts,
};
use crate::surfaces::rail::bundled_icons::{
    TelemGlyph, load_ai_robot_svg_bytes, load_brand_svg_bytes, load_deck_sliders_svg_bytes,
    load_telem_svg_bytes, rasterize_svg_rgba8,
};
use crate::surfaces::{
    notification_bell_icon_name, perf_mode_icon_name, resolve_first_available_icon,
};

const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

/// Deterministic non-zero 64-bit FNV-1a content hash for an SNI tray item's active visual icon.
///
/// Captures icon name, attention icon, theme search path, pixmap dimensions/bytes, and status so
/// icon state transitions (e.g. Fcitx5 Chinese/English toggle, Clash proxy icon change, Steam
/// badge) immediately invalidate Stage's GPU texture slot and trigger a single `NeedTrayIcon`.
pub(crate) fn compute_tray_icon_hash(item: &SniItemSnapshot) -> u64 {
    let preferred_name = preferred_sni_icon_name(item);
    let mut h = FNV1A_OFFSET_BASIS;
    h = fnv1a_update(h, &[item.status as u8, 0xff]);
    h = fnv1a_update(h, preferred_name.as_bytes());
    h = fnv1a_update(h, &[0xfe]);
    if let Some(ref tp) = item.icon_theme_path {
        h = fnv1a_update(h, tp.as_bytes());
    }
    h = fnv1a_update(h, &[0xfd]);
    if let Some(ref pix) = item.icon_pixmap {
        h = fnv1a_update(h, &pix.width.to_le_bytes());
        h = fnv1a_update(h, &pix.height.to_le_bytes());
        h = fnv1a_update(h, &pix.rgba8);
    }
    h = fnv1a_update(h, &[0xfc]);
    if let Some(ref lbl) = item.label {
        h = fnv1a_update(h, lbl.as_bytes());
    }
    if h == 0 { 1 } else { h }
}

fn preferred_sni_icon_name(item: &SniItemSnapshot) -> &str {
    if item.status == SniItemStatus::NeedsAttention {
        item.attention_icon_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&item.icon_name)
    } else {
        item.icon_name.as_str()
    }
    .trim()
}

fn is_text_only_tray_item(item: &SniItemSnapshot) -> bool {
    let preferred = preferred_sni_icon_name(item);
    if !preferred.is_empty() {
        return false;
    }
    let has_visible_pixmap = item
        .icon_pixmap
        .as_ref()
        .is_some_and(|p| p.width > 0 && p.height > 0 && sni_pixmap_has_visible_pixels(&p.rgba8));
    if has_visible_pixmap {
        return false;
    }
    item.label
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= 3)
}

fn sni_pixmap_has_visible_pixels(rgba8: &[u8]) -> bool {
    rgba8.as_chunks::<4>().0.iter().any(|px| px[3] > 8)
}

fn perf_mode_stage_slug(mode: PerfMode) -> &'static str {
    match mode {
        PerfMode::Eco => "power_saver",
        PerfMode::Balanced => "balanced",
        PerfMode::Performance => "performance",
        PerfMode::Gaming => "gaming",
    }
}

fn app_monogram(app_id: &str, title: &str) -> String {
    let source = if !app_id.trim().is_empty() {
        app_id
            .trim()
            .rsplit('.')
            .find(|seg| !seg.is_empty())
            .unwrap_or(app_id.trim())
    } else {
        title.trim()
    };
    let mut chars = source
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect::<String>();
    if chars.is_empty() {
        chars.push('A');
    }
    if chars.is_ascii() {
        chars.to_ascii_uppercase()
    } else {
        chars.chars().take(1).collect()
    }
}

fn format_recording_mmss(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1000;
    let mins = (total_secs / 60).min(999);
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

struct ExtractedStageTelemetry {
    cpu_pct: u8,
    cpu_temp_c: Option<i16>,
    gpu_pct: u8,
    gpu_temp_c: Option<i16>,
    mem_pct: u8,
    mem_temp_c: Option<i16>,
    mem_used_label: Option<String>,
    net_pct: u8,
    net_label: Option<String>,
    net_rx_label: Option<String>,
    net_tx_label: Option<String>,
    net_rx_active: bool,
    net_tx_active: bool,
}

fn round_temp_c(v: Option<f32>) -> Option<i16> {
    v.filter(|t| t.is_finite() && *t > -40.0 && *t < 150.0)
        .map(|t| t.round() as i16)
}

fn extract_telemetry_metrics(tele: Option<&SystemTelemetrySnapshot>) -> ExtractedStageTelemetry {
    let Some(t) = tele else {
        return ExtractedStageTelemetry {
            cpu_pct: 0,
            cpu_temp_c: None,
            gpu_pct: 0,
            gpu_temp_c: None,
            mem_pct: 0,
            mem_temp_c: None,
            mem_used_label: None,
            net_pct: 0,
            net_label: Some("0K".to_string()),
            net_rx_label: Some("0K".to_string()),
            net_tx_label: Some("0K".to_string()),
            net_rx_active: false,
            net_tx_active: false,
        };
    };
    let cpu_pct = t.cpu.usage_percent.clamp(0.0, 100.0).round() as u8;
    let cpu_temp_c = round_temp_c(t.cpu.package_temp_c);
    let primary_gpu = t.primary_gpu();
    let gpu_pct = primary_gpu.map_or(0, |g| g.busy_percent.clamp(0.0, 100.0).round() as u8);
    let gpu_temp_c = round_temp_c(primary_gpu.and_then(|g| g.pkg_temp_c));
    let mem_pct = t.memory.usage_percent.clamp(0.0, 100.0).round() as u8;
    let mem_temp_c = round_temp_c(t.memory_temp_c());
    let mem_used_label = Some(format_compact_gib(t.memory.used_bytes));
    let rx = t.network.rx_bytes_per_sec;
    let tx = t.network.tx_bytes_per_sec;
    let peak_net = rx.max(tx);
    let net_pct = if peak_net == 0 {
        0
    } else {
        (((peak_net as f64).log10() / 8.5).clamp(0.08, 1.0) * 100.0).round() as u8
    };
    ExtractedStageTelemetry {
        cpu_pct,
        cpu_temp_c,
        gpu_pct,
        gpu_temp_c,
        mem_pct,
        mem_temp_c,
        mem_used_label,
        net_pct,
        net_label: Some(format_compact_rate(peak_net)),
        net_rx_label: Some(format_compact_rate(rx)),
        net_tx_label: Some(format_compact_rate(tx)),
        net_rx_active: rx >= NET_ACTIVE_BPS,
        net_tx_active: tx >= NET_ACTIVE_BPS,
    }
}

pub(crate) fn match_desktop_app_for_stage<'a>(
    app_id: &str,
    apps: &'a [DesktopAppEntry],
) -> Option<&'a DesktopAppEntry> {
    let norm = app_id.trim();
    if norm.is_empty() {
        return None;
    }
    let last_seg = norm.rsplit('.').next().unwrap_or(norm);
    apps.iter()
        .find(|a| {
            let stem = a
                .desktop_id
                .strip_suffix(".desktop")
                .unwrap_or(&a.desktop_id);
            stem.eq_ignore_ascii_case(norm)
                || a.startup_wm_class
                    .as_deref()
                    .is_some_and(|wm| wm.eq_ignore_ascii_case(norm))
        })
        .or_else(|| {
            apps.iter().find(|a| {
                let stem = a
                    .desktop_id
                    .strip_suffix(".desktop")
                    .unwrap_or(&a.desktop_id);
                stem.eq_ignore_ascii_case(last_seg)
                    || a.exec_argv
                        .first()
                        .and_then(|bin| Path::new(bin).file_name())
                        .and_then(|s| s.to_str())
                        .is_some_and(|b| {
                            b.eq_ignore_ascii_case(norm) || b.eq_ignore_ascii_case(last_seg)
                        })
            })
        })
}

fn compute_app_icon_hash(app_id: &str, icon_spec: Option<&str>, fallback_ink: Rgb) -> u64 {
    let mut h = FNV1A_OFFSET_BASIS;
    h = fnv1a_update(h, b"stage-app-icon-v1\0");
    h = fnv1a_update(h, app_id.to_ascii_lowercase().as_bytes());
    h = fnv1a_update(h, &[0xfe]);
    if let Some(ic) = icon_spec {
        h = fnv1a_update(h, ic.as_bytes());
    } else {
        h = fnv1a_update(h, &[fallback_ink.r, fallback_ink.g, fallback_ink.b]);
    }
    if h == 0 { 1 } else { h }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UiIconKind {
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

struct UiIconSpec {
    slot: &'static str,
    icon_name: &'static str,
    /// `None` preserves full color (e.g. dual-color brand SVG); `Some(rgb)` tints symbolic SVG cleanly.
    tint: Option<Rgb>,
    kind: UiIconKind,
}

fn compute_ui_slot_hash(spec: &UiIconSpec) -> u64 {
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

fn build_ui_icon_specs(model: &ShellModel) -> Vec<UiIconSpec> {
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

/// Build a complete, sanitized, metadata-only [`StageRailState`] snapshot from [`ShellModel`].
///
/// Strictly transmits ZERO pixel arrays; tray items carry only `(item_id, label, has_menu, icon_hash)`.
pub(crate) fn build_stage_rail_state(model: &ShellModel) -> StageRailState {
    let mut workspaces_raw: Vec<_> = model.niri.workspaces.iter().collect();
    workspaces_raw.sort_by_key(|ws| (ws.idx, ws.id));

    let mut workspaces = Vec::with_capacity(workspaces_raw.len().min(MAX_STAGE_RAIL_WORKSPACES));
    for ws in workspaces_raw.into_iter().take(MAX_STAGE_RAIL_WORKSPACES) {
        let mut cols: HashSet<usize> = HashSet::new();
        let mut win_count = 0usize;
        for w in model.niri.windows.values() {
            if w.workspace_id == Some(ws.id) {
                win_count += 1;
                if let Some([col, _]) = w.layout.pos_in_scrolling_layout {
                    cols.insert(col);
                }
            }
        }
        let col_count = if !cols.is_empty() {
            cols.len()
        } else {
            win_count
        };
        workspaces.push(StageRailWorkspace {
            id: ws.id,
            idx: ws.idx.clamp(1, 99),
            name: ws.name.clone(),
            active: ws.is_focused || ws.is_active,
            occupied: win_count > 0,
            column_count: col_count.min(12) as u8,
        });
    }
    if workspaces.is_empty() {
        workspaces.push(StageRailWorkspace {
            id: model.snapshot.active_workspace_id.unwrap_or(1),
            idx: 1,
            name: None,
            active: true,
            occupied: model.snapshot.running_window_count > 0,
            column_count: model.snapshot.running_window_count.min(12) as u8,
        });
    }

    // Group running windows deterministically by lowercase `app_id` (falling back to window id),
    // keeping one crisp pill per app group with focused status prioritized.
    let mut app_groups: BTreeMap<String, StageRailApp> = BTreeMap::new();
    let mut wins_sorted: Vec<_> = model.niri.windows.values().collect();
    wins_sorted.sort_by_key(|w| (!w.is_focused, w.workspace_id.unwrap_or(u64::MAX), w.id));
    for w in wins_sorted {
        let app_id = w.app_id.clone().unwrap_or_default();
        let title = w.title.clone().unwrap_or_default();
        let key = if !app_id.trim().is_empty() {
            app_id.trim().to_ascii_lowercase()
        } else {
            format!("win-{}", w.id)
        };
        if let Some(existing) = app_groups.get_mut(&key) {
            existing.window_count = existing.window_count.saturating_add(1).min(12);
            if w.is_focused {
                existing.focused = true;
                existing.window_id = w.id;
                existing.title = title;
            }
        } else {
            let label = app_monogram(&app_id, &title);
            let desktop_icon = match_desktop_app_for_stage(&app_id, &model.desktop_apps)
                .and_then(|e| e.icon.as_deref());
            let icon_hash = Some(compute_app_icon_hash(
                &app_id,
                desktop_icon,
                model.theme.roles.ink,
            ));
            app_groups.insert(
                key,
                StageRailApp {
                    window_id: w.id,
                    app_id,
                    title,
                    label,
                    focused: w.is_focused,
                    window_count: 1,
                    icon_hash,
                },
            );
        }
    }
    let mut apps: Vec<StageRailApp> = app_groups.into_values().collect();
    apps.sort_by_key(|a| (!a.focused, a.window_id));
    apps.truncate(MAX_STAGE_RAIL_APPS);

    let (y, m, d, dow, hour, minute) = local_clock_parts();
    let fmt_clock = niridesk_sys::format_rail_clock(
        y,
        m,
        d,
        dow,
        hour,
        minute,
        model.locale(),
        model.rail_layout.clock_format,
        model.rail_layout.show_lunar_in_clock,
    );
    let clock_primary = fmt_clock.stage_primary;
    let clock_secondary = fmt_clock.stage_secondary;

    let recording_active = model.snapshot.recording_active;
    let recording_label =
        recording_active.then(|| format_recording_mmss(model.recording_elapsed_ms));

    let (media_present, media_playing, media_label, media_progress_permille) =
        match model.mpris.as_ref() {
            Some(track) => {
                let playing = track.status == MprisPlaybackStatus::Playing;
                let lbl = if !track.title.trim().is_empty() {
                    Some(track.title.trim().to_string())
                } else if !track.player_identity.trim().is_empty() {
                    Some(track.player_identity.trim().to_string())
                } else {
                    None
                };
                let progress_permille = track.length_us.filter(|&l| l > 0).map(|len_us| {
                    let extra_us = if playing {
                        model.mpris_synced_at.map_or(0_i64, |t| {
                            i64::try_from(t.elapsed().as_micros()).unwrap_or(0)
                        })
                    } else {
                        0
                    };
                    let est_us = track
                        .position_us
                        .max(0)
                        .saturating_add(extra_us)
                        .clamp(0, len_us);
                    // Quantize to 1% increments (`0..=100` * 10) so Idle 0 FPS stays crisp.
                    let pct = ((est_us as f64 / len_us as f64) * 100.0)
                        .round()
                        .clamp(0.0, 100.0) as u16;
                    pct * 10
                });
                (true, playing, lbl, progress_permille)
            }
            None => (false, false, None, None),
        };
    let media_island_open = model
        .snapshot
        .open_surfaces
        .iter()
        .any(|s| s == "niridesk-island");

    let telem = if model.snapshot.rail_show_telemetry {
        extract_telemetry_metrics(model.telemetry.as_ref())
    } else {
        ExtractedStageTelemetry {
            cpu_pct: 0,
            cpu_temp_c: None,
            gpu_pct: 0,
            gpu_temp_c: None,
            mem_pct: 0,
            mem_temp_c: None,
            mem_used_label: None,
            net_pct: 0,
            net_label: None,
            net_rx_label: None,
            net_tx_label: None,
            net_rx_active: false,
            net_tx_active: false,
        }
    };

    let mut active_tray_total = 0u16;
    let mut tray_items = Vec::with_capacity(MAX_STAGE_RAIL_TRAY_ITEMS);
    for item in &model.tray_items {
        if item.status == SniItemStatus::Passive {
            continue;
        }
        active_tray_total = active_tray_total.saturating_add(1);
        if tray_items.len() >= MAX_STAGE_RAIL_TRAY_ITEMS {
            continue;
        }
        let text_only = is_text_only_tray_item(item);
        let label = if text_only {
            item.label.as_deref().unwrap_or("").trim().to_string()
        } else {
            let tip = item.effective_tooltip_text();
            if !tip.is_empty() {
                tip
            } else if !item.title.trim().is_empty() {
                item.title.trim().to_string()
            } else {
                item.id.clone()
            }
        };
        let icon_hash = if text_only {
            0
        } else {
            compute_tray_icon_hash(item)
        };
        tray_items.push(StageRailTrayItem {
            item_id: item.registered_id.clone(),
            label,
            has_menu: item.menu_path.is_some() || item.item_is_menu,
            icon_hash,
        });
    }

    let wireless_battery_pct = model
        .wireless_batteries
        .devices
        .iter()
        .filter_map(|d| d.percent)
        .min();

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
    let bt_enabled = model.bluetooth.adapter.as_ref().is_some_and(|a| a.powered);
    let bt_connected = model.bluetooth.devices.iter().any(|d| d.connected);
    let ui_icons: Vec<StageRailUiIcon> = build_ui_icon_specs(model)
        .iter()
        .map(|spec| StageRailUiIcon {
            slot: spec.slot.to_string(),
            icon_hash: compute_ui_slot_hash(spec),
        })
        .collect();

    StageRailState {
        rail_visible: model.snapshot.rail_visible,
        rail_style: model.snapshot.rail_style.as_slug().to_string(),
        dock_edge: model.snapshot.rail_edge.as_slug().to_string(),
        locale: model.snapshot.locale.as_code().to_string(),
        workspaces,
        apps,
        clock_primary,
        clock_secondary,
        recording_active,
        recording_label,
        focus_timer_label: crate::surfaces::quick_deck::focus_timer::current_rail_badge_label(),
        media_present,
        media_playing,
        media_label,
        media_progress_permille,
        media_island_open,
        show_telemetry: model.snapshot.rail_show_telemetry,
        cpu_pct: telem.cpu_pct,
        cpu_temp_c: telem.cpu_temp_c,
        gpu_pct: telem.gpu_pct,
        gpu_temp_c: telem.gpu_temp_c,
        mem_pct: telem.mem_pct,
        mem_temp_c: telem.mem_temp_c,
        mem_used_label: telem.mem_used_label,
        net_pct: telem.net_pct,
        net_label: telem.net_label,
        net_rx_label: telem.net_rx_label,
        net_tx_label: telem.net_tx_label,
        net_rx_active: telem.net_rx_active,
        net_tx_active: telem.net_tx_active,
        tray_items,
        tray_total_count: active_tray_total,
        volume_pct: model.snapshot.audio_volume_percent.min(150) as u8,
        volume_muted: model.snapshot.audio_muted,
        mic_muted: model.snapshot.mic_muted,
        net_connected,
        net_wifi,
        bt_enabled,
        bt_connected,
        idle_inhibited: model.snapshot.idle_inhibited,
        brightness_pct: model
            .brightness_available
            .then_some(model.snapshot.brightness_percent.min(100)),
        wireless_battery_pct,
        unread_notifications: model.snapshot.unread_notifications.min(999) as u16,
        dnd_enabled: model.snapshot.dnd_enabled,
        perf_mode: perf_mode_stage_slug(model.snapshot.perf_mode).to_string(),
        active_cast_count: u8::try_from(model.niri.casts.len()).unwrap_or(u8::MAX),
        active_cast_dynamic: model.niri.has_dynamic_cast(),
        active_cast_label: {
            let count = model.niri.casts.len();
            if count == 0 {
                None
            } else if model.niri.has_dynamic_cast() {
                Some(if count == 1 {
                    "DYN".to_string()
                } else {
                    format!("DYN {count}")
                })
            } else {
                Some(if count == 1 {
                    "CAST".to_string()
                } else {
                    format!("CAST {count}")
                })
            }
        },
        ui_icons,
        show_workspaces: model.rail_layout.show_workspaces,
        show_running_apps: model.rail_layout.show_running_apps,
        show_media_capsule: model.rail_layout.show_media_capsule,
        show_activity_dots: model.rail_layout.show_activity_dots,
        show_tray: model.rail_layout.show_tray,
        show_wireless_battery: model.rail_layout.show_wireless_battery,
        show_perf_button: model.rail_layout.show_perf_button,
        show_ai_button: model.rail_layout.show_ai_button,
        end_controls_order: model
            .rail_layout
            .end_controls_order
            .iter()
            .map(|s| s.as_slug().to_string())
            .collect(),
        custom_capsules: model
            .evaluated_rail_capsules
            .iter()
            .take(MAX_STAGE_RAIL_CAPSULES)
            .map(|c| StageRailCapsule {
                id: c.id.clone(),
                text: c.text.clone(),
                active: c.active,
                warn: c.warn,
            })
            .collect(),
    }
    .sanitized()
}

/// Build the `StageRequest::SetTheme` matching `model.theme` & `model.user_state.appearance`.
pub(crate) fn build_stage_set_theme_request(model: &ShellModel) -> StageRequest {
    let dynamic_active = model.user_state.appearance.dynamic_palette_active;
    StageRequest::SetTheme {
        preset_id: model.theme.preset_id.clone(),
        dark: model.theme.mode.is_dark(),
        eye_care: Some(model.theme.eye_care.as_str().to_string()),
        corner_profile: Some(model.theme.corner_profile.as_str().to_string()),
        reduced_motion: model.theme.reduced_motion,
        opacity_override: model.theme.opacity_override,
        optical_frost_ring: model.theme.optical_frost_ring,
        dynamic_seed_hex: dynamic_active
            .then(|| model.user_state.appearance.wallpaper_seed.clone())
            .flatten(),
        dynamic_variant: dynamic_active
            .then(|| model.user_state.appearance.dynamic_variant.clone())
            .flatten(),
        hue_nudge_deg: model.user_state.appearance.hue_nudge_deg.unwrap_or(0.0),
        chroma_scale: model.user_state.appearance.chroma_scale.unwrap_or(1.0),
    }
}

/// Aspect-preserving bilinear resize of straight RGBA8 pixels centered into a `dst_w × dst_h`
/// transparent canvas. Returns `None` on invalid source dimensions or length mismatch.
pub(crate) fn resize_rgba8_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u16,
    dst_h: u16,
) -> Option<Vec<u8>> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)?
        .checked_mul(4)?;
    if src.len() < expected {
        return None;
    }
    let dw = usize::from(dst_w);
    let dh = usize::from(dst_h);
    let sw = src_w as f32;
    let sh = src_h as f32;
    let scale = (dw as f32 / sw).min(dh as f32 / sh);
    let fit_w = ((sw * scale).round() as usize).clamp(1, dw);
    let fit_h = ((sh * scale).round() as usize).clamp(1, dh);
    let ox = (dw - fit_w) / 2;
    let oy = (dh - fit_h) / 2;

    let mut out = vec![0_u8; dw * dh * 4];
    for dy in 0..fit_h {
        let sy_f = ((dy as f32 + 0.5) * sh / fit_h as f32 - 0.5).clamp(0.0, (sh - 1.0).max(0.0));
        let y0 = sy_f.floor() as usize;
        let y1 = (y0 + 1).min(src_h as usize - 1);
        let fy = sy_f - y0 as f32;

        for dx in 0..fit_w {
            let sx_f =
                ((dx as f32 + 0.5) * sw / fit_w as f32 - 0.5).clamp(0.0, (sw - 1.0).max(0.0));
            let x0 = sx_f.floor() as usize;
            let x1 = (x0 + 1).min(src_w as usize - 1);
            let fx = sx_f - x0 as f32;

            let idx = |x: usize, y: usize| -> usize { (y * src_w as usize + x) * 4 };
            let p00 = &src[idx(x0, y0)..idx(x0, y0) + 4];
            let p10 = &src[idx(x1, y0)..idx(x1, y0) + 4];
            let p01 = &src[idx(x0, y1)..idx(x0, y1) + 4];
            let p11 = &src[idx(x1, y1)..idx(x1, y1) + 4];

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let dst_off = ((oy + dy) * dw + (ox + dx)) * 4;
            for c in 0..4 {
                let v = f32::from(p00[c]) * w00
                    + f32::from(p10[c]) * w10
                    + f32::from(p01[c]) * w01
                    + f32::from(p11[c]) * w11;
                out[dst_off + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(out)
}

fn pixbuf_to_centered_rgba8(
    pb: &gtk4::gdk_pixbuf::Pixbuf,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let w = pb.width().max(1) as usize;
    let h = pb.height().max(1) as usize;
    let channels = pb.n_channels().max(3) as usize;
    let rowstride = pb.rowstride().max(0) as usize;
    // SAFETY: Reading immutable pixel slice owned by `pb` while `pb` stays alive.
    let raw = unsafe { pb.pixels() };
    if raw.len()
        < rowstride
            .saturating_mul(h.saturating_sub(1))
            .saturating_add(w * channels)
    {
        return None;
    }

    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let dim_u = usize::from(dim);
    let copy_w = w.min(dim_u);
    let copy_h = h.min(dim_u);
    let ox = (dim_u - copy_w) / 2;
    let oy = (dim_u - copy_h) / 2;
    let mut out = vec![0_u8; dim_u * dim_u * 4];
    for y in 0..copy_h {
        let src_row = &raw[y * rowstride..];
        for x in 0..copy_w {
            let soff = x * channels;
            let doff = ((oy + y) * dim_u + (ox + x)) * 4;
            out[doff] = src_row[soff];
            out[doff + 1] = src_row[soff + 1];
            out[doff + 2] = src_row[soff + 2];
            out[doff + 3] = if channels >= 4 {
                src_row[soff + 3]
            } else {
                255
            };
        }
    }
    if sni_pixmap_has_visible_pixels(&out) {
        Some((dim, dim, out))
    } else {
        None
    }
}

fn load_pixbuf_as_centered_rgba8(path: &Path, target_px: u16) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        && let Ok(bytes) = std::fs::read(path)
        && let Some(img) = rasterize_svg_rgba8(&bytes, dim, dim, None)
    {
        return Some(img);
    }
    let px = i32::from(dim);
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, px, px, true).ok()?;
    pixbuf_to_centered_rgba8(&pb, target_px)
}

fn load_gio_file_as_centered_rgba8(
    file: &gtk4::gio::File,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    if let Some(path) = file.path() {
        return load_pixbuf_as_centered_rgba8(&path, target_px);
    }
    // Supports embedded `resource://` Adwaita symbolic icons on minimal Arch installs.
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    if file.uri().to_ascii_lowercase().ends_with(".svg")
        && let Ok((bytes, _)) = file.load_bytes(gtk4::gio::Cancellable::NONE)
        && let Some(img) = rasterize_svg_rgba8(&bytes, dim, dim, None)
    {
        return Some(img);
    }
    let stream = file.read(gtk4::gio::Cancellable::NONE).ok()?;
    let px = i32::from(dim);
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
        &stream,
        px,
        px,
        true,
        gtk4::gio::Cancellable::NONE,
    )
    .ok()?;
    pixbuf_to_centered_rgba8(&pb, target_px)
}

fn find_icon_file_in_dir(theme_dir: &Path, icon_name: &str) -> Option<PathBuf> {
    if icon_name.is_empty() || !theme_dir.is_dir() {
        return None;
    }
    for ext in ["svg", "png", "xpm"] {
        let direct = theme_dir.join(format!("{icon_name}.{ext}"));
        if direct.is_file() {
            return Some(direct);
        }
    }
    if let Ok(entries) = std::fs::read_dir(theme_dir) {
        for entry in entries.flatten().take(12) {
            let sub = entry.path();
            if !sub.is_dir() {
                continue;
            }
            for ext in ["svg", "png"] {
                let cand = sub.join(format!("{icon_name}.{ext}"));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn tint_symbolic_rgba8(rgba: &mut [u8], tint: Rgb) {
    for px in rgba.as_chunks_mut::<4>().0 {
        if px[3] > 0 {
            px[0] = tint.r;
            px[1] = tint.g;
            px[2] = tint.b;
        }
    }
}

fn load_icon_theme_as_rgba8(
    icon_name: &str,
    target_px: u16,
    tint: Option<Rgb>,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let display = gdk4::Display::default()?;
    let theme = gtk4::IconTheme::for_display(&display);
    if !theme.has_icon(icon_name) {
        return None;
    }
    let paintable = theme.lookup_icon(
        icon_name,
        &[],
        i32::from(dim),
        1,
        gtk4::TextDirection::None,
        gtk4::IconLookupFlags::empty(),
    );
    let file = paintable.file()?;
    let (w, h, mut rgba) = load_gio_file_as_centered_rgba8(&file, dim)?;
    if let Some(rgb) = tint {
        tint_symbolic_rgba8(&mut rgba, rgb);
    }
    Some((w, h, rgba))
}

fn resolve_ui_slot_icon_rgba8(
    model: &ShellModel,
    slot: &str,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let specs = build_ui_icon_specs(model);
    let spec = specs.iter().find(|s| s.slot == slot)?;

    match spec.kind {
        UiIconKind::BrandVector { vertical, dark } => {
            let bytes = load_brand_svg_bytes(vertical, dark);
            // `target_px` corresponds to logical 20px at output scale (`scale = dim / 20`):
            // horizontal lockup is 40×20 (`dim*2 × dim`); vertical lockup is 28×28 (`1.4*dim`).
            let (dst_w, dst_h) = if vertical {
                let side =
                    ((u32::from(dim) * 14).div_ceil(10) as u16).clamp(28, MAX_STAGE_TRAY_ICON_PX);
                (side, side)
            } else {
                let w = (dim.saturating_mul(2)).clamp(40, MAX_STAGE_TRAY_ICON_PX);
                let h = dim.clamp(20, MAX_STAGE_TRAY_ICON_PX);
                (w, h)
            };
            if let Some(img) = rasterize_svg_rgba8(bytes, dst_w, dst_h, None) {
                return Some(img);
            }
        }
        UiIconKind::BundledAiRobot => {
            let bytes = load_ai_robot_svg_bytes();
            if let Some(img) = rasterize_svg_rgba8(bytes, dim, dim, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::BundledDeckSliders => {
            let bytes = load_deck_sliders_svg_bytes();
            if let Some(img) = rasterize_svg_rgba8(bytes, dim, dim, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::BundledTelemetry(g) => {
            let bytes = load_telem_svg_bytes(g);
            let d = ((u32::from(dim) * 4 / 5) as u16 + 1) & !1;
            let d = d.clamp(16, MAX_STAGE_TRAY_ICON_PX);
            if let Some(img) = rasterize_svg_rgba8(bytes, d, d, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::ThemeSymbolic => {}
    }

    if let Some(img) = load_icon_theme_as_rgba8(spec.icon_name, dim, spec.tint) {
        return Some(img);
    }
    if let Some(stripped) = spec.icon_name.strip_suffix("-symbolic")
        && let Some(img) = load_icon_theme_as_rgba8(stripped, dim, None)
    {
        return Some(img);
    }
    None
}

fn resolve_app_icon_rgba8(
    model: &ShellModel,
    app_key: &str,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let entry = match_desktop_app_for_stage(app_key, &model.desktop_apps);
    if let Some(ic) = entry.and_then(|e| e.icon.as_deref()) {
        if ic.starts_with('/') {
            let p = Path::new(ic);
            if p.is_file()
                && let Some(img) = load_pixbuf_as_centered_rgba8(p, dim)
            {
                return Some(img);
            }
        }
        let is_sym = ic.ends_with("-symbolic");
        if let Some(img) =
            load_icon_theme_as_rgba8(ic, dim, is_sym.then_some(model.theme.roles.ink))
        {
            return Some(img);
        }
    }
    // Try direct `app_id` or lowercase `app_id` or last reverse-DNS segment in IconTheme.
    let low = app_key.to_ascii_lowercase();
    let last_seg = low.rsplit('.').next().unwrap_or(&low);
    for cand in [app_key, low.as_str(), last_seg] {
        if !cand.is_empty()
            && let Some(img) = load_icon_theme_as_rgba8(cand, dim, None)
        {
            return Some(img);
        }
    }
    load_icon_theme_as_rgba8(
        "application-x-executable-symbolic",
        dim,
        Some(model.theme.roles.ink),
    )
}

/// Resolve an SNI tray item's icon into HiDPI straight-RGBA8 pixels (`target_px × target_px`,
/// clamped to `16..=64`), honoring Arch `breeze-dark` / Fcitx5 icon rules, custom `icon_theme_path`,
/// GTK4 `IconTheme` SVGs/PNGs, and SNI `icon_pixmap` fallback.
pub(crate) fn resolve_sni_tray_icon_rgba8(
    item: &SniItemSnapshot,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let preferred_name = preferred_sni_icon_name(item);
    let is_fcitx = item.id.to_ascii_lowercase().contains("fcitx")
        || item.title.contains("输入法")
        || preferred_name.to_ascii_lowercase().contains("fcitx");

    if !preferred_name.is_empty() {
        let as_path = Path::new(preferred_name);
        if as_path.is_file()
            && let Some(img) = load_pixbuf_as_centered_rgba8(as_path, dim)
        {
            return Some(img);
        }
        if let Some(ref theme_path) = item.icon_theme_path {
            let tp = Path::new(theme_path);
            if let Some(found) = find_icon_file_in_dir(tp, preferred_name)
                && let Some(img) = load_pixbuf_as_centered_rgba8(&found, dim)
            {
                return Some(img);
            }
        }

        let mut candidates: Vec<String> = Vec::with_capacity(8);
        if is_fcitx
            && matches!(
                preferred_name,
                "input-keyboard-symbolic" | "input-keyboard" | "fcitx-kbd-symbolic"
            )
        {
            candidates.push("fcitx-kbd".to_string());
        }
        candidates.push(preferred_name.to_string());
        if let Some(stripped) = preferred_name.strip_suffix("-symbolic") {
            candidates.push(stripped.to_string());
        }
        if let Some(stripped_app) = preferred_name.strip_prefix("org.fcitx.Fcitx5.") {
            candidates.push(stripped_app.to_string());
            if let Some(s) = stripped_app.strip_suffix("-symbolic") {
                candidates.push(s.to_string());
            }
        }
        if is_fcitx {
            for fb in ["fcitx", "org.fcitx.Fcitx5", "input-keyboard-symbolic"] {
                candidates.push(fb.to_string());
            }
        }

        if let Some(display) = gdk4::Display::default() {
            let icon_theme = gtk4::IconTheme::for_display(&display);
            if let Some(ref theme_path) = item.icon_theme_path {
                let tp = Path::new(theme_path);
                if tp.is_dir() && !icon_theme.search_path().iter().any(|p| p == tp) {
                    icon_theme.add_search_path(tp);
                }
            }
            for cand in &candidates {
                if cand.is_empty() || !icon_theme.has_icon(cand) {
                    continue;
                }
                let paintable = icon_theme.lookup_icon(
                    cand,
                    &[],
                    i32::from(dim),
                    1,
                    gtk4::TextDirection::None,
                    gtk4::IconLookupFlags::empty(),
                );
                if let Some(file) = paintable.file()
                    && let Some(img) = load_gio_file_as_centered_rgba8(&file, dim)
                {
                    return Some(img);
                }
            }
        }
    }

    if let Some(ref pix) = item.icon_pixmap
        && pix.width > 0
        && pix.height > 0
        && sni_pixmap_has_visible_pixels(&pix.rgba8)
        && let Some(resized) = resize_rgba8_bilinear(&pix.rgba8, pix.width, pix.height, dim, dim)
    {
        return Some((dim, dim, resized));
    }

    None
}

/// Decide whether a hidden interactive overlay window should be `unrealize`d after retirement under
/// the active [`StageUiResidencePolicy`].
pub(crate) fn should_unrealize_overlay_on_retire(
    policy: StageUiResidencePolicy,
    surface_key: &str,
) -> bool {
    match policy {
        StageUiResidencePolicy::BalancedResident | StageUiResidencePolicy::EcoOnDemand => true,
        StageUiResidencePolicy::UltraLowLatency => {
            // Keep the 4 high-frequency interactive surfaces pre-realized for sub-millisecond
            // summoning while still freeing rare dialogs (`polkit`, `power`) when closed.
            !matches!(
                surface_key,
                "niridesk-omniray" | "niridesk-deck" | "niridesk-notifications" | "niridesk-ai"
            )
        }
    }
}

/// Delay between `set_visible(false)` and `WidgetExt::unrealize` for hidden interactive overlays.
pub(crate) const fn overlay_retire_unrealize_delay(policy: StageUiResidencePolicy) -> Duration {
    match policy {
        StageUiResidencePolicy::EcoOnDemand => Duration::from_millis(120),
        StageUiResidencePolicy::BalancedResident => Duration::from_millis(350),
        StageUiResidencePolicy::UltraLowLatency => Duration::from_millis(350),
    }
}

/// Idle grace period before `EcoOnDemand` deep-reclaims cached CSS providers and hidden surfaces.
pub(crate) const ECO_IDLE_DEEP_RECLAIM_DELAY: Duration = Duration::from_secs(30);

impl ShellCoordinator {
    /// Push `StageRailState` to `niridesk-stage --role full` ONLY when active AND state actually
    /// mutated since the previous sync (enforcing strict Idle 0 FPS on the Stage side).
    pub(crate) fn sync_stage_rail_if_changed(&mut self) {
        if self.model.ephemeral || !self.stage_rail_active {
            return;
        }
        let next = build_stage_rail_state(&self.model);
        if self.last_stage_rail_state.as_ref() == Some(&next) {
            return;
        }
        self.last_stage_rail_state = Some(next.clone());
        self.backend
            .send(BackendCommand::StageSyncRailState(Box::new(next)));
    }

    /// Handle `StageRailStateChanged { active }` handoff between `niridesk-stage --role full`
    /// and GTK4's 5-island `SpatialRailSurface`.
    pub(crate) fn handle_stage_rail_lifecycle(&mut self, active: bool) {
        if self.model.ephemeral {
            return;
        }
        self.stage_rail_active = active;
        if active {
            // Push theme, edge, and initial metadata-only rail state BEFORE suspending GTK4 islands
            // so Stage renders its first optical rail frame with zero visual gap.
            self.last_stage_rail_state = None;
            let theme_req = build_stage_set_theme_request(&self.model);
            self.backend
                .send(BackendCommand::StageSyncTheme(Box::new(theme_req)));
            self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                StageRequest::SetRailEdge {
                    edge: self.model.snapshot.rail_edge.as_slug().to_string(),
                },
            )));
            self.sync_stage_rail_if_changed();
            self.rail.set_stage_suspended(true);
            self.sync_compositor_blur_all();
        } else {
            // Automatic seamless fallback to GTK4 5-island Spatial Rail if Stage exits/crashes.
            self.last_stage_rail_state = None;
            self.rail.set_stage_suspended(false);
            self.rail.sync_from_model(&self.model);
            self.rail.sync_dynamic_offsets();
            self.sync_compositor_blur_all();
        }
    }

    /// Fulfill `StageEvent::NeedTrayIcon { item_id, icon_hash, target_px }` strictly on Stage cache
    /// miss or HiDPI output scale change, supporting themed UI symbolic/brand icons (`"ui:<slot>"`),
    /// real `.desktop` running-app icons (`"app:<app_id>"`), and SNI tray icons.
    pub(crate) fn handle_stage_need_tray_icon(
        &mut self,
        item_id: &str,
        icon_hash: u64,
        target_px: u16,
    ) {
        if self.model.ephemeral || !self.stage_rail_active {
            return;
        }
        let resolved = if let Some(slot) = item_id.strip_prefix("ui:") {
            resolve_ui_slot_icon_rgba8(&self.model, slot, target_px)
        } else if let Some(app_key) = item_id.strip_prefix("app:") {
            resolve_app_icon_rgba8(&self.model, app_key, target_px)
        } else {
            self.model
                .tray_items
                .iter()
                .find(|it| it.registered_id == item_id)
                .and_then(|item| resolve_sni_tray_icon_rgba8(item, target_px))
        };
        let Some((w, h, rgba)) = resolved else {
            return;
        };
        let rgba_b64 = encode_rgba_base64(&rgba);
        self.backend.send(BackendCommand::StageUploadTrayIcon {
            icon_hash,
            width: w,
            height: h,
            rgba_b64,
        });
    }

    /// Deep memory reclaim executed after 30 s of zero open interactive overlays in `EcoOnDemand`
    /// mode: evicts non-active CSS providers, unrealizes any hidden realized windows, triggers GL
    /// DMA-BUF reclaim, and trims glibc arenas while keeping IPC, D-Bus, and hotkeys 100% live.
    pub(crate) fn run_eco_idle_deep_reclaim(&mut self) {
        if self.residence_policy != StageUiResidencePolicy::EcoOnDemand
            || !self.open_interactive.is_empty()
        {
            return;
        }
        // Keep ONLY the currently active display CSS provider in `css_cache`.
        let active_key = CssCacheKey::from_theme(&self.model.theme);
        self.css_cache.retain(|k, _| *k == active_key);
        self.dynamic_css_order.retain(|k| *k == active_key);

        let mut any_gl = false;
        let hidden_candidates = [
            &self.quick_deck.window,
            &self.dynamic_island.window,
            &self.rail_tooltip.window,
            &self.omniray.window,
            &self.notif_drawer.window,
            &self.ai_drawer.window,
            &self.power.window,
            &self.polkit.window,
            &self.osd.window,
            &self.toast.window,
        ];
        for win in hidden_candidates {
            if !win.is_visible() && !win.is_mapped() && win.is_realized() {
                if let Some(ref mut mgr) = self.blur_mgr {
                    mgr.release_window_blur(win.upcast_ref());
                }
                if crate::wayland_bridge::window_uses_gl_renderer(win) {
                    any_gl = true;
                }
                WidgetExt::unrealize(win);
            }
        }
        if self.wallpaper_external_active
            && !self.wallpaper.window.is_visible()
            && !self.wallpaper.window.is_mapped()
            && self.wallpaper.window.is_realized()
        {
            if crate::wayland_bridge::window_uses_gl_renderer(&self.wallpaper.window) {
                any_gl = true;
            }
            WidgetExt::unrealize(&self.wallpaper.window);
        }
        if any_gl {
            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
        }
        trim_allocator_memory();
    }
}

/// Arm or cancel the 30 s `EcoOnDemand` deep-reclaim timer based on current policy & open overlays.
pub(crate) fn schedule_or_cancel_eco_idle_trim(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    let should_arm = {
        let mut guard = rc_coord.borrow_mut();
        if let Some(prev) = guard.eco_idle_trim_timer.take() {
            prev.remove();
        }
        !guard.model.ephemeral
            && guard.residence_policy == StageUiResidencePolicy::EcoOnDemand
            && guard.open_interactive.is_empty()
    };
    if !should_arm {
        return;
    }
    let weak = Rc::downgrade(rc_coord);
    let src = glib::timeout_add_local_once(ECO_IDLE_DEEP_RECLAIM_DELAY, move || {
        let Some(strong) = weak.upgrade() else {
            return;
        };
        let mut guard = strong.borrow_mut();
        guard.eco_idle_trim_timer = None;
        guard.run_eco_idle_deep_reclaim();
    });
    rc_coord.borrow_mut().eco_idle_trim_timer = Some(src);
}

/// Route an interactive [`StageRailAction`] received from `niridesk-stage --role full` into
/// `ShellCoordinator`'s existing UI event pipeline.
pub(crate) fn handle_stage_rail_action(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: StageRailAction,
) {
    match action {
        StageRailAction::OpenLauncher => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenStudioAppearance => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::Appearance)),
                    action: SurfaceAction::Open,
                },
            );
        }
        StageRailAction::BarToggle => {
            handle_ui_event(rc_coord, UiEvent::BarToggle);
        }
        StageRailAction::FocusWorkspace { idx } => {
            handle_ui_event(rc_coord, UiEvent::FocusWorkspaceIndex(idx));
        }
        StageRailAction::StepWorkspace { delta } => {
            handle_ui_event(rc_coord, UiEvent::StepWorkspace(delta));
        }
        StageRailAction::FocusWindow { window_id } => {
            handle_ui_event(rc_coord, UiEvent::FocusWindow(window_id));
        }
        StageRailAction::CloseWindow { window_id } => {
            handle_ui_event(rc_coord, UiEvent::CloseWindow(window_id));
        }
        StageRailAction::ToggleClockDrawer | StageRailAction::OpenNotifications => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Notifications,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::ToggleDnd => {
            handle_ui_event(rc_coord, UiEvent::ToggleDnd);
        }
        StageRailAction::ToggleRecording => {
            handle_ui_event(rc_coord, UiEvent::ToggleScreenRecord);
        }
        StageRailAction::OpenCastMenu => {
            handle_ui_event(rc_coord, UiEvent::OpenCastMenu);
        }
        StageRailAction::ToggleOverview => {
            handle_ui_event(rc_coord, UiEvent::ToggleOverview);
        }
        StageRailAction::MediaPlayPause => {
            handle_ui_event(rc_coord, UiEvent::MediaControl(MediaCommand::PlayPause));
        }
        StageRailAction::ToggleMediaIsland => {
            handle_ui_event(rc_coord, UiEvent::DynamicIslandRailClick);
        }
        StageRailAction::HoverMediaIsland { entered } => {
            handle_ui_event(rc_coord, UiEvent::DynamicIslandRailHover(entered));
        }
        StageRailAction::HoverTargetChanged {
            target,
            anchor_x,
            anchor_y,
        } => {
            handle_ui_event(
                rc_coord,
                UiEvent::StageRailHoverChanged {
                    target,
                    anchor_x,
                    anchor_y,
                },
            );
        }
        StageRailAction::OpenQuickDeck => {
            handle_ui_event(rc_coord, UiEvent::OpenQuickDeck(QuickDeckSection::None));
        }
        StageRailAction::OpenQuickDeckSection { section } => {
            if section == "wireless" {
                let (already_open, expanded_other) = {
                    let guard = rc_coord.borrow();
                    (
                        guard.is_quick_deck_open(),
                        guard.quick_deck.expanded_section() != QuickDeckSection::None,
                    )
                };
                if already_open && expanded_other {
                    {
                        let guard = rc_coord.borrow();
                        guard.quick_deck.collapse_expanders();
                        guard.quick_deck.grab_initial_focus();
                    }
                    handle_ui_event(rc_coord, UiEvent::RefreshWirelessBatteries);
                } else {
                    handle_ui_event(rc_coord, UiEvent::OpenQuickDeck(QuickDeckSection::None));
                    if rc_coord.borrow().is_quick_deck_open() {
                        handle_ui_event(rc_coord, UiEvent::RefreshWirelessBatteries);
                    }
                }
            } else {
                let sec = match section.as_str() {
                    "audio" => QuickDeckSection::Audio,
                    "wifi" => QuickDeckSection::Wifi,
                    "bluetooth" => QuickDeckSection::Bluetooth,
                    _ => QuickDeckSection::None,
                };
                handle_ui_event(rc_coord, UiEvent::OpenQuickDeck(sec));
            }
        }
        StageRailAction::OpenAiDrawer => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::AiDrawer,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenPowerMenu => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenStudioCard { tab, card_id } => {
            if let Some(parsed_tab) = StudioTab::from_slug(&tab) {
                handle_ui_event(
                    rc_coord,
                    UiEvent::OpenStudioCard {
                        tab: parsed_tab,
                        card_id,
                    },
                );
            }
        }
        StageRailAction::StepVolume { delta_pct } => {
            handle_ui_event(rc_coord, UiEvent::StepVolume(i16::from(delta_pct)));
        }
        StageRailAction::StepBrightness { delta_pct } => {
            handle_ui_event(rc_coord, UiEvent::StepBrightness(i16::from(delta_pct)));
        }
        StageRailAction::ToggleMute => {
            handle_ui_event(rc_coord, UiEvent::ToggleMute);
        }
        StageRailAction::CyclePerfMode => {
            handle_ui_event(rc_coord, UiEvent::CyclePerfMode);
        }
        StageRailAction::ActivateTrayItem { item_id, x, y } => {
            let (item_is_menu, menu_path) = {
                let mut guard = rc_coord.borrow_mut();
                guard.last_stage_tray_anchor = Some((x, y));
                guard
                    .model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
                    .map_or((false, None), |it| (it.item_is_menu, it.menu_path.clone()))
            };
            if item_is_menu {
                if let Some(path) = menu_path {
                    handle_ui_event(
                        rc_coord,
                        UiEvent::TrayFetchMenu {
                            registered_id: item_id,
                            menu_path: path,
                            x,
                            y,
                        },
                    );
                } else {
                    handle_ui_event(
                        rc_coord,
                        UiEvent::TrayContextMenu {
                            registered_id: item_id,
                            x,
                            y,
                        },
                    );
                }
            } else {
                handle_ui_event(
                    rc_coord,
                    UiEvent::TrayActivate {
                        registered_id: item_id,
                        x,
                        y,
                    },
                );
            }
        }
        StageRailAction::ContextMenuTrayItem { item_id, x, y } => {
            let menu_path = {
                let mut guard = rc_coord.borrow_mut();
                guard.last_stage_tray_anchor = Some((x, y));
                guard
                    .model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
                    .and_then(|it| it.menu_path.clone())
            };
            if let Some(path) = menu_path {
                handle_ui_event(
                    rc_coord,
                    UiEvent::TrayFetchMenu {
                        registered_id: item_id,
                        menu_path: path,
                        x,
                        y,
                    },
                );
            } else {
                handle_ui_event(
                    rc_coord,
                    UiEvent::TrayContextMenu {
                        registered_id: item_id,
                        x,
                        y,
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use niridesk_sys::{SniIconPixmap, SniItemCategory, StateStore, UserDesktopState};

    use super::*;

    fn sample_sni_item(id: &str, icon_name: &str, label: Option<&str>) -> SniItemSnapshot {
        SniItemSnapshot {
            registered_id: format!(":1.42/{id}"),
            bus_name: ":1.42".to_string(),
            object_path: format!("/{id}"),
            interface_name: "org.kde.StatusNotifierItem".to_string(),
            id: id.to_string(),
            title: format!("{id} Title"),
            label: label.map(str::to_string),
            category: SniItemCategory::ApplicationStatus,
            status: SniItemStatus::Active,
            icon_name: icon_name.to_string(),
            overlay_icon_name: None,
            attention_icon_name: None,
            icon_theme_path: None,
            icon_pixmap: None,
            menu_path: Some("/MenuBar".to_string()),
            item_is_menu: false,
            tooltip: None,
            owner_pid: None,
            process_name: None,
        }
    }

    #[test]
    fn tray_icon_hash_is_deterministic_non_zero_and_sensitive_to_state_changes() {
        let mut a = sample_sni_item("fcitx", "fcitx-kbd", None);
        let h1 = compute_tray_icon_hash(&a);
        assert_ne!(h1, 0);
        assert_eq!(h1, compute_tray_icon_hash(&a));

        // Changing icon name (e.g. IME switching EN <-> ZH) must change hash!
        a.icon_name = "fcitx-pinyin".to_string();
        let h2 = compute_tray_icon_hash(&a);
        assert_ne!(h1, h2);

        // Changing pixmap pixels must also change hash!
        a.icon_pixmap = Some(SniIconPixmap {
            width: 2,
            height: 2,
            rgba8: vec![255; 16],
            cairo_bgra8_premultiplied: vec![255; 16],
        });
        let h3 = compute_tray_icon_hash(&a);
        assert_ne!(h2, h3);
    }

    #[test]
    fn build_stage_rail_state_is_metadata_only_and_handles_text_only_tray_items() {
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.tray_items = vec![
            sample_sni_item("fcitx_text", "", Some("中")),
            sample_sni_item("steam", "steam", None),
            SniItemSnapshot {
                status: SniItemStatus::Passive,
                ..sample_sni_item("hidden_passive", "hidden", None)
            },
        ];

        let state = build_stage_rail_state(&model);
        assert!(state.rail_visible);
        assert_eq!(state.tray_total_count, 2);
        assert_eq!(state.tray_items.len(), 2);
        assert_eq!(state.tray_items[0].label, "中");
        assert_eq!(state.tray_items[0].icon_hash, 0);
        assert_ne!(state.tray_items[1].icon_hash, 0);
        assert!(state.tray_items[1].has_menu);
        assert!(state.ui_icon_hash("telem_cpu").is_some());
        assert!(state.ui_icon_hash("telem_gpu").is_some());
        assert!(state.ui_icon_hash("telem_mem").is_some());
        assert_eq!(build_ui_icon_specs(&model).len(), 11);
    }

    #[test]
    fn extract_telemetry_metrics_populates_mem_used_and_net_activity_flags() {
        use niridesk_sys::{CpuTelemetry, MemoryTelemetry, NetworkTelemetry};

        let none_metrics = extract_telemetry_metrics(None);
        assert_eq!(none_metrics.mem_used_label, None);
        assert!(!none_metrics.net_rx_active);
        assert!(!none_metrics.net_tx_active);

        let snap = SystemTelemetrySnapshot {
            cpu: CpuTelemetry {
                usage_percent: 25.0,
                per_core_percent: vec![25.0],
                cur_freq_mhz: 3200,
                min_freq_mhz: 800,
                max_freq_mhz: 4800,
                scaling_driver: "amd-pstate".into(),
                scaling_governor: "powersave".into(),
                epp: None,
                available_epp: Vec::new(),
                package_temp_c: Some(55.0),
            },
            memory: MemoryTelemetry {
                total_bytes: 16 * 1024 * 1024 * 1024,
                available_bytes: 6 * 1024 * 1024 * 1024,
                used_bytes: (9.6 * 1024.0 * 1024.0 * 1024.0) as u64,
                usage_percent: 60.0,
                swap_total_bytes: 0,
                swap_free_bytes: 0,
                swap_used_bytes: 0,
                swap_usage_percent: 0.0,
            },
            disks: Vec::new(),
            nvme_temps: Vec::new(),
            gpus: Vec::new(),
            network: NetworkTelemetry {
                interface: Some("wlan0".into()),
                ipv4: Some("192.168.1.50".into()),
                rx_bytes_per_sec: NET_ACTIVE_BPS,
                tx_bytes_per_sec: NET_ACTIVE_BPS - 1,
            },
        };
        let metrics = extract_telemetry_metrics(Some(&snap));
        assert_eq!(metrics.mem_used_label.as_deref(), Some("9.6G"));
        assert!(metrics.net_rx_active);
        assert!(!metrics.net_tx_active);
    }

    #[test]
    fn bilinear_rgba8_resize_preserves_aspect_ratio_and_bounds() {
        // 4x2 solid cyan rectangle -> resized into 8x8 canvas centers into 8x4 band.
        let mut src = Vec::with_capacity(4 * 2 * 4);
        for _ in 0..8 {
            src.extend_from_slice(&[57, 197, 187, 255]);
        }
        let dst = resize_rgba8_bilinear(&src, 4, 2, 8, 8).expect("resize ok");
        assert_eq!(dst.len(), 8 * 8 * 4);
        // Top row (y=0) is letterbox transparent padding.
        assert_eq!(&dst[0..4], &[0, 0, 0, 0]);
        // Center pixel (4, 4) is opaque cyan.
        let center = (4 * 8 + 4) * 4;
        assert_eq!(dst[center], 57);
        assert_eq!(dst[center + 1], 197);
        assert_eq!(dst[center + 2], 187);
        assert_eq!(dst[center + 3], 255);
    }

    #[test]
    fn residence_policy_controls_overlay_unrealize_and_retire_delays() {
        assert!(should_unrealize_overlay_on_retire(
            StageUiResidencePolicy::BalancedResident,
            "niridesk-omniray"
        ));
        assert!(should_unrealize_overlay_on_retire(
            StageUiResidencePolicy::EcoOnDemand,
            "niridesk-omniray"
        ));
        assert!(!should_unrealize_overlay_on_retire(
            StageUiResidencePolicy::UltraLowLatency,
            "niridesk-omniray"
        ));
        assert!(should_unrealize_overlay_on_retire(
            StageUiResidencePolicy::UltraLowLatency,
            "niridesk-polkit"
        ));
        assert!(
            overlay_retire_unrealize_delay(StageUiResidencePolicy::EcoOnDemand)
                < overlay_retire_unrealize_delay(StageUiResidencePolicy::BalancedResident)
        );
    }

    #[test]
    fn build_ui_icon_specs_emits_strictly_unique_slots_when_all_optional_indicators_are_active() {
        crate::run_on_gtk_test_thread(|| {
            use niridesk_sys::{
                MprisTrackInfo, WirelessBatteryDevice, WirelessBatterySource, WirelessChargingState,
                WirelessDeviceKind,
            };

            let store = StateStore::open_in_memory().unwrap();
            let mut model = ShellModel::new(true, store, UserDesktopState::default());
            model.snapshot.rail_show_telemetry = true;
            model.snapshot.mic_muted = true;
            model.snapshot.idle_inhibited = true;
            model.wireless_batteries.devices = vec![WirelessBatteryDevice {
                id: "mouse-1".to_string(),
                name: "Gaming Mouse".to_string(),
                kind: WirelessDeviceKind::Mouse,
                source: WirelessBatterySource::UPower,
                percent: Some(42),
                charging_state: WirelessChargingState::Discharging,
                needs_udev_permission: false,
                dev_path: None,
                vid_pid: None,
                mac_address: None,
            }];
            model.mpris = Some(MprisTrackInfo {
                bus_name: "org.mpris.MediaPlayer2.mpv".to_string(),
                player_identity: "mpv".to_string(),
                title: "Test Track".to_string(),
                artist: "Test Artist".to_string(),
                album: String::new(),
                art_url: None,
                status: MprisPlaybackStatus::Playing,
                length_us: Some(180_000_000),
                position_us: 30_000_000,
            });

            let specs = build_ui_icon_specs(&model);
            let mut seen = HashSet::new();
            for spec in &specs {
                assert!(
                    seen.insert(spec.slot),
                    "duplicate UI icon slot emitted: {}",
                    spec.slot
                );
            }
            assert!(seen.contains("batt"));
            assert!(seen.contains("media"));
            assert!(seen.contains("mic_muted"));
            assert!(seen.contains("awake"));
            assert_eq!(specs.iter().filter(|s| s.slot == "telem_cpu").count(), 1);
            assert_eq!(specs.iter().filter(|s| s.slot == "telem_gpu").count(), 1);
            assert_eq!(specs.iter().filter(|s| s.slot == "telem_mem").count(), 1);
        });
    }
}
