//! Live `sched_ext` (`scx`) BPF scheduler probing and Polkit hot-switching
//! (`DefaultEevdf`, `ScxLavd`, `ScxBpfland`, `ScxRusty`, `ScxFlash`).
//!
//! Manages `/sys/kernel/sched_ext`, `/etc/default/scx`, and `/etc/scx_loader/config.toml`
//! with automatic rollback on service failure.

use std::env;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_staged_polkit_file, write_staged_polkit_file,
};
use super::{
    ETC_DEFAULT_SCX_PATH, ETC_SCX_LOADER_CONFIG_PATH, SCX_ROOT_DIR, backup_etc_file_if_readable,
    is_executable_file, read_trimmed_file, run_command_timeout, run_pkexec_sync,
};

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

pub(super) fn is_commented_env_key(raw_line: &str, key: &str) -> bool {
    let trimmed = raw_line.trim_start();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return false;
    };
    let rest = after_hash.trim_start();
    rest.strip_prefix(key)
        .is_some_and(|tail| tail.trim_start().starts_with('='))
}

pub(super) fn is_active_env_key(raw_line: &str, key: &str) -> bool {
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
            let existing =
                crate::fs_safe::read_string_bounded_strict(loader_path, 256 * 1024, false)
                    .unwrap_or_else(|_| {
                        "# Configuration for scx_loader.service\ndefault_mode = \"Auto\"\n"
                            .to_string()
                    });
            let rendered = render_scx_loader_toml(&existing, choice);
            backup_etc_file_if_readable(loader_path, "etc.scx_loader")?;
            let staged = write_staged_polkit_file(rendered.as_bytes())?;
            let args = build_scx_switch_polkit_args(Some(&staged.file_path), choice, service_unit)?;
            (staged, args)
        } else {
            let scx_conf_path = Path::new(ETC_DEFAULT_SCX_PATH);
            let existing =
                crate::fs_safe::read_string_bounded_strict(scx_conf_path, 256 * 1024, false)
                    .unwrap_or_else(|_| "# Configuration for scx.service\n".to_string());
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
