//! Bounded `nvidia-smi` CSV telemetry fallback for proprietary NVIDIA GPUs.
//!
//! Safety invariants:
//! - Strictly validates `pci_bdf` characters (`hex`, `:`, `.`) before invoking `nvidia-smi`.
//! - Executes via `crate::polkit::run_command_output_bounded_sync` with an 800 ms timeout and
//!   8 KiB stdout cap so a stalled driver or missing binary cannot hang or bloat memory.
//! - All bound devices must be safe to sample. Check the returned PCI address.

use crate::hardware::{gpu_power::may_poll, parse_pci_bdf};
use std::{fs, path::Path};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(in crate::hardware) struct NvidiaSmiSample {
    pub(in crate::hardware) busy_percent: Option<f32>,
    pub(in crate::hardware) vram_total_bytes: u64,
    pub(in crate::hardware) vram_used_bytes: u64,
    pub(in crate::hardware) cur_freq_mhz: u32,
    pub(in crate::hardware) max_freq_mhz: u32,
    pub(in crate::hardware) power_watts: Option<f32>,
    pub(in crate::hardware) power_cap_watts: Option<f32>,
    pub(in crate::hardware) temp_c: Option<f32>,
}

pub(in crate::hardware) fn parse_nvidia_smi_csv_line(line: &str) -> Option<NvidiaSmiSample> {
    let cols: Vec<&str> = line.split(',').map(str::trim).collect();
    if cols.len() < 8 {
        return None;
    }
    let parse_f32 = |s: &str| -> Option<f32> {
        let v = s.parse::<f32>().ok()?;
        v.is_finite().then_some(v)
    };
    let parse_u64_mib = |s: &str| -> u64 {
        s.parse::<u64>()
            .ok()
            .map_or(0, |mib| mib.saturating_mul(1024 * 1024))
    };
    let parse_u32 = |s: &str| -> u32 { s.parse::<u32>().unwrap_or(0) };
    // Normalize IEEE-754 `-0.0` to `+0.0` so telemetry never preserves a negative-zero sign bit.
    let normalize_zero = |v: f32| if v == 0.0 { 0.0 } else { v };

    Some(NvidiaSmiSample {
        busy_percent: parse_f32(cols[0])
            .filter(|&value| value >= 0.0)
            .map(|value| normalize_zero(value.min(100.0))),
        vram_total_bytes: parse_u64_mib(cols[1]),
        vram_used_bytes: parse_u64_mib(cols[2]),
        cur_freq_mhz: parse_u32(cols[3]),
        max_freq_mhz: parse_u32(cols[4]),
        // Drop negative readings so telemetry never shows negative power draw.
        power_watts: parse_f32(cols[5]).filter(|&w| w >= 0.0).map(normalize_zero),
        power_cap_watts: parse_f32(cols[6]).filter(|&w| w > 0.0),
        temp_c: parse_f32(cols[7])
            .filter(|t| (-40.0..=150.0).contains(t))
            .map(normalize_zero),
    })
}

// The -i output selector does not promise that the management library
// never enumerates other bound boards, including ones without DRM KMS.
fn all_pollable(driver: &Path, target: &str) -> bool {
    let Ok(devices) = fs::read_dir(driver) else {
        return false;
    };
    let mut found = false;
    for entry in devices {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        let Some(bdf) = name.to_str() else {
            return false;
        };
        if parse_pci_bdf(bdf).is_none() {
            continue;
        }
        if !may_poll(&entry.path()) {
            return false;
        }
        found |= bdf == target;
    }
    found
}

// nvidia-smi can pad a four-digit PCI domain to eight digits.
fn response_for(pci_bdf: &str, output: &str) -> Option<NvidiaSmiSample> {
    let mut lines = output.lines().filter(|l| !l.trim().is_empty());
    let (raw, values) = lines.next()?.split_once(',')?;
    let key = |bdf: &str| {
        let (domain, bus, device, func) = parse_pci_bdf(bdf)?;
        Some((u32::from_str_radix(&domain, 16).ok()?, bus, device, func))
    };
    if lines.next().is_some() || key(raw)? != key(pci_bdf)? {
        return None;
    }
    parse_nvidia_smi_csv_line(values)
}

pub(in crate::hardware) fn query_nvidia_smi_fallback(pci_bdf: &str) -> Option<NvidiaSmiSample> {
    if pci_bdf.trim() != pci_bdf
        || parse_pci_bdf(pci_bdf).is_none()
        || !all_pollable(Path::new("/sys/bus/pci/drivers/nvidia"), pci_bdf)
    {
        return None;
    }
    let mut cmd = crate::cmd_env::sanitized_std_command(
        "nvidia-smi",
        crate::cmd_env::SessionEnvScope::Minimal,
    )
    .ok()?;
    cmd.args([
        "--query-gpu=pci.bus_id,utilization.gpu,memory.total,memory.used,clocks.gr,clocks.max.gr,power.draw,power.limit,temperature.gpu",
        "--format=csv,noheader,nounits",
        "-i",
        pci_bdf,
    ]);
    let out = crate::polkit::run_command_output_bounded_sync(
        cmd,
        std::time::Duration::from_millis(800),
        8192,
        "nvidia-smi",
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    response_for(pci_bdf, &stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skip_driver_when_another_board_is_asleep_unknown_or_not_bound() {
        let dir = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let a = "0000:44:02.1";
        let b = "0004:57:00.5";
        assert!(!all_pollable(&dir, a));
        for id in [a, b] {
            let power = dir.join(id).join("power");
            fs::create_dir_all(&power).unwrap();
            fs::write(power.join("control"), "on").unwrap();
            assert!(!all_pollable(&dir, a));
            fs::write(power.join("runtime_status"), "active").unwrap();
            assert!(all_pollable(&dir, a));
        }
        fs::write(dir.join(b).join("power/runtime_status"), "suspended").unwrap();
        assert!(!all_pollable(&dir, a));
        let row = "00000000:44:02.1, 33, 125, 25, 900, 1240, 10, 30, 40\n";
        assert!(response_for(a, row).is_some());
        assert!(response_for(b, row).is_none());
        assert!(response_for(a, &row.repeat(2)).is_none());
    }
}
