//! Pure-Rust `sysfs` laptop & desktop power, battery endurance estimator, ACPI platform profile,
//! and isolated `tmpfiles.d` power-saving policy backend.
//!
//! - **What this file owns**:
//!   - `BatteryEnduranceTelemetry`: reads both `energy_*` (µWh/µW) and `charge_*` × `voltage_now`
//!     (µAh/µA × µV) primary system batteries (skipping peripheral `scope=Device` HID batteries),
//!     computing health percentage, cycle count, live watts, and time-to-empty / time-to-full.
//!   - `PowerRailReading`: D3cold-safe `/sys/class/hwmon/hwmon*/power1_{average,input}` wattage
//!     reader (strictly skips PCI devices whose `power/runtime_status == "suspended"`).
//!   - ACPI `platform_profile`, PCIe `ASPM`, SATA `ALPM`, CPU `EPP`, and `nmi_watchdog` probing.
//!   - Single-prompt Polkit writer for `/etc/tmpfiles.d/98-niridesk-power-tune.conf` and live
//!     `platform_profile` selection.
//! - **Does NOT own**: USB autosuspend (`66-niridesk-usb-no-autosuspend.rules`), battery charge
//!   threshold (`98-niridesk-battery-threshold.conf`), or `logind` lid/power policy
//!   (`hardware_control.rs`).
//! - **Safety invariants**: Zero third-party daemons, zero hardcoded device paths, zero shell
//!   interpolation inside `pkexec sh -euc`; desktops without batteries degrade gracefully.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::fs_safe;
use crate::polkit::run_pkexec_sync;
use crate::system_ops::SystemOpsError;

use super::firmware_usb_trust::sanitize_single_line;
use super::{backup_existing_file, map_pkexec_err};

pub const POWER_TUNE_TMPFILES_PATH: &str = "/etc/tmpfiles.d/98-niridesk-power-tune.conf";

const PLATFORM_PROFILE_PATH: &str = "/sys/firmware/acpi/platform_profile";

const POWER_PROFILE_PKEXEC_SCRIPT: &str = r#"
printf '%s\n' "$1" > "$2"
"#;

const POWER_TUNE_PKEXEC_SCRIPT: &str = r#"
stage="$1"
dest="$2"
install -D -m 0644 -- "$stage" "$dest"
systemd-tmpfiles --create -- "$dest"
"#;

/// User-facing power-saving policy presets rendered to `/etc/tmpfiles.d/98-niridesk-power-tune.conf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerSavingPreset {
    MaxEndurance,
    Balanced,
    MaxPerformance,
}

impl PowerSavingPreset {
    pub const ALL: [Self; 3] = [Self::MaxEndurance, Self::Balanced, Self::MaxPerformance];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::MaxEndurance => "max_endurance",
            Self::Balanced => "balanced",
            Self::MaxPerformance => "max_performance",
        }
    }
}

/// Primary laptop/system battery telemetry with endurance estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryEnduranceTelemetry {
    pub name: String,
    pub status: String,
    pub capacity_percent: u8,
    pub power_watts: Option<f64>,
    pub energy_now_wh: Option<f64>,
    pub energy_full_wh: Option<f64>,
    pub energy_design_wh: Option<f64>,
    pub health_percent: Option<f64>,
    pub cycle_count: Option<u32>,
    pub estimated_minutes: Option<u32>,
}

/// Live wattage reading from a single non-suspended `hwmon` sensor rail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerRailReading {
    pub label: String,
    pub watts: f64,
}

/// Universal laptop & desktop power telemetry snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PowerEnduranceSnapshot {
    pub ac_online: Option<bool>,
    pub battery: Option<BatteryEnduranceTelemetry>,
    pub power_rails: Vec<PowerRailReading>,
    pub total_measured_watts: Option<f64>,
    pub platform_profile: Option<String>,
    pub platform_profile_choices: Vec<String>,
    pub pcie_aspm_policy: Option<String>,
    pub sata_alpm_policy: Option<String>,
    pub cpu_epp: Option<String>,
    pub nmi_watchdog_enabled: Option<bool>,
    pub persisted_tune_conf: bool,
}

fn read_trim(path: &Path) -> Option<String> {
    fs_safe::read_string_bounded_strict(path, 4 * 1024, false)
        .ok()
        .map(|s| sanitize_single_line(&s, 512))
        .filter(|s| !s.is_empty())
}

fn read_f64(path: &Path) -> Option<f64> {
    read_trim(path)?.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn finite_nonneg(v: f64) -> Option<f64> {
    (v.is_finite() && v >= 0.0).then_some(v)
}

fn parse_bracketed_token(raw: &str) -> Option<String> {
    if let Some(start) = raw.find('[')
        && let Some(end_rel) = raw[start + 1..].find(']')
    {
        let token = raw[start + 1..start + 1 + end_rel].trim();
        if !token.is_empty() {
            return Some(token.to_string());
        }
    }
    let first = raw.split_whitespace().next()?;
    (!first.is_empty()).then(|| first.to_string())
}

fn probe_ac_online_in(power_supply_root: &Path) -> Option<bool> {
    let rd = fs::read_dir(power_supply_root).ok()?;
    let mut saw_ac = false;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let ptype = read_trim(&p.join("type")).unwrap_or_default();
        if ptype.eq_ignore_ascii_case("mains") || ptype.eq_ignore_ascii_case("usb") {
            if let Some(scope) = read_trim(&p.join("scope"))
                && scope.eq_ignore_ascii_case("device")
            {
                continue;
            }
            if let Some(online) = read_trim(&p.join("online")) {
                saw_ac = true;
                if online == "1" {
                    return Some(true);
                }
            }
        }
    }
    saw_ac.then_some(false)
}

fn probe_primary_battery_in(power_supply_root: &Path) -> Option<BatteryEnduranceTelemetry> {
    let rd = fs::read_dir(power_supply_root).ok()?;
    let mut candidates: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_dir() {
                return None;
            }
            let name = e.file_name().to_str()?.to_string();
            let ptype = read_trim(&p.join("type"))?;
            if !ptype.eq_ignore_ascii_case("battery") {
                return None;
            }
            if read_trim(&p.join("scope")).is_some_and(|s| s.eq_ignore_ascii_case("device")) {
                return None;
            }
            Some((name, p))
        })
        .collect();

    candidates.sort_by(|a, b| {
        (!a.0.starts_with("BAT"))
            .cmp(&(!b.0.starts_with("BAT")))
            .then_with(|| a.0.cmp(&b.0))
    });
    let (name, bat_dir) = candidates.into_iter().next()?;

    let name = sanitize_single_line(&name, 64);
    let status = read_trim(&bat_dir.join("status")).unwrap_or_else(|| "Unknown".into());
    let capacity_percent = read_f64(&bat_dir.join("capacity"))
        .map_or(0, |v| v.round().clamp(0.0, 100.0) as u8);

    // Prefer direct µWh/µW energy metrics; fall back to µAh/µA × µV when kernels expose charge_*.
    let voltage_v = read_f64(&bat_dir.join("voltage_now")).and_then(|uv| finite_nonneg(uv / 1_000_000.0));
    let energy_now_wh = read_f64(&bat_dir.join("energy_now"))
        .and_then(|uwh| finite_nonneg(uwh / 1_000_000.0))
        .or_else(|| finite_nonneg((read_f64(&bat_dir.join("charge_now"))? / 1_000_000.0) * voltage_v?));
    let energy_full_wh = read_f64(&bat_dir.join("energy_full"))
        .and_then(|uwh| finite_nonneg(uwh / 1_000_000.0))
        .or_else(|| finite_nonneg((read_f64(&bat_dir.join("charge_full"))? / 1_000_000.0) * voltage_v?));
    let energy_design_wh = read_f64(&bat_dir.join("energy_full_design"))
        .and_then(|uwh| finite_nonneg(uwh / 1_000_000.0))
        .or_else(|| finite_nonneg((read_f64(&bat_dir.join("charge_full_design"))? / 1_000_000.0) * voltage_v?));
    let power_watts = read_f64(&bat_dir.join("power_now"))
        .map(|uw| (uw / 1_000_000.0).abs())
        .or_else(|| Some((read_f64(&bat_dir.join("current_now"))?.abs() / 1_000_000.0) * voltage_v?))
        .filter(|&w| w.is_finite() && w > 0.0 && w < 500.0);

    let health_percent = match (energy_full_wh, energy_design_wh) {
        (Some(full), Some(design)) if design > 0.1 => {
            finite_nonneg((full / design) * 100.0).map(|p| p.clamp(0.0, 120.0))
        }
        _ => None,
    };
    let cycle_count = read_trim(&bat_dir.join("cycle_count"))
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&c| c > 0);

    let estimated_minutes = match (power_watts, energy_now_wh, energy_full_wh) {
        (Some(w), Some(now), _) if w >= 0.5 && status.eq_ignore_ascii_case("discharging") => {
            let mins = ((now / w) * 60.0).round();
            (mins.is_finite() && mins >= 1.0).then(|| mins.clamp(1.0, 6000.0) as u32)
        }
        (Some(w), Some(now), Some(full))
            if w >= 0.5 && full > now && status.eq_ignore_ascii_case("charging") =>
        {
            let mins = (((full - now) / w) * 60.0).round();
            (mins.is_finite() && mins >= 1.0).then(|| mins.clamp(1.0, 6000.0) as u32)
        }
        _ => None,
    };

    Some(BatteryEnduranceTelemetry {
        name,
        status,
        capacity_percent,
        power_watts,
        energy_now_wh,
        energy_full_wh,
        energy_design_wh,
        health_percent,
        cycle_count,
        estimated_minutes,
    })
}

fn probe_power_rails_in(hwmon_root: &Path) -> Vec<PowerRailReading> {
    let Ok(rd) = fs::read_dir(hwmon_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    let mut rails = Vec::new();
    for dir in dirs {
        if rails.len() >= 64 {
            break;
        }
        // D3cold guard: NEVER read power sensors from a runtime-suspended PCI device.
        let rt_status = read_trim(&dir.join("device/power/runtime_status"));
        if rt_status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("suspended")) {
            continue;
        }
        let uw = read_f64(&dir.join("power1_average"))
            .or_else(|| read_f64(&dir.join("power1_input")));
        let Some(uw) = uw else { continue };
        let watts = uw / 1_000_000.0;
        if !(0.05..=1000.0).contains(&watts) {
            continue;
        }
        let chip = read_trim(&dir.join("name")).unwrap_or_else(|| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("hwmon")
                .to_string()
        });
        let label = sanitize_single_line(
            &read_trim(&dir.join("power1_label"))
                .map_or_else(|| chip.clone(), |l| format!("{chip} {l}")),
            128,
        );
        rails.push(PowerRailReading { label, watts });
    }
    rails
}

fn probe_first_sata_alpm_in(scsi_host_root: &Path) -> Option<String> {
    let rd = fs::read_dir(scsi_host_root).ok()?;
    let mut hosts: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    hosts.sort();
    for host in hosts {
        if let Some(raw) = read_trim(&host.join("link_power_management_policy")) {
            return Some(raw);
        }
    }
    None
}

/// Probe universal laptop/desktop power telemetry from arbitrary `sysfs`/`procfs` roots.
pub fn probe_power_endurance_in(
    sys_root: &Path,
    proc_root: &Path,
    conf_path: &Path,
) -> PowerEnduranceSnapshot {
    let ps_root = sys_root.join("class/power_supply");
    let ac_online = probe_ac_online_in(&ps_root);
    let battery = probe_primary_battery_in(&ps_root);
    let power_rails = probe_power_rails_in(&sys_root.join("class/hwmon"));

    let total_measured_watts = battery
        .as_ref()
        .filter(|b| b.status.eq_ignore_ascii_case("discharging"))
        .and_then(|b| b.power_watts)
        .or_else(|| {
            if power_rails.is_empty() {
                None
            } else {
                let sum: f64 = power_rails.iter().map(|r| r.watts).sum();
                sum.is_finite().then_some(sum)
            }
        });

    let acpi_dir = sys_root.join("firmware/acpi");
    let platform_profile = read_trim(&acpi_dir.join("platform_profile"));
    let platform_profile_choices = read_trim(&acpi_dir.join("platform_profile_choices"))
        .map(|s| s.split_whitespace().map(ToOwned::to_owned).collect())
        .unwrap_or_default();

    let pcie_aspm_policy =
        read_trim(&sys_root.join("module/pcie_aspm/parameters/policy"))
            .and_then(|r| parse_bracketed_token(&r));
    let sata_alpm_policy = probe_first_sata_alpm_in(&sys_root.join("class/scsi_host"));
    let cpu_epp = read_trim(&sys_root.join(
        "devices/system/cpu/cpu0/cpufreq/energy_performance_preference",
    ));
    let nmi_watchdog_enabled =
        read_trim(&proc_root.join("sys/kernel/nmi_watchdog")).map(|s| s == "1");

    PowerEnduranceSnapshot {
        ac_online,
        battery,
        power_rails,
        total_measured_watts,
        platform_profile,
        platform_profile_choices,
        pcie_aspm_policy,
        sata_alpm_policy,
        cpu_epp,
        nmi_watchdog_enabled,
        persisted_tune_conf: conf_path.is_file(),
    }
}

/// Probe live host power & endurance telemetry (`sysfs`/`procfs`, strictly read-only).
pub fn probe_power_endurance() -> PowerEnduranceSnapshot {
    probe_power_endurance_in(
        Path::new("/sys"),
        Path::new("/proc"),
        Path::new(POWER_TUNE_TMPFILES_PATH),
    )
}

/// Validate an ACPI platform profile against the kernel's live supported choices.
pub fn validate_platform_profile(
    profile: &str,
    choices: &[String],
) -> Result<String, SystemOpsError> {
    let clean = profile.trim();
    if clean.is_empty()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid ACPI platform_profile '{profile}'"
        )));
    }
    if !choices.iter().any(|c| c == clean) {
        return Err(SystemOpsError::Validation(format!(
            "platform_profile '{clean}' is not supported by this hardware"
        )));
    }
    Ok(clean.to_string())
}

/// Render `/etc/tmpfiles.d/98-niridesk-power-tune.conf` strictly containing knobs present on this host.
pub fn render_power_tune_tmpfiles_conf(preset: PowerSavingPreset, sys_root: &Path) -> String {
    let (aspm, alpm, nmi, epp) = match preset {
        PowerSavingPreset::MaxEndurance => ("powersupersave", "min_power", "0", "power"),
        PowerSavingPreset::Balanced => ("default", "med_power_with_dipm", "1", "balance_power"),
        PowerSavingPreset::MaxPerformance => ("performance", "max_performance", "0", "performance"),
    };
    let mut lines = vec![format!(
        "# Managed by NiriDesk Studio Domain 6 — Power & Endurance ({})",
        preset.as_slug()
    )];
    if sys_root.join("module/pcie_aspm/parameters/policy").is_file() {
        lines.push(format!("w- /sys/module/pcie_aspm/parameters/policy - - - - {aspm}"));
    }
    if sys_root.join("class/scsi_host").is_dir()
        && probe_first_sata_alpm_in(&sys_root.join("class/scsi_host")).is_some()
    {
        lines.push(format!(
            "w- /sys/class/scsi_host/host*/link_power_management_policy - - - - {alpm}"
        ));
    }
    if sys_root
        .join("devices/system/cpu/cpu0/cpufreq/energy_performance_preference")
        .is_file()
    {
        lines.push(format!(
            "w- /sys/devices/system/cpu/cpu*/cpufreq/energy_performance_preference - - - - {epp}"
        ));
    }
    lines.push(format!("w- /proc/sys/kernel/nmi_watchdog - - - - {nmi}"));
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Apply an ACPI `platform_profile` immediately via Polkit (validated against live sysfs choices).
pub fn apply_platform_profile_via_polkit(profile: &str) -> Result<(), SystemOpsError> {
    let snap = probe_power_endurance();
    let valid = validate_platform_profile(profile, &snap.platform_profile_choices)?;
    let args = vec![
        "sh".to_string(),
        "-euc".to_string(),
        POWER_PROFILE_PKEXEC_SCRIPT.to_string(),
        "niridesk-platform-profile".to_string(),
        valid,
        PLATFORM_PROFILE_PATH.to_string(),
    ];
    let out = run_pkexec_sync(&args, Duration::from_secs(20), "set ACPI platform_profile")
        .map_err(map_pkexec_err)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(format!(
            "platform_profile update failed: {stderr}"
        )));
    }
    Ok(())
}

/// Persist and immediately apply a power-saving preset via `/etc/tmpfiles.d/98-niridesk-power-tune.conf`
/// in a single Polkit prompt.
pub fn apply_power_saving_preset_via_polkit(preset: PowerSavingPreset) -> Result<(), SystemOpsError> {
    let dest = Path::new(POWER_TUNE_TMPFILES_PATH);
    backup_existing_file("power-tune-tmpfiles", dest);
    let content = render_power_tune_tmpfiles_conf(preset, Path::new("/sys"));
    let stage_dir = fs_safe::private_runtime_or_temp_dir("os-conv-stage")?;
    let stage_file = stage_dir.join(format!("stage-{}-power-tune.conf", std::process::id()));
    fs_safe::atomic_write_bytes_strict(&stage_file, content.as_bytes(), 0o600, true)?;

    let args = vec![
        "sh".to_string(),
        "-euc".to_string(),
        POWER_TUNE_PKEXEC_SCRIPT.to_string(),
        "niridesk-power-tune".to_string(),
        stage_file.to_string_lossy().into_owned(),
        POWER_TUNE_TMPFILES_PATH.to_string(),
    ];
    let res = run_pkexec_sync(&args, Duration::from_secs(25), "apply power-saving preset");
    let _ = fs::remove_file(&stage_file);
    let out = res.map_err(map_pkexec_err)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(format!(
            "power-saving preset update failed: {stderr}"
        )));
    }
    Ok(())
}
