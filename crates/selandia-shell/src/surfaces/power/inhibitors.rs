//! Pure system-probe, countdown state machine, and bounded subprocess helpers for
//! [`super::PowerOverlaySurface`].
//!
//! Responsibilities:
//! - Parses Linux `/proc/uptime` integer seconds without floating-point rounding and formats
//!   strict single-language `ZhCn` / `EnUs` uptime micro-badge strings.
//! - Probes UEFI firmware availability via `/sys/firmware/efi` directory inspection so legacy
//!   BIOS machines hide the UEFI reboot entry gracefully (`AGENTS.md` Rule 1).
//! - Parses `systemd-inhibit --list` output (both systemd >= 255 `--json=short` and older plain
//!   columnar fallback) to surface active `block` / `block-weak` locks affecting `shutdown` or
//!   `sleep`, ignoring routine `delay` hooks.
//! - Provides the pure, GLib-free [`CountdownState`] / [`CountdownTick`] state machine for
//!   destructive action countdowns.
//! - Resolves system binaries (`systemd-inhibit`, `systemctl`) to absolute executable paths via
//!   [`resolve_system_bin`] BEFORE calling `Command::new(abs_path).env_clear()`, ensuring child
//!   execution never depends on the parent process's `PATH` (including `PATH=/nonexistent`).
//! - Executes subprocesses with `env_clear()`, dedicated process group, bounded wall-clock
//!   timeout with process-group `SIGKILL` + `wait()` reaping, and capped stdout reading.
//!
//! Explicit non-responsibilities / safety boundaries:
//! - Zero GTK/GLib dependencies; safe to unit-test completely offscreen and in parallel.
//! - Never mutates process-global environment variables and never invokes `sudo`.
//! - Never touches user/system configuration files or spawns a shell.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use selandia_ipc::UiLocale;
use serde::Deserialize;

/// Linux kernel uptime procfs file.
pub(crate) const PROC_UPTIME_PATH: &str = "/proc/uptime";
/// Sysfs directory exposed only when booted under UEFI firmware.
pub(crate) const EFI_FIRMWARE_PATH: &str = "/sys/firmware/efi";
/// Hard wall-clock deadline for `systemd-inhibit` probing.
pub(crate) const INHIBITOR_TIMEOUT: Duration = Duration::from_millis(1_500);
/// Hard stdout memory cap for subprocess output (32 KiB).
pub(crate) const INHIBITOR_MAX_BYTES: usize = 32 * 1024;
/// Hard wall-clock deadline for `systemctl reboot --firmware-setup`.
pub(crate) const UEFI_REBOOT_TIMEOUT: Duration = Duration::from_millis(4_000);
/// Trusted standard system binary directories searched before `env_clear()` execution.
pub(crate) const SYSTEM_BIN_DIRS: [&str; 3] = ["/usr/bin", "/bin", "/usr/local/bin"];

/// Active `block` / `block-weak` systemd inhibitor affecting `shutdown` or `sleep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PowerInhibitor {
    pub who: String,
    pub comm: String,
    pub what: String,
    pub why: String,
    pub mode: String,
}

#[derive(Debug, Deserialize)]
struct JsonInhibitorRow {
    #[serde(default)]
    who: String,
    #[serde(default)]
    comm: String,
    #[serde(default)]
    what: String,
    #[serde(default)]
    why: String,
    #[serde(default)]
    mode: String,
}

/// Result of advancing a destructive countdown by 1 second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CountdownTick {
    Running { remaining_secs: u8, fraction: f64 },
    Complete,
}

/// Pure, GLib-free countdown state machine (`3 -> 2 -> 1 -> Complete`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CountdownState {
    total_secs: u8,
    remaining_secs: u8,
}

impl CountdownState {
    pub(crate) const fn new(total_secs: u8) -> Self {
        let clamped = if total_secs == 0 { 1 } else { total_secs };
        Self {
            total_secs: clamped,
            remaining_secs: clamped,
        }
    }

    pub(crate) const fn remaining_secs(self) -> u8 {
        self.remaining_secs
    }

    pub(crate) fn fraction(self) -> f64 {
        (f64::from(self.remaining_secs) / f64::from(self.total_secs)).clamp(0.0, 1.0)
    }

    pub(crate) fn tick(&mut self) -> CountdownTick {
        if self.remaining_secs <= 1 {
            self.remaining_secs = 0;
            CountdownTick::Complete
        } else {
            self.remaining_secs -= 1;
            CountdownTick::Running {
                remaining_secs: self.remaining_secs,
                fraction: self.fraction(),
            }
        }
    }
}

/// Returns `true` when the kernel exposes a UEFI firmware directory at `path`.
/// Uses pure filesystem inspection so legacy BIOS machines gracefully hide the UEFI entry.
pub(crate) fn has_efi_firmware_at(path: &Path) -> bool {
    path.is_dir()
}

/// Parses integer uptime seconds from Linux `/proc/uptime` content (e.g. `"172860.87 3937100.81"`).
/// Avoids floating-point rounding by validating and parsing integer digits directly.
pub(crate) fn parse_proc_uptime_secs(raw: &str) -> Option<u64> {
    let first = raw.split_whitespace().next()?;
    if first.is_empty() {
        return None;
    }
    let (int_part, frac_part) = match first.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (first, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(frac) = frac_part
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    int_part.parse::<u64>().ok()
}

/// Formats uptime seconds into strict single-language copy with compact tabular layout.
pub(crate) fn format_uptime_localized(secs: u64, locale: UiLocale) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    match locale {
        UiLocale::ZhCn => {
            if days > 0 {
                format!("已运行 {days}天 {hours:02}时 {mins:02}分")
            } else if hours > 0 {
                format!("已运行 {hours}时 {mins:02}分")
            } else if mins > 0 {
                format!("已运行 {mins}分")
            } else {
                "已运行 不足 1 分".to_string()
            }
        }
        UiLocale::EnUs => {
            if days > 0 {
                format!("Up {days}d {hours:02}h {mins:02}m")
            } else if hours > 0 {
                format!("Up {hours}h {mins:02}m")
            } else if mins > 0 {
                format!("Up {mins}m")
            } else {
                "Up <1m".to_string()
            }
        }
    }
}

fn is_blocking_mode(mode: &str) -> bool {
    matches!(mode, "block" | "block-weak")
}

fn is_known_inhibit_what(what: &str) -> bool {
    !what.is_empty()
        && what.split(':').all(|tok| {
            matches!(
                tok,
                "shutdown"
                    | "sleep"
                    | "idle"
                    | "handle-power-key"
                    | "handle-suspend-key"
                    | "handle-hibernate-key"
                    | "handle-lid-switch"
                    | "handle-reboot-key"
            )
        })
}

fn blocks_shutdown_or_sleep(what: &str) -> bool {
    what.split(':')
        .any(|tok| matches!(tok, "shutdown" | "sleep"))
}

/// Parses `systemd-inhibit --list --no-legend --no-pager` output in either JSON (`--json=short`,
/// systemd >= 255) or plain columnar text format (older systemd fallback).
///
/// Only active `block` / `block-weak` locks affecting `shutdown` or `sleep` are returned; routine
/// `delay` locks (e.g. NetworkManager / UPower / Chrome) and `handle-power-key` hooks are ignored.
pub(crate) fn parse_inhibitors_output(raw: &str) -> Vec<PowerInhibitor> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if trimmed.starts_with('[') {
        let Ok(rows) = serde_json::from_str::<Vec<JsonInhibitorRow>>(trimmed) else {
            return Vec::new();
        };
        return rows
            .into_iter()
            .filter(|r| is_blocking_mode(&r.mode) && blocks_shutdown_or_sleep(&r.what))
            .map(|r| PowerInhibitor {
                who: r.who.trim().to_string(),
                comm: r.comm.trim().to_string(),
                what: r.what.trim().to_string(),
                why: r.why.trim().to_string(),
                mode: r.mode.trim().to_string(),
            })
            .collect();
    }

    let mut out = Vec::new();
    for line in trimmed.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        // Minimum: WHO UID USER PID COMM WHAT WHY MODE (8 tokens).
        if tokens.len() < 8 {
            continue;
        }
        let mode_idx = tokens.len() - 1;
        let mode = tokens[mode_idx];
        if !is_blocking_mode(mode) {
            continue;
        }
        // Anchor on `(UID, USER, PID, COMM, WHAT)` so multi-word `WHO` and `WHY` parse cleanly.
        let mut matched = None;
        for uid_idx in 1..mode_idx.saturating_sub(4) {
            let what_idx = uid_idx + 4;
            if what_idx >= mode_idx {
                break;
            }
            let uid_ok = tokens[uid_idx].parse::<u32>().is_ok();
            let pid_ok = tokens[uid_idx + 2].parse::<u32>().is_ok();
            if uid_ok && pid_ok && is_known_inhibit_what(tokens[what_idx]) {
                matched = Some(uid_idx);
                break;
            }
        }
        let Some(uid_idx) = matched else {
            continue;
        };
        let what = tokens[uid_idx + 4];
        if !blocks_shutdown_or_sleep(what) {
            continue;
        }
        let who = tokens[..uid_idx].join(" ");
        let comm = tokens[uid_idx + 3].to_string();
        let why = tokens[uid_idx + 5..mode_idx].join(" ");
        out.push(PowerInhibitor {
            who,
            comm,
            what: what.to_string(),
            why,
            mode: mode.to_string(),
        });
    }
    out
}

/// Splits inhibitor banner copy into a strict single-language prefix and a dynamic detail string
/// (tagged `.nyx-user-content` in the widget tree).
pub(crate) fn format_inhibitor_banner(
    inhibitors: &[PowerInhibitor],
    locale: UiLocale,
) -> (String, String) {
    let count = inhibitors.len();
    let prefix = match (count, locale) {
        (1, UiLocale::ZhCn) => "检测到活跃阻塞：".to_string(),
        (n, UiLocale::ZhCn) => format!("检测到 {n} 项活跃阻塞："),
        (1, UiLocale::EnUs) => "Active blocker:".to_string(),
        (n, UiLocale::EnUs) => format!("{n} active blockers:"),
    };
    let detail = if count == 1 {
        let item = &inhibitors[0];
        let name = if item.who.is_empty() {
            item.comm.as_str()
        } else {
            item.who.as_str()
        };
        if item.why.is_empty() {
            name.to_string()
        } else {
            format!("{name} ({})", item.why)
        }
    } else {
        inhibitors
            .iter()
            .take(3)
            .map(|item| {
                if item.who.is_empty() {
                    item.comm.as_str()
                } else {
                    item.who.as_str()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    (prefix, detail)
}

/// Resolves a bare executable name strictly within `search_dirs` to an absolute/direct file path
/// that exists as a regular file (following symlinks such as Arch's `/bin -> /usr/bin`) and has
/// at least one execute permission bit (`0o111`).
///
/// Rejects empty names, `.`/`..`, and names containing `/` or `\0` to prevent escaping trusted
/// system directories. Performing this lookup BEFORE `Command::new(abs_path).env_clear()` avoids
/// `ENOENT` failures when the parent process starts with a stripped or nonexistent `PATH`.
pub(crate) fn resolve_system_bin(name: &str, search_dirs: &[&Path]) -> Option<PathBuf> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\0')
    {
        return None;
    }

    for dir in search_dirs {
        let candidate = dir.join(name);
        // `metadata` follows symlinks intentionally so merged-`/usr` layouts resolve cleanly.
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
            return Some(candidate);
        }
    }
    None
}

fn default_system_bin_dirs() -> [&'static Path; 3] {
    SYSTEM_BIN_DIRS.map(Path::new)
}

fn read_stream_bounded<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(max_bytes.min(4096));
    let mut scratch = [0u8; 4096];
    loop {
        match reader.read(&mut scratch) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let take = (max_bytes - buf.len()).min(n);
                    buf.extend_from_slice(&scratch[..take]);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buf
}

fn kill_process_group_and_reap(child: &mut Child) {
    if let Ok(pid) = i32::try_from(child.id())
        && pid > 1
    {
        // SAFETY: Child was spawned in its own process group via `process_group(0)` and `pid > 1`.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    } else {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Runs a subprocess at a resolved absolute executable path with `env_clear()`, its own process
/// group, bounded wall-clock timeout, process-group `SIGKILL` + `wait()` on timeout, and a hard
/// stdout memory cap.
pub(crate) fn run_bounded_command(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<(bool, Vec<u8>), String> {
    use std::os::unix::process::CommandExt;

    // On Linux, `execvp` consults the *parent* process `PATH` even after `cmd.env_clear()`.
    // Require an absolute path so callers always resolve via `resolve_system_bin` first.
    if !exe.is_absolute() {
        return Err(format!(
            "refusing to execute non-absolute path under env_clear(): {}",
            exe.display()
        ));
    }

    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stdout_handle = child
        .stdout
        .take()
        .map(|s| std::thread::spawn(move || read_stream_bounded(s, max_output_bytes)));

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_group_and_reap(&mut child);
                    break Err("command timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                break Err(err.to_string());
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let st = status?;
    Ok((st.success(), stdout))
}

/// Probes active `systemd-inhibit` blockers using an executable resolved from `search_dirs`.
/// Returns an empty list gracefully when `systemd-inhibit` is absent, non-executable, or fails.
pub(crate) fn fetch_inhibitors_bounded_from(search_dirs: &[&Path]) -> Vec<PowerInhibitor> {
    let Some(exe) = resolve_system_bin("systemd-inhibit", search_dirs) else {
        tracing::debug!("systemd-inhibit not found in standard system directories");
        return Vec::new();
    };
    let deadline = Instant::now() + INHIBITOR_TIMEOUT;

    // Prefer untruncated JSON output (systemd >= 255), falling back to plain columns on older builds.
    if let Ok((true, bytes)) = run_bounded_command(
        &exe,
        &["--list", "--no-legend", "--no-pager", "--json=short"],
        INHIBITOR_TIMEOUT,
        INHIBITOR_MAX_BYTES,
    ) {
        return parse_inhibitors_output(&String::from_utf8_lossy(&bytes));
    }

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining < Duration::from_millis(50) {
        return Vec::new();
    }

    if let Ok((true, bytes)) = run_bounded_command(
        &exe,
        &["--list", "--no-legend", "--no-pager"],
        remaining,
        INHIBITOR_MAX_BYTES,
    ) {
        return parse_inhibitors_output(&String::from_utf8_lossy(&bytes));
    }

    Vec::new()
}

/// Probes active `systemd-inhibit` blockers from [`SYSTEM_BIN_DIRS`].
pub(crate) fn fetch_inhibitors_bounded() -> Vec<PowerInhibitor> {
    fetch_inhibitors_bounded_from(&default_system_bin_dirs())
}

/// Triggers `systemctl reboot --firmware-setup` using an executable resolved from `search_dirs`.
pub(crate) fn trigger_uefi_firmware_reboot_from(search_dirs: &[&Path]) -> Result<(), String> {
    let exe = resolve_system_bin("systemctl", search_dirs)
        .ok_or_else(|| "systemctl executable not found in standard system directories".to_string())?;
    let (ok, _) = run_bounded_command(
        &exe,
        &["reboot", "--firmware-setup"],
        UEFI_REBOOT_TIMEOUT,
        INHIBITOR_MAX_BYTES,
    )?;
    if ok {
        Ok(())
    } else {
        Err("systemctl reboot --firmware-setup exited non-zero".to_string())
    }
}

/// Triggers `systemctl reboot --firmware-setup` resolved from [`SYSTEM_BIN_DIRS`].
pub(crate) fn trigger_uefi_firmware_reboot() -> Result<(), String> {
    trigger_uefi_firmware_reboot_from(&default_system_bin_dirs())
}
