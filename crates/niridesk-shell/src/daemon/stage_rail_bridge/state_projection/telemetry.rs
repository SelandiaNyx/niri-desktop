//! Telemetry snapshot extraction into bounded percentages, rounded temperatures, and compact
//! rate/memory labels for `StageRailState`.
//!
//! Guards every float conversion with `is_finite()` checks so malformed sensor readings (`NaN`,
//! `±inf`, or out-of-range temperatures) degrade cleanly instead of propagating into Stage gauges.

use niridesk_design::telemetry_policy::{NET_ACTIVE_BPS, format_compact_gib, format_compact_rate};
use niridesk_sys::SystemTelemetrySnapshot;

use super::sanitize::clamp_percent_u8;

/// Projected telemetry fields ready to populate [`niridesk_ipc::stage::StageRailState`].
pub(in crate::daemon::stage_rail_bridge) struct ExtractedStageTelemetry {
    pub(in crate::daemon::stage_rail_bridge) cpu_pct: u8,
    pub(in crate::daemon::stage_rail_bridge) cpu_temp_c: Option<i16>,
    pub(in crate::daemon::stage_rail_bridge) gpu_pct: u8,
    pub(in crate::daemon::stage_rail_bridge) gpu_busy_available: bool,
    pub(in crate::daemon::stage_rail_bridge) gpu_temp_c: Option<i16>,
    pub(in crate::daemon::stage_rail_bridge) mem_pct: u8,
    pub(in crate::daemon::stage_rail_bridge) mem_temp_c: Option<i16>,
    pub(in crate::daemon::stage_rail_bridge) mem_used_label: Option<String>,
    pub(in crate::daemon::stage_rail_bridge) net_pct: u8,
    pub(in crate::daemon::stage_rail_bridge) net_label: Option<String>,
    pub(in crate::daemon::stage_rail_bridge) net_rx_label: Option<String>,
    pub(in crate::daemon::stage_rail_bridge) net_tx_label: Option<String>,
    pub(in crate::daemon::stage_rail_bridge) net_rx_active: bool,
    pub(in crate::daemon::stage_rail_bridge) net_tx_active: bool,
}

impl ExtractedStageTelemetry {
    /// Zeroed telemetry projection used when `rail_show_telemetry` is disabled.
    pub(super) fn disabled() -> Self {
        Self {
            cpu_pct: 0,
            cpu_temp_c: None,
            gpu_pct: 0,
            gpu_busy_available: false,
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
    }
}

fn round_temp_c(v: Option<f32>) -> Option<i16> {
    v.filter(|t| t.is_finite() && *t > -40.0 && *t < 150.0)
        .map(|t| t.round() as i16)
}

/// Extract Stage telemetry gauges and labels from an optional [`SystemTelemetrySnapshot`].
pub(in crate::daemon::stage_rail_bridge) fn extract_telemetry_metrics(
    tele: Option<&SystemTelemetrySnapshot>,
) -> ExtractedStageTelemetry {
    let Some(t) = tele else {
        return ExtractedStageTelemetry {
            net_label: Some("0K".to_string()),
            net_rx_label: Some("0K".to_string()),
            net_tx_label: Some("0K".to_string()),
            ..ExtractedStageTelemetry::disabled()
        };
    };
    let cpu_pct = clamp_percent_u8(t.cpu.usage_percent);
    let cpu_temp_c = round_temp_c(t.cpu.package_temp_c);
    let primary_gpu = t.primary_gpu();
    let gpu_pct = primary_gpu
        .and_then(|g| g.usage_percent())
        .map(clamp_percent_u8);
    let gpu_temp_c = round_temp_c(primary_gpu.and_then(|g| g.pkg_temp_c));
    let mem_pct = clamp_percent_u8(t.memory.usage_percent);
    let mem_temp_c = round_temp_c(t.memory_temp_c());
    let mem_used_label = Some(format_compact_gib(t.memory.used_bytes));
    let rx = t.network.rx_bytes_per_sec;
    let tx = t.network.tx_bytes_per_sec;
    let peak_net = rx.max(tx);
    let net_pct = if peak_net == 0 {
        0
    } else {
        let log_ratio = (peak_net as f64).log10() / 8.5;
        if log_ratio.is_finite() {
            (log_ratio.clamp(0.08, 1.0) * 100.0).round() as u8
        } else {
            0
        }
    };
    ExtractedStageTelemetry {
        cpu_pct,
        cpu_temp_c,
        gpu_pct: gpu_pct.unwrap_or_default(),
        gpu_busy_available: gpu_pct.is_some(),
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
