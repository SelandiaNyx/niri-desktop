//! Pure metadata projection transforming [`ShellModel`] into compact [`StageRailState`] and
//! [`StageRequest::SetTheme`] snapshots (zero raw pixel arrays).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use niridesk_design::Rgb;
use niridesk_design::telemetry_policy::{NET_ACTIVE_BPS, format_compact_gib, format_compact_rate};
use niridesk_ipc::PerfMode;
use niridesk_ipc::stage::{
    MAX_STAGE_RAIL_APPS, MAX_STAGE_RAIL_CAPSULES, MAX_STAGE_RAIL_TRAY_ITEMS,
    MAX_STAGE_RAIL_WORKSPACES, StageRailApp, StageRailCapsule, StageRailState, StageRailTrayItem,
    StageRailUiIcon, StageRailWorkspace, StageRequest,
};
use niridesk_sys::{
    DesktopAppEntry, MprisPlaybackStatus, SniItemSnapshot, SniItemStatus, SystemTelemetrySnapshot,
};

use super::icon_raster::{build_ui_icon_specs, compute_ui_slot_hash};
use crate::state::{ShellModel, local_clock_parts};

pub(super) const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
pub(super) fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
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

pub(super) fn preferred_sni_icon_name(item: &SniItemSnapshot) -> &str {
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

pub(super) fn sni_pixmap_has_visible_pixels(rgba8: &[u8]) -> bool {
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

pub(super) struct ExtractedStageTelemetry {
    pub(super) cpu_pct: u8,
    pub(super) cpu_temp_c: Option<i16>,
    pub(super) gpu_pct: u8,
    pub(super) gpu_temp_c: Option<i16>,
    pub(super) mem_pct: u8,
    pub(super) mem_temp_c: Option<i16>,
    pub(super) mem_used_label: Option<String>,
    pub(super) net_pct: u8,
    pub(super) net_label: Option<String>,
    pub(super) net_rx_label: Option<String>,
    pub(super) net_tx_label: Option<String>,
    pub(super) net_rx_active: bool,
    pub(super) net_tx_active: bool,
}

fn round_temp_c(v: Option<f32>) -> Option<i16> {
    v.filter(|t| t.is_finite() && *t > -40.0 && *t < 150.0)
        .map(|t| t.round() as i16)
}

pub(super) fn extract_telemetry_metrics(tele: Option<&SystemTelemetrySnapshot>) -> ExtractedStageTelemetry {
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
