//! Deep Linux Kernel, CPU/GPU Silicon, Bootloader & Snapper Control (`deep_kernel`).
//!
//! - **What this file owns**:
//!   1. Live `sched_ext` (`scx`) BPF scheduler probing & Polkit switching across `DefaultEevdf`,
//!      `ScxLavd`, `ScxBpfland`, `ScxRusty`, and `ScxFlash` (`/sys/kernel/sched_ext`, `/etc/default/scx`,
//!      `scx.service` / `scx_loader.service`).
//!   2. Live CPU silicon governor, EPP, frequency, and turbo/boost probing & Polkit control
//!      across both Intel (`intel_pstate/no_turbo`, inverted `0=enabled`) and AMD/generic
//!      (`cpufreq/boost`, `1=enabled`) topologies under `/sys/devices/system/cpu`.
//!   3. Deep GPU & PCIe hardware inspector combining `crate::hardware::discover_gpus()` with PCIe
//!      link speed/width, VRAM & Resizable BAR (ReBAR) sizing, Vulkan ICDs, and vendor-matched
//!      VA-API drivers (`/usr/share/vulkan/icd.d/*.json`, `/usr/lib/dri/*_drv_video.so`).
//!   4. Universal `x86_64` Arch bootloader (`GRUB` / `systemd-boot`), installed kernel inventory
//!      (supporting both readable `/boot` and root-only `0700` ESP via `/usr/lib/modules/*/pkgbase`
//!      and EFI `LoaderInfo`), default kernel switching, and Snapper snapshot creation via Polkit.
//! - **Explicitly does NOT touch**: Never renders GTK UI, never modifies live `/etc`, `/boot`, or
//!   `/sys` or invokes `pkexec` inside unit tests, never performs partial package upgrades, and
//!   never hardcodes host PCI BDFs, CPU topologies, or specific display connectors.
//! - **Fault-isolation & safety boundaries**: Strict allowlists on scheduler slugs, `[a-z0-9_]`
//!   CPU governors/EPPs, kernel identifiers, and Snapper config names; shell helpers pass values
//!   solely via positional `$1` arguments (zero string interpolation); all `/etc` writes create local
//!   backups first and stage `0600` regular non-symlink payloads installed atomically via `pkexec`.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::state_root_dir;
use crate::hardware::{
    GpuDeviceInfo, discover_gpus, is_device_runtime_suspended, query_xe_vram_ioctl,
};
use crate::system_ops::{
    SystemOpsError, create_config_backup_bytes, ensure_command_available,
    validate_ini_or_conf_text, validate_staged_polkit_file, write_staged_polkit_file,
};

const SCX_ROOT_DIR: &str = "/sys/kernel/sched_ext";
const ETC_DEFAULT_SCX_PATH: &str = "/etc/default/scx";
const ETC_SCX_LOADER_CONFIG_PATH: &str = "/etc/scx_loader/config.toml";
const CPU_SYSFS_ROOT: &str = "/sys/devices/system/cpu";
const PCI_SYSFS_ROOT: &str = "/sys/bus/pci/devices";
const VULKAN_ICD_DIR: &str = "/usr/share/vulkan/icd.d";
const DRI_LIB_DIR: &str = "/usr/lib/dri";
const BOOT_DIR: &str = "/boot";
const ETC_DEFAULT_GRUB_PATH: &str = "/etc/default/grub";
const MODULES_DIR: &str = "/usr/lib/modules";
const PROC_OSRELEASE_PATH: &str = "/proc/sys/kernel/osrelease";
const PROC_CMDLINE_PATH: &str = "/proc/cmdline";
const SNAPPER_CONFIGS_DIR: &str = "/etc/snapper/configs";
const EFI_LOADER_INFO_PATH: &str =
    "/sys/firmware/efi/efivars/LoaderInfo-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";

const SUBPROCESS_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const REBAR_BAR_THRESHOLD_BYTES: u64 = 256 * 1024 * 1024;
const IORESOURCE_MEM: u64 = 0x0000_0200;

const CPU_GOVERNOR_PKEXEC_SCRIPT: &str = "\
written=0; \
for f in /sys/devices/system/cpu/cpufreq/policy*/scaling_governor; do \
  if [ -e \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then written=$((written + 1)); fi; \
done; \
if [ \"$written\" -eq 0 ]; then \
  for f in /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor; do \
    if [ -e \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then written=$((written + 1)); fi; \
  done; \
fi; \
[ \"$written\" -gt 0 ] || { echo \"no writable cpufreq scaling_governor nodes\" >&2; exit 1; }";
const CPU_EPP_PKEXEC_SCRIPT: &str = "\
written=0; \
for f in /sys/devices/system/cpu/cpufreq/policy*/energy_performance_preference; do \
  if [ -e \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then written=$((written + 1)); fi; \
done; \
if [ \"$written\" -eq 0 ]; then \
  for f in /sys/devices/system/cpu/cpu*/cpufreq/energy_performance_preference; do \
    if [ -e \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then written=$((written + 1)); fi; \
  done; \
fi; \
[ \"$written\" -gt 0 ] || { echo \"no writable cpufreq energy_performance_preference nodes\" >&2; exit 1; }";
const CPU_POWERSAVE_THEN_EPP_PKEXEC_SCRIPT: &str = "\
gw=0; ew=0; \
for f in /sys/devices/system/cpu/cpufreq/policy*/scaling_governor; do \
  if [ -e \"$f\" ] && [ -w \"$f\" ] && printf \"powersave\" > \"$f\"; then gw=$((gw + 1)); fi; \
done; \
if [ \"$gw\" -eq 0 ]; then \
  for f in /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor; do \
    if [ -e \"$f\" ] && [ -w \"$f\" ] && printf \"powersave\" > \"$f\"; then gw=$((gw + 1)); fi; \
  done; \
fi; \
for f in /sys/devices/system/cpu/cpufreq/policy*/energy_performance_preference; do \
  if [ -e \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then ew=$((ew + 1)); fi; \
done; \
if [ \"$ew\" -eq 0 ]; then \
  for f in /sys/devices/system/cpu/cpu*/cpufreq/energy_performance_preference; do \
    if [ -e \"$f\" ] && [ -w \"$f\" ] && printf \"%s\" \"$1\" > \"$f\"; then ew=$((ew + 1)); fi; \
  done; \
fi; \
[ \"$gw\" -gt 0 ] && [ \"$ew\" -gt 0 ] || { echo \"no writable cpufreq governor/EPP nodes\" >&2; exit 1; }";
const CPU_TURBO_PKEXEC_SCRIPT: &str = "printf \"%s\" \"$1\" > \"$2\"";
// Back up `/etc/scx_loader/config.toml` and remember prior unit enablement for `scx_loader.service`.
const SCX_LOADER_SWITCH_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f /etc/scx_loader/config.toml ]; then orig=$(mktemp); cp -p /etc/scx_loader/config.toml \"$orig\"; fi; \
was_en=0; if systemctl is-enabled --quiet scx_loader.service 2>/dev/null; then was_en=1; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" /etc/scx_loader/config.toml; \
if ! systemctl enable --now scx_loader.service || ! systemctl restart scx_loader.service; then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" /etc/scx_loader/config.toml; else rm -f /etc/scx_loader/config.toml; fi; \
  if [ \"$was_en\" -eq 0 ]; then systemctl disable --now scx_loader.service 2>/dev/null || true; fi; \
  exit 1; \
fi";
// Back up `/etc/default/scx` and remember prior unit enablement so failures roll back cleanly.
const SCX_SWITCH_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f /etc/default/scx ]; then orig=$(mktemp); cp -p /etc/default/scx \"$orig\"; fi; \
was_en=0; if systemctl is-enabled --quiet \"$2\" 2>/dev/null; then was_en=1; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" /etc/default/scx; \
if ! (systemctl enable \"$2\" && systemctl restart \"$2\"); then \
  if [ \"$was_en\" -eq 0 ]; then systemctl disable \"$2\" >/dev/null 2>&1 || true; fi; \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" /etc/default/scx; else rm -f /etc/default/scx; fi; \
  exit 1; \
fi";
// Stage GRUB output to `grub.cfg.niridesk-new`, validate non-empty, and roll back `/etc/default/grub` on failure.
const GRUB_DEFAULT_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f /etc/default/grub ]; then orig=$(mktemp); cp -p /etc/default/grub \"$orig\"; fi; \
newcfg=\"/boot/grub/grub.cfg.niridesk-new\"; \
cleanup() { rm -f \"$orig\" \"$newcfg\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" /etc/default/grub; \
if ! (grub-mkconfig -o \"$newcfg\" && [ -s \"$newcfg\" ] && mv -f \"$newcfg\" /boot/grub/grub.cfg); then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" /etc/default/grub; fi; \
  exit 1; \
fi";

// ---------------------------------------------------------------------------
// Shared bounded subprocess & sysfs helpers
// ---------------------------------------------------------------------------

pub(crate) fn read_trimmed_file(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(crate) fn read_u64_file(path: &Path) -> Option<u64> {
    read_trimmed_file(path)?.parse::<u64>().ok()
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

pub(crate) fn run_command_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<Output, SystemOpsError> {
    let mut cmd = Command::new(program);
    cmd.args(args).env("LC_ALL", "C");
    crate::polkit::run_command_output_bounded_sync(
        cmd,
        timeout,
        crate::polkit::DEFAULT_MAX_OUTPUT_BYTES,
        program,
    )
    .map_err(|err| SystemOpsError::CommandFailed(err.to_string()))
}

pub(crate) fn run_pkexec_sync(args: &[String]) -> Result<String, SystemOpsError> {
    let out = crate::polkit::run_pkexec_strict_sync(
        args,
        Duration::from_secs(90),
        "privileged kernel/system operation",
    )
    .map_err(|err| match err {
        crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged kernel/system operations".into(),
        ),
        crate::polkit::PkexecError::Dismissed => {
            SystemOpsError::PermissionDenied("Polkit authentication cancelled".into())
        }
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
            SystemOpsError::PermissionDenied(msg)
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub(crate) fn backup_etc_file_if_readable(
    target: &Path,
    spec_id: &str,
) -> Result<(), SystemOpsError> {
    if target.is_file()
        && let Ok(bytes) = fs::read(target)
    {
        let backups_root = state_root_dir().join("config-backups");
        let _ = create_config_backup_bytes(&backups_root, spec_id, &bytes)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. Live `sched_ext` (`scx`) Kernel Scheduler Switcher
// ---------------------------------------------------------------------------

/// Supported Linux scheduler options spanning the built-in kernel EEVDF scheduler and
/// `scx-scheds` BPF (`sched_ext`) schedulers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScxSchedulerChoice {
    DefaultEevdf,
    ScxLavd,
    ScxBpfland,
    ScxRusty,
    ScxFlash,
}

impl ScxSchedulerChoice {
    pub const ALL: [Self; 5] = [
        Self::DefaultEevdf,
        Self::ScxLavd,
        Self::ScxBpfland,
        Self::ScxRusty,
        Self::ScxFlash,
    ];

    /// Return the corresponding userspace BPF scheduler binary name, or `None` for built-in EEVDF.
    pub const fn binary_name(self) -> Option<&'static str> {
        match self {
            Self::DefaultEevdf => None,
            Self::ScxLavd => Some("scx_lavd"),
            Self::ScxBpfland => Some("scx_bpfland"),
            Self::ScxRusty => Some("scx_rusty"),
            Self::ScxFlash => Some("scx_flash"),
        }
    }

    /// Return the canonical machine-stable identifier slug.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::DefaultEevdf => "default_eevdf",
            Self::ScxLavd => "scx_lavd",
            Self::ScxBpfland => "scx_bpfland",
            Self::ScxRusty => "scx_rusty",
            Self::ScxFlash => "scx_flash",
        }
    }

    /// Parse a slug or binary alias into [`ScxSchedulerChoice`].
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "default_eevdf" | "eevdf" | "default" => Some(Self::DefaultEevdf),
            "scx_lavd" | "lavd" => Some(Self::ScxLavd),
            "scx_bpfland" | "bpfland" => Some(Self::ScxBpfland),
            "scx_rusty" | "rusty" => Some(Self::ScxRusty),
            "scx_flash" | "flash" => Some(Self::ScxFlash),
            _ => None,
        }
    }

    /// Pure single-language human label (`is_zh = true` passes strict `zh_CN` i18n copy audits).
    pub const fn label(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::DefaultEevdf => "Linux 默认内核调度",
                Self::ScxLavd => "scx_lavd · 游戏与延迟优先",
                Self::ScxBpfland => "scx_bpfland · 桌面交互响应",
                Self::ScxRusty => "scx_rusty · 多核吞吐均衡",
                Self::ScxFlash => "scx · 极速实时调度",
            }
        } else {
            match self {
                Self::DefaultEevdf => "Default Kernel (EEVDF)",
                Self::ScxLavd => "scx_lavd (Gaming & Latency)",
                Self::ScxBpfland => "scx_bpfland (Interactive Desktop)",
                Self::ScxRusty => "scx_rusty (Multi-Core Throughput)",
                Self::ScxFlash => "scx_flash (Ultra-Low Latency)",
            }
        }
    }

    /// Pure single-language concise description explaining scheduler behavior.
    pub const fn desc(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::DefaultEevdf => "系统原生调度策略，全场景稳定且无需额外后台服务。",
                Self::ScxLavd => "基于虚拟截止时间的智能调度器，优先保障游戏帧率与低延迟响应。",
                Self::ScxBpfland => "轻量交互式 sched_ext 调度器，优先调度桌面交互与低延迟唤醒任务。",
                Self::ScxRusty => "面向多核并行编译与高吞吐负载的域感知 sched_ext 调度器。",
                Self::ScxFlash => "面向高实时音频与竞速低抖动场景优化的 sched_ext 调度器。",
            }
        } else {
            match self {
                Self::DefaultEevdf => {
                    "Built-in Linux kernel EEVDF scheduler; reliable across all workloads without a daemon."
                }
                Self::ScxLavd => {
                    "Latency-criticality aware virtual deadline scheduler tuned for gaming frame pacing."
                }
                Self::ScxBpfland => {
                    "vruntime-based sched_ext scheduler prioritizing interactive desktop responsiveness."
                }
                Self::ScxRusty => {
                    "Multi-domain load-balancing sched_ext scheduler tuned for parallel build throughput."
                }
                Self::ScxFlash => {
                    "Ultra-low scheduling jitter sched_ext scheduler suited for real-time audio and gaming."
                }
            }
        }
    }
}

/// Live `sched_ext` kernel runtime state and installed scheduler availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScxRuntimeStatus {
    pub kernel_supported: bool,
    pub state: String,
    pub active_ops: Option<String>,
    pub active_choice: ScxSchedulerChoice,
    pub installed_schedulers: Vec<ScxSchedulerChoice>,
    pub scx_service_enabled: bool,
}

/// Parse `/sys/kernel/sched_ext/root/ops` (e.g. `lavd_1.1.5_x86_64_unknown_linux_gnu`) into
/// the active [`ScxSchedulerChoice`].
pub fn parse_scx_active_choice(ops: &str) -> ScxSchedulerChoice {
    let lower = ops.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return ScxSchedulerChoice::DefaultEevdf;
    }
    // Upstream `scx` BPF ops names carry version/arch suffixes like `lavd_1.1.5_x86_64...`.
    if lower.starts_with("lavd") || lower.contains("scx_lavd") {
        ScxSchedulerChoice::ScxLavd
    } else if lower.starts_with("bpfland") || lower.contains("scx_bpfland") {
        ScxSchedulerChoice::ScxBpfland
    } else if lower.starts_with("rusty") || lower.contains("scx_rusty") {
        ScxSchedulerChoice::ScxRusty
    } else if lower.starts_with("flash") || lower.contains("scx_flash") {
        ScxSchedulerChoice::ScxFlash
    } else {
        ScxSchedulerChoice::DefaultEevdf
    }
}

fn scheduler_binary_exists_in(bin_dirs: &[&Path], bin_name: &str) -> bool {
    bin_dirs
        .iter()
        .any(|dir| is_executable_file(&dir.join(bin_name)))
}

/// Testable read-only `sched_ext` runtime probe against explicit sysfs and binary directories.
pub fn probe_scx_runtime_in(
    scx_root: &Path,
    bin_dirs: &[&Path],
    scx_service_enabled: bool,
) -> ScxRuntimeStatus {
    let kernel_supported = scx_root.exists();
    let state = read_trimmed_file(&scx_root.join("state"))
        .unwrap_or_else(|| "unavailable".to_string());
    let active_ops = read_trimmed_file(&scx_root.join("root/ops"));
    let active_choice = if state == "enabled" {
        active_ops
            .as_deref()
            .map(parse_scx_active_choice)
            .unwrap_or(ScxSchedulerChoice::DefaultEevdf)
    } else {
        ScxSchedulerChoice::DefaultEevdf
    };

    let mut installed_schedulers = vec![ScxSchedulerChoice::DefaultEevdf];
    for choice in ScxSchedulerChoice::ALL {
        if let Some(bin) = choice.binary_name()
            && scheduler_binary_exists_in(bin_dirs, bin)
        {
            installed_schedulers.push(choice);
        }
    }

    ScxRuntimeStatus {
        kernel_supported,
        state,
        active_ops,
        active_choice,
        installed_schedulers,
        scx_service_enabled,
    }
}

fn resolve_scx_service_unit() -> &'static str {
    let scx_exists = Path::new("/usr/lib/systemd/system/scx.service").is_file()
        || Path::new("/etc/systemd/system/scx.service").is_file();
    if scx_exists {
        return "scx.service";
    }
    let loader_exists = Path::new("/usr/lib/systemd/system/scx_loader.service").is_file()
        || Path::new("/etc/systemd/system/scx_loader.service").is_file();
    if loader_exists {
        "scx_loader.service"
    } else {
        "scx.service"
    }
}

fn check_system_unit_enabled(unit: &str) -> bool {
    if !ensure_command_available("systemctl") {
        return false;
    }
    run_command_timeout("systemctl", &["is-enabled", "--quiet", unit], Duration::from_secs(2))
        .is_ok_and(|out| out.status.success())
}

/// Probe live kernel `sched_ext` support, active scheduler, installed `scx_*` binaries, and
/// `scx.service` enablement without privilege escalation.
pub fn probe_scx_runtime() -> ScxRuntimeStatus {
    let mut owned_dirs: Vec<PathBuf> = vec![PathBuf::from("/usr/bin")];
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            if !owned_dirs.contains(&dir) {
                owned_dirs.push(dir);
            }
        }
    }
    let dir_refs: Vec<&Path> = owned_dirs.iter().map(PathBuf::as_path).collect();
    let scx_enabled = check_system_unit_enabled("scx.service")
        || check_system_unit_enabled("scx_loader.service");
    probe_scx_runtime_in(Path::new(SCX_ROOT_DIR), &dir_refs, scx_enabled)
}

fn is_commented_env_key(raw_line: &str, key: &str) -> bool {
    let trimmed = raw_line.trim_start();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return false;
    };
    let rest = after_hash.trim_start();
    rest.strip_prefix(key)
        .is_some_and(|tail| tail.trim_start().starts_with('='))
}

fn is_active_env_key(raw_line: &str, key: &str) -> bool {
    let uncommented = raw_line.split('#').next().unwrap_or("").trim();
    uncommented
        .split_once('=')
        .is_some_and(|(lhs, _)| lhs.trim() == key)
}

/// Losslessly update `SCX_SCHEDULER=...` in `/etc/default/scx`, preserving user comments,
/// `SCX_FLAGS=...`, and custom lines.
pub fn render_etc_default_scx(existing: &str, choice: ScxSchedulerChoice) -> String {
    let had_trailing_newline = existing.ends_with('\n');
    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();

    let mut active_indices = Vec::new();
    let mut commented_idx = None;

    for (idx, line) in lines.iter().enumerate() {
        if is_active_env_key(line, "SCX_SCHEDULER") {
            active_indices.push(idx);
        } else if commented_idx.is_none() && is_commented_env_key(line, "SCX_SCHEDULER") {
            commented_idx = Some(idx);
        }
    }

    match choice.binary_name() {
        Some(bin) => {
            let new_line = format!("SCX_SCHEDULER={bin}");
            if let Some(&first_active) = active_indices.first() {
                lines[first_active] = new_line;
                for &dup_idx in active_indices.iter().skip(1) {
                    lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
                }
            } else if let Some(c_idx) = commented_idx {
                lines[c_idx] = new_line;
            } else {
                if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push(new_line);
            }
        }
        None => {
            // Comment out active `SCX_SCHEDULER=` entries when reverting to built-in EEVDF.
            for idx in active_indices {
                lines[idx] = format!("# {}", lines[idx].trim_start());
            }
        }
    }

    let mut out = lines.join("\n");
    if (had_trailing_newline || !out.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Render `/etc/scx_loader/config.toml` setting `default_sched = "<bin>"` while preserving other keys.
pub fn render_scx_loader_toml(existing: &str, choice: ScxSchedulerChoice) -> String {
    let Some(bin) = choice.binary_name() else {
        return existing.to_string();
    };
    let mut lines: Vec<String> = existing.lines().map(ToOwned::to_owned).collect();
    let mut replaced = false;
    for line in &mut lines {
        let trimmed = line.trim();
        if !trimmed.starts_with('#')
            && let Some((k, _)) = trimmed.split_once('=')
            && k.trim() == "default_sched"
        {
            *line = format!("default_sched = \"{bin}\"");
            replaced = true;
            break;
        }
    }
    if !replaced {
        lines.insert(0, format!("default_sched = \"{bin}\""));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Build validated `pkexec` argv for switching the live `sched_ext` scheduler or reverting to EEVDF.
pub fn build_scx_switch_polkit_args(
    staged_scx_path: Option<&Path>,
    choice: ScxSchedulerChoice,
    service_unit: &str,
) -> Result<Vec<String>, SystemOpsError> {
    if !matches!(service_unit, "scx.service" | "scx_loader.service") {
        return Err(SystemOpsError::Validation(format!(
            "unsupported scx service unit '{service_unit}'"
        )));
    }
    if choice == ScxSchedulerChoice::DefaultEevdf {
        return Ok(vec![
            "systemctl".to_string(),
            "disable".to_string(),
            "--now".to_string(),
            service_unit.to_string(),
        ]);
    }

    let staged = staged_scx_path.ok_or_else(|| {
        SystemOpsError::Validation("staged scx configuration file path is required".into())
    })?;
    validate_staged_polkit_file(staged)?;
    if service_unit == "scx_loader.service" {
        return Ok(vec![
            "/usr/bin/sh".to_string(),
            "-euc".to_string(),
            SCX_LOADER_SWITCH_PKEXEC_SCRIPT.to_string(),
            "niridesk-scx-loader-switch".to_string(),
            staged.to_string_lossy().into_owned(),
        ]);
    }
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        SCX_SWITCH_PKEXEC_SCRIPT.to_string(),
        "niridesk-scx-switch".to_string(),
        staged.to_string_lossy().into_owned(),
        service_unit.to_string(),
    ])
}

/// Poll `/sys/kernel/sched_ext/{state,root/ops}` until `choice` is attached (or detached for
/// `DefaultEevdf`) because `scx.service` uses `Type=simple` and `systemctl restart` returns
/// immediately while BPF schedulers like `scx_lavd` take ~1–2s to verify and attach.
pub fn wait_for_scx_transition_in(
    scx_root: &Path,
    choice: ScxSchedulerChoice,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let state = read_trimmed_file(&scx_root.join("state")).unwrap_or_default();
        let active_ops = read_trimmed_file(&scx_root.join("root/ops"));
        let reached = match choice {
            ScxSchedulerChoice::DefaultEevdf => state != "enabled",
            target => {
                state == "enabled"
                    && active_ops
                        .as_deref()
                        .map(parse_scx_active_choice)
                        == Some(target)
            }
        };
        if reached {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Switch the live Linux scheduler between built-in EEVDF and `scx_*` BPF schedulers via Polkit.
pub fn switch_scx_scheduler_via_polkit(choice: ScxSchedulerChoice) -> Result<(), SystemOpsError> {
    if !ensure_command_available("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is unavailable".into(),
        ));
    }
    let service_unit = resolve_scx_service_unit();

    if let Some(bin) = choice.binary_name() {
        if !Path::new(SCX_ROOT_DIR).exists() {
            return Err(SystemOpsError::CommandFailed(
                "kernel does not expose /sys/kernel/sched_ext".into(),
            ));
        }
        let bin_path = Path::new("/usr/bin").join(bin);
        if !is_executable_file(&bin_path) {
            return Err(SystemOpsError::CommandFailed(format!(
                "scheduler binary {} is not installed (install scx-scheds)",
                bin_path.display()
            )));
        }
        if !ensure_command_available("install") {
            return Err(SystemOpsError::CommandFailed(
                "install binary is unavailable".into(),
            ));
        }

        let (staged, args) = if service_unit == "scx_loader.service" {
            let loader_path = Path::new(ETC_SCX_LOADER_CONFIG_PATH);
            let existing = fs::read_to_string(loader_path).unwrap_or_else(|_| {
                "# Configuration for scx_loader.service\ndefault_mode = \"Auto\"\n".to_string()
            });
            let rendered = render_scx_loader_toml(&existing, choice);
            backup_etc_file_if_readable(loader_path, "etc.scx_loader")?;
            let staged = write_staged_polkit_file(rendered.as_bytes())?;
            let args = build_scx_switch_polkit_args(Some(&staged.file_path), choice, service_unit)?;
            (staged, args)
        } else {
            let scx_conf_path = Path::new(ETC_DEFAULT_SCX_PATH);
            let existing = fs::read_to_string(scx_conf_path).unwrap_or_else(|_| {
                "# Configuration for scx.service\n".to_string()
            });
            let rendered = render_etc_default_scx(&existing, choice);
            backup_etc_file_if_readable(scx_conf_path, "etc.scx")?;
            let staged = write_staged_polkit_file(rendered.as_bytes())?;
            let args = build_scx_switch_polkit_args(Some(&staged.file_path), choice, service_unit)?;
            (staged, args)
        };
        let _ = run_pkexec_sync(&args)?;
        drop(staged);

        if !wait_for_scx_transition_in(Path::new(SCX_ROOT_DIR), choice, Duration::from_secs(6)) {
            let active = run_command_timeout(
                "systemctl",
                &["is-active", service_unit],
                Duration::from_secs(2),
            )
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "unknown".to_string());
            return Err(SystemOpsError::CommandFailed(format!(
                "{bin} did not attach to /sys/kernel/sched_ext within 6s ({service_unit} status: {active})"
            )));
        }
    } else {
        let args = build_scx_switch_polkit_args(None, choice, service_unit)?;
        let _ = run_pkexec_sync(&args)?;
        let _ = wait_for_scx_transition_in(Path::new(SCX_ROOT_DIR), choice, Duration::from_secs(4));
    }

    Ok(())
}

// ---------------------------------------------------------------------------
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
        if !clean.is_empty() && !out.iter().any(|existing| existing == clean) {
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

    let scaling_driver = primary.and_then(|p| read_trimmed_file(&p.join("scaling_driver")));
    let governor = primary
        .and_then(|p| read_trimmed_file(&p.join("scaling_governor")))
        .unwrap_or_else(|| "unknown".to_string());
    let available_governors = primary
        .and_then(|p| read_trimmed_file(&p.join("scaling_available_governors")))
        .map(|s| parse_whitespace_unique_tokens(&s))
        .unwrap_or_default();

    let epp = primary.and_then(|p| read_trimmed_file(&p.join("energy_performance_preference")));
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

    let min_mhz = min_khz.map_or(0, |khz| (khz / 1000) as u32);
    let max_mhz = max_khz.map_or(0, |khz| (khz / 1000) as u32);
    let cur_avg_mhz = cur_sum_khz
        .checked_div(cur_count)
        .map_or(0, |khz| (khz / 1000) as u32);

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
            "invalid {kind_label} token '{clean}' (must match [a-z0-9_])"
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
// ---------------------------------------------------------------------------

/// Deep PCIe link, VRAM, Resizable BAR (ReBAR), Vulkan ICD, and VA-API driver capability snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuHardwareDepthInfo {
    pub pci_bdf: String,
    pub model_name: String,
    pub driver: String,
    pub pcie_current_speed: Option<String>,
    pub pcie_current_width: Option<u8>,
    pub pcie_max_speed: Option<String>,
    pub pcie_max_width: Option<u8>,
    pub vram_total_bytes: Option<u64>,
    pub rebar_likely_active: bool,
    pub vulkan_icds: Vec<String>,
    pub vaapi_drivers: Vec<String>,
}

fn parse_pci_link_speed(raw: Option<String>) -> Option<String> {
    let val = raw?;
    if val.eq_ignore_ascii_case("unknown") || val.is_empty() {
        None
    } else {
        Some(val)
    }
}

fn parse_pci_link_width(raw: Option<String>) -> Option<u8> {
    let width = raw?.parse::<u8>().ok()?;
    // Integrated root-complex GPUs report width `0` or `255` (`0xff`) when not behind a PCIe link.
    if width == 0 || width == u8::MAX {
        None
    } else {
        Some(width)
    }
}

/// Detect whether PCIe Resizable BAR (ReBAR) is likely active by checking PCI memory BAR spans
/// in `/sys/bus/pci/devices/<bdf>/resource` for any memory aperture exceeding 256 MiB.
pub fn parse_pci_resource_rebar(raw: &str) -> bool {
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let (Some(start_s), Some(end_s), Some(flags_s)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(start) = u64::from_str_radix(start_s.trim_start_matches("0x"), 16) else {
            continue;
        };
        let Ok(end) = u64::from_str_radix(end_s.trim_start_matches("0x"), 16) else {
            continue;
        };
        let Ok(flags) = u64::from_str_radix(flags_s.trim_start_matches("0x"), 16) else {
            continue;
        };
        if (flags & IORESOURCE_MEM) == 0 || end <= start {
            continue;
        }
        let size = end.saturating_sub(start).saturating_add(1);
        if size > REBAR_BAR_THRESHOLD_BYTES {
            return true;
        }
    }
    false
}

/// Scan a Vulkan ICD manifest directory (e.g. `/usr/share/vulkan/icd.d`) for installed ICDs.
pub fn scan_vulkan_icds_in(icd_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(icd_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json") && p.is_file())
        .collect();
    paths.sort();

    let mut out = BTreeSet::new();
    for path in paths {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(json) = serde_json::from_str::<Value>(&raw)
            && let Some(icd_obj) = json.get("ICD")
            && let Some(lib) = icd_obj.get("library_path").and_then(Value::as_str)
        {
            let lib_name = Path::new(lib)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(lib);
            let label = match icd_obj.get("api_version").and_then(Value::as_str) {
                Some(ver) if !ver.trim().is_empty() => format!("{lib_name} ({})", ver.trim()),
                _ => lib_name.to_string(),
            };
            out.insert(label);
            continue;
        }
        if let Some(stem) = path.file_name().and_then(|s| s.to_str()) {
            out.insert(stem.to_string());
        }
    }
    out.into_iter().collect()
}

/// Scan a DRI driver directory (e.g. `/usr/lib/dri`) for installed `*_drv_video.so` VA-API drivers.
pub fn scan_vaapi_drivers_in(dri_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dri_dir) else {
        return Vec::new();
    };
    let mut out = BTreeSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with("_drv_video.so") {
            out.insert(name);
        }
    }
    out.into_iter().collect()
}

fn filter_vulkan_icds_for_gpu(all_icds: &[String], vendor_id: &str) -> Vec<String> {
    let vendor_matches: Vec<String> = all_icds
        .iter()
        .filter(|icd| {
            let lower = icd.to_ascii_lowercase();
            match vendor_id {
                "8086" => lower.contains("intel") || lower.contains("hasvk") || lower.contains("anv"),
                "1002" => lower.contains("radeon") || lower.contains("amd") || lower.contains("radv"),
                "10de" => {
                    lower.contains("nvidia") || lower.contains("nouveau") || lower.contains("nvk")
                }
                _ => true,
            }
        })
        .cloned()
        .collect();

    if vendor_matches.is_empty() && !matches!(vendor_id, "8086" | "1002" | "10de") {
        all_icds.to_vec()
    } else {
        vendor_matches
    }
}

fn filter_vaapi_drivers_for_gpu(
    all_drivers: &[String],
    vendor_id: &str,
    driver: &str,
) -> Vec<String> {
    all_drivers
        .iter()
        .filter(|drv| {
            let lower = drv.to_ascii_lowercase();
            match vendor_id {
                "8086" => lower.starts_with("ihd_") || lower.starts_with("i965_"),
                "1002" => lower.starts_with("radeonsi_") || lower.starts_with("r600_"),
                "10de" => lower.starts_with("nvidia_") || lower.starts_with("nouveau_"),
                _ if driver.contains("virtio") => lower.starts_with("virtio_gpu_"),
                _ => true,
            }
        })
        .cloned()
        .collect()
}

/// Testable deep GPU & PCIe hardware inspector against explicit sysfs/Vulkan/VA-API directories.
pub fn probe_gpu_hardware_depth_from(
    gpus: &[GpuDeviceInfo],
    pci_root: &Path,
    vulkan_icd_dir: &Path,
    dri_dir: &Path,
    allow_xe_ioctl: bool,
) -> Vec<GpuHardwareDepthInfo> {
    let all_vulkan = scan_vulkan_icds_in(vulkan_icd_dir);
    let all_vaapi = scan_vaapi_drivers_in(dri_dir);

    gpus.iter()
        .map(|gpu| {
            let candidate_pci = pci_root.join(&gpu.pci_bdf);
            let dev_dir = if candidate_pci.exists() {
                candidate_pci
            } else {
                gpu.sysfs_device_path.clone()
            };

            let pcie_current_speed =
                parse_pci_link_speed(read_trimmed_file(&dev_dir.join("current_link_speed")));
            let pcie_current_width =
                parse_pci_link_width(read_trimmed_file(&dev_dir.join("current_link_width")));
            let pcie_max_speed =
                parse_pci_link_speed(read_trimmed_file(&dev_dir.join("max_link_speed")));
            let pcie_max_width =
                parse_pci_link_width(read_trimmed_file(&dev_dir.join("max_link_width")));

            let rebar_likely_active = fs::read_to_string(dev_dir.join("resource"))
                .map(|raw| parse_pci_resource_rebar(&raw))
                .unwrap_or_else(|_| {
                    fs::metadata(dev_dir.join("resource2"))
                        .or_else(|_| fs::metadata(dev_dir.join("resource0")))
                        .is_ok_and(|m| m.len() > REBAR_BAR_THRESHOLD_BYTES)
                });

            let runtime_suspended = is_device_runtime_suspended(&gpu.sysfs_device_path);
            let vram_total_bytes = match gpu.driver.as_str() {
                "amdgpu" => read_u64_file(&dev_dir.join("mem_info_vram_total")).filter(|&b| b > 0),
                "xe" if allow_xe_ioctl && !runtime_suspended => gpu
                    .render_node
                    .as_deref()
                    .and_then(|node| query_xe_vram_ioctl(node).ok())
                    .map(|(tot, _, _)| tot)
                    .filter(|&b| b > 0),
                _ => read_u64_file(&dev_dir.join("mem_info_vram_total")).filter(|&b| b > 0),
            };

            GpuHardwareDepthInfo {
                pci_bdf: gpu.pci_bdf.clone(),
                model_name: gpu.model_name.clone(),
                driver: gpu.driver.clone(),
                pcie_current_speed,
                pcie_current_width,
                pcie_max_speed,
                pcie_max_width,
                vram_total_bytes,
                rebar_likely_active,
                vulkan_icds: filter_vulkan_icds_for_gpu(&all_vulkan, &gpu.vendor_id),
                vaapi_drivers: filter_vaapi_drivers_for_gpu(
                    &all_vaapi,
                    &gpu.vendor_id,
                    &gpu.driver,
                ),
            }
        })
        .collect()
}

/// Probe deep PCIe link, VRAM, ReBAR, Vulkan ICD, and VA-API driver capabilities across all GPUs.
pub fn probe_gpu_hardware_depth() -> Vec<GpuHardwareDepthInfo> {
    let gpus = discover_gpus();
    probe_gpu_hardware_depth_from(
        &gpus,
        Path::new(PCI_SYSFS_ROOT),
        Path::new(VULKAN_ICD_DIR),
        Path::new(DRI_LIB_DIR),
        true,
    )
}

// ---------------------------------------------------------------------------
// 4. Bootloader, Installed Kernels & Snapper Creation
// ---------------------------------------------------------------------------

/// Detected Linux bootloader type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootloaderKind {
    Grub,
    SystemdBoot,
    Unknown,
}

/// Discovered installed Arch kernel or systemd-boot entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledKernelEntry {
    pub id: String,
    pub display_name: String,
    pub vmlinuz_path: PathBuf,
    pub is_running: bool,
    pub is_default: bool,
}

/// Bootloader, kernel inventory, and Snapper Btrfs configuration status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootKernelStatus {
    pub bootloader: BootloaderKind,
    pub running_kernel: String,
    pub cmdline: String,
    pub installed_kernels: Vec<InstalledKernelEntry>,
    pub grub_default_entry: Option<String>,
    pub snapper_available: bool,
    pub snapper_configs: Vec<String>,
}

fn unquote_shell_var(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    trimmed.to_string()
}

fn parse_grub_var(grub_conf: &str, target_key: &str) -> Option<String> {
    for line in grub_conf.lines() {
        let uncommented = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = uncommented.split_once('=')
            && k.trim() == target_key
        {
            return Some(unquote_shell_var(v));
        }
    }
    None
}

fn parse_efi_loader_info(efivar_path: &Path) -> Option<String> {
    let bytes = fs::read(efivar_path).ok()?;
    // Linux efivarfs prefixes variable contents with a 4-byte attribute header.
    if bytes.len() <= 4 {
        return None;
    }
    let payload = &bytes[4..];
    let (chunks, _) = payload.as_chunks::<2>();
    let u16_words: Vec<u16> = chunks
        .iter()
        .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
        .take_while(|&w| w != 0)
        .collect();
    let decoded = String::from_utf16(&u16_words).ok()?;
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn kernel_matches_running(running_kernel: &str, pkgbase: &str, kver: Option<&str>) -> bool {
    if let Some(v) = kver
        && !v.is_empty()
        && v == running_kernel
    {
        return true;
    }
    if running_kernel.is_empty() {
        return false;
    }
    if let Some(flavor) = pkgbase.strip_prefix("linux-") {
        running_kernel.contains(&format!("-{flavor}"))
    } else if pkgbase == "linux" {
        running_kernel.contains("-arch")
            && !running_kernel.contains("-lts")
            && !running_kernel.contains("-zen")
            && !running_kernel.contains("-hardened")
    } else {
        false
    }
}

fn parse_systemd_boot_default(loader_conf_raw: &str) -> Option<String> {
    for line in loader_conf_raw.lines() {
        let uncommented = line.split('#').next().unwrap_or("").trim();
        let mut parts = uncommented.split_whitespace();
        if parts.next() == Some("default")
            && let Some(pattern) = parts.next()
        {
            return Some(pattern.to_string());
        }
    }
    None
}

fn systemd_boot_entry_matches_default(entry_id: &str, default_pattern: Option<&str>) -> bool {
    let Some(pat) = default_pattern else {
        return false;
    };
    if let Some(prefix) = pat.strip_suffix('*') {
        entry_id.starts_with(prefix)
    } else {
        entry_id == pat
    }
}

fn scan_systemd_boot_entries(
    boot_dir: &Path,
    running_kernel: &str,
) -> Vec<InstalledKernelEntry> {
    let default_pat = fs::read_to_string(boot_dir.join("loader/loader.conf"))
        .ok()
        .and_then(|s| parse_systemd_boot_default(&s));
    let entries_dir = boot_dir.join("loader/entries");
    let Ok(entries) = fs::read_dir(&entries_dir) else {
        return Vec::new();
    };

    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("conf") && p.is_file())
        .collect();
    files.sort();

    let mut out = Vec::new();
    for path in files {
        let Some(id) = path.file_name().and_then(|n| n.to_str()).map(ToString::to_string) else {
            continue;
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let mut title = None;
        let mut linux_rel = None;
        let mut version = None;

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((key, val)) = trimmed.split_once(char::is_whitespace) {
                let val = val.trim();
                match key {
                    "title" if !val.is_empty() => title = Some(val.to_string()),
                    "linux" if !val.is_empty() => linux_rel = Some(val.to_string()),
                    "version" if !val.is_empty() => version = Some(val.to_string()),
                    _ => {}
                }
            }
        }

        let rel_path = linux_rel.unwrap_or_else(|| "/vmlinuz-linux".to_string());
        let vmlinuz_path = boot_dir.join(rel_path.trim_start_matches('/'));
        let pkgbase = vmlinuz_path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("vmlinuz-"))
            .unwrap_or("linux");
        let display_name = match (title, version.as_deref()) {
            (Some(t), Some(v)) => format!("{t} ({v})"),
            (Some(t), None) => t,
            (None, Some(v)) => format!("{pkgbase} ({v})"),
            (None, None) => id.clone(),
        };
        let is_running = (!running_kernel.is_empty()
            && (display_name.contains(running_kernel) || id.contains(running_kernel)))
            || kernel_matches_running(running_kernel, pkgbase, version.as_deref());
        let is_default = systemd_boot_entry_matches_default(&id, default_pat.as_deref());

        out.push(InstalledKernelEntry {
            id,
            display_name,
            vmlinuz_path,
            is_running,
            is_default,
        });
    }
    out
}

fn scan_arch_vmlinuz_kernels(
    boot_dir: &Path,
    modules_dir: &Path,
    running_kernel: &str,
    grub_default_entry: Option<&str>,
) -> Vec<InstalledKernelEntry> {
    // Map `pkgbase` -> `(id, kver)` across `/boot/vmlinuz-*` (when `/boot` is readable) and
    // world-readable `/usr/lib/modules/<kver>/pkgbase` (so `0700` ESP mounts still enumerate cleanly).
    let mut by_pkg: BTreeMap<String, (Option<String>, PathBuf)> = BTreeMap::new();

    if let Ok(entries) = fs::read_dir(boot_dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if let Some(pkg) = fname.strip_prefix("vmlinuz-")
                && !pkg.is_empty()
                && entry.path().is_file()
            {
                by_pkg
                    .entry(pkg.to_string())
                    .or_insert_with(|| (None, entry.path()));
            }
        }
    }

    if let Ok(entries) = fs::read_dir(modules_dir) {
        for entry in entries.flatten() {
            let mod_path = entry.path();
            if !mod_path.is_dir() {
                continue;
            }
            let Some(kver) = entry.file_name().to_str().map(ToString::to_string) else {
                continue;
            };
            let pkg = read_trimmed_file(&mod_path.join("pkgbase")).unwrap_or_else(|| {
                if kver.contains("-lts") {
                    "linux-lts".to_string()
                } else if kver.contains("-zen") {
                    "linux-zen".to_string()
                } else if kver.contains("-hardened") {
                    "linux-hardened".to_string()
                } else {
                    "linux".to_string()
                }
            });
            let vmlinuz_path = boot_dir.join(format!("vmlinuz-{pkg}"));
            by_pkg
                .entry(pkg)
                .and_modify(|(existing_ver, _)| {
                    if existing_ver.as_deref() != Some(running_kernel) {
                        *existing_ver = Some(kver.clone());
                    }
                })
                .or_insert((Some(kver), vmlinuz_path));
        }
    }

    let mut entries_out: Vec<InstalledKernelEntry> = by_pkg
        .into_iter()
        .map(|(pkgbase, (kver, vmlinuz_path))| {
            let id = format!("vmlinuz-{pkgbase}");
            let display_name = match kver.as_deref() {
                Some(v) => format!("{pkgbase} ({v})"),
                None => pkgbase.clone(),
            };
            let is_running = kernel_matches_running(running_kernel, &pkgbase, kver.as_deref());
            let is_default = grub_default_entry.is_some_and(|def| {
                def == id
                    || def == pkgbase
                    || def.ends_with(&format!(" {pkgbase}"))
                    || def.contains(&format!("with Linux {pkgbase}"))
            });
            InstalledKernelEntry {
                id,
                display_name,
                vmlinuz_path,
                is_running,
                is_default,
            }
        })
        .collect();

    // Sort standard `linux` first (matches `10_linux` GRUB ordering), then alphabetically.
    entries_out.sort_by(|a, b| {
        (a.id != "vmlinuz-linux")
            .cmp(&(b.id != "vmlinuz-linux"))
            .then_with(|| a.id.cmp(&b.id))
    });

    if !entries_out.iter().any(|k| k.is_default)
        && grub_default_entry.is_some_and(|d| d == "0")
        && let Some(first) = entries_out.first_mut()
    {
        first.is_default = true;
    }

    entries_out
}

fn scan_snapper_configs_dir(configs_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(configs_dir) else {
        return Vec::new();
    };
    let mut configs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.is_empty() && !name.starts_with('.') && is_valid_snapper_config_name(&name) {
            configs.push(name);
        }
    }
    configs.sort_by(|a, b| (a != "root").cmp(&(b != "root")).then_with(|| a.cmp(b)));
    configs
}

fn probe_live_snapper_configs(configs_dir: &Path) -> (bool, Vec<String>) {
    let snapper_bin = ensure_command_available("snapper");
    let mut configs = Vec::new();
    if snapper_bin
        && let Ok(out) = run_command_timeout(
            "snapper",
            &["--jsonout", "list-configs"],
            SUBPROCESS_PROBE_TIMEOUT,
        )
        && out.status.success()
        && let Ok(json) = serde_json::from_slice::<Value>(&out.stdout)
        && let Some(arr) = json.get("configs").and_then(Value::as_array)
    {
        for item in arr {
            if let Some(cfg) = item.get("config").and_then(Value::as_str)
                && is_valid_snapper_config_name(cfg)
                && !configs.iter().any(|c| c == cfg)
            {
                configs.push(cfg.to_string());
            }
        }
    }
    if configs.is_empty() {
        configs = scan_snapper_configs_dir(configs_dir);
    } else {
        configs.sort_by(|a, b| (a != "root").cmp(&(b != "root")).then_with(|| a.cmp(b)));
    }
    (snapper_bin, configs)
}

/// Explicit filesystem paths for isolated unit testing of [`probe_boot_and_kernels_in`].
#[derive(Debug, Clone, Copy)]
pub struct BootProbePaths<'a> {
    pub boot_dir: &'a Path,
    pub etc_default_grub: &'a Path,
    pub modules_dir: &'a Path,
    pub osrelease_path: &'a Path,
    pub cmdline_path: &'a Path,
    pub snapper_configs_dir: &'a Path,
    pub efi_loader_info_path: Option<&'a Path>,
}

/// Testable bootloader, kernel inventory, and Snapper probe against explicit filesystem roots.
pub fn probe_boot_and_kernels_in(
    paths: &BootProbePaths<'_>,
    snapper_bin_present: bool,
) -> BootKernelStatus {
    let running_kernel = read_trimmed_file(paths.osrelease_path).unwrap_or_default();
    let cmdline = read_trimmed_file(paths.cmdline_path).unwrap_or_default();
    let grub_raw = fs::read_to_string(paths.etc_default_grub).ok();
    let grub_default_entry = grub_raw
        .as_deref()
        .and_then(|raw| parse_grub_var(raw, "GRUB_DEFAULT"));

    let efi_loader = paths.efi_loader_info_path.and_then(parse_efi_loader_info);
    let has_systemd_boot_files = paths.boot_dir.join("loader/loader.conf").is_file()
        || paths.boot_dir.join("loader/entries").is_dir()
        || efi_loader
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("systemd-boot"));
    let has_grub_files = paths.boot_dir.join("grub/grub.cfg").is_file()
        || efi_loader
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("grub"))
        || paths.etc_default_grub.is_file();

    let bootloader = if has_systemd_boot_files {
        BootloaderKind::SystemdBoot
    } else if has_grub_files {
        BootloaderKind::Grub
    } else {
        BootloaderKind::Unknown
    };

    let installed_kernels = if bootloader == BootloaderKind::SystemdBoot {
        let entries = scan_systemd_boot_entries(paths.boot_dir, &running_kernel);
        if entries.is_empty() {
            scan_arch_vmlinuz_kernels(
                paths.boot_dir,
                paths.modules_dir,
                &running_kernel,
                grub_default_entry.as_deref(),
            )
        } else {
            entries
        }
    } else {
        scan_arch_vmlinuz_kernels(
            paths.boot_dir,
            paths.modules_dir,
            &running_kernel,
            grub_default_entry.as_deref(),
        )
    };

    let snapper_configs = scan_snapper_configs_dir(paths.snapper_configs_dir);
    let snapper_available = snapper_bin_present || !snapper_configs.is_empty();

    BootKernelStatus {
        bootloader,
        running_kernel,
        cmdline,
        installed_kernels,
        grub_default_entry,
        snapper_available,
        snapper_configs,
    }
}

/// Probe live bootloader (`GRUB` / `systemd-boot`), running & installed kernels, and Snapper
/// configs with graceful degradation when `/boot` is `0700` root-only or `/proc/cmdline` is restricted.
pub fn probe_boot_and_kernels() -> BootKernelStatus {
    let paths = BootProbePaths {
        boot_dir: Path::new(BOOT_DIR),
        etc_default_grub: Path::new(ETC_DEFAULT_GRUB_PATH),
        modules_dir: Path::new(MODULES_DIR),
        osrelease_path: Path::new(PROC_OSRELEASE_PATH),
        cmdline_path: Path::new(PROC_CMDLINE_PATH),
        snapper_configs_dir: Path::new(SNAPPER_CONFIGS_DIR),
        efi_loader_info_path: Some(Path::new(EFI_LOADER_INFO_PATH)),
    };
    let mut status = probe_boot_and_kernels_in(&paths, ensure_command_available("snapper"));

    let (snapper_bin, live_configs) = probe_live_snapper_configs(Path::new(SNAPPER_CONFIGS_DIR));
    status.snapper_available = snapper_bin;
    if !live_configs.is_empty() {
        status.snapper_configs = live_configs;
    }
    status
}

fn format_grub_value(value: &str) -> String {
    let clean: String = value
        .chars()
        .filter(|&c| !matches!(c, '\r' | '\n' | '\0'))
        .collect();
    if !clean.is_empty()
        && clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        clean
    } else {
        let escaped = clean.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    }
}

fn patch_grub_key_line(existing: &str, key: &str, rendered_value: &str) -> String {
    let had_trailing_newline = existing.ends_with('\n');
    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();
    let new_line = format!("{key}={rendered_value}");

    let mut active_indices = Vec::new();
    let mut commented_idx = None;
    for (idx, line) in lines.iter().enumerate() {
        if is_active_env_key(line, key) {
            active_indices.push(idx);
        } else if commented_idx.is_none() && is_commented_env_key(line, key) {
            commented_idx = Some(idx);
        }
    }

    if let Some(&first_active) = active_indices.first() {
        lines[first_active] = new_line;
        for &dup_idx in active_indices.iter().skip(1) {
            lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
        }
    } else if let Some(c_idx) = commented_idx {
        lines[c_idx] = new_line;
    } else {
        lines.push(new_line);
    }

    let mut out = lines.join("\n");
    if (had_trailing_newline || !out.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Losslessly update `GRUB_DEFAULT` in `/etc/default/grub` while preserving all comments and
/// kernel command-line parameters (`GRUB_CMDLINE_LINUX_DEFAULT`, etc.).
pub fn patch_grub_default_line(existing: &str, default_value: &str) -> String {
    let formatted = format_grub_value(default_value);
    patch_grub_key_line(existing, "GRUB_DEFAULT", &formatted)
}

fn validate_kernel_id(kernel_id: &str) -> Result<String, SystemOpsError> {
    let clean = kernel_id.trim();
    if clean.is_empty()
        || clean.len() > 128
        || clean.starts_with('-')
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid kernel entry identifier '{clean}'"
        )));
    }
    Ok(clean.to_string())
}

/// Set the default boot kernel entry via Polkit (`grub-mkconfig` for GRUB or `bootctl set-default`
/// for `systemd-boot`), creating a backup of `/etc/default/grub` before mutating GRUB config.
pub fn set_default_kernel_via_polkit(kernel_id: &str) -> Result<(), SystemOpsError> {
    let clean_id = validate_kernel_id(kernel_id)?;
    let boot = probe_boot_and_kernels();
    if !boot.installed_kernels.is_empty()
        && clean_id != "0"
        && !boot
            .installed_kernels
            .iter()
            .any(|k| k.id == clean_id || k.id == format!("vmlinuz-{clean_id}"))
    {
        return Err(SystemOpsError::Validation(format!(
            "kernel '{clean_id}' was not found among installed kernels"
        )));
    }

    match boot.bootloader {
        BootloaderKind::SystemdBoot => {
            if !ensure_command_available("bootctl") {
                return Err(SystemOpsError::CommandFailed(
                    "bootctl is unavailable to set systemd-boot default entry".into(),
                ));
            }
            if clean_id.starts_with("vmlinuz-") {
                return Err(SystemOpsError::Validation(format!(
                    "'{clean_id}' is a kernel filename, not a readable systemd-boot loader entry ID (run with readable /boot/loader/entries or use bootctl set-default <entry.conf>)"
                )));
            }
            let args = vec![
                "bootctl".to_string(),
                "set-default".to_string(),
                clean_id,
            ];
            let _ = run_pkexec_sync(&args)?;
            Ok(())
        }
        BootloaderKind::Grub => {
            if !ensure_command_available("grub-mkconfig") || !ensure_command_available("install") {
                return Err(SystemOpsError::CommandFailed(
                    "grub-mkconfig or install is unavailable".into(),
                ));
            }
            let grub_path = Path::new(ETC_DEFAULT_GRUB_PATH);
            let existing = fs::read_to_string(grub_path)?;
            let distributor = parse_grub_var(&existing, "GRUB_DISTRIBUTOR")
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| "Arch".to_string());
            let distro_label = if distributor.ends_with("Linux") {
                distributor
            } else {
                format!("{distributor} Linux")
            };
            let disable_submenu = parse_grub_var(&existing, "GRUB_DISABLE_SUBMENU")
                .is_some_and(|v| matches!(v.as_str(), "y" | "yes" | "true" | "1"));

            let target_value = if clean_id == "0" {
                "0".to_string()
            } else {
                let pkg = clean_id.strip_prefix("vmlinuz-").unwrap_or(&clean_id);
                if disable_submenu {
                    format!("{distro_label}, with Linux {pkg}")
                } else {
                    format!("Advanced options for {distro_label}>{distro_label}, with Linux {pkg}")
                }
            };

            let mut patched = patch_grub_default_line(&existing, &target_value);
            // Force `GRUB_SAVEDEFAULT=false` when overriding `GRUB_DEFAULT` so Btrfs `/boot`
            // installations never fail with GRUB `sparse file not allowed` trying to write grubenv.
            patched = patch_grub_key_line(&patched, "GRUB_SAVEDEFAULT", "false");
            validate_ini_or_conf_text(&patched)?;

            backup_etc_file_if_readable(grub_path, "etc.grub")?;
            let staged = write_staged_polkit_file(patched.as_bytes())?;
            validate_staged_polkit_file(&staged.file_path)?;

            let args = vec![
                "/usr/bin/sh".to_string(),
                "-euc".to_string(),
                GRUB_DEFAULT_PKEXEC_SCRIPT.to_string(),
                "niridesk-grub-default".to_string(),
                staged.file_path.to_string_lossy().into_owned(),
            ];
            let _ = run_pkexec_sync(&args)?;
            Ok(())
        }
        BootloaderKind::Unknown => Err(SystemOpsError::CommandFailed(
            "could not detect GRUB or systemd-boot on this system".into(),
        )),
    }
}

fn is_valid_snapper_config_name(config: &str) -> bool {
    !config.is_empty()
        && config.len() <= 64
        && !config.starts_with('-')
        && config
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// Build validated `pkexec` argv for creating a numbered Snapper snapshot without invoking a shell.
pub fn build_snapper_create_polkit_args(
    config: &str,
    description: &str,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_cfg = config.trim();
    if !is_valid_snapper_config_name(clean_cfg) {
        return Err(SystemOpsError::Validation(format!(
            "invalid snapper config name '{clean_cfg}' (expected [a-zA-Z0-9_-])"
        )));
    }
    let clean_desc = description.trim();
    if clean_desc.is_empty()
        || clean_desc.len() > 200
        || clean_desc.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(
            "snapper snapshot description must be 1..=200 chars without control characters".into(),
        ));
    }
    Ok(vec![
        "snapper".to_string(),
        "-c".to_string(),
        clean_cfg.to_string(),
        "create".to_string(),
        "--print-number".to_string(),
        "--description".to_string(),
        clean_desc.to_string(),
    ])
}

/// Create a Btrfs Snapper snapshot via Polkit and return the newly allocated snapshot number.
pub fn create_snapper_snapshot_via_polkit(
    config: &str,
    description: &str,
) -> Result<String, SystemOpsError> {
    if !ensure_command_available("snapper") {
        return Err(SystemOpsError::CommandFailed(
            "snapper is not installed on this system".into(),
        ));
    }
    let args = build_snapper_create_polkit_args(config, description)?;
    let num = run_pkexec_sync(&args)?;
    if num.is_empty() || !num.chars().all(|c| c.is_ascii_digit()) {
        return Err(SystemOpsError::CommandFailed(format!(
            "unexpected snapper snapshot number output: '{num}'"
        )));
    }
    Ok(num)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("niridesk-dk-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn scx_choice_parsing_rendering_and_polkit_args() {
        assert_eq!(
            parse_scx_active_choice("lavd_1.1.5_x86_64_unknown_linux_gnu"),
            ScxSchedulerChoice::ScxLavd
        );
        assert_eq!(
            parse_scx_active_choice("bpfland_1.0.14"),
            ScxSchedulerChoice::ScxBpfland
        );
        assert_eq!(parse_scx_active_choice("rusty"), ScxSchedulerChoice::ScxRusty);
        assert_eq!(parse_scx_active_choice("flash_0.9"), ScxSchedulerChoice::ScxFlash);
        assert_eq!(parse_scx_active_choice(""), ScxSchedulerChoice::DefaultEevdf);

        for choice in ScxSchedulerChoice::ALL {
            assert!(!choice.slug().is_empty());
            assert_eq!(ScxSchedulerChoice::from_slug(choice.slug()), Some(choice));
            assert!(!choice.label(true).is_empty());
            assert!(!choice.label(false).is_empty());
            assert!(!choice.desc(true).is_empty());
            assert!(!choice.desc(false).is_empty());
        }

        let sample = "\
# Configuration for scx.service
SCX_SCHEDULER=scx_lavd
# Optional flags
SCX_FLAGS='-s 700 -S'
";
        let switched = render_etc_default_scx(sample, ScxSchedulerChoice::ScxBpfland);
        assert!(switched.contains("SCX_SCHEDULER=scx_bpfland\n"));
        assert!(switched.contains("SCX_FLAGS='-s 700 -S'\n"));
        assert!(switched.contains("# Optional flags\n"));

        let commented_input = "# SCX_SCHEDULER=scx_rusty\nSCX_FLAGS='--autopilot'\n";
        let uncommented = render_etc_default_scx(commented_input, ScxSchedulerChoice::ScxFlash);
        assert!(uncommented.contains("SCX_SCHEDULER=scx_flash\n"));
        assert!(uncommented.contains("SCX_FLAGS='--autopilot'\n"));

        let disabled = render_etc_default_scx(&switched, ScxSchedulerChoice::DefaultEevdf);
        assert!(disabled.contains("# SCX_SCHEDULER=scx_bpfland\n"));

        let tmp = unique_tmp_dir("scx");
        let scx_root = tmp.join("sched_ext");
        fs::create_dir_all(scx_root.join("root")).unwrap();
        fs::write(scx_root.join("state"), "enabled\n").unwrap();
        fs::write(scx_root.join("root/ops"), "lavd_1.1.5_x86_64_unknown_linux_gnu\n").unwrap();

        let bin_dir = tmp.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        for b in ["scx_lavd", "scx_flash"] {
            let p = bin_dir.join(b);
            fs::write(&p, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let status = probe_scx_runtime_in(&scx_root, &[&bin_dir], true);
        assert!(status.kernel_supported);
        assert_eq!(status.state, "enabled");
        assert_eq!(status.active_choice, ScxSchedulerChoice::ScxLavd);
        assert!(status.scx_service_enabled);
        assert!(status.installed_schedulers.contains(&ScxSchedulerChoice::DefaultEevdf));
        assert!(status.installed_schedulers.contains(&ScxSchedulerChoice::ScxLavd));
        assert!(status.installed_schedulers.contains(&ScxSchedulerChoice::ScxFlash));
        assert!(!status.installed_schedulers.contains(&ScxSchedulerChoice::ScxRusty));

        let eevdf_args =
            build_scx_switch_polkit_args(None, ScxSchedulerChoice::DefaultEevdf, "scx.service")
                .unwrap();
        assert_eq!(eevdf_args, vec!["systemctl", "disable", "--now", "scx.service"]);

        let staged = write_staged_polkit_file(switched.as_bytes()).unwrap();
        let lavd_args = build_scx_switch_polkit_args(
            Some(&staged.file_path),
            ScxSchedulerChoice::ScxBpfland,
            "scx.service",
        )
        .unwrap();
        assert_eq!(lavd_args[0], "/usr/bin/sh");
        assert!(lavd_args[2].contains("systemctl is-enabled --quiet \"$2\""));
        assert!(lavd_args[2].contains("systemctl disable \"$2\""));
        assert_eq!(lavd_args.last().map(String::as_str), Some("scx.service"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cpu_silicon_probe_and_intel_amd_turbo_polkit_args() {
        let tmp = unique_tmp_dir("cpu");
        let intel_cpu = tmp.join("intel_cpu");
        fs::create_dir_all(intel_cpu.join("cpu0/cpufreq")).unwrap();
        fs::create_dir_all(intel_cpu.join("cpu1/cpufreq")).unwrap();
        fs::create_dir_all(intel_cpu.join("intel_pstate")).unwrap();

        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_governor"), "powersave\n").unwrap();
        fs::write(
            intel_cpu.join("cpu0/cpufreq/scaling_available_governors"),
            "performance powersave\n",
        )
        .unwrap();
        fs::write(
            intel_cpu.join("cpu0/cpufreq/energy_performance_preference"),
            "balance_performance\n",
        )
        .unwrap();
        fs::write(
            intel_cpu.join("cpu0/cpufreq/energy_performance_available_preferences"),
            "default performance balance_performance balance_power power\n",
        )
        .unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_min_freq"), "800000\n").unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_max_freq"), "5500000\n").unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_cur_freq"), "3200000\n").unwrap();
        fs::write(intel_cpu.join("cpu1/cpufreq/scaling_min_freq"), "400000\n").unwrap();
        fs::write(intel_cpu.join("cpu1/cpufreq/scaling_max_freq"), "4600000\n").unwrap();
        fs::write(intel_cpu.join("cpu1/cpufreq/scaling_cur_freq"), "2400000\n").unwrap();
        fs::write(intel_cpu.join("intel_pstate/no_turbo"), "0\n").unwrap();

        let intel_status = probe_cpu_silicon_in(&intel_cpu);
        assert_eq!(intel_status.governor, "powersave");
        assert_eq!(intel_status.available_governors, vec!["performance", "powersave"]);
        assert_eq!(intel_status.epp.as_deref(), Some("balance_performance"));
        assert_eq!(intel_status.min_mhz, 400);
        assert_eq!(intel_status.max_mhz, 5500);
        assert_eq!(intel_status.cur_avg_mhz, 2800);
        assert!(intel_status.turbo_supported);
        assert_eq!(intel_status.turbo_enabled, Some(true));
        assert_eq!(intel_status.turbo_backend, "intel_pstate");

        // Intel `no_turbo` polarity is inverted (`enabled=true` -> `"0"`, `enabled=false` -> `"1"`).
        let intel_on = build_cpu_turbo_polkit_args_for(&intel_cpu, true).unwrap();
        assert_eq!(intel_on[4], "0");
        assert_eq!(intel_on[5], "/sys/devices/system/cpu/intel_pstate/no_turbo");
        let intel_off = build_cpu_turbo_polkit_args_for(&intel_cpu, false).unwrap();
        assert_eq!(intel_off[4], "1");

        // AMD/generic `cpufreq/boost` polarity (`enabled=true` -> `"1"`, `enabled=false` -> `"0"`).
        let amd_cpu = tmp.join("amd_cpu");
        fs::create_dir_all(amd_cpu.join("cpufreq/policy0")).unwrap();
        fs::write(amd_cpu.join("cpufreq/policy0/scaling_governor"), "schedutil\n").unwrap();
        fs::write(
            amd_cpu.join("cpufreq/policy0/scaling_available_governors"),
            "conservative ondemand userspace powersave performance schedutil\n",
        )
        .unwrap();
        fs::write(amd_cpu.join("cpufreq/boost"), "1\n").unwrap();
        let amd_status = probe_cpu_silicon_in(&amd_cpu);
        assert!(amd_status.turbo_supported);
        assert_eq!(amd_status.turbo_enabled, Some(true));
        assert_eq!(amd_status.turbo_backend, "cpufreq_boost");

        let amd_on = build_cpu_turbo_polkit_args_for(&amd_cpu, true).unwrap();
        assert_eq!(amd_on[4], "1");
        assert_eq!(amd_on[5], "/sys/devices/system/cpu/cpufreq/boost");
        let amd_off = build_cpu_turbo_polkit_args_for(&amd_cpu, false).unwrap();
        assert_eq!(amd_off[4], "0");

        // Governor and EPP strict validation rejects injection & non-allowlisted strings.
        assert!(
            build_cpu_governor_polkit_args("performance", &intel_status.available_governors).is_ok()
        );
        assert!(
            build_cpu_governor_polkit_args("powersave; rm -rf /", &intel_status.available_governors)
                .is_err()
        );
        assert!(
            build_cpu_governor_polkit_args("schedutil", &intel_status.available_governors).is_err()
        );
        assert!(
            build_cpu_epp_polkit_args("balance_performance", &intel_status.available_epps).is_ok()
        );

        // On `intel_pstate` active mode + `performance` governor, selecting a non-`performance` EPP
        // must automatically switch governor to `powersave` first to prevent kernel `-EBUSY`.
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_driver"), "intel_pstate\n").unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_governor"), "performance\n").unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/energy_performance_preference"), "default\n")
            .unwrap();
        fs::write(intel_cpu.join("intel_pstate/status"), "active\n").unwrap();
        let locked_status = probe_cpu_silicon_in(&intel_cpu);
        assert!(locked_status.epp_locked_by_performance_governor);
        let (bp_args, switched_gov) =
            build_cpu_epp_polkit_args_for_status("balance_performance", &locked_status).unwrap();
        assert!(switched_gov);
        assert!(bp_args[2].contains("scaling_governor"));
        let (_, switched_perf) =
            build_cpu_epp_polkit_args_for_status("performance", &locked_status).unwrap();
        assert!(!switched_perf);

        // `wait_for_scx_transition_in` verifies immediate match for both enabled and EEVDF states.
        let scx_sim = tmp.join("scx_wait");
        fs::create_dir_all(scx_sim.join("root")).unwrap();
        fs::write(scx_sim.join("state"), "enabled\n").unwrap();
        fs::write(scx_sim.join("root/ops"), "lavd_1.1.5_x86_64\n").unwrap();
        assert!(wait_for_scx_transition_in(
            &scx_sim,
            ScxSchedulerChoice::ScxLavd,
            Duration::from_millis(200),
        ));
        assert!(!wait_for_scx_transition_in(
            &scx_sim,
            ScxSchedulerChoice::ScxBpfland,
            Duration::from_millis(50),
        ));
        assert!(build_cpu_epp_polkit_args("bad-epp", &intel_status.available_epps).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gpu_pcie_rebar_vulkan_and_vaapi_depth_inspector() {
        let tmp = unique_tmp_dir("gpu");
        let pci_root = tmp.join("pci");
        let dgpu_dir = pci_root.join("0000:0a:00.0");
        let igpu_dir = pci_root.join("0000:00:02.0");
        fs::create_dir_all(&dgpu_dir).unwrap();
        fs::create_dir_all(&igpu_dir).unwrap();

        fs::write(dgpu_dir.join("current_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        fs::write(dgpu_dir.join("current_link_width"), "8\n").unwrap();
        fs::write(dgpu_dir.join("max_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        fs::write(dgpu_dir.join("max_link_width"), "8\n").unwrap();
        fs::write(
            dgpu_dir.join("resource"),
            "0x000000008c000000 0x000000008cffffff 0x0000000000140204\n\
             0x0000006000000000 0x00000063ffffffff 0x000000000014220c\n",
        )
        .unwrap();

        fs::write(igpu_dir.join("current_link_speed"), "Unknown\n").unwrap();
        fs::write(igpu_dir.join("current_link_width"), "0\n").unwrap();
        fs::write(igpu_dir.join("max_link_speed"), "Unknown\n").unwrap();
        fs::write(igpu_dir.join("max_link_width"), "255\n").unwrap();
        fs::write(
            igpu_dir.join("resource"),
            "0x0000006410000000 0x000000641fffffff 0x000000000014220c\n",
        )
        .unwrap();

        let vk_dir = tmp.join("vulkan");
        fs::create_dir_all(&vk_dir).unwrap();
        fs::write(
            vk_dir.join("intel_icd.json"),
            r#"{"ICD":{"api_version":"1.4.363","library_path":"/usr/lib/libvulkan_intel.so"}}"#,
        )
        .unwrap();
        fs::write(
            vk_dir.join("radeon_icd.json"),
            r#"{"ICD":{"api_version":"1.4.300","library_path":"libvulkan_radeon.so"}}"#,
        )
        .unwrap();

        let dri_dir = tmp.join("dri");
        fs::create_dir_all(&dri_dir).unwrap();
        fs::write(dri_dir.join("iHD_drv_video.so"), b"").unwrap();
        fs::write(dri_dir.join("radeonsi_drv_video.so"), b"").unwrap();

        let gpus = vec![
            GpuDeviceInfo {
                card_name: "card0".into(),
                sysfs_card_path: tmp.join("drm/card0"),
                sysfs_device_path: dgpu_dir.clone(),
                render_node: None,
                pci_bdf: "0000:0a:00.0".into(),
                vendor_id: "8086".into(),
                device_id: "e20b".into(),
                driver: "xe".into(),
                model_name: "Intel Arc B580".into(),
                has_connected_display: true,
            },
            GpuDeviceInfo {
                card_name: "card1".into(),
                sysfs_card_path: tmp.join("drm/card1"),
                sysfs_device_path: igpu_dir.clone(),
                render_node: None,
                pci_bdf: "0000:00:02.0".into(),
                vendor_id: "1002".into(),
                device_id: "164e".into(),
                driver: "amdgpu".into(),
                model_name: "AMD Radeon Graphics".into(),
                has_connected_display: false,
            },
        ];
        fs::write(igpu_dir.join("mem_info_vram_total"), "536870912\n").unwrap();

        let depth = probe_gpu_hardware_depth_from(&gpus, &pci_root, &vk_dir, &dri_dir, false);
        assert_eq!(depth.len(), 2);

        assert_eq!(depth[0].pcie_current_speed.as_deref(), Some("16.0 GT/s PCIe"));
        assert_eq!(depth[0].pcie_current_width, Some(8));
        assert!(depth[0].rebar_likely_active);
        assert_eq!(depth[0].vulkan_icds, vec!["libvulkan_intel.so (1.4.363)"]);
        assert_eq!(depth[0].vaapi_drivers, vec!["iHD_drv_video.so"]);

        assert_eq!(depth[1].pcie_current_speed, None);
        assert_eq!(depth[1].pcie_current_width, None);
        assert_eq!(depth[1].pcie_max_width, None);
        assert!(!depth[1].rebar_likely_active);
        assert_eq!(depth[1].vram_total_bytes, Some(536_870_912));
        assert_eq!(depth[1].vulkan_icds, vec!["libvulkan_radeon.so (1.4.300)"]);
        assert_eq!(depth[1].vaapi_drivers, vec!["radeonsi_drv_video.so"]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn grub_systemd_boot_kernel_probe_patch_and_snapper_validation() {
        let tmp = unique_tmp_dir("boot");

        // 1. GRUB fixture with restricted/unreadable `/boot` fallback via `/usr/lib/modules`
        let boot_unreadable = tmp.join("boot_missing");
        let etc_grub = tmp.join("grub");
        let modules = tmp.join("modules");
        let osrel = tmp.join("osrelease");
        let cmdline = tmp.join("cmdline");
        let snapper_cfgs = tmp.join("snapper_configs");
        fs::create_dir_all(modules.join("7.3.9-arch1-1")).unwrap();
        fs::create_dir_all(modules.join("6.18.68-2-lts")).unwrap();
        fs::create_dir_all(&snapper_cfgs).unwrap();
        fs::write(modules.join("7.3.9-arch1-1/pkgbase"), "linux\n").unwrap();
        fs::write(modules.join("6.18.68-2-lts/pkgbase"), "linux-lts\n").unwrap();
        fs::write(&osrel, "7.3.8-arch1-1\n").unwrap();
        fs::write(&cmdline, "quiet loglevel=3\n").unwrap();
        fs::write(snapper_cfgs.join("root"), "SUBVOLUME=\"/\"\n").unwrap();
        fs::write(snapper_cfgs.join("home"), "SUBVOLUME=\"/home\"\n").unwrap();
        fs::write(
            &etc_grub,
            "# GRUB config\nGRUB_DEFAULT=0\nGRUB_TIMEOUT=2\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n",
        )
        .unwrap();

        let grub_status = probe_boot_and_kernels_in(
            &BootProbePaths {
                boot_dir: &boot_unreadable,
                etc_default_grub: &etc_grub,
                modules_dir: &modules,
                osrelease_path: &osrel,
                cmdline_path: &cmdline,
                snapper_configs_dir: &snapper_cfgs,
                efi_loader_info_path: None,
            },
            true,
        );
        assert_eq!(grub_status.bootloader, BootloaderKind::Grub);
        assert_eq!(grub_status.running_kernel, "7.3.8-arch1-1");
        assert_eq!(grub_status.cmdline, "quiet loglevel=3");
        assert_eq!(grub_status.grub_default_entry.as_deref(), Some("0"));
        assert_eq!(grub_status.installed_kernels.len(), 2);
        assert_eq!(grub_status.installed_kernels[0].id, "vmlinuz-linux");
        assert!(grub_status.installed_kernels[0].is_running);
        assert!(grub_status.installed_kernels[0].is_default);
        assert_eq!(grub_status.installed_kernels[1].id, "vmlinuz-linux-lts");
        assert!(!grub_status.installed_kernels[1].is_running);
        assert_eq!(grub_status.snapper_configs, vec!["root", "home"]);

        let patched = patch_grub_default_line(
            "# comment\nGRUB_DEFAULT=0\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n",
            "Advanced options for Arch Linux>Arch Linux, with Linux linux-lts",
        );
        assert!(patched.contains(
            "GRUB_DEFAULT=\"Advanced options for Arch Linux>Arch Linux, with Linux linux-lts\"\n"
        ));
        assert!(patched.contains("GRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n"));
        assert!(patched.contains("# comment\n"));

        // 2. systemd-boot fixture
        let sd_boot = tmp.join("sd_boot");
        fs::create_dir_all(sd_boot.join("loader/entries")).unwrap();
        fs::write(sd_boot.join("loader/loader.conf"), "default arch-lts.conf\ntimeout 3\n")
            .unwrap();
        fs::write(
            sd_boot.join("loader/entries/arch.conf"),
            "title Arch Linux\nlinux /vmlinuz-linux\n",
        )
        .unwrap();
        fs::write(
            sd_boot.join("loader/entries/arch-lts.conf"),
            "title Arch Linux LTS\nlinux /vmlinuz-linux-lts\n",
        )
        .unwrap();
        let sd_status = probe_boot_and_kernels_in(
            &BootProbePaths {
                boot_dir: &sd_boot,
                etc_default_grub: &tmp.join("no_grub"),
                modules_dir: &modules,
                osrelease_path: &osrel,
                cmdline_path: &cmdline,
                snapper_configs_dir: &snapper_cfgs,
                efi_loader_info_path: None,
            },
            false,
        );
        assert_eq!(sd_status.bootloader, BootloaderKind::SystemdBoot);
        assert_eq!(sd_status.installed_kernels.len(), 2);
        let lts_entry = sd_status
            .installed_kernels
            .iter()
            .find(|k| k.id == "arch-lts.conf")
            .unwrap();
        assert!(lts_entry.is_default);
        assert!(!lts_entry.is_running);

        // Snapper validation
        let snap_args =
            build_snapper_create_polkit_args("root", "Before kernel experiment").unwrap();
        assert_eq!(
            snap_args,
            vec![
                "snapper",
                "-c",
                "root",
                "create",
                "--print-number",
                "--description",
                "Before kernel experiment",
            ]
        );
        assert!(build_snapper_create_polkit_args("../root", "desc").is_err());
        assert!(build_snapper_create_polkit_args("root", "bad\nline").is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn probes_live_host_kernel_silicon_gpu_and_boot_readonly() {
        let scx = probe_scx_runtime();
        assert!(!scx.state.is_empty());
        assert!(scx.installed_schedulers.contains(&ScxSchedulerChoice::DefaultEevdf));

        let cpu = probe_cpu_silicon();
        assert!(!cpu.governor.is_empty());

        let gpus = probe_gpu_hardware_depth();
        for g in &gpus {
            assert!(!g.pci_bdf.is_empty());
        }

        let boot = probe_boot_and_kernels();
        assert!(!boot.running_kernel.is_empty());
    }
}
