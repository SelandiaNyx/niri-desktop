//! Bounded `nvidia-smi` CSV telemetry fallback for proprietary NVIDIA GPUs.
//!
//! Safety invariants:
//! - Strictly validates `pci_bdf` characters (`hex`, `:`, `.`) before invoking `nvidia-smi`.
//! - Executes via `crate::polkit::run_command_output_bounded_sync` with an 800 ms timeout and
//!   8 KiB stdout cap so a stalled driver or missing binary cannot hang or bloat memory.
//! - Callers must guard against runtime-suspended dGPUs (`runtime_status != "suspended"`) before
//!   invoking this fallback.

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(in crate::hardware) struct NvidiaSmiSample {
    pub(in crate::hardware) busy_percent: f32,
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
        busy_percent: normalize_zero(parse_f32(cols[0]).unwrap_or(0.0).clamp(0.0, 100.0)),
        vram_total_bytes: parse_u64_mib(cols[1]),
        vram_used_bytes: parse_u64_mib(cols[2]),
        cur_freq_mhz: parse_u32(cols[3]),
        max_freq_mhz: parse_u32(cols[4]),
        // Drop negative readings so telemetry never shows negative power draw.
        power_watts: parse_f32(cols[5])
            .filter(|&w| w >= 0.0)
            .map(normalize_zero),
        power_cap_watts: parse_f32(cols[6]).filter(|&w| w > 0.0),
        temp_c: parse_f32(cols[7])
            .filter(|t| (-40.0..=150.0).contains(t))
            .map(normalize_zero),
    })
}

pub(in crate::hardware) fn query_nvidia_smi_fallback(pci_bdf: &str) -> Option<NvidiaSmiSample> {
    if pci_bdf.is_empty()
        || !pci_bdf
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
    {
        return None;
    }
    let mut cmd = crate::cmd_env::sanitized_std_command(
        "nvidia-smi",
        crate::cmd_env::SessionEnvScope::Minimal,
    )
    .ok()?;
    cmd.args([
        "--query-gpu=utilization.gpu,memory.total,memory.used,clocks.gr,clocks.max.gr,power.draw,power.limit,temperature.gpu",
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
    stdout.lines().find_map(parse_nvidia_smi_csv_line)
}
