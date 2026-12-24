//! Pure-Rust unit tests for `rail/telemetry` sanitization and single-language tooltip formatting.
//!
//! - **What this file owns**: Offline tests without requiring a live GTK display.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuTelemetry, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry, MemoryTelemetry,
    NetworkTelemetry, SystemTelemetrySnapshot,
};

use super::MonitorKind;
use super::render::{
    build_metric_tooltip, format_tooltip_rate, format_vertical_ipv4, round_temp_c,
    sanitize_pct_f32,
};

fn bad_telemetry() -> SystemTelemetrySnapshot {
    SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: f32::NAN,
            per_core_percent: vec![f32::NAN],
            cur_freq_mhz: 3600,
            min_freq_mhz: 800,
            max_freq_mhz: 5000,
            scaling_driver: "test".into(),
            scaling_governor: "powersave".into(),
            epp: None,
            available_epp: Vec::new(),
            package_temp_c: Some(999.0),
        },
        memory: MemoryTelemetry {
            total_bytes: 16 * 1024 * 1024 * 1024,
            available_bytes: 8 * 1024 * 1024 * 1024,
            used_bytes: 8 * 1024 * 1024 * 1024,
            usage_percent: f32::INFINITY,
            swap_total_bytes: 0,
            swap_free_bytes: 0,
            swap_used_bytes: 0,
            swap_usage_percent: 0.0,
        },
        disks: Vec::new(),
        nvme_temps: Vec::new(),
        gpus: vec![GpuTelemetry {
            info: GpuDeviceInfo {
                card_name: "card0".into(),
                sysfs_card_path: PathBuf::from("/sys/class/drm/card0"),
                sysfs_device_path: PathBuf::from("/sys/class/drm/card0/device"),
                render_node: Some(PathBuf::from("/dev/dri/renderD128")),
                pci_bdf: "0000:00:00.0".into(),
                vendor_id: "0x1002".into(),
                device_id: "0x0000".into(),
                driver: "amdgpu".into(),
                model_name: "Test GPU".into(),
                has_connected_display: true,
            },
            runtime_suspended: false,
            busy_percent: f32::NEG_INFINITY,
            engines: GpuEngineUtilization::default(),
            vram_total_bytes: 0,
            vram_used_bytes: 0,
            sysmem_used_bytes: 0,
            act_freq_mhz: 0,
            cur_freq_mhz: 0,
            max_freq_mhz: 0,
            power_profile: None,
            power_watts: None,
            power_cap_watts: None,
            pkg_temp_c: Some(f32::NAN),
            vram_temp_c: None,
            fan_rpm: None,
        }],
        network: NetworkTelemetry::default(),
    }
}

#[test]
fn telemetry_formatters_sanitize_nan_temps_and_exact_ipv4() {
    assert_eq!(sanitize_pct_f32(f32::NAN), 0.0);
    assert_eq!(sanitize_pct_f32(f32::INFINITY), 0.0);
    assert_eq!(sanitize_pct_f32(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_pct_f32(150.0), 100.0);
    assert_eq!(sanitize_pct_f32(-5.0), 0.0);

    assert_eq!(round_temp_c(Some(f32::NAN)), None);
    assert_eq!(round_temp_c(Some(-50.0)), None);
    assert_eq!(round_temp_c(Some(200.0)), None);
    assert_eq!(round_temp_c(Some(48.6)), Some(49));

    assert_eq!(format_vertical_ipv4("192.168.1.42"), "192.168\n.1.42");
    assert_eq!(format_vertical_ipv4("1.2.3.4.5"), "1.2.3.4.5");
    assert_eq!(format_vertical_ipv4("10.0.\u{202E}1.2\x1b"), "10.0\n.1.2");

    assert_eq!(format_tooltip_rate(512), "512B/s");
    assert_eq!(format_tooltip_rate(42_500), "42KB/s");
    assert_eq!(format_tooltip_rate(2_500_000), "2.5MB/s");
    assert_eq!(format_tooltip_rate(1_250_000_000), "1.25GB/s");
}

#[test]
fn metric_tooltips_never_emit_nan_or_out_of_range_temperatures_in_either_locale() {
    let tele = bad_telemetry();
    for kind in [MonitorKind::Cpu, MonitorKind::Gpu, MonitorKind::Mem] {
        for loc in UiLocale::ALL {
            let tip = build_metric_tooltip(kind, Some(&tele), loc);
            assert!(!tip.contains("NaN"), "NaN leaked into tooltip: {tip}");
            assert!(!tip.contains("999"), "bogus temp leaked into tooltip: {tip}");
            assert!(!tip.contains("inf"), "inf leaked into tooltip: {tip}");
            assert_eq!(
                validate_single_language_copy(loc, &tip),
                Ok(()),
                "copy violation ({loc:?}): {tip:?}"
            );
        }
    }
}
