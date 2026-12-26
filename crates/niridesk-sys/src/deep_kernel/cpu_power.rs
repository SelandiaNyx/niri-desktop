//! Live CPU silicon governor, EPP, frequency, and turbo/boost probing & Polkit control
//! across Intel (`intel_pstate/no_turbo`, inverted) and AMD/generic (`cpufreq/boost`).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;
use super::{
    CPU_SYSFS_ROOT, is_bidi_or_control, read_trimmed_file, read_u64_file, run_pkexec_sync,
    sanitize_error_token, strip_bidi_and_control,
};

const CPU_GOVERNOR_PKEXEC_SCRIPT: &str = "\
written=0; \
for f in /sys/devices/system/cpu/cpufreq/policy*/scaling_governor; do \
  if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then written=$((written + 1)); fi; \
done; \
if [ \"$written\" -eq 0 ]; then \
  for f in /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor; do \
    if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then written=$((written + 1)); fi; \
  done; \
fi; \
[ \"$written\" -gt 0 ] || { echo \"no writable cpufreq scaling_governor nodes\" >&2; exit 1; }";
const CPU_EPP_PKEXEC_SCRIPT: &str = "\
written=0; \
for f in /sys/devices/system/cpu/cpufreq/policy*/energy_performance_preference; do \
  if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then written=$((written + 1)); fi; \
done; \
if [ \"$written\" -eq 0 ]; then \
  for f in /sys/devices/system/cpu/cpu*/cpufreq/energy_performance_preference; do \
    if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then written=$((written + 1)); fi; \
  done; \
fi; \
[ \"$written\" -gt 0 ] || { echo \"no writable cpufreq energy_performance_preference nodes\" >&2; exit 1; }";
const CPU_POWERSAVE_THEN_EPP_PKEXEC_SCRIPT: &str = "\
gw=0; ew=0; \
for f in /sys/devices/system/cpu/cpufreq/policy*/scaling_governor; do \
  if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -w \"$f\" ] && printf \"powersave\" > \"$f\"; then gw=$((gw + 1)); fi; \
done; \
if [ \"$gw\" -eq 0 ]; then \
  for f in /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor; do \
    if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -w \"$f\" ] && printf \"powersave\" > \"$f\"; then gw=$((gw + 1)); fi; \
  done; \
fi; \
for f in /sys/devices/system/cpu/cpufreq/policy*/energy_performance_preference; do \
  if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then ew=$((ew + 1)); fi; \
done; \
if [ \"$ew\" -eq 0 ]; then \
  for f in /sys/devices/system/cpu/cpu*/cpufreq/energy_performance_preference; do \
    if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then ew=$((ew + 1)); fi; \
  done; \
fi; \
[ \"$gw\" -gt 0 ] && [ \"$ew\" -gt 0 ] || { echo \"no writable cpufreq governor/EPP nodes\" >&2; exit 1; }";
const CPU_TURBO_PKEXEC_SCRIPT: &str = "\
case \"$1\" in 0|1) ;; *) echo \"invalid turbo value\" >&2; exit 1 ;; esac; \
case \"$2\" in /sys/devices/system/cpu/intel_pstate/no_turbo|/sys/devices/system/cpu/cpufreq/boost) ;; *) echo \"invalid turbo sysfs path\" >&2; exit 1 ;; esac; \
if [ ! -f \"$2\" ] || [ -L \"$2\" ] || [ ! -w \"$2\" ]; then echo \"refusing non-regular or unwritable turbo sysfs target\" >&2; exit 1; fi; \
printf \"%s\" \"$1\" > \"$2\"";

// 2. Live CPU Silicon Control (`/sys/devices/system/cpu`)
// ---------------------------------------------------------------------------

/// Live CPU frequency scaling, governor, Energy Performance Preference (EPP), and turbo/boost state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuSiliconStatus {
    pub scaling_driver: Option<String>,
    pub governor: String,
    pub available_governors: Vec<String>,
    pub epp: Option<String>,
    pub available_epps: Vec<String>,
    /// `true` when `intel_pstate` active mode is in the `performance` governor, which locks
    /// hardware HWP EPP to peak performance (returning `-EBUSY` on non-`performance` EPP writes
    /// and often reading back `"default"` on Arrow Lake/Core Ultra when `epp_default == 0`).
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

fn parse_whitespace_unique_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for tok in raw.split_whitespace() {
        let clean = tok.trim();
        if !clean.is_empty()
            && clean.len() <= 64
            && !clean.chars().any(is_bidi_or_control)
            && !out.iter().any(|existing| existing == clean)
        {
            out.push(clean.to_string());
        }
    }
    out
}

fn collect_sorted_cpufreq_dirs(cpu_root: &Path) -> Vec<PathBuf> {
    let mut cpu_dirs: Vec<(u32, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(cpu_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else {
                continue;
            };
            if let Some(num_str) = s.strip_prefix("cpu")
                && !num_str.is_empty()
                && let Ok(idx) = num_str.parse::<u32>()
            {
                let cpufreq = entry.path().join("cpufreq");
                if cpufreq.is_dir() {
                    cpu_dirs.push((idx, cpufreq));
                }
            }
        }
    }
    if !cpu_dirs.is_empty() {
        cpu_dirs.sort_by_key(|(idx, _)| *idx);
        return cpu_dirs.into_iter().map(|(_, p)| p).collect();
    }

    // Fallback to `/sys/devices/system/cpu/cpufreq/policy*` if per-CPU symlinks are absent.
    let mut policy_dirs: Vec<(u32, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(cpu_root.join("cpufreq")) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else {
                continue;
            };
            if let Some(num_str) = s.strip_prefix("policy")
                && !num_str.is_empty()
                && let Ok(idx) = num_str.parse::<u32>()
                && entry.path().is_dir()
            {
                policy_dirs.push((idx, entry.path()));
            }
        }
    }
    policy_dirs.sort_by_key(|(idx, _)| *idx);
    policy_dirs.into_iter().map(|(_, p)| p).collect()
}

/// Probe CPU silicon governor, EPP, clocks, and Intel/AMD turbo state under an arbitrary root.
pub fn probe_cpu_silicon_in(cpu_root: &Path) -> CpuSiliconStatus {
    let cpufreq_dirs = collect_sorted_cpufreq_dirs(cpu_root);
    let primary = cpufreq_dirs.first();

    let scaling_driver = primary
        .and_then(|p| read_trimmed_file(&p.join("scaling_driver")))
        .map(|s| strip_bidi_and_control(&s))
        .filter(|s| !s.is_empty());
    let governor = primary
        .and_then(|p| read_trimmed_file(&p.join("scaling_governor")))
        .map(|s| strip_bidi_and_control(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let available_governors = primary
        .and_then(|p| read_trimmed_file(&p.join("scaling_available_governors")))
        .map(|s| parse_whitespace_unique_tokens(&s))
        .unwrap_or_default();

    let epp = primary
        .and_then(|p| read_trimmed_file(&p.join("energy_performance_preference")))
        .map(|s| strip_bidi_and_control(&s))
        .filter(|s| !s.is_empty());
    let available_epps = primary
        .and_then(|p| read_trimmed_file(&p.join("energy_performance_available_preferences")))
        .map(|s| parse_whitespace_unique_tokens(&s))
        .unwrap_or_default();

    let intel_pstate_active = scaling_driver.as_deref() == Some("intel_pstate")
        && read_trimmed_file(&cpu_root.join("intel_pstate/status")).as_deref() != Some("passive");
    let epp_locked_by_performance_governor =
        intel_pstate_active && governor == "performance" && !available_epps.is_empty();

    let mut min_khz: Option<u64> = None;
    let mut max_khz: Option<u64> = None;
    let mut cur_sum_khz = 0_u64;
    let mut cur_count = 0_u64;

    for dir in &cpufreq_dirs {
        if let Some(min_v) =
            read_u64_file(&dir.join("scaling_min_freq")).or_else(|| read_u64_file(&dir.join("cpuinfo_min_freq")))
        {
            min_khz = Some(min_khz.map_or(min_v, |prev| prev.min(min_v)));
        }
        if let Some(max_v) =
            read_u64_file(&dir.join("scaling_max_freq")).or_else(|| read_u64_file(&dir.join("cpuinfo_max_freq")))
        {
            max_khz = Some(max_khz.map_or(max_v, |prev| prev.max(max_v)));
        }
        if let Some(cur_v) = read_u64_file(&dir.join("scaling_cur_freq")) {
            cur_sum_khz = cur_sum_khz.saturating_add(cur_v);
            cur_count += 1;
        }
    }

    let min_mhz = min_khz.map_or(0, |khz| u32::try_from(khz / 1000).unwrap_or(u32::MAX));
    let max_mhz = max_khz.map_or(0, |khz| u32::try_from(khz / 1000).unwrap_or(u32::MAX));
    let cur_avg_mhz = cur_sum_khz
        .checked_div(cur_count)
        .map_or(0, |khz| u32::try_from(khz / 1000).unwrap_or(u32::MAX));

    // Intel `intel_pstate/no_turbo` uses inverted polarity (`0` = Turbo enabled, `1` = disabled),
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

/// Strictly validate a CPU governor or EPP token (`[a-z0-9_]`) against the host's live allowlist.
pub fn validate_cpu_policy_token(
    token: &str,
    available: &[String],
    kind_label: &str,
) -> Result<String, SystemOpsError> {
    let clean = token.trim();
    if clean.is_empty()
        || clean.len() > 32
        || !clean
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid {kind_label} token '{}' (must match [a-z0-9_])",
            sanitize_error_token(clean, 32)
        )));
    }
    if !available.iter().any(|item| item == clean) {
        return Err(SystemOpsError::Validation(format!(
            "{kind_label} '{clean}' is not supported by this CPU (available: {})",
            if available.is_empty() {
                "none".to_string()
            } else {
                available.join(", ")
            }
        )));
    }
    Ok(clean.to_string())
}

/// Build validated `pkexec` argv for writing `scaling_governor` across all online CPUs via `$1`.
pub fn build_cpu_governor_polkit_args(
    governor: &str,
    available_governors: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_cpu_policy_token(governor, available_governors, "CPU governor")?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        CPU_GOVERNOR_PKEXEC_SCRIPT.to_string(),
        "niridesk-cpu-gov".to_string(),
        clean,
    ])
}

/// Switch the CPU frequency scaling governor across all CPUs via Polkit after allowlist validation.
pub fn set_cpu_governor_via_polkit(governor: &str) -> Result<(), SystemOpsError> {
    let status = probe_cpu_silicon();
    let args = build_cpu_governor_polkit_args(governor, &status.available_governors)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

/// Build validated `pkexec` argv for writing `energy_performance_preference` across all CPUs via `$1`.
pub fn build_cpu_epp_polkit_args(
    epp: &str,
    available_epps: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_cpu_policy_token(epp, available_epps, "CPU EPP")?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        CPU_EPP_PKEXEC_SCRIPT.to_string(),
        "niridesk-cpu-epp".to_string(),
        clean,
    ])
}

/// Build validated `pkexec` argv for setting CPU EPP with `intel_pstate` active-mode safety:
/// when `intel_pstate` is in `performance` governor and the user chooses a non-`performance` EPP,
/// switches `scaling_governor` to `powersave` first inside the same `pkexec` invocation so the
/// kernel accepts the EPP write instead of failing with `-EBUSY`.
/// Returns `(argv, switched_governor_to_powersave)`.
pub fn build_cpu_epp_polkit_args_for_status(
    epp: &str,
    status: &CpuSiliconStatus,
) -> Result<(Vec<String>, bool), SystemOpsError> {
    let clean = validate_cpu_policy_token(epp, &status.available_epps, "CPU EPP")?;
    let need_powersave = status.epp_locked_by_performance_governor
        && clean != "performance"
        && status.available_governors.iter().any(|g| g == "powersave");
    let script = if need_powersave {
        CPU_POWERSAVE_THEN_EPP_PKEXEC_SCRIPT
    } else {
        CPU_EPP_PKEXEC_SCRIPT
    };
    Ok((
        vec![
            "/usr/bin/sh".to_string(),
            "-euc".to_string(),
            script.to_string(),
            "niridesk-cpu-epp".to_string(),
            clean,
        ],
        need_powersave,
    ))
}

/// Switch the CPU Energy Performance Preference (EPP) across all CPUs via Polkit.
/// On `intel_pstate` active mode in `performance` governor, automatically transitions governor to
/// `powersave` in the same Polkit action when selecting any non-`performance` EPP so the kernel
/// never fails with `-EBUSY`.
pub fn set_cpu_epp_via_polkit(epp: &str) -> Result<(), SystemOpsError> {
    let status = probe_cpu_silicon();
    let (args, _) = build_cpu_epp_polkit_args_for_status(epp, &status)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

/// Build validated `pkexec` argv for toggling CPU Turbo/Boost under `cpu_root`, handling both
/// inverted `intel_pstate/no_turbo` and standard `cpufreq/boost`.
pub fn build_cpu_turbo_polkit_args_for(
    cpu_root: &Path,
    enabled: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let intel_path = cpu_root.join("intel_pstate/no_turbo");
    let boost_path = cpu_root.join("cpufreq/boost");

    let (target_sysfs, value) = if intel_path.is_file() {
        ("/sys/devices/system/cpu/intel_pstate/no_turbo", if enabled { "0" } else { "1" })
    } else if boost_path.is_file() {
        ("/sys/devices/system/cpu/cpufreq/boost", if enabled { "1" } else { "0" })
    } else {
        return Err(SystemOpsError::CommandFailed(
            "CPU turbo/boost sysfs interface is unavailable on this hardware".into(),
        ));
    };

    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        CPU_TURBO_PKEXEC_SCRIPT.to_string(),
        "niridesk-cpu-turbo".to_string(),
        value.to_string(),
        target_sysfs.to_string(),
    ])
}

/// Enable or disable CPU Turbo Boost / CPB via Polkit across Intel (`intel_pstate`) and AMD/ACPI (`cpufreq/boost`).
pub fn set_cpu_turbo_via_polkit(enabled: bool) -> Result<(), SystemOpsError> {
    let args = build_cpu_turbo_polkit_args_for(Path::new(CPU_SYSFS_ROOT), enabled)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Deep GPU & PCIe Hardware Inspector
