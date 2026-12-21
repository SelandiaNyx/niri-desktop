//! Single source of truth for NiriDesk hardware telemetry severity, temperature ramps,
//! and compact unit formatting (`AGENTS.md` Rule 3).
//!
//! ## What This Module Owns
//! - Hardware classification ([`TelemKind`]), severity levels ([`Severity`]), and temperature
//!   ramps ([`TempTone`], [`temp_thresholds`], [`temp_tone`]).
//! - Usage & combined cell severity policies ([`usage_severity`], [`cell_severity`]) enforcing
//!   "color = real danger, gauge length = load" (100% CPU/GPU load is NEVER tinted red/warning).
//! - Network activity threshold ([`NET_ACTIVE_BPS`]) and compact unit formatters
//!   ([`format_compact_rate`], [`format_compact_gib`]) shared identically between `niridesk-stage`
//!   and `niridesk-shell` GTK4 fallback cells.
//!
//! ## What This Module Does NOT Own
//! - Procfs/sysfs/DRM sensor sampling (`niridesk-sys`), pixel/GTK widget layouts, or theme colors.
//!
//! ## Fault-Isolation & Design Invariants
//! - Pure, allocation-minimal functions with zero GTK/GL/IPC dependencies.
//! - Thresholds are calibrated per silicon domain (`Cpu`, `Gpu`, `Mem`), and missing sensors
//!   (`None`) never trigger false warnings.

/// Hardware telemetry domain displayed in the first three cells of the Instrument Strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelemKind {
    Cpu,
    Gpu,
    Mem,
}

/// Visual danger level for a telemetry cell (determines chip backdrop & level-gauge danger tint).
///
/// Ordered `Normal < Warn < Hot` so combined cell severity can take `max(usage, temp)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Normal,
    Warn,
    Hot,
}

/// Thermal ramp classification for Row B temperature text coloring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempTone {
    Cool,
    Nominal,
    Warn,
    Hot,
}

/// Minimum throughput (`64 KiB/s`) for a network direction arrow/value to light up as active.
pub const NET_ACTIVE_BPS: u64 = 64 * 1024;

/// Return `(nominal_from, warn_from, hot_from)` thresholds in °C for `kind`.
pub const fn temp_thresholds(kind: TelemKind) -> (i16, i16, i16) {
    match kind {
        TelemKind::Cpu => (60, 80, 90),
        TelemKind::Gpu => (60, 80, 88),
        TelemKind::Mem => (50, 70, 80),
    }
}

/// Classify a temperature reading `temp_c` into its thermal tone for `kind`.
pub const fn temp_tone(kind: TelemKind, temp_c: i16) -> TempTone {
    let (nominal_from, warn_from, hot_from) = temp_thresholds(kind);
    if temp_c >= hot_from {
        TempTone::Hot
    } else if temp_c >= warn_from {
        TempTone::Warn
    } else if temp_c >= nominal_from {
        TempTone::Nominal
    } else {
        TempTone::Cool
    }
}

/// Classify utilization percentage severity for `kind`.
///
/// CPU and GPU at 100% represent healthy full utilization (never danger); only memory pressure
/// (`>= 80%` Warn, `>= 92%` Hot) indicates true resource danger.
pub const fn usage_severity(kind: TelemKind, pct: u8) -> Severity {
    match kind {
        TelemKind::Mem => {
            if pct >= 92 {
                Severity::Hot
            } else if pct >= 80 {
                Severity::Warn
            } else {
                Severity::Normal
            }
        }
        TelemKind::Cpu | TelemKind::Gpu => Severity::Normal,
    }
}

/// Combined cell severity: `max(usage_severity, temp_tone_severity)`.
pub fn cell_severity(kind: TelemKind, pct: u8, temp_c: Option<i16>) -> Severity {
    let u_sev = usage_severity(kind, pct);
    let t_sev = match temp_c.map(|c| temp_tone(kind, c)) {
        Some(TempTone::Hot) => Severity::Hot,
        Some(TempTone::Warn) => Severity::Warn,
        Some(TempTone::Cool | TempTone::Nominal) | None => Severity::Normal,
    };
    u_sev.max(t_sev)
}

/// Format a network byte-rate (`bytes_per_sec`) into a compact IEC-1024 string (`<= 5` chars).
///
/// Examples: `"0K"`, `"512K"`, `"1.2M"`, `"124M"`, `"1.1G"`.
pub fn format_compact_rate(bps: u64) -> String {
    if bps < 1024 {
        "0K".to_string()
    } else if bps < 1024 * 1024 {
        format!("{}K", (bps / 1024).max(1))
    } else {
        let mib = bps as f64 / (1024.0 * 1024.0);
        if mib < 99.95 {
            format!("{mib:.1}M")
        } else if bps < 1024 * 1024 * 1024 {
            format!("{}M", (bps / (1024 * 1024)).max(100))
        } else {
            let gib = bps as f64 / (1024.0 * 1024.0 * 1024.0);
            if gib < 99.95 {
                format!("{gib:.1}G")
            } else {
                format!("{gib:.0}G")
            }
        }
    }
}

/// Format a byte count into compact GiB (`<= 4` chars for `< 1000 GiB`), e.g. `"9.6G"`, `"12G"`, `"128G"`.
pub fn format_compact_gib(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gib < 9.95 {
        format!("{gib:.1}G")
    } else {
        format!("{gib:.0}G")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_gpu_mem_temperature_thresholds_match_exact_boundaries() {
        // CPU: 60 / 80 / 90
        assert_eq!(temp_tone(TelemKind::Cpu, 59), TempTone::Cool);
        assert_eq!(temp_tone(TelemKind::Cpu, 60), TempTone::Nominal);
        assert_eq!(temp_tone(TelemKind::Cpu, 79), TempTone::Nominal);
        assert_eq!(temp_tone(TelemKind::Cpu, 80), TempTone::Warn);
        assert_eq!(temp_tone(TelemKind::Cpu, 89), TempTone::Warn);
        assert_eq!(temp_tone(TelemKind::Cpu, 90), TempTone::Hot);

        // GPU: 60 / 80 / 88
        assert_eq!(temp_tone(TelemKind::Gpu, 59), TempTone::Cool);
        assert_eq!(temp_tone(TelemKind::Gpu, 60), TempTone::Nominal);
        assert_eq!(temp_tone(TelemKind::Gpu, 79), TempTone::Nominal);
        assert_eq!(temp_tone(TelemKind::Gpu, 80), TempTone::Warn);
        assert_eq!(temp_tone(TelemKind::Gpu, 87), TempTone::Warn);
        assert_eq!(temp_tone(TelemKind::Gpu, 88), TempTone::Hot);

        // MEM: 50 / 70 / 80
        assert_eq!(temp_tone(TelemKind::Mem, 49), TempTone::Cool);
        assert_eq!(temp_tone(TelemKind::Mem, 50), TempTone::Nominal);
        assert_eq!(temp_tone(TelemKind::Mem, 69), TempTone::Nominal);
        assert_eq!(temp_tone(TelemKind::Mem, 70), TempTone::Warn);
        assert_eq!(temp_tone(TelemKind::Mem, 79), TempTone::Warn);
        assert_eq!(temp_tone(TelemKind::Mem, 80), TempTone::Hot);
    }

    #[test]
    fn usage_and_combined_severity_never_false_alarm_on_full_cpu_gpu_load() {
        assert_eq!(usage_severity(TelemKind::Cpu, 100), Severity::Normal);
        assert_eq!(usage_severity(TelemKind::Gpu, 100), Severity::Normal);
        assert_eq!(usage_severity(TelemKind::Mem, 79), Severity::Normal);
        assert_eq!(usage_severity(TelemKind::Mem, 80), Severity::Warn);
        assert_eq!(usage_severity(TelemKind::Mem, 91), Severity::Warn);
        assert_eq!(usage_severity(TelemKind::Mem, 92), Severity::Hot);

        assert_eq!(
            cell_severity(TelemKind::Gpu, 99, Some(68)),
            Severity::Normal
        );
        assert_eq!(cell_severity(TelemKind::Cpu, 100, None), Severity::Normal);
        assert_eq!(cell_severity(TelemKind::Cpu, 40, Some(93)), Severity::Hot);
        assert_eq!(cell_severity(TelemKind::Mem, 94, Some(35)), Severity::Hot);
        assert_eq!(cell_severity(TelemKind::Mem, 45, Some(72)), Severity::Warn);
    }

    #[test]
    fn compact_formatters_stay_strictly_within_column_budgets() {
        let rate_samples = [
            0,
            512,
            1024,
            512 * 1024,
            1023 * 1024,
            1_258_291,
            12_980_000,
            104_857_599,
            124 * 1024 * 1024,
            1_181_116_006,
            10 * 1024 * 1024 * 1024,
        ];
        for bps in rate_samples {
            let s = format_compact_rate(bps);
            assert!(
                s.chars().count() <= 5,
                "rate {bps} formatted as '{s}' > 5 chars"
            );
        }
        assert_eq!(format_compact_rate(0), "0K");
        assert_eq!(format_compact_rate(512 * 1024), "512K");
        assert_eq!(format_compact_rate(124 * 1024 * 1024), "124M");

        let gib_samples = [
            0_u64,
            512 * 1024 * 1024,
            (9.6 * 1024.0 * 1024.0 * 1024.0) as u64,
            10 * 1024 * 1024 * 1024,
            12 * 1024 * 1024 * 1024,
            128 * 1024 * 1024 * 1024,
        ];
        for bytes in gib_samples {
            let s = format_compact_gib(bytes);
            assert!(
                s.chars().count() <= 4,
                "gib {bytes} formatted as '{s}' > 4 chars"
            );
        }
        assert_eq!(
            format_compact_gib((9.6 * 1024.0 * 1024.0 * 1024.0) as u64),
            "9.6G"
        );
        assert_eq!(format_compact_gib(12 * 1024 * 1024 * 1024), "12G");
        assert_eq!(format_compact_gib(128 * 1024 * 1024 * 1024), "128G");
    }
}
