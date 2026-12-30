//! Submodule facade for `Quick Control Deck` offscreen GTK4 + Cairo unit tests.
//!
//! - `core_bento`: two-column bento stepping, locale-pure connectivity labels, wireless batteries,
//!   deep-jump button emission, Cairo waveforms, and whole-surface single-language copy audit.
//! - `media_mixer`: MPRIS time/art validation, LRU-4 album art cache, and per-app mixer wiring.
//! - `focus_timer`: focus timer state machine, formatting, notifications, and GTK lifecycle tests.

mod core_bento;
mod focus_timer;
mod media_mixer;

use std::path::PathBuf;

use niridesk_sys::{
    CpuTelemetry, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry, MemoryTelemetry,
    NetworkTelemetry, SystemTelemetrySnapshot,
};

pub(super) fn sample_telemetry(cpu_pct: f32, gpu_pct: Option<f32>) -> SystemTelemetrySnapshot {
    let gpus = gpu_pct
        .map(|busy| {
            vec![GpuTelemetry {
                info: GpuDeviceInfo {
                    card_name: "card1".to_string(),
                    sysfs_card_path: PathBuf::from("/sys/class/drm/card1"),
                    sysfs_device_path: PathBuf::from("/sys/class/drm/card1/device"),
                    render_node: Some(PathBuf::from("/dev/dri/renderD128")),
                    pci_bdf: "0000:03:00.0".to_string(),
                    vendor_id: "0x8086".to_string(),
                    device_id: "0xe20b".to_string(),
                    driver: "xe".to_string(),
                    model_name: "Test GPU".to_string(),
                    has_connected_display: true,
                },
                runtime_suspended: Some(false),
                busy_percent: Some(busy),
                engines: GpuEngineUtilization::default(),
                vram_total_bytes: 8 * 1024 * 1024 * 1024,
                vram_used_bytes: 2 * 1024 * 1024 * 1024,
                sysmem_used_bytes: 0,
                act_freq_mhz: 2100,
                cur_freq_mhz: 2100,
                max_freq_mhz: 2600,
                power_profile: None,
                power_watts: Some(42.0),
                power_cap_watts: Some(180.0),
                pkg_temp_c: Some(48.0),
                vram_temp_c: Some(50.0),
                fan_rpm: Some(0),
            }]
        })
        .unwrap_or_default();

    SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: cpu_pct,
            per_core_percent: vec![cpu_pct],
            cur_freq_mhz: 3600,
            min_freq_mhz: 800,
            max_freq_mhz: 5000,
            scaling_driver: "amd-pstate-epp".to_string(),
            scaling_governor: "powersave".to_string(),
            epp: Some("balance_performance".to_string()),
            available_epp: vec!["balance_performance".to_string()],
            package_temp_c: Some(45.0),
        },
        memory: MemoryTelemetry {
            total_bytes: 32 * 1024 * 1024 * 1024,
            available_bytes: 20 * 1024 * 1024 * 1024,
            used_bytes: 12 * 1024 * 1024 * 1024,
            usage_percent: 37.5,
            swap_total_bytes: 0,
            swap_free_bytes: 0,
            swap_used_bytes: 0,
            swap_usage_percent: 0.0,
        },
        disks: Vec::new(),
        nvme_temps: Vec::new(),
        gpus,
        network: NetworkTelemetry::default(),
    }
}
