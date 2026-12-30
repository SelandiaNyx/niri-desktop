//! Backward-compatible, read-only aggregate for the silicon summary.
//! Its fallback CPU aliases and intersected choices grant no permissions.
//! Only the separate canonical-policy review can offer a state change.

use crate::deep_kernel::{CPU_SYSFS_ROOT, read_trimmed_file};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Live CPU frequency scaling, governor, Energy Performance Preference (EPP), and turbo/boost state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuSiliconStatus {
    pub scaling_driver: Option<String>,
    pub governor: String,
    pub available_governors: Vec<String>,
    pub epp: Option<String>,
    pub available_epps: Vec<String>,
    /// A performance governor can restrict preference writes. The flag is
    /// advisory and never overrides a missing or differing EPP readback.
    pub epp_locked_by_performance_governor: bool,
    pub turbo_supported: bool,
    pub turbo_enabled: Option<bool>,
    pub turbo_backend: String,
    pub min_mhz: u32,
    pub max_mhz: u32,
    pub cur_avg_mhz: u32,
}

impl Default for CpuSiliconStatus {
    fn default() -> Self {
        Self {
            scaling_driver: None,
            governor: "unknown".to_string(),
            available_governors: Vec::new(),
            epp: None,
            available_epps: Vec::new(),
            epp_locked_by_performance_governor: false,
            turbo_supported: false,
            turbo_enabled: None,
            turbo_backend: "none".to_string(),
            min_mhz: 0,
            max_mhz: 0,
            cur_avg_mhz: 0,
        }
    }
}

/// Inspect every active policy. Mixed modes intentionally have no selected
/// value and choices must be supported on all affected CPUs.
pub fn probe_cpu_silicon_in(cpu_root: &Path) -> CpuSiliconStatus {
    let state = crate::hardware::frequency::Summary::read(cpu_root);
    let scaling_driver = state.driver;
    let governor = state.governor.unwrap_or_else(|| "unknown".into());
    let available_governors = state.governors;
    let epp = state.epp;
    let available_epps = state.preferences;
    let epp_locked_by_performance_governor = state.performance_lock;
    let (min_mhz, max_mhz, cur_avg_mhz) = (state.min_mhz, state.max_mhz, state.current_mhz);

    // Intel no_turbo is inverted (0 means enabled),
    // whereas generic/AMD `cpufreq/boost` uses normal polarity (`1` = Boost enabled, `0` = disabled).
    let (turbo_supported, turbo_enabled, turbo_backend) =
        if let Some(raw) = read_trimmed_file(&cpu_root.join("intel_pstate/no_turbo")) {
            let enabled = match raw.as_str() {
                "0" => Some(true),
                "1" => Some(false),
                _ => None,
            };
            (enabled.is_some(), enabled, "intel_pstate".to_string())
        } else if let Some(raw) = read_trimmed_file(&cpu_root.join("cpufreq/boost")) {
            let enabled = match raw.as_str() {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            };
            (enabled.is_some(), enabled, "cpufreq_boost".to_string())
        } else {
            (false, None, "none".to_string())
        };

    CpuSiliconStatus {
        scaling_driver,
        governor,
        available_governors,
        epp,
        available_epps,
        epp_locked_by_performance_governor,
        turbo_supported,
        turbo_enabled,
        turbo_backend,
        min_mhz,
        max_mhz,
        cur_avg_mhz,
    }
}

/// Probe live host CPU silicon governor, EPP, frequencies, and turbo/boost state.
pub fn probe_cpu_silicon() -> CpuSiliconStatus {
    probe_cpu_silicon_in(Path::new(CPU_SYSFS_ROOT))
}
