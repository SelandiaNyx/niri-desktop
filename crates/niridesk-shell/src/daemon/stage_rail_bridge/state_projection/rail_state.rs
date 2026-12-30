//! Full [`StageRailState`] and [`StageRequest::SetTheme`] metadata projection builders.
//!
//! Strictly transmits ZERO pixel arrays: tray items carry only `(item_id, label, has_menu,
//! icon_hash)`. Delegates collection/label projections to [`super::sections`] and telemetry
//! extraction to [`super::telemetry`], then applies `.sanitized()` defense-in-depth.

use niridesk_ipc::PerfMode;
use niridesk_ipc::stage::{
    MAX_STAGE_RAIL_CAPSULES, StageRailCapsule, StageRailState, StageRailUiIcon, StageRequest,
};

use super::sanitize::{clamp_optional_opacity, sanitize_projected_id, sanitize_projected_text};
use super::sections::{
    format_recording_mmss, project_active_cast_label, project_apps, project_media, project_tray,
    project_workspaces,
};
use super::telemetry::{ExtractedStageTelemetry, extract_telemetry_metrics};
use crate::daemon::stage_rail_bridge::icon_raster::{build_ui_icon_specs, compute_ui_slot_hash};
use crate::state::{ShellModel, clamp_chroma_scale, clamp_hue_nudge_deg, local_clock_parts};

fn perf_mode_stage_slug(mode: PerfMode) -> &'static str {
    match mode {
        PerfMode::Eco => "power_saver",
        PerfMode::Balanced => "balanced",
        PerfMode::Performance => "performance",
        PerfMode::Gaming => "gaming",
    }
}

/// Strictly transmits ZERO pixel arrays; tray items carry only `(item_id, label, has_menu, icon_hash)`.
pub(crate) fn build_stage_rail_state(model: &ShellModel) -> StageRailState {
    let workspaces = project_workspaces(model);
    let apps = project_apps(model);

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
    let clock_primary = sanitize_projected_text(&fmt_clock.stage_primary, 16);
    let clock_secondary = fmt_clock
        .stage_secondary
        .as_deref()
        .map(|s| sanitize_projected_text(s, 24))
        .filter(|s| !s.is_empty());

    let recording_active = model.snapshot.recording_active;
    let recording_label =
        recording_active.then(|| format_recording_mmss(model.recording_elapsed_ms));
    let focus_timer_label = crate::surfaces::quick_deck::focus_timer::current_rail_badge_label()
        .map(|s| sanitize_projected_text(&s, 20))
        .filter(|s| !s.is_empty());

    let (media_present, media_playing, media_label, media_progress_permille) = project_media(model);
    let media_island_open = model
        .snapshot
        .open_surfaces
        .iter()
        .any(|s| s == "niridesk-island");

    let telem = if model.snapshot.rail_show_telemetry {
        extract_telemetry_metrics(model.telemetry.as_ref())
    } else {
        ExtractedStageTelemetry::disabled()
    };

    let (tray_items, active_tray_total) = project_tray(model);
    let wireless_battery_pct = model
        .wireless_batteries
        .devices
        .iter()
        .filter_map(|d| d.percent)
        .min()
        .map(|p| p.min(100));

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
    let bt_enabled = model.bluetooth.powered() == Some(true);
    let bt_connected = bt_enabled && model.bluetooth.devices.iter().any(|d| d.connected);
    let ui_icons: Vec<StageRailUiIcon> = build_ui_icon_specs(model)
        .iter()
        .map(|spec| StageRailUiIcon {
            slot: sanitize_projected_id(spec.slot, 24),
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
        focus_timer_label,
        media_present,
        media_playing,
        media_label,
        media_progress_permille,
        media_island_open,
        show_telemetry: model.snapshot.rail_show_telemetry,
        cpu_pct: telem.cpu_pct,
        cpu_temp_c: telem.cpu_temp_c,
        gpu_pct: telem.gpu_pct,
        gpu_busy_available: telem.gpu_busy_available,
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
        active_cast_count: u8::try_from(model.niri.casts.values().filter(|c| c.is_active).count())
            .unwrap_or(u8::MAX),
        active_cast_dynamic: model
            .niri
            .casts
            .values()
            .any(|c| c.is_active && c.is_dynamic_target),
        active_cast_label: project_active_cast_label(model),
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
                id: sanitize_projected_id(&c.id, 24),
                text: sanitize_projected_text(&c.text, 16),
                active: c.active,
                warn: c.warn,
            })
            .collect(),
    }
    .sanitized()
}

/// Build the `StageRequest::SetTheme` matching `model.theme` & `model.user_state.appearance`,
/// clamping opacity, hue nudge, and chroma scale to finite valid ranges.
pub(crate) fn build_stage_set_theme_request(model: &ShellModel) -> StageRequest {
    let dynamic_active = model.user_state.appearance.dynamic_palette_active;
    StageRequest::SetTheme {
        preset_id: model.theme.preset_id.clone(),
        dark: model.theme.mode.is_dark(),
        eye_care: Some(model.theme.eye_care.as_str().to_string()),
        corner_profile: Some(model.theme.corner_profile.as_str().to_string()),
        reduced_motion: model.theme.reduced_motion,
        opacity_override: clamp_optional_opacity(model.theme.opacity_override),
        optical_frost_ring: model.theme.optical_frost_ring,
        dynamic_seed_hex: dynamic_active
            .then(|| model.user_state.appearance.wallpaper_seed.clone())
            .flatten(),
        dynamic_variant: dynamic_active
            .then(|| model.user_state.appearance.dynamic_variant.clone())
            .flatten(),
        hue_nudge_deg: clamp_hue_nudge_deg(model.user_state.appearance.hue_nudge_deg) as f32,
        chroma_scale: clamp_chroma_scale(model.user_state.appearance.chroma_scale) as f32,
    }
}
