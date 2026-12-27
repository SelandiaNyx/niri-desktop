//! Sysfs GPU clocks, power profiles (`xe`, `i915`, `amdgpu`), and hwmon temperature/fan readers.
//!
//! Safety invariants:
//! - Callers must check `is_device_runtime_suspended` (`runtime_status != "suspended"`) before
//!   reading sysfs attributes so runtime-suspended dGPUs (D3cold) are never woken.
//! - Uses standard sysfs reads without `O_NOFOLLOW` so kernel-managed device symlinks work.

use std::fs;
use std::path::{Path, PathBuf};

use crate::hardware::types::{
    GpuDeviceInfo, millidegrees_to_celsius, read_i64_sysfs, read_trimmed_sysfs, read_u64_sysfs,
    sanitize_display_name,
};

pub(in crate::hardware) fn parse_xe_power_profile(raw: &str) -> String {
    // `xe` formats active profile in brackets: `"[base]    power_saving"`.
    // Skip empty brackets (including ones empty after stripping bidi/control chars)
    // so `"[] [base]"` resolves to `"base"` instead of `""`.
    let mut saw_empty_bracket = false;
    let selected = raw.split_whitespace().find_map(|tok| {
        let inner = tok.strip_prefix('[')?.strip_suffix(']')?;
        let cleaned = sanitize_display_name(inner);
        if cleaned.is_empty() {
            saw_empty_bracket = true;
            None
        } else {
            Some(cleaned)
        }
    });
    match selected {
        Some(name) => name,
        None if saw_empty_bracket => String::new(),
        None => sanitize_display_name(raw),
    }
}

pub(in crate::hardware) fn read_gpu_clocks_and_profile(gpu: &GpuDeviceInfo) -> (u32, u32, u32, Option<String>) {
    match gpu.driver.as_str() {
        "xe" => {
            let freq_dir = gpu.sysfs_device_path.join("tile0/gt0/freq0");
            let act = read_u64_sysfs(&freq_dir.join("act_freq"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let cur = read_u64_sysfs(&freq_dir.join("cur_freq"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let max = read_u64_sysfs(&freq_dir.join("rp0_freq"))
                .or_else(|| read_u64_sysfs(&freq_dir.join("max_freq")))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let profile = read_trimmed_sysfs(&freq_dir.join("power_profile"))
                .map(|raw| parse_xe_power_profile(&raw))
                .filter(|s| !s.is_empty());
            (act, cur, max, profile)
        }
        "i915" => {
            let gt_dir = gpu.sysfs_card_path.join("gt/gt0");
            let act = read_u64_sysfs(&gt_dir.join("rps_act_freq_mhz"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let cur = read_u64_sysfs(&gt_dir.join("rps_cur_freq_mhz"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let max = read_u64_sysfs(&gt_dir.join("rps_RP0_freq_mhz"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            (act, cur, max, None)
        }
        "amdgpu" => {
            let (dpm_cur, dpm_max) = crate::fs_safe::read_string_bounded_strict(
                &gpu.sysfs_device_path.join("pp_dpm_sclk"),
                16 * 1024,
                false,
            )
            .ok()
            .map(|raw| parse_amdgpu_pp_dpm_sclk(&raw))
            .unwrap_or((0, 0));
            let hwmon_cur = find_first_hwmon(&gpu.sysfs_device_path)
                .and_then(|hwmon| read_u64_sysfs(&hwmon.join("freq1_input")))
                .map(|hz| u32::try_from(hz / 1_000_000).unwrap_or(u32::MAX))
                .unwrap_or(0);
            let cur = if hwmon_cur > 0 { hwmon_cur } else { dpm_cur };
            (cur, cur, dpm_max, None)
        }
        _ => (0, 0, 0, None),
    }
}

/// Parse AMD `pp_dpm_sclk` table (`"0: 500Mhz"`, `"1: 2450Mhz *"`) into `(active_mhz, max_mhz)`.
pub(in crate::hardware) fn parse_amdgpu_pp_dpm_sclk(raw: &str) -> (u32, u32) {
    let mut active_mhz = 0_u32;
    let mut max_mhz = 0_u32;
    for line in raw.lines() {
        let trimmed = line.trim();
        let is_active = trimmed.ends_with('*');
        let Some((_idx, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let digits: String = rest
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let Ok(mhz) = digits.parse::<u32>() else {
            continue;
        };
        if mhz > max_mhz {
            max_mhz = mhz;
        }
        if is_active {
            active_mhz = mhz;
        }
    }
    (active_mhz, max_mhz)
}

pub(in crate::hardware) fn find_first_hwmon(sysfs_device_path: &Path) -> Option<PathBuf> {
    let hwmon_root = sysfs_device_path.join("hwmon");
    let mut dirs: Vec<PathBuf> = fs::read_dir(hwmon_root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

pub(in crate::hardware) fn read_gpu_hwmon_temps(hwmon: &Path) -> (Option<f32>, Option<f32>) {
    let mut pkg_temp = None;
    let mut vram_temp = None;

    for idx in 1..=20 {
        let Some(celsius) =
            read_i64_sysfs(&hwmon.join(format!("temp{idx}_input"))).and_then(millidegrees_to_celsius)
        else {
            continue;
        };
        let label = read_trimmed_sysfs(&hwmon.join(format!("temp{idx}_label")))
            .unwrap_or_default()
            .to_ascii_lowercase();
        match label.as_str() {
            "pkg" | "edge" | "gt" => pkg_temp = Some(celsius),
            // Prefer `pkg`/`edge`/`gt` over `junction` regardless of hwmon index enumeration order.
            "junction" => {
                pkg_temp.get_or_insert(celsius);
            }
            "vram" | "mem" => vram_temp = Some(celsius),
            l if l.starts_with("vram_ch_") => {
                vram_temp.get_or_insert(celsius);
            }
            _ => {
                if (idx == 2 || idx == 1) && pkg_temp.is_none() {
                    pkg_temp = Some(celsius);
                } else if idx == 3 && vram_temp.is_none() {
                    vram_temp = Some(celsius);
                }
            }
        }
    }

    (pkg_temp, vram_temp)
}

pub(in crate::hardware) fn read_gpu_max_fan_rpm(hwmon: &Path) -> Option<u32> {
    let mut max_rpm: Option<u32> = None;
    for idx in 1..=4 {
        if let Some(rpm) = read_u64_sysfs(&hwmon.join(format!("fan{idx}_input"))) {
            let val = u32::try_from(rpm).unwrap_or(u32::MAX);
            max_rpm = Some(max_rpm.map_or(val, |prev| prev.max(val)));
        }
    }
    max_rpm
}
