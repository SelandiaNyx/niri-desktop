//! Unit tests for `gpu_telemetry` submodules (xe ioctl validation, clock/profile parsers,
//! hwmon sensor precedence, bounded `nvidia-smi` fallback guards, and fdinfo delta math).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::mem::{align_of, size_of};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::xe_ioctl::{DrmXeDeviceQuery, DrmXeMemRegion};
use super::{
    DRM_IOCTL_XE_DEVICE_QUERY, DRM_XE_DEVICE_QUERY_MEM_REGIONS, DRM_XE_MEM_REGION_CLASS_SYSMEM,
    DRM_XE_MEM_REGION_CLASS_VRAM, compute_fdinfo_engine_utilization, find_first_hwmon,
    parse_amdgpu_pp_dpm_sclk, parse_nvidia_smi_csv_line, parse_single_drm_fdinfo,
    parse_xe_mem_regions, parse_xe_power_profile, query_nvidia_smi_fallback, query_xe_vram_ioctl,
    read_gpu_clocks_and_profile, read_gpu_hwmon_temps, read_gpu_max_fan_rpm,
    scan_drm_fdinfo_by_pdev,
};
use crate::hardware::types::{DrmFdinfoSnapshot, GpuDeviceInfo, HardwareError};

type TargetPdevs = HashSet<String>;
type FdinfoMap = HashMap<String, DrmFdinfoSnapshot>;
type XeRegionTuple = (u64, u64, u64);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const UNICODE_WS: [char; 11] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2003}', '\u{2009}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}', '\u{0085}',
];

const _: () = {
    assert!(DRM_IOCTL_XE_DEVICE_QUERY == 0xc028_6440);
    assert!(DRM_XE_DEVICE_QUERY_MEM_REGIONS == 1);
    assert!(DRM_XE_MEM_REGION_CLASS_SYSMEM == 0);
    assert!(DRM_XE_MEM_REGION_CLASS_VRAM == 1);
    assert!(size_of::<DrmXeDeviceQuery>() == 0x28);
    assert!(align_of::<DrmXeDeviceQuery>() == 8);
    assert!(size_of::<DrmXeMemRegion>() == 88);
    assert!(align_of::<DrmXeMemRegion>() == 8);
    assert!(ALL_17_BIDI.len() == 17);
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped to a single test, cleaned up unconditionally on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-gpu-telem-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00_u8..=0x1F_u8 {
        out.push(b as char);
    }
    out.push('\x7F');
    for b in 0x80_u8..=0x9F_u8 {
        out.push(b as char);
    }
    assert_eq!(out.len(), 65);
    out
}

fn mock_gpu_info(tmp: &Path, driver: &str, bdf: &str) -> GpuDeviceInfo {
    let card_path = tmp.join("card0");
    let dev_path = tmp.join("device");
    fs::create_dir_all(&card_path).expect("create mock card dir");
    fs::create_dir_all(&dev_path).expect("create mock device dir");
    GpuDeviceInfo {
        card_name: "card0".to_string(),
        sysfs_card_path: card_path,
        sysfs_device_path: dev_path,
        render_node: None,
        pci_bdf: bdf.to_string(),
        vendor_id: "0x8086".to_string(),
        device_id: "0x56a0".to_string(),
        driver: driver.to_string(),
        model_name: "Mock GPU".to_string(),
        has_connected_display: true,
    }
}

fn push_xe_region(buf: &mut Vec<u8>, mem_class: u16, total_size: u64, used: u64) {
    buf.extend_from_slice(&mem_class.to_ne_bytes());
    buf.extend_from_slice(&0_u16.to_ne_bytes());
    buf.extend_from_slice(&4096_u32.to_ne_bytes());
    buf.extend_from_slice(&total_size.to_ne_bytes());
    buf.extend_from_slice(&used.to_ne_bytes());
    buf.extend_from_slice(&[0_u8; 64]);
}

#[test]
fn query_xe_vram_ioctl_rejects_nul_missing_regular_dir_and_symlink() {
    let tmp = TempDir::new("xe-ioctl-err");
    assert!(matches!(
        query_xe_vram_ioctl(tmp.path().join("renderD\0bad")),
        Err(HardwareError::Io(_))
    ));
    assert!(matches!(
        query_xe_vram_ioctl(tmp.path().join("missing-renderD999")),
        Err(HardwareError::XeIoctl { .. })
    ));

    let regular = tmp.path().join("regular");
    fs::write(&regular, b"not a drm char device").expect("create regular file");
    assert!(matches!(
        query_xe_vram_ioctl(&regular),
        Err(HardwareError::XeIoctl { .. })
    ));

    assert!(matches!(
        query_xe_vram_ioctl(tmp.path()),
        Err(HardwareError::XeIoctl { .. })
    ));

    let link = tmp.path().join("sym-regular");
    symlink(&regular, &link).expect("create symlink to regular file");
    assert!(matches!(
        query_xe_vram_ioctl(&link),
        Err(HardwareError::XeIoctl { .. })
    ));
}

#[test]
fn parse_xe_mem_regions_handles_truncation_huge_counts_unknown_class_and_saturation() {
    let empty: XeRegionTuple = (0, 0, 0);
    for len in 0..8 {
        let short = vec![1_u8; len];
        assert_eq!(parse_xe_mem_regions(&short), empty);
    }
    assert_eq!(parse_xe_mem_regions(&[1, 0, 0, 0, 0, 0, 0, 0, 1, 2]), empty);

    // Zero regions declared despite trailing payload returns zeros.
    let mut zero_buf = Vec::new();
    zero_buf.extend_from_slice(&0_u32.to_ne_bytes());
    zero_buf.extend_from_slice(&0_u32.to_ne_bytes());
    push_xe_region(&mut zero_buf, DRM_XE_MEM_REGION_CLASS_VRAM, 4096, 2048);
    assert_eq!(parse_xe_mem_regions(&zero_buf), empty);

    // Huge `num_regions` clamps safely; unknown mem_class ignored; VRAM/SYSMEM saturate cleanly.
    let mut buf = Vec::new();
    buf.extend_from_slice(&u32::MAX.to_ne_bytes());
    buf.extend_from_slice(&0_u32.to_ne_bytes());
    push_xe_region(&mut buf, DRM_XE_MEM_REGION_CLASS_SYSMEM, 32_000, 1_500);
    push_xe_region(&mut buf, 99, 999_999, 888_888); // unknown region class ignored
    push_xe_region(&mut buf, DRM_XE_MEM_REGION_CLASS_VRAM, u64::MAX - 10, u64::MAX - 5);
    push_xe_region(&mut buf, DRM_XE_MEM_REGION_CLASS_VRAM, 100, 100);
    push_xe_region(&mut buf, DRM_XE_MEM_REGION_CLASS_SYSMEM, 100, u64::MAX);
    buf.extend_from_slice(&[0xAA_u8; 12]);
    assert_eq!(parse_xe_mem_regions(&buf), (u64::MAX, u64::MAX, u64::MAX));
}

#[test]
fn parse_xe_power_profile_strips_bidi_controls_and_handles_unicode_whitespace() {
    assert_eq!(parse_xe_power_profile("[base]    power_saving"), "base");
    assert_eq!(parse_xe_power_profile("base [power_saving]"), "power_saving");
    assert_eq!(parse_xe_power_profile("  custom_only  "), "custom_only");
    assert_eq!(parse_xe_power_profile(""), "");

    // Regression: empty brackets (raw or empty after sanitization) are skipped in favor of
    // subsequent active bracketed tokens, and empty-only brackets yield "".
    assert_eq!(parse_xe_power_profile("[] [base]"), "base");
    assert_eq!(parse_xe_power_profile("[\u{200B}\u{202E}] [base]"), "base");
    assert_eq!(parse_xe_power_profile("[]"), "");
    assert_eq!(parse_xe_power_profile("[] []"), "");
    assert_eq!(parse_xe_power_profile("[\u{202E}]"), "");

    for ws in UNICODE_WS {
        let input = format!("base{ws}[power_saving]{ws}turbo");
        assert_eq!(parse_xe_power_profile(&input), "power_saving");
    }

    let mut bidi_only = String::new();
    for ch in ALL_17_BIDI {
        bidi_only.push(ch);
    }
    assert_eq!(parse_xe_power_profile(&bidi_only), "");

    let mut wrapped = String::from("[");
    for ch in ALL_17_BIDI {
        wrapped.push(ch);
    }
    wrapped.push_str("base");
    for ch in c0_del_c1_chars() {
        if !ch.is_whitespace() {
            wrapped.push(ch);
        }
    }
    wrapped.push_str("]  power_saving");
    assert_eq!(parse_xe_power_profile(&wrapped), "base");

    // Non-whitespace C0/DEL/C1 controls inside fallback text are stripped; whitespace collapses.
    let mut ctrl_mix = String::from("alpha\t\n\x0B\x0C\r\u{0085}beta");
    for ch in c0_del_c1_chars() {
        if !ch.is_whitespace() {
            ctrl_mix.push(ch);
        }
    }
    ctrl_mix.push_str("gamma");
    assert_eq!(parse_xe_power_profile(&ctrl_mix), "alpha betagamma");
}

#[test]
fn parse_amdgpu_pp_dpm_sclk_handles_edge_cases_and_overflow() {
    assert_eq!(parse_amdgpu_pp_dpm_sclk("0: 500Mhz\n1: 2450Mhz *\n"), (2450, 2450));
    assert_eq!(parse_amdgpu_pp_dpm_sclk("0: 500Mhz\n1: 1800Mhz\n"), (0, 1800));
    assert_eq!(parse_amdgpu_pp_dpm_sclk("0: 2500Mhz*\n1: 1200Mhz\n"), (2500, 2500));
    assert_eq!(parse_amdgpu_pp_dpm_sclk("0: 500Mhz *\n1: 2100Mhz *  \n"), (2100, 2100));
    assert_eq!(parse_amdgpu_pp_dpm_sclk("0: 4294967296Mhz *\n1: 900Mhz\n"), (0, 900));
    assert_eq!(parse_amdgpu_pp_dpm_sclk("malformed\n: n/a\n"), (0, 0));
    assert_eq!(parse_amdgpu_pp_dpm_sclk(""), (0, 0));
    assert_eq!(parse_amdgpu_pp_dpm_sclk("0:\u{00A0}1337Mhz\u{3000}*"), (1337, 1337));
}

#[test]
fn read_gpu_clocks_and_profile_covers_multi_vendor_drivers_and_saturation() {
    // Intel `xe`: `rp0_freq` preferred over `max_freq`, saturation to u32::MAX, profile cleaned.
    let xe_tmp = TempDir::new("clocks-xe");
    let xe_gpu = mock_gpu_info(xe_tmp.path(), "xe", "0000:03:00.0");
    let freq_dir = xe_gpu.sysfs_device_path.join("tile0/gt0/freq0");
    fs::create_dir_all(&freq_dir).expect("create xe freq0");
    fs::write(freq_dir.join("act_freq"), format!("{}\n", u64::MAX)).expect("write act_freq");
    fs::write(freq_dir.join("cur_freq"), "1800\n").expect("write cur_freq");
    fs::write(freq_dir.join("max_freq"), "2200\n").expect("write max_freq");
    fs::write(freq_dir.join("power_profile"), "[\u{202E}base\u{200B}] power_saving\n")
        .expect("write power_profile");
    assert_eq!(
        read_gpu_clocks_and_profile(&xe_gpu),
        (u32::MAX, 1800, 2200, Some("base".to_string()))
    );
    fs::write(freq_dir.join("rp0_freq"), "2400\n").expect("write rp0_freq");
    fs::write(freq_dir.join("power_profile"), "\u{202A}\u{FEFF}\x1b\n").expect("write empty profile");
    assert_eq!(read_gpu_clocks_and_profile(&xe_gpu), (u32::MAX, 1800, 2400, None));

    // Intel `i915`: reads `gt/gt0/rps_*_freq_mhz` with saturation.
    let i915_tmp = TempDir::new("clocks-i915");
    let i915_gpu = mock_gpu_info(i915_tmp.path(), "i915", "0000:00:02.0");
    let gt_dir = i915_gpu.sysfs_card_path.join("gt/gt0");
    fs::create_dir_all(&gt_dir).expect("create i915 gt0");
    fs::write(gt_dir.join("rps_act_freq_mhz"), "950\n").expect("write rps_act");
    fs::write(gt_dir.join("rps_cur_freq_mhz"), "1100\n").expect("write rps_cur");
    fs::write(gt_dir.join("rps_RP0_freq_mhz"), format!("{}\n", u64::MAX)).expect("write rps_RP0");
    assert_eq!(read_gpu_clocks_and_profile(&i915_gpu), (950, 1100, u32::MAX, None));

    // AMD `amdgpu`: hwmon `freq1_input` (> 0) overrides `pp_dpm_sclk` active clock.
    let amd_tmp = TempDir::new("clocks-amdgpu");
    let amd_gpu = mock_gpu_info(amd_tmp.path(), "amdgpu", "0000:07:00.0");
    fs::write(
        amd_gpu.sysfs_device_path.join("pp_dpm_sclk"),
        "0: 500Mhz\n1: 2100Mhz *\n2: 2600Mhz\n",
    )
    .expect("write pp_dpm_sclk");
    assert_eq!(read_gpu_clocks_and_profile(&amd_gpu), (2100, 2100, 2600, None));
    let hwmon0 = amd_gpu.sysfs_device_path.join("hwmon/hwmon0");
    fs::create_dir_all(&hwmon0).expect("create hwmon0");
    fs::write(hwmon0.join("freq1_input"), "0\n").expect("write 0 Hz");
    assert_eq!(read_gpu_clocks_and_profile(&amd_gpu), (2100, 2100, 2600, None));
    fs::write(hwmon0.join("freq1_input"), "2350000000\n").expect("write 2350 MHz");
    assert_eq!(read_gpu_clocks_and_profile(&amd_gpu), (2350, 2350, 2600, None));

    // Unknown / NVIDIA / nouveau drivers return zeroed clocks safely without touching sysfs.
    for drv in ["nvidia", "nouveau", ""] {
        let other_tmp = TempDir::new("clocks-other");
        let other_gpu = mock_gpu_info(other_tmp.path(), drv, "0000:01:00.0");
        assert_eq!(read_gpu_clocks_and_profile(&other_gpu), (0, 0, 0, None));
    }
}

#[test]
fn nvidia_smi_parser_handles_non_finite_clamping_overflow_and_bdf_guards() {
    assert!(parse_nvidia_smi_csv_line("").is_none());
    assert!(parse_nvidia_smi_csv_line("42, 8192, 2048").is_none());
    assert!(parse_nvidia_smi_csv_line("1, 2, 3, 4, 5, 6, 7").is_none());

    // Extra trailing columns tolerated; clamping, negative power, zero cap, out-of-range temp.
    let sample = parse_nvidia_smi_csv_line("140, 4096, 1024, 1500, 2000, -5.0, 0.0, 999.0, extra")
        .expect("9-column csv should parse");
    assert_eq!(sample.busy_percent, 100.0);
    assert_eq!(sample.vram_total_bytes, 4096 * 1024 * 1024);
    assert_eq!(sample.vram_used_bytes, 1024 * 1024 * 1024);
    assert_eq!(sample.cur_freq_mhz, 1500);
    assert_eq!(sample.max_freq_mhz, 2000);
    assert_eq!(sample.power_watts, None);
    assert_eq!(sample.power_cap_watts, None);
    assert_eq!(sample.temp_c, None);

    // Non-finite values and MiB overflow degrade deterministically.
    let nf = parse_nvidia_smi_csv_line(&format!(
        "NaN, {}, {}, 999999999999, bad, inf, -inf, NaN",
        u64::MAX,
        u64::MAX
    ))
    .expect("non-finite csv should parse");
    assert_eq!(nf.busy_percent, 0.0);
    assert_eq!(nf.vram_total_bytes, u64::MAX);
    assert_eq!(nf.vram_used_bytes, u64::MAX);
    assert_eq!(nf.cur_freq_mhz, 0);
    assert_eq!(nf.max_freq_mhz, 0);
    assert_eq!(nf.power_watts, None);
    assert_eq!(nf.power_cap_watts, None);
    assert_eq!(nf.temp_c, None);

    // Exact boundary values for temperature (-40.0..=150.0), busy clamp, and power_watts.
    let lo = parse_nvidia_smi_csv_line("-12.5, 0, 0, 0, 0, 0.0, 0.1, -40.0")
        .expect("lower boundary csv");
    assert_eq!(lo.busy_percent, 0.0);
    assert_eq!(lo.power_watts, Some(0.0));
    assert_eq!(lo.power_cap_watts, Some(0.1));
    assert_eq!(lo.temp_c, Some(-40.0));

    let hi = parse_nvidia_smi_csv_line("50.0, 1, 1, 1, 1, -0.0, 300.5, 150.0")
        .expect("upper boundary csv");
    // Regression: `-0.0` power_watts must normalize to `+0.0` (never preserve negative zero sign bit).
    assert_eq!(hi.power_watts.map(f32::to_bits), Some(0.0_f32.to_bits()));
    assert_eq!(hi.temp_c, Some(150.0));

    // Regression: `-0.0` busy_percent and temp_c must also normalize to `+0.0`.
    let neg_zero = parse_nvidia_smi_csv_line("-0.0, 1, 1, 1, 1, -0.0, 300.5, -0.0")
        .expect("negative zero csv");
    assert_eq!(neg_zero.busy_percent.to_bits(), 0.0_f32.to_bits());
    assert_eq!(
        neg_zero.power_watts.map(f32::to_bits),
        Some(0.0_f32.to_bits())
    );
    assert_eq!(neg_zero.temp_c.map(f32::to_bits), Some(0.0_f32.to_bits()));

    let neg_small = parse_nvidia_smi_csv_line("50.0, 1, 1, 1, 1, -0.001, 300.5, 50.0")
        .expect("tiny negative power csv");
    assert_eq!(neg_small.power_watts, None);

    let out_lo = parse_nvidia_smi_csv_line("10, 0, 0, 0, 0, 1.0, 1.0, -40.1").expect("out_lo");
    let out_hi = parse_nvidia_smi_csv_line("10, 0, 0, 0, 0, 1.0, 1.0, 150.1").expect("out_hi");
    assert_eq!(out_lo.temp_c, None);
    assert_eq!(out_hi.temp_c, None);

    for bad_bdf in [
        "",
        "0000:01:00.0;id",
        "../0000:01:00.0",
        "0000:01:00.0\n",
        "0000:01:00.0\u{202E}",
        "0000:01:00.0 ",
        "0000:01:00.0\u{00A0}",
        "0000:0g:00.0",
    ] {
        assert!(query_nvidia_smi_fallback(bad_bdf).is_none(), "accepted {bad_bdf:?}");
    }
}

#[test]
fn fdinfo_cycles_and_engine_ns_cover_all_engines_aliases_and_regressions() {
    let targets: TargetPdevs = ["0000:0a:00.0".to_string()].into_iter().collect();
    let mut prev_map: FdinfoMap = HashMap::new();
    let mut cur_map: FdinfoMap = HashMap::new();

    // Missing pdev, missing client-id, non-target pdev, Bidi-tainted pdev, and empty metrics ignored.
    for ignored in [
        "drm-client-id: 1\ndrm-cycles-rcs: 100\n",
        "drm-pdev: 0000:0a:00.0\ndrm-cycles-rcs: 100\n",
        "drm-pdev: 0000:ff:00.0\ndrm-client-id: 9\ndrm-cycles-rcs: 100\ndrm-total-cycles-rcs: 1000\n",
        "drm-pdev: 0000:0a:00.0\u{200B}\ndrm-client-id: 1\ndrm-cycles-rcs: 100\n",
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 1\ndrm-engine-unknown: 999 ns\n",
    ] {
        parse_single_drm_fdinfo(ignored, &targets, &mut prev_map);
    }
    assert!(prev_map.is_empty());

    // Cycle-counter path across all 5 Intel engines + duplicate client-id keeps first entry.
    parse_single_drm_fdinfo(
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 1\n\
         drm-cycles-rcs: 200\ndrm-total-cycles-rcs: 1000\n\
         drm-cycles-vcs: 100\ndrm-total-cycles-vcs: 1000\n\
         drm-cycles-vecs: 50\ndrm-total-cycles-vecs: 1000\n\
         drm-cycles-bcs: 25\ndrm-total-cycles-bcs: 1000\n\
         drm-cycles-ccs: 10\ndrm-total-cycles-ccs: 1000\n\
         drm-engine-dec-unified: 100000000 ns\n",
        &targets,
        &mut prev_map,
    );
    // NOTE: Duplicate `drm-client-id: 1` retains first `client_cycles` via `or_insert`,
    // while `total_cycles` advances to the maximum observed.
    parse_single_drm_fdinfo(
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 1\n\
         drm-cycles-rcs: 999\ndrm-total-cycles-rcs: 1000\n",
        &targets,
        &mut prev_map,
    );
    assert_eq!(prev_map["0000:0a:00.0"].client_cycles[&1][0], 200);

    parse_single_drm_fdinfo(
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 1\n\
         drm-cycles-rcs: 700\ndrm-total-cycles-rcs: 2000\n\
         drm-cycles-vcs: 400\ndrm-total-cycles-vcs: 2000\n\
         drm-cycles-vecs: 250\ndrm-total-cycles-vecs: 2000\n\
         drm-cycles-bcs: 125\ndrm-total-cycles-bcs: 2000\n\
         drm-cycles-ccs: 510\ndrm-total-cycles-ccs: 2000\n\
         drm-engine-dec: 350000000 ns\n",
        &targets,
        &mut cur_map,
    );
    // Client 2 exists only in `cur` -> must not inflate utilization deltas.
    parse_single_drm_fdinfo(
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 2\n\
         drm-cycles-rcs: 900\ndrm-total-cycles-rcs: 2000\n",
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
    assert!((util.video_decode_percent - 30.0).abs() < 0.01); // cycle delta wins over ns delta
    assert!((util.video_enhance_percent - 20.0).abs() < 0.01);
    assert!((util.copy_percent - 10.0).abs() < 0.01);
    assert!((util.compute_percent - 50.0).abs() < 0.01);

    // Counter regression produces 0% rather than underflow.
    let regressed = compute_fdinfo_engine_utilization(cur, prev);
    assert_eq!(regressed.render_3d_percent, 0.0);
    assert_eq!(regressed.video_decode_percent, 0.0);
    assert_eq!(regressed.video_enhance_percent, 0.0);
    assert_eq!(regressed.copy_percent, 0.0);
    assert_eq!(regressed.compute_percent, 0.0);

    // AMD monotonic ns-only path across aliases + missing sample_at guard + clamping.
    let mut ns_prev_map: FdinfoMap = HashMap::new();
    let mut ns_cur_map: FdinfoMap = HashMap::new();
    parse_single_drm_fdinfo(
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 5\n\
         drm-engine-gfx: 100000000 ns\ndrm-engine-dec: 0 ns\n\
         drm-engine-enc-ll: 50000000 ns\ndrm-engine-dma: 25000000 ns\n\
         drm-engine-compute: 10000000 ns\n",
        &targets,
        &mut ns_prev_map,
    );
    parse_single_drm_fdinfo(
        "drm-pdev: 0000:0a:00.0\ndrm-client-id: 5\n\
         drm-engine-rcs: 900000000 ns\ndrm-engine-vcs: 250000000 ns\n\
         drm-engine-vecs: 150000000 ns\ndrm-engine-bcs: 75000000 ns\n\
         drm-engine-ccs: 60000000 ns\n",
        &targets,
        &mut ns_cur_map,
    );
    let ns_prev = ns_prev_map.get_mut("0000:0a:00.0").expect("ns_prev");
    let ns_cur = ns_cur_map.get_mut("0000:0a:00.0").expect("ns_cur");
    assert_eq!(compute_fdinfo_engine_utilization(ns_prev, ns_cur).render_3d_percent, 0.0);

    ns_prev.sample_at = Some(t0);
    ns_cur.sample_at = Some(t0 + Duration::from_millis(500));
    let ns_util = compute_fdinfo_engine_utilization(ns_prev, ns_cur);
    assert_eq!(ns_util.render_3d_percent, 100.0); // 800ms / 500ms clamped to 100%
    assert!((ns_util.video_decode_percent - 50.0).abs() < 0.01);
    assert!((ns_util.video_enhance_percent - 20.0).abs() < 0.01);
    assert!((ns_util.copy_percent - 10.0).abs() < 0.01);
    assert!((ns_util.compute_percent - 10.0).abs() < 0.01);

    // Empty active GPU slice never scans /proc and returns empty map.
    assert!(scan_drm_fdinfo_by_pdev(&[]).is_empty());
}

#[test]
fn hwmon_discovery_temp_precedence_and_fan_rpm_saturation() {
    let tmp = TempDir::new("hwmon-matrix");
    assert!(find_first_hwmon(tmp.path()).is_none());

    let hwmon_root = tmp.path().join("hwmon");
    fs::create_dir_all(hwmon_root.join("hwmon2")).expect("create hwmon2");
    fs::create_dir_all(hwmon_root.join("hwmon1")).expect("create hwmon1");
    fs::write(hwmon_root.join("hwmon0"), b"regular file ignored").expect("write non-dir");
    assert_eq!(find_first_hwmon(tmp.path()), Some(hwmon_root.join("hwmon1")));

    let hwmon = hwmon_root.join("hwmon1");
    fs::write(hwmon.join("temp1_label"), "junction\n").expect("write label");
    fs::write(hwmon.join("temp1_input"), "72000\n").expect("write input");
    fs::write(hwmon.join("temp2_label"), "pkg\n").expect("write label");
    fs::write(hwmon.join("temp2_input"), "54000\n").expect("write input");
    fs::write(hwmon.join("temp3_label"), "vram_ch_0\n").expect("write label");
    fs::write(hwmon.join("temp3_input"), "61000\n").expect("write input");
    fs::write(hwmon.join("temp4_label"), "vram\n").expect("write label");
    fs::write(hwmon.join("temp4_input"), "999000\n").expect("write out-of-range");
    fs::write(hwmon.join("temp5_label"), "mem\n").expect("write label");
    fs::write(hwmon.join("temp5_input"), "-10000\n").expect("write negative valid temp");
    fs::write(hwmon.join("temp21_label"), "pkg\n").expect("write out-of-range idx");
    fs::write(hwmon.join("temp21_input"), "40000\n").expect("write out-of-range idx input");
    assert_eq!(read_gpu_hwmon_temps(&hwmon), (Some(54.0), Some(-10.0)));

    // Unlabeled fallback uses idx 1/2 for pkg and idx 3 for vram.
    let unlabeled = hwmon_root.join("hwmon2");
    fs::write(unlabeled.join("temp2_input"), "48000\n").expect("write unlabeled pkg");
    fs::write(unlabeled.join("temp3_input"), "52000\n").expect("write unlabeled vram");
    assert_eq!(read_gpu_hwmon_temps(&unlabeled), (Some(48.0), Some(52.0)));

    // Fan RPM checks fan1..=fan4, ignores fan5, picks max, and saturates u64::MAX -> u32::MAX.
    assert_eq!(read_gpu_max_fan_rpm(&unlabeled), None);
    fs::write(unlabeled.join("fan1_input"), "1200\n").expect("write fan1");
    fs::write(unlabeled.join("fan3_input"), "2400\n").expect("write fan3");
    fs::write(unlabeled.join("fan5_input"), "9999\n").expect("write fan5 ignored");
    assert_eq!(read_gpu_max_fan_rpm(&unlabeled), Some(2400));
    fs::write(unlabeled.join("fan4_input"), format!("{}\n", u64::MAX)).expect("write fan4 max");
    assert_eq!(read_gpu_max_fan_rpm(&unlabeled), Some(u32::MAX));
}
