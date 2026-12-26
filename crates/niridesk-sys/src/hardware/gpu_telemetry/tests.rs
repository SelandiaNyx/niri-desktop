//! Unit tests for `gpu_telemetry` submodules (xe ioctl validation, clock/profile parsers,
//! hwmon sensor precedence, bounded `nvidia-smi` fallback guards, and fdinfo delta math).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::time::{Duration, Instant};

use super::{
    DRM_XE_MEM_REGION_CLASS_SYSMEM, DRM_XE_MEM_REGION_CLASS_VRAM,
    compute_fdinfo_engine_utilization, parse_amdgpu_pp_dpm_sclk, parse_nvidia_smi_csv_line,
    parse_single_drm_fdinfo, parse_xe_mem_regions, parse_xe_power_profile,
    query_nvidia_smi_fallback, query_xe_vram_ioctl, read_gpu_hwmon_temps, read_gpu_max_fan_rpm,
};
use crate::hardware::types::{DrmFdinfoSnapshot, HardwareError};

#[test]
fn query_xe_vram_ioctl_rejects_nul_and_missing_node() {
    assert!(matches!(
        query_xe_vram_ioctl("/dev/dri/renderD\0bad"),
        Err(HardwareError::Io(_))
    ));
    assert!(matches!(
        query_xe_vram_ioctl("/nonexistent/niridesk/renderD999"),
        Err(HardwareError::XeIoctl { .. })
    ));
}

#[test]
fn parse_xe_power_profile_and_amdgpu_sclk_edge_cases() {
    assert_eq!(parse_xe_power_profile("[base]    power_saving"), "base");
    assert_eq!(parse_xe_power_profile("base [power_saving]"), "power_saving");
    assert_eq!(parse_xe_power_profile("  custom_only  "), "custom_only");
    assert_eq!(parse_xe_power_profile(""), "");

    assert_eq!(parse_amdgpu_pp_dpm_sclk("0: 500Mhz\n1: 2450Mhz *\n"), (2450, 2450));
    assert_eq!(parse_amdgpu_pp_dpm_sclk("0: 500Mhz\n1: 1800Mhz\n"), (0, 1800));
    assert_eq!(parse_amdgpu_pp_dpm_sclk("malformed\n: n/a\n"), (0, 0));
}

#[test]
fn nvidia_smi_parser_and_bdf_guard_reject_invalid_inputs() {
    assert!(parse_nvidia_smi_csv_line("42, 8192, 2048").is_none());
    let sample = parse_nvidia_smi_csv_line("140, 4096, 1024, 1500, 2000, -5.0, 0.0, 999.0")
        .expect("8-column csv should parse");
    assert_eq!(sample.busy_percent, 100.0);
    assert_eq!(sample.power_watts, None);
    assert_eq!(sample.power_cap_watts, None);
    assert_eq!(sample.temp_c, None);

    assert!(query_nvidia_smi_fallback("").is_none());
    assert!(query_nvidia_smi_fallback("0000:01:00.0;id").is_none());
    assert!(query_nvidia_smi_fallback("../0000:01:00.0").is_none());
}

#[test]
fn fdinfo_cycles_and_engine_ns_deltas_compute_and_guard_regressions() {
    let targets: HashSet<String> = ["0000:0a:00.0".to_string()].into_iter().collect();
    let mut prev_map: HashMap<String, DrmFdinfoSnapshot> = HashMap::new();
    let mut cur_map: HashMap<String, DrmFdinfoSnapshot> = HashMap::new();

    parse_single_drm_fdinfo(
        "drm-pdev: 0000:ff:00.0\ndrm-client-id: 9\ndrm-cycles-rcs: 100\ndrm-total-cycles-rcs: 1000\n",
        &targets,
        &mut prev_map,
    );
    assert!(prev_map.is_empty());

    parse_single_drm_fdinfo(
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 1\ndrm-cycles-rcs: 200\ndrm-total-cycles-rcs: 1000\ndrm-engine-dec: 100000000 ns\n",
        &targets,
        &mut prev_map,
    );
    parse_single_drm_fdinfo(
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 1\ndrm-cycles-rcs: 700\ndrm-total-cycles-rcs: 2000\ndrm-engine-dec: 350000000 ns\n",
        &targets,
        &mut cur_map,
    );

    let t0 = Instant::now();
    let prev = prev_map.get_mut("0000:0a:00.0").expect("prev snapshot");
    prev.sample_at = Some(t0);
    let cur = cur_map.get_mut("0000:0a:00.0").expect("cur snapshot");
    cur.sample_at = Some(t0 + Duration::from_millis(500));

    let util = compute_fdinfo_engine_utilization(prev, cur);
    assert!((util.render_3d_percent - 50.0).abs() < 0.01);
    assert!((util.video_decode_percent - 50.0).abs() < 0.01);

    // Counter regression must produce 0% rather than underflow.
    let regressed = compute_fdinfo_engine_utilization(cur, prev);
    assert_eq!(regressed.render_3d_percent, 0.0);
    assert_eq!(regressed.video_decode_percent, 0.0);
}

#[test]
fn hwmon_temps_prefer_pkg_over_junction_and_skip_out_of_range() {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-gpu-telem-hwmon-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("create temp hwmon dir");

    fs::write(tmp.join("temp1_label"), "junction\n").expect("write label");
    fs::write(tmp.join("temp1_input"), "72000\n").expect("write input");
    fs::write(tmp.join("temp2_label"), "pkg\n").expect("write label");
    fs::write(tmp.join("temp2_input"), "54000\n").expect("write input");
    fs::write(tmp.join("temp3_label"), "vram_ch_0\n").expect("write label");
    fs::write(tmp.join("temp3_input"), "61000\n").expect("write input");
    fs::write(tmp.join("temp4_label"), "vram\n").expect("write label");
    fs::write(tmp.join("temp4_input"), "999000\n").expect("write out-of-range input");

    assert_eq!(read_gpu_hwmon_temps(&tmp), (Some(54.0), Some(61.0)));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn parse_xe_mem_regions_handles_truncation_huge_counts_and_saturation() {
    let push_region = |buf: &mut Vec<u8>, mem_class: u16, total_size: u64, used: u64| {
        buf.extend_from_slice(&mem_class.to_ne_bytes());
        buf.extend_from_slice(&0_u16.to_ne_bytes());
        buf.extend_from_slice(&4096_u32.to_ne_bytes());
        buf.extend_from_slice(&total_size.to_ne_bytes());
        buf.extend_from_slice(&used.to_ne_bytes());
        buf.extend_from_slice(&[0_u8; 64]);
    };

    // Short headers and incomplete entries return zero without panicking.
    assert_eq!(parse_xe_mem_regions(&[]), (0, 0, 0));
    assert_eq!(parse_xe_mem_regions(&[1, 0, 0, 0]), (0, 0, 0));
    assert_eq!(parse_xe_mem_regions(&[1, 0, 0, 0, 0, 0, 0, 0, 1, 2]), (0, 0, 0));

    // Huge `num_regions` clamps safely to complete regions present in buffer.
    let mut buf = Vec::new();
    buf.extend_from_slice(&u32::MAX.to_ne_bytes());
    buf.extend_from_slice(&0_u32.to_ne_bytes());
    push_region(&mut buf, DRM_XE_MEM_REGION_CLASS_SYSMEM, 32_000, 1_500);
    push_region(&mut buf, DRM_XE_MEM_REGION_CLASS_VRAM, u64::MAX - 10, u64::MAX - 5);
    push_region(&mut buf, DRM_XE_MEM_REGION_CLASS_VRAM, 100, 100);
    buf.extend_from_slice(&[0xAA_u8; 12]); // trailing partial entry ignored safely
    assert_eq!(parse_xe_mem_regions(&buf), (u64::MAX, u64::MAX, 1_500));
}

#[test]
fn power_profile_strips_bidi_controls_and_fan_rpm_saturates() {
    assert_eq!(
        parse_xe_power_profile("[\u{202E}base\u{2066}\x07]  power_saving"),
        "base"
    );
    assert_eq!(parse_xe_power_profile("\u{202A}\u{FEFF}\x1b"), "");

    let tmp = std::env::temp_dir().join(format!(
        "niridesk-gpu-telem-fan-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("create temp fan dir");
    fs::write(tmp.join("fan1_input"), format!("{}\n", u64::MAX)).expect("write fan1_input");
    assert_eq!(read_gpu_max_fan_rpm(&tmp), Some(u32::MAX));
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn query_xe_vram_ioctl_rejects_regular_file() {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-gpu-telem-notchr-{}",
        std::process::id()
    ));
    fs::write(&tmp, b"not a drm char device").expect("create temp file");
    let err = query_xe_vram_ioctl(&tmp).expect_err("regular file must be rejected");
    assert!(matches!(err, HardwareError::XeIoctl { .. }));
    let _ = fs::remove_file(&tmp);
}
