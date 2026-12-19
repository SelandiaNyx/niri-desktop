//! Built-in Flatseal-style Flatpak visual sandbox governance, live Docker / Podman container
//! runtime control, and Waydroid Android application discovery & launcher backend for
//! `selandia-sys`.
//!
//! - **Owns**:
//!   1. Flatpak app enumeration (`probe_flatpak_apps`), per-app `[Context]` permission & user
//!      override parsing (`probe_flatpak_permissions`), user-scope sandbox overrides without sudo
//!      (`set_flatpak_permission`, `reset_flatpak_overrides`), detached `app.slice` launch
//!      (`launch_flatpak_app`), update-all (`update_all_flatpaks`), and scoped removal
//!      (`uninstall_flatpak_app`).
//!   2. Live Docker (`docker ps -a --format '{{json .}}'`) & Podman (`podman ps -a --format json`)
//!      container runtime probing (`probe_live_containers`), start/stop/restart actions
//!      (`control_container`), and bounded sanitized log inspection (`read_container_logs`).
//!   3. Waydroid session status probing (`probe_waydroid_session_status`), installed Android app
//!      parsing (`probe_waydroid_apps`), and detached Android app launching (`launch_waydroid_app`).
//! - **Does NOT own**: systemd unit Polkit control (`autostart.rs` / `storage_and_packages.rs`),
//!   Arch pacman/AUR packages (`app_store_and_netsec.rs`), or Waydroid LXC cpuset pinning
//!   (`gaming_and_affinity.rs`).
//! - **Safety & degradation boundaries**:
//!   - Every external ID (`app_id`, container ID/name, Android package name) is strictly validated
//!     against reverse-DNS / Docker-slug rules and leading-dash option injection BEFORE spawning
//!     any subprocess.
//!   - Missing binaries (`flatpak`, `docker`, `podman`, `waydroid`) and stopped daemons/sessions
//!     degrade calmly to structured reports without panics or errors blocking unrelated UI.
//!   - Every subprocess uses `LC_ALL=C`, `stdin(Stdio::null())`, `kill_on_drop(true)`, and bounded
//!     `tokio::time::timeout`; detached app launches use `std::process::Command` + `setsid()` +
//!     reap thread so GTK4 main-loop callers never hit `pidfd_reaper` drop panics.

use std::collections::HashSet;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::system_ops::{SystemOpsError, command_in_path};

const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const OVERRIDE_TIMEOUT: Duration = Duration::from_secs(8);
const CONTAINER_CTRL_TIMEOUT: Duration = Duration::from_secs(20);
const LOGS_TIMEOUT: Duration = Duration::from_secs(8);
const FLATPAK_MUTATE_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_CONTAINER_LOG_BYTES: usize = 64 * 1024;
const MAX_CONTAINER_LOG_TAIL_LINES: usize = 500;

// ============================================================================
// 1. Strict Identifier & Anti-Injection Validators
// ============================================================================

/// Validate a Flatpak reverse-DNS application ID (`^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)+$`),
/// rejecting leading `-` (CLI flag injection), empty segments, whitespace, and shell characters.
pub fn validate_flatpak_app_id(app_id: &str) -> Result<&str, SystemOpsError> {
    if app_id.is_empty() || app_id.len() > 255 || app_id.trim() != app_id {
        return Err(SystemOpsError::Validation(format!(
            "invalid Flatpak app ID '{app_id}': must be 1..=255 chars without surrounding whitespace"
        )));
    }
    if app_id.starts_with('-') {
        return Err(SystemOpsError::Validation(format!(
            "invalid Flatpak app ID '{app_id}': must not start with '-'"
        )));
    }
    let mut segment_count = 0usize;
    for seg in app_id.split('.') {
        segment_count += 1;
        if seg.is_empty()
            || !seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid Flatpak app ID '{app_id}': forbidden character or empty segment"
            )));
        }
    }
    if segment_count < 2 {
        return Err(SystemOpsError::Validation(format!(
            "invalid Flatpak app ID '{app_id}': expected reverse-DNS identifier with at least two dot-separated segments"
        )));
    }
    Ok(app_id)
}

/// Validate a Docker / Podman container ID or name (`^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$`).
pub fn validate_container_id_or_name(id_or_name: &str) -> Result<&str, SystemOpsError> {
    if id_or_name.is_empty() || id_or_name.len() > 128 || id_or_name.trim() != id_or_name {
        return Err(SystemOpsError::Validation(format!(
            "invalid container identifier '{id_or_name}': length must be 1..=128"
        )));
    }
    let mut chars = id_or_name.chars();
    let Some(first) = chars.next() else {
        return Err(SystemOpsError::Validation(
            "container identifier must not be empty".into(),
        ));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(SystemOpsError::Validation(format!(
            "invalid container identifier '{id_or_name}': must start with an ASCII letter or digit"
        )));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
        return Err(SystemOpsError::Validation(format!(
            "invalid container identifier '{id_or_name}': forbidden character"
        )));
    }
    Ok(id_or_name)
}

/// Validate an Android package name (`^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)+$`),
/// rejecting leading `-`, path separators, whitespace, and shell metacharacters.
pub fn validate_android_package_name(package_name: &str) -> Result<&str, SystemOpsError> {
    if package_name.is_empty() || package_name.len() > 255 || package_name.trim() != package_name {
        return Err(SystemOpsError::Validation(format!(
            "invalid Android package name '{package_name}': length must be 1..=255"
        )));
    }
    if package_name.starts_with('-') {
        return Err(SystemOpsError::Validation(format!(
            "invalid Android package name '{package_name}': must not start with '-'"
        )));
    }
    let parts: Vec<&str> = package_name.split('.').collect();
    if parts.len() < 2 {
        return Err(SystemOpsError::Validation(format!(
            "invalid Android package name '{package_name}': expected reverse-DNS package name"
        )));
    }
    for (idx, seg) in parts.iter().enumerate() {
        let mut chars = seg.chars();
        let Some(first) = chars.next() else {
            return Err(SystemOpsError::Validation(format!(
                "invalid Android package name '{package_name}': empty package segment"
            )));
        };
        let valid_first = if idx == 0 {
            first.is_ascii_alphabetic()
        } else {
            first.is_ascii_alphabetic() || first == '_'
        };
        if !valid_first || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(SystemOpsError::Validation(format!(
                "invalid Android package name '{package_name}': invalid identifier segment '{seg}'"
            )));
        }
    }
    Ok(package_name)
}

// ============================================================================
// 2. Shared Subprocess & Sanitization Helpers
// ============================================================================

struct CapturedOutput {
    success: bool,
    code: i32,
    stdout: String,
    stderr: String,
}

async fn run_cmd_captured(
    program: &str,
    args: &[String],
    timeout: Duration,
    label: &str,
) -> Result<CapturedOutput, SystemOpsError> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(format!(
                "timed out after {}s while running {label}",
                timeout.as_secs()
            ))
        })??;

    Ok(CapturedOutput {
        success: out.status.success(),
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

fn is_polkit_auth_denial(code: i32, stderr: &str) -> bool {
    if matches!(code, 126 | 127) {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("authentication cancelled")
        || lower.contains("authentication canceled")
        || lower.contains("authentication failed")
        || lower.contains("not authorized")
        || lower.contains("dismissed")
        || lower.contains("interactive authentication required")
}

/// Strip ANSI CSI/OSC escape sequences and unsafe control characters while preserving `\n` and `\t`.
pub fn sanitize_terminal_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for seq_ch in chars.by_ref() {
                        if ('@'..='~').contains(&seq_ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(seq_ch) = chars.next() {
                        if seq_ch == '\x07' || (seq_ch == '\x1b' && chars.peek() == Some(&'\\')) {
                            if seq_ch == '\x1b' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if ch == '\r' {
            if chars.peek() != Some(&'\n') {
                out.push('\n');
            }
            continue;
        }
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

fn executable_in_search_path(bin: &str, search_path: Option<&OsStr>) -> bool {
    let Some(path_var) = search_path else {
        return false;
    };
    env::split_paths(path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

fn user_systemd_is_active() -> bool {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachedLaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub use_systemd_scope: bool,
}

fn build_scoped_launch_spec(
    target_prog: &str,
    target_args: Vec<String>,
    search_path: Option<&OsStr>,
    user_systemd_active: bool,
) -> DetachedLaunchSpec {
    let use_systemd_scope =
        user_systemd_active && executable_in_search_path("systemd-run", search_path);
    if use_systemd_scope {
        // Isolate spawned apps into `app.slice` so restarting `selandia-studio` or `selandia-shell`
        // never tears down user applications or mixes their cgroup memory accounting.
        let mut args = vec![
            "--user".to_string(),
            "--scope".to_string(),
            "--slice=app.slice".to_string(),
            "--quiet".to_string(),
            "--collect".to_string(),
            "--".to_string(),
            target_prog.to_string(),
        ];
        args.extend(target_args);
        DetachedLaunchSpec {
            program: "systemd-run".to_string(),
            args,
            use_systemd_scope: true,
        }
    } else {
        DetachedLaunchSpec {
            program: target_prog.to_string(),
            args: target_args,
            use_systemd_scope: false,
        }
    }
}

fn spawn_detached_with_reaper(spec: &DetachedLaunchSpec) -> Result<u32, SystemOpsError> {
    let mut cmd = std::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // SAFETY: `setsid()` is async-signal-safe with zero heap allocation in post-fork `pre_exec`.
    unsafe {
        cmd.pre_exec(|| {
            let _ = libc::setsid();
            Ok(())
        });
    }

    // Spawn via `std::process::Command` so main-loop / blocking callers never trigger
    // `tokio::process` `pidfd_reaper` drop panics outside a reactor.
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let _ = std::thread::Builder::new()
        .name(format!("reap-fc-{pid}"))
        .stack_size(128 * 1024)
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(pid)
}

// ============================================================================
// 3. Flatpak App & Visual Sandbox Permission Engine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FlatpakScope {
    User,
    System,
}

impl FlatpakScope {
    pub fn as_flag(self) -> &'static str {
        match self {
            Self::User => "--user",
            Self::System => "--system",
        }
    }

    pub fn from_installation(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        if lower == "user" || lower.starts_with("user ") || lower.starts_with("per-user") {
            Self::User
        } else {
            Self::System
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakAppInfo {
    pub app_id: String,
    pub name: String,
    pub version: String,
    pub branch: String,
    pub origin: String,
    pub scope: FlatpakScope,
    pub size: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakAppsReport {
    pub flatpak_installed: bool,
    pub apps: Vec<FlatpakAppInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlatpakPermission {
    Network,
    Ipc,
    Wayland,
    X11,
    PulseAudio,
    DriGpu,
    AllDevices,
    Bluetooth,
    FsHome,
    FsHost,
}

impl FlatpakPermission {
    pub const ALL: [Self; 10] = [
        Self::Network,
        Self::Ipc,
        Self::Wayland,
        Self::X11,
        Self::PulseAudio,
        Self::DriGpu,
        Self::AllDevices,
        Self::Bluetooth,
        Self::FsHome,
        Self::FsHost,
    ];
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakPermissions {
    pub app_id: String,
    pub network: bool,
    pub ipc: bool,
    pub wayland: bool,
    pub x11: bool,
    pub pulseaudio: bool,
    pub dri_gpu: bool,
    pub all_devices: bool,
    pub bluetooth: bool,
    pub fs_home: bool,
    pub fs_host: bool,
    pub has_user_overrides: bool,
    pub raw_overrides: String,
}

/// Parse `flatpak list --app --columns=application,name,version,branch,origin,installation,size`.
pub fn parse_flatpak_list_output(raw: &str) -> Vec<FlatpakAppInfo> {
    let mut apps = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let app_id = cols[0].trim();
        if validate_flatpak_app_id(app_id).is_err() {
            continue;
        }
        let raw_name = cols.get(1).map_or("", |s| s.trim());
        let name = if raw_name.is_empty() {
            app_id.to_string()
        } else {
            raw_name.to_string()
        };
        let version = cols.get(2).map_or("", |s| s.trim()).to_string();
        let branch = cols.get(3).map_or("", |s| s.trim()).to_string();
        let origin = cols.get(4).map_or("", |s| s.trim()).to_string();
        let scope = cols
            .get(5)
            .map_or(FlatpakScope::System, |s| FlatpakScope::from_installation(s));
        let size = cols.get(6).map_or("", |s| s.trim()).to_string();

        apps.push(FlatpakAppInfo {
            app_id: app_id.to_string(),
            name,
            version,
            branch,
            origin,
            scope,
            size,
        });
    }
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.app_id.cmp(&b.app_id))
            .then_with(|| a.scope.cmp(&b.scope))
    });
    apps
}

#[derive(Default)]
struct ContextPermAccum {
    network: bool,
    ipc: bool,
    wayland: bool,
    x11: bool,
    fallback_x11: bool,
    pulseaudio: bool,
    dri_gpu: bool,
    all_devices: bool,
    bluetooth: bool,
    fs_home: bool,
    fs_host: bool,
}

impl ContextPermAccum {
    fn apply_keyfile_text(&mut self, text: &str) {
        let mut in_context = false;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_context = line.eq_ignore_ascii_case("[Context]");
                continue;
            }
            if !in_context {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            for raw_tok in val.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                let (allow, token) = match raw_tok.strip_prefix('!') {
                    Some(rest) => (false, rest.trim()),
                    None => (true, raw_tok),
                };
                if token.is_empty() {
                    continue;
                }
                match key.as_str() {
                    "shared" => match token.to_ascii_lowercase().as_str() {
                        "network" => self.network = allow,
                        "ipc" => self.ipc = allow,
                        _ => {}
                    },
                    "sockets" => match token.to_ascii_lowercase().as_str() {
                        "wayland" => self.wayland = allow,
                        "x11" => self.x11 = allow,
                        "fallback-x11" => self.fallback_x11 = allow,
                        "pulseaudio" => self.pulseaudio = allow,
                        _ => {}
                    },
                    "devices" => match token.to_ascii_lowercase().as_str() {
                        "dri" => self.dri_gpu = allow,
                        "all" => self.all_devices = allow,
                        _ => {}
                    },
                    "features" => {
                        if token.eq_ignore_ascii_case("bluetooth") {
                            self.bluetooth = allow;
                        }
                    }
                    "filesystems" => {
                        // Strip access mode suffixes like `:ro`, `:rw`, `:create`, `:reset`.
                        let base = token.split(':').next().unwrap_or(token).trim();
                        if base.eq_ignore_ascii_case("home") {
                            self.fs_home = allow;
                        } else if base.eq_ignore_ascii_case("host") {
                            self.fs_host = allow;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Parse `flatpak info --show-permissions <app_id>` layered with `flatpak override --user --show <app_id>`.
///
/// Applying `override_text` on top of `info_text` is idempotent across Flatpak versions whether
/// `--show-permissions` reflects base app metadata or already incorporates active user overrides.
pub fn parse_flatpak_permissions(
    app_id: &str,
    info_text: &str,
    override_text: &str,
) -> FlatpakPermissions {
    let mut acc = ContextPermAccum::default();
    acc.apply_keyfile_text(info_text);
    acc.apply_keyfile_text(override_text);

    let sanitized_override = sanitize_terminal_text(override_text).trim().to_string();
    let has_user_overrides = sanitized_override.lines().any(|raw| {
        let t = raw.trim();
        !t.is_empty() && !t.starts_with('#') && !t.starts_with('[') && t.contains('=')
    });

    FlatpakPermissions {
        app_id: app_id.to_string(),
        network: acc.network,
        ipc: acc.ipc,
        wayland: acc.wayland,
        x11: acc.x11 || acc.fallback_x11,
        pulseaudio: acc.pulseaudio,
        dri_gpu: acc.dri_gpu,
        all_devices: acc.all_devices,
        bluetooth: acc.bluetooth,
        fs_home: acc.fs_home,
        fs_host: acc.fs_host,
        has_user_overrides,
        raw_overrides: if has_user_overrides {
            sanitized_override
        } else {
            String::new()
        },
    }
}

/// Build validated `flatpak override --user ... <app_id>` CLI arguments.
pub fn build_flatpak_override_args(
    app_id: &str,
    perm: FlatpakPermission,
    allow: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    let mut args = vec!["override".to_string(), "--user".to_string()];
    match (perm, allow) {
        (FlatpakPermission::Network, true) => args.push("--share=network".into()),
        (FlatpakPermission::Network, false) => args.push("--unshare=network".into()),
        (FlatpakPermission::Ipc, true) => args.push("--share=ipc".into()),
        (FlatpakPermission::Ipc, false) => args.push("--unshare=ipc".into()),
        (FlatpakPermission::Wayland, true) => args.push("--socket=wayland".into()),
        (FlatpakPermission::Wayland, false) => args.push("--nosocket=wayland".into()),
        (FlatpakPermission::X11, true) => args.push("--socket=x11".into()),
        (FlatpakPermission::X11, false) => {
            // Negate both `x11` and `fallback-x11` so apps declaring `fallback-x11` truly lose X11 access.
            args.push("--nosocket=x11".into());
            args.push("--nosocket=fallback-x11".into());
        }
        (FlatpakPermission::PulseAudio, true) => args.push("--socket=pulseaudio".into()),
        (FlatpakPermission::PulseAudio, false) => args.push("--nosocket=pulseaudio".into()),
        (FlatpakPermission::DriGpu, true) => args.push("--device=dri".into()),
        (FlatpakPermission::DriGpu, false) => args.push("--nodevice=dri".into()),
        (FlatpakPermission::AllDevices, true) => args.push("--device=all".into()),
        (FlatpakPermission::AllDevices, false) => args.push("--nodevice=all".into()),
        (FlatpakPermission::Bluetooth, true) => args.push("--allow=bluetooth".into()),
        (FlatpakPermission::Bluetooth, false) => args.push("--disallow=bluetooth".into()),
        (FlatpakPermission::FsHome, true) => args.push("--filesystem=home".into()),
        (FlatpakPermission::FsHome, false) => args.push("--nofilesystem=home".into()),
        (FlatpakPermission::FsHost, true) => args.push("--filesystem=host".into()),
        (FlatpakPermission::FsHost, false) => args.push("--nofilesystem=host".into()),
    }
    args.push(clean_id.to_string());
    Ok(args)
}

/// Build the launch command spec for a Flatpak app (`systemd-run --user --scope --slice=app.slice`
/// when user systemd is active, with direct `flatpak run <app_id>` fallback).
pub fn build_flatpak_launch_spec(
    app_id: &str,
    search_path: Option<&OsStr>,
    user_systemd_active: bool,
) -> Result<DetachedLaunchSpec, SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    Ok(build_scoped_launch_spec(
        "flatpak",
        vec!["run".to_string(), clean_id.to_string()],
        search_path,
        user_systemd_active,
    ))
}

/// Probe all installed user & system Flatpak applications.
/// Returns `flatpak_installed: false` cleanly when `flatpak` is not present.
pub async fn probe_flatpak_apps() -> FlatpakAppsReport {
    if !command_in_path("flatpak") {
        return FlatpakAppsReport::default();
    }

    let args = vec![
        "list".to_string(),
        "--app".to_string(),
        "--columns=application,name,version,branch,origin,installation,size".to_string(),
    ];
    match run_cmd_captured("flatpak", &args, PROBE_TIMEOUT, "flatpak list").await {
        Ok(out) if out.success => FlatpakAppsReport {
            flatpak_installed: true,
            apps: parse_flatpak_list_output(&out.stdout),
            error: None,
        },
        Ok(out) => {
            let err = sanitize_terminal_text(&out.stderr).trim().to_string();
            FlatpakAppsReport {
                flatpak_installed: true,
                apps: Vec::new(),
                error: Some(if err.is_empty() {
                    format!("flatpak list exited with status {}", out.code)
                } else {
                    err
                }),
            }
        }
        Err(err) => FlatpakAppsReport {
            flatpak_installed: true,
            apps: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

/// Probe structured sandbox permissions and per-user overrides for an installed Flatpak app.
pub async fn probe_flatpak_permissions(app_id: &str) -> Result<FlatpakPermissions, SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?.to_string();
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }

    let info_args = vec![
        "info".to_string(),
        "--show-permissions".to_string(),
        clean_id.clone(),
    ];
    let ovr_args = vec![
        "override".to_string(),
        "--user".to_string(),
        "--show".to_string(),
        clean_id.clone(),
    ];

    let (info_res, ovr_res) = tokio::join!(
        run_cmd_captured("flatpak", &info_args, PROBE_TIMEOUT, "flatpak info"),
        run_cmd_captured("flatpak", &ovr_args, PROBE_TIMEOUT, "flatpak override --show"),
    );

    let info_out = info_res?;
    if !info_out.success {
        let detail = sanitize_terminal_text(&info_out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("flatpak info --show-permissions failed for {clean_id}")
        } else {
            detail
        }));
    }

    let ovr_text = match ovr_res {
        Ok(o) if o.success => o.stdout,
        _ => String::new(),
    };

    Ok(parse_flatpak_permissions(&clean_id, &info_out.stdout, &ovr_text))
}

/// Apply a single per-user Flatpak sandbox override (`flatpak override --user ...`, no sudo).
pub async fn set_flatpak_permission(
    app_id: &str,
    perm: FlatpakPermission,
    allow: bool,
) -> Result<(), SystemOpsError> {
    let args = build_flatpak_override_args(app_id, perm, allow)?;
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }

    let out = run_cmd_captured("flatpak", &args, OVERRIDE_TIMEOUT, "flatpak override").await?;
    if !out.success {
        let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("flatpak override exited with status {}", out.code)
        } else {
            detail
        }));
    }
    Ok(())
}

/// Reset all per-user sandbox overrides for `app_id` (`flatpak override --user --reset <app_id>`).
pub async fn reset_flatpak_overrides(app_id: &str) -> Result<(), SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }

    let args = vec![
        "override".to_string(),
        "--user".to_string(),
        "--reset".to_string(),
        clean_id.to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        OVERRIDE_TIMEOUT,
        "flatpak override --reset",
    )
    .await?;
    if !out.success {
        let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("flatpak override --reset exited with status {}", out.code)
        } else {
            detail
        }));
    }
    Ok(())
}

/// Launch a Flatpak application detached inside `app.slice` (with direct `flatpak run` fallback).
pub fn launch_flatpak_app(app_id: &str) -> Result<u32, SystemOpsError> {
    let env_path = env::var_os("PATH");
    if !executable_in_search_path("flatpak", env_path.as_deref()) {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }
    let spec = build_flatpak_launch_spec(app_id, env_path.as_deref(), user_systemd_is_active())?;
    spawn_detached_with_reaper(&spec)
}

/// Update all installed Flatpak apps and runtimes (`flatpak update -y --noninteractive`).
pub async fn update_all_flatpaks() -> Result<String, SystemOpsError> {
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }
    let args = vec![
        "update".to_string(),
        "-y".to_string(),
        "--noninteractive".to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        FLATPAK_MUTATE_TIMEOUT,
        "flatpak update",
    )
    .await?;
    if !out.success {
        let err = sanitize_terminal_text(&out.stderr).trim().to_string();
        if is_polkit_auth_denial(out.code, &err) {
            return Err(SystemOpsError::PermissionDenied(
                "Flatpak system authorization cancelled or denied".into(),
            ));
        }
        return Err(SystemOpsError::CommandFailed(if err.is_empty() {
            format!("flatpak update exited with status {}", out.code)
        } else {
            err
        }));
    }
    let summary = sanitize_terminal_text(&out.stdout)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .unwrap_or_else(|| "Nothing to do.".to_string());
    Ok(summary)
}

/// Uninstall an installed Flatpak application in its owning scope (`--user` or `--system`).
pub async fn uninstall_flatpak_app(
    app_id: &str,
    scope: FlatpakScope,
) -> Result<(), SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }
    let args = vec![
        "uninstall".to_string(),
        scope.as_flag().to_string(),
        "-y".to_string(),
        "--noninteractive".to_string(),
        clean_id.to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        FLATPAK_MUTATE_TIMEOUT,
        "flatpak uninstall",
    )
    .await?;
    if !out.success {
        let err = sanitize_terminal_text(&out.stderr).trim().to_string();
        if is_polkit_auth_denial(out.code, &err) {
            return Err(SystemOpsError::PermissionDenied(
                "Flatpak system authorization cancelled or denied".into(),
            ));
        }
        return Err(SystemOpsError::CommandFailed(if err.is_empty() {
            format!("flatpak uninstall exited with status {}", out.code)
        } else {
            err
        }));
    }
    Ok(())
}

// ============================================================================
// 4. Live Docker / Podman Container Runtime Engine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ContainerRuntime {
    Docker,
    Podman,
}

impl ContainerRuntime {
    pub fn binary(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ContainerState {
    Running,
    Paused,
    Exited,
    Other,
}

impl ContainerState {
    pub fn from_raw(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "exited" | "stopped" | "created" => Self::Exited,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
}

impl ContainerAction {
    pub fn subcommand(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveContainerInfo {
    pub runtime: ContainerRuntime,
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub state: ContainerState,
    pub state_raw: String,
    pub ports: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveContainersReport {
    pub docker_installed: bool,
    pub docker_daemon_reachable: bool,
    pub docker_error: Option<String>,
    pub podman_installed: bool,
    pub podman_reachable: bool,
    pub podman_error: Option<String>,
    pub containers: Vec<LiveContainerInfo>,
}

fn json_str_field(obj: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(val) = obj.get(*key) {
            if let Some(s) = val.as_str() {
                return s.trim().to_string();
            }
            if let Some(arr) = val.as_array() {
                let parts: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                if !parts.is_empty() {
                    return parts.join(", ");
                }
            }
        }
    }
    String::new()
}

fn format_podman_ports_value(val: Option<&serde_json::Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_string();
    }
    let Some(arr) = v.as_array() else {
        return String::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            if !s.trim().is_empty() {
                out.push(s.trim().to_string());
            }
            continue;
        }
        let Some(map) = item.as_object() else {
            continue;
        };
        let host_ip = map
            .get("host_ip")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .unwrap_or("");
        let host_port = map.get("host_port").and_then(|x| x.as_u64());
        let cont_port = map.get("container_port").and_then(|x| x.as_u64());
        let proto = map
            .get("protocol")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("tcp");
        match (host_port, cont_port) {
            (Some(hp), Some(cp)) if hp > 0 && cp > 0 => {
                if host_ip.is_empty() {
                    out.push(format!("{hp}->{cp}/{proto}"));
                } else {
                    out.push(format!("{host_ip}:{hp}->{cp}/{proto}"));
                }
            }
            (None, Some(cp)) if cp > 0 => out.push(format!("{cp}/{proto}")),
            _ => {}
        }
    }
    out.join(", ")
}

fn value_to_live_container(
    runtime: ContainerRuntime,
    val: &serde_json::Value,
) -> Option<LiveContainerInfo> {
    let obj = val.as_object()?;
    let id = json_str_field(obj, &["ID", "Id", "id"]);
    if id.is_empty() {
        return None;
    }
    let mut name = json_str_field(obj, &["Names", "Name", "names", "name"]);
    if name.is_empty() {
        name = id.chars().take(12).collect();
    }
    // Validate at least one identifier (name or id) so invalid/corrupted outputs don't inject bad CLI args.
    let ident_ok = validate_container_id_or_name(&id).is_ok()
        || validate_container_id_or_name(&name).is_ok();
    if !ident_ok {
        return None;
    }

    let image = json_str_field(obj, &["Image", "image"]);
    let state_raw = json_str_field(obj, &["State", "state"]);
    let mut status = json_str_field(obj, &["Status", "status"]);
    if status.is_empty() {
        status = state_raw.clone();
    }
    let state = if state_raw.is_empty() {
        if status.to_ascii_lowercase().starts_with("up") {
            ContainerState::Running
        } else if status.to_ascii_lowercase().contains("paused") {
            ContainerState::Paused
        } else {
            ContainerState::Exited
        }
    } else {
        ContainerState::from_raw(&state_raw)
    };
    let ports = match runtime {
        ContainerRuntime::Docker => json_str_field(obj, &["Ports", "ports"]),
        ContainerRuntime::Podman => format_podman_ports_value(obj.get("Ports").or_else(|| obj.get("ports"))),
    };

    Some(LiveContainerInfo {
        runtime,
        id,
        name,
        image,
        status,
        state,
        state_raw,
        ports,
    })
}

/// Parse NDJSON lines produced by `docker ps -a --format '{{json .}}'`.
pub fn parse_docker_ps_json_lines(raw: &str) -> Result<Vec<LiveContainerInfo>, SystemOpsError> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(t)?;
        if let Some(info) = value_to_live_container(ContainerRuntime::Docker, &val) {
            out.push(info);
        }
    }
    Ok(out)
}

/// Parse JSON array (or fallback NDJSON) produced by `podman ps -a --format json`.
pub fn parse_podman_ps_json(raw: &str) -> Result<Vec<LiveContainerInfo>, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "[]" {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('[') {
        let arr: Vec<serde_json::Value> = serde_json::from_str(trimmed)?;
        return Ok(arr
            .iter()
            .filter_map(|v| value_to_live_container(ContainerRuntime::Podman, v))
            .collect());
    }
    let mut out = Vec::new();
    for line in trimmed.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(t)?;
        if let Some(info) = value_to_live_container(ContainerRuntime::Podman, &val) {
            out.push(info);
        }
    }
    Ok(out)
}

/// Sanitize and bound container logs to the last `tail_lines` lines and `MAX_CONTAINER_LOG_BYTES`.
pub fn sanitize_container_logs(raw: &str, tail_lines: usize) -> String {
    let max_lines = tail_lines.clamp(1, MAX_CONTAINER_LOG_TAIL_LINES);
    let clean = sanitize_terminal_text(raw);
    let lines: Vec<&str> = clean.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let mut joined = lines[start..].join("\n");
    if joined.len() > MAX_CONTAINER_LOG_BYTES {
        let mut cut = joined.len() - MAX_CONTAINER_LOG_BYTES;
        while cut < joined.len() && !joined.is_char_boundary(cut) {
            cut += 1;
        }
        joined = joined[cut..].to_string();
    }
    joined
}

/// Query running & stopped Docker and Podman containers concurrently.
/// Stopped daemons or missing runtimes degrade cleanly without failing the probe.
pub async fn probe_live_containers() -> LiveContainersReport {
    let docker_installed = command_in_path("docker");
    let podman_installed = command_in_path("podman");

    let docker_fut = async {
        if !docker_installed {
            return (false, None, Vec::new());
        }
        let args = vec![
            "ps".to_string(),
            "-a".to_string(),
            "--format".to_string(),
            "{{json .}}".to_string(),
        ];
        match run_cmd_captured("docker", &args, PROBE_TIMEOUT, "docker ps").await {
            Ok(out) if out.success => match parse_docker_ps_json_lines(&out.stdout) {
                Ok(list) => (true, None, list),
                Err(err) => (true, Some(err.to_string()), Vec::new()),
            },
            Ok(out) => {
                let msg = sanitize_terminal_text(&out.stderr).trim().to_string();
                (
                    false,
                    Some(if msg.is_empty() {
                        format!("docker ps exited with status {}", out.code)
                    } else {
                        msg
                    }),
                    Vec::new(),
                )
            }
            Err(err) => (false, Some(err.to_string()), Vec::new()),
        }
    };

    let podman_fut = async {
        if !podman_installed {
            return (false, None, Vec::new());
        }
        let args = vec![
            "ps".to_string(),
            "-a".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ];
        match run_cmd_captured("podman", &args, PROBE_TIMEOUT, "podman ps").await {
            Ok(out) if out.success => match parse_podman_ps_json(&out.stdout) {
                Ok(list) => (true, None, list),
                Err(err) => (true, Some(err.to_string()), Vec::new()),
            },
            Ok(out) => {
                let msg = sanitize_terminal_text(&out.stderr).trim().to_string();
                (
                    false,
                    Some(if msg.is_empty() {
                        format!("podman ps exited with status {}", out.code)
                    } else {
                        msg
                    }),
                    Vec::new(),
                )
            }
            Err(err) => (false, Some(err.to_string()), Vec::new()),
        }
    };

    let ((docker_daemon_reachable, docker_error, docker_list), (podman_reachable, podman_error, podman_list)) =
        tokio::join!(docker_fut, podman_fut);

    let mut containers = Vec::with_capacity(docker_list.len() + podman_list.len());
    containers.extend(docker_list);
    containers.extend(podman_list);
    containers.sort_by(|a, b| {
        a.state
            .cmp(&b.state)
            .then_with(|| a.runtime.cmp(&b.runtime))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });

    LiveContainersReport {
        docker_installed,
        docker_daemon_reachable,
        docker_error,
        podman_installed,
        podman_reachable,
        podman_error,
        containers,
    }
}

/// Start, stop, or restart a validated Docker/Podman container.
pub async fn control_container(
    runtime: ContainerRuntime,
    id_or_name: &str,
    action: ContainerAction,
) -> Result<(), SystemOpsError> {
    let clean = validate_container_id_or_name(id_or_name)?;
    let bin = runtime.binary();
    if !command_in_path(bin) {
        return Err(SystemOpsError::CommandFailed(format!(
            "{bin} binary is not installed"
        )));
    }
    let args = vec![action.subcommand().to_string(), clean.to_string()];
    let out = run_cmd_captured(
        bin,
        &args,
        CONTAINER_CTRL_TIMEOUT,
        &format!("{bin} {}", action.subcommand()),
    )
    .await?;
    if !out.success {
        let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("{bin} {} exited with status {}", action.subcommand(), out.code)
        } else {
            detail
        }));
    }
    Ok(())
}

/// Read the bounded last `tail_lines` of logs from a Docker/Podman container (sanitized UTF-8).
pub async fn read_container_logs(
    runtime: ContainerRuntime,
    id_or_name: &str,
    tail_lines: usize,
) -> Result<String, SystemOpsError> {
    let clean = validate_container_id_or_name(id_or_name)?;
    let bin = runtime.binary();
    if !command_in_path(bin) {
        return Err(SystemOpsError::CommandFailed(format!(
            "{bin} binary is not installed"
        )));
    }
    let bounded_tail = tail_lines.clamp(1, MAX_CONTAINER_LOG_TAIL_LINES);
    let args = vec![
        "logs".to_string(),
        "--tail".to_string(),
        bounded_tail.to_string(),
        clean.to_string(),
    ];
    let out = run_cmd_captured(bin, &args, LOGS_TIMEOUT, &format!("{bin} logs")).await?;
    if !out.success {
        let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("{bin} logs exited with status {}", out.code)
        } else {
            detail
        }));
    }
    let combined = match (out.stdout.trim().is_empty(), out.stderr.trim().is_empty()) {
        (false, false) => format!("{}\n{}", out.stdout.trim_end(), out.stderr.trim_end()),
        (false, true) => out.stdout,
        (true, false) => out.stderr,
        (true, true) => String::new(),
    };
    Ok(sanitize_container_logs(&combined, bounded_tail))
}

// ============================================================================
// 5. Waydroid Android App Discovery & Launcher
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidSessionStatus {
    pub waydroid_installed: bool,
    pub session_running: bool,
    pub container_running: bool,
    pub session_state: String,
    pub container_state: String,
    pub ip_address: Option<String>,
    pub wayland_display: Option<String>,
    pub vendor_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidAppInfo {
    pub name: String,
    pub package_name: String,
    pub categories: Vec<String>,
    pub icon_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidAppsReport {
    pub waydroid_installed: bool,
    pub session_status: WaydroidSessionStatus,
    pub apps: Vec<WaydroidAppInfo>,
    pub error: Option<String>,
}

/// Resolve `$XDG_DATA_HOME/waydroid/data/icons` dynamically (or `$HOME/.local/share/...`).
pub fn default_waydroid_icons_dir() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share"))
        })
        .map(|d| d.join("waydroid/data/icons"))
}

/// Parse `waydroid status` output into structured session & container states.
pub fn parse_waydroid_status_output(raw: &str, waydroid_installed: bool) -> WaydroidSessionStatus {
    let mut status = WaydroidSessionStatus {
        waydroid_installed,
        ..WaydroidSessionStatus::default()
    };
    for line in raw.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "session" => {
                status.session_state = val.to_string();
                status.session_running = val.eq_ignore_ascii_case("RUNNING");
            }
            "container" => {
                status.container_state = val.to_string();
                status.container_running = val.eq_ignore_ascii_case("RUNNING");
            }
            "ip address" => status.ip_address = Some(val.to_string()),
            "wayland display" => status.wayland_display = Some(val.to_string()),
            "vendor type" => status.vendor_type = Some(val.to_string()),
            _ => {}
        }
    }
    status
}

/// Parse `waydroid app list` output into validated [`WaydroidAppInfo`] entries, checking `icons_dir`
/// for matching `<package_name>.png` icons when provided.
pub fn parse_waydroid_app_list_output(
    raw: &str,
    icons_dir: Option<&Path>,
) -> Vec<WaydroidAppInfo> {
    let mut apps = Vec::new();
    let mut seen_pkgs = HashSet::new();

    let mut cur_name: Option<String> = None;
    let mut cur_pkg: Option<String> = None;
    let mut cur_cats: Vec<String> = Vec::new();
    let mut reading_cats = false;

    let mut flush = |name_opt: &mut Option<String>,
                 pkg_opt: &mut Option<String>,
                 cats: &mut Vec<String>,
                 out: &mut Vec<WaydroidAppInfo>| {
        if let Some(pkg) = pkg_opt.take()
            && validate_android_package_name(&pkg).is_ok()
            && seen_pkgs.insert(pkg.clone())
        {
            let name = name_opt
                .take()
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| pkg.clone());
            let icon_path = icons_dir
                .map(|dir| dir.join(format!("{pkg}.png")))
                .filter(|p| p.is_file());
            out.push(WaydroidAppInfo {
                name,
                package_name: pkg,
                categories: std::mem::take(cats),
                icon_path,
            });
        } else {
            *name_opt = None;
            *pkg_opt = None;
            cats.clear();
        }
    };

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Name:") {
            flush(&mut cur_name, &mut cur_pkg, &mut cur_cats, &mut apps);
            cur_name = Some(rest.trim().to_string());
            reading_cats = false;
        } else if let Some(rest) = trimmed.strip_prefix("packageName:") {
            cur_pkg = Some(rest.trim().to_string());
            reading_cats = false;
        } else if trimmed.trim_start().starts_with("categories:") {
            reading_cats = true;
        } else if reading_cats && (trimmed.starts_with('\t') || trimmed.starts_with(' ')) {
            let cat = trimmed.trim();
            if !cat.is_empty() {
                cur_cats.push(cat.to_string());
            }
        } else {
            reading_cats = false;
        }
    }
    flush(&mut cur_name, &mut cur_pkg, &mut cur_cats, &mut apps);

    apps.sort_by(|a, b| {
        let a_launch = a
            .categories
            .iter()
            .any(|c| c == "android.intent.category.LAUNCHER");
        let b_launch = b
            .categories
            .iter()
            .any(|c| c == "android.intent.category.LAUNCHER");
        b_launch
            .cmp(&a_launch)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.package_name.cmp(&b.package_name))
    });
    apps
}

/// Build the detached launch spec for a Waydroid Android app.
pub fn build_waydroid_launch_spec(
    package_name: &str,
    search_path: Option<&OsStr>,
    user_systemd_active: bool,
) -> Result<DetachedLaunchSpec, SystemOpsError> {
    let clean_pkg = validate_android_package_name(package_name)?;
    Ok(build_scoped_launch_spec(
        "waydroid",
        vec![
            "app".to_string(),
            "launch".to_string(),
            clean_pkg.to_string(),
        ],
        search_path,
        user_systemd_active,
    ))
}

/// Probe live Waydroid session & container runtime status (`waydroid status`).
pub async fn probe_waydroid_session_status() -> WaydroidSessionStatus {
    if !command_in_path("waydroid") {
        return WaydroidSessionStatus::default();
    }
    let args = vec!["status".to_string()];
    match run_cmd_captured("waydroid", &args, PROBE_TIMEOUT, "waydroid status").await {
        Ok(out) => {
            let combined = if out.stdout.trim().is_empty() {
                out.stderr
            } else {
                out.stdout
            };
            parse_waydroid_status_output(&combined, true)
        }
        Err(_) => WaydroidSessionStatus {
            waydroid_installed: true,
            ..WaydroidSessionStatus::default()
        },
    }
}

/// Probe installed Waydroid Android apps (`waydroid app list`) when the Waydroid session is active.
pub async fn probe_waydroid_apps() -> WaydroidAppsReport {
    let session_status = probe_waydroid_session_status().await;
    if !session_status.waydroid_installed {
        return WaydroidAppsReport::default();
    }
    if !session_status.session_running {
        return WaydroidAppsReport {
            waydroid_installed: true,
            session_status,
            apps: Vec::new(),
            error: None,
        };
    }

    let args = vec!["app".to_string(), "list".to_string()];
    let icons_dir = default_waydroid_icons_dir();
    match run_cmd_captured("waydroid", &args, PROBE_TIMEOUT, "waydroid app list").await {
        Ok(out) if out.success => WaydroidAppsReport {
            waydroid_installed: true,
            session_status,
            apps: parse_waydroid_app_list_output(&out.stdout, icons_dir.as_deref()),
            error: None,
        },
        Ok(out) => {
            let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
            WaydroidAppsReport {
                waydroid_installed: true,
                session_status,
                apps: Vec::new(),
                error: Some(if detail.is_empty() {
                    format!("waydroid app list exited with status {}", out.code)
                } else {
                    detail
                }),
            }
        }
        Err(err) => WaydroidAppsReport {
            waydroid_installed: true,
            session_status,
            apps: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

/// Launch an installed Waydroid Android application detached inside `app.slice`.
pub fn launch_waydroid_app(package_name: &str) -> Result<u32, SystemOpsError> {
    let env_path = env::var_os("PATH");
    if !executable_in_search_path("waydroid", env_path.as_deref()) {
        return Err(SystemOpsError::CommandFailed(
            "waydroid binary is not installed".into(),
        ));
    }
    let spec =
        build_waydroid_launch_spec(package_name, env_path.as_deref(), user_systemd_is_active())?;
    spawn_detached_with_reaper(&spec)
}

// ============================================================================
// 6. Comprehensive Fixture & Temp-Dir Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::current_unix_ms;

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validators_accept_canonical_ids_and_reject_injection_attempts() {
        for ok_app in [
            "org.mozilla.firefox",
            "com.discordapp.Discord",
            "org.gnome.Font-Manager",
            "io.github.user_name.App2",
        ] {
            assert_eq!(validate_flatpak_app_id(ok_app).unwrap(), ok_app);
        }
        for bad_app in [
            "",
            "firefox",
            "-org.mozilla.firefox",
            "--system",
            "org..firefox",
            ".org.mozilla.firefox",
            "org.mozilla.firefox.",
            "org.mozilla.firefox;rm -rf /",
            "org.mozilla.firefox $(id)",
            " org.mozilla.firefox",
        ] {
            assert!(
                validate_flatpak_app_id(bad_app).is_err(),
                "expected rejection for flatpak app id {bad_app:?}"
            );
        }

        for ok_c in ["550f1bdd6967", "alas", "nginx-dev.01_proxy"] {
            assert_eq!(validate_container_id_or_name(ok_c).unwrap(), ok_c);
        }
        let too_long = "a".repeat(129);
        for bad_c in ["", "-f", ".hidden", "_under", "a;id", "a b", &too_long] {
            assert!(
                validate_container_id_or_name(bad_c).is_err(),
                "expected rejection for container id {bad_c:?}"
            );
        }

        for ok_pkg in [
            "com.bilibili.azurlane",
            "bin.mt.plus",
            "moe.shizuku.privileged.api",
            "com.google.android.apps.messaging",
        ] {
            assert_eq!(validate_android_package_name(ok_pkg).unwrap(), ok_pkg);
        }
        for bad_pkg in [
            "",
            "settings",
            "-com.android.chrome",
            "com.android..chrome",
            "com.android.chrome;id",
            "com.android-app.test",
            "1com.android.app",
        ] {
            assert!(
                validate_android_package_name(bad_pkg).is_err(),
                "expected rejection for android pkg {bad_pkg:?}"
            );
        }
    }

    #[test]
    fn flatpak_list_and_permission_layering_parse_real_fixtures() {
        let list_fixture = "\
Application ID\tName\tVersion\tBranch\tOrigin\tInstallation\tSize
org.mozilla.firefox\tFirefox\t134.0.1\tstable\tflathub\tsystem\t285.4 MB
com.obsproject.Studio\tOBS Studio\t\tstable\tflathub\tuser\t412.1 MB
bad_single_segment\tIgnored\t1.0\tstable\tflathub\tsystem\t1 MB
";
        let apps = parse_flatpak_list_output(list_fixture);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].app_id, "org.mozilla.firefox");
        assert_eq!(apps[0].scope, FlatpakScope::System);
        assert_eq!(apps[0].size, "285.4 MB");
        assert_eq!(apps[1].app_id, "com.obsproject.Studio");
        assert_eq!(apps[1].scope, FlatpakScope::User);
        assert_eq!(apps[1].version, "");

        let info_fixture = "\
[Context]
shared=network;ipc;
sockets=wayland;fallback-x11;pulseaudio;
devices=dri;
features=bluetooth;
filesystems=home:ro;xdg-download;host-os:ro;

[Session Bus Policy]
org.freedesktop.Notifications=talk

[Environment]
shared=should_not_parse_outside_context
";
        let base_only = parse_flatpak_permissions("org.mozilla.firefox", info_fixture, "");
        assert!(base_only.network);
        assert!(base_only.ipc);
        assert!(base_only.wayland);
        assert!(base_only.x11);
        assert!(base_only.pulseaudio);
        assert!(base_only.dri_gpu);
        assert!(!base_only.all_devices);
        assert!(base_only.bluetooth);
        assert!(base_only.fs_home);
        assert!(!base_only.fs_host); // `host-os:ro` must NOT trip `fs_host`
        assert!(!base_only.has_user_overrides);

        let override_fixture = "\
[Context]
shared=!network;
sockets=!x11;!fallback-x11;
devices=all;
features=!bluetooth;
filesystems=!home;host:rw;
";
        let overridden =
            parse_flatpak_permissions("org.mozilla.firefox", info_fixture, override_fixture);
        assert!(!overridden.network);
        assert!(overridden.ipc);
        assert!(overridden.wayland);
        assert!(!overridden.x11);
        assert!(overridden.pulseaudio);
        assert!(overridden.dri_gpu);
        assert!(overridden.all_devices);
        assert!(!overridden.bluetooth);
        assert!(!overridden.fs_home);
        assert!(overridden.fs_host);
        assert!(overridden.has_user_overrides);
        assert!(overridden.raw_overrides.contains("shared=!network;"));
    }

    #[test]
    fn flatpak_override_args_and_launch_spec_honor_systemd_run_and_fallback() {
        let deny_x11 =
            build_flatpak_override_args("org.mozilla.firefox", FlatpakPermission::X11, false)
                .unwrap();
        assert_eq!(
            deny_x11,
            vec![
                "override",
                "--user",
                "--nosocket=x11",
                "--nosocket=fallback-x11",
                "org.mozilla.firefox"
            ]
        );
        let allow_host =
            build_flatpak_override_args("org.mozilla.firefox", FlatpakPermission::FsHost, true)
                .unwrap();
        assert_eq!(
            allow_host,
            vec![
                "override",
                "--user",
                "--filesystem=host",
                "org.mozilla.firefox"
            ]
        );

        let tmp = make_temp_dir("selandia-fc-launch");
        let systemd_run = tmp.join("systemd-run");
        fs::write(&systemd_run, "#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = fs::metadata(&systemd_run).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&systemd_run, perms).unwrap();

        let scoped = build_flatpak_launch_spec(
            "org.mozilla.firefox",
            Some(tmp.as_os_str()),
            true,
        )
        .unwrap();
        assert!(scoped.use_systemd_scope);
        assert_eq!(scoped.program, "systemd-run");
        assert_eq!(
            scoped.args,
            vec![
                "--user",
                "--scope",
                "--slice=app.slice",
                "--quiet",
                "--collect",
                "--",
                "flatpak",
                "run",
                "org.mozilla.firefox"
            ]
        );

        let fallback = build_flatpak_launch_spec(
            "org.mozilla.firefox",
            Some(tmp.as_os_str()),
            false,
        )
        .unwrap();
        assert!(!fallback.use_systemd_scope);
        assert_eq!(fallback.program, "flatpak");
        assert_eq!(fallback.args, vec!["run", "org.mozilla.firefox"]);

        let wd_scoped = build_waydroid_launch_spec(
            "com.bilibili.azurlane",
            Some(tmp.as_os_str()),
            true,
        )
        .unwrap();
        assert!(wd_scoped.use_systemd_scope);
        assert_eq!(wd_scoped.program, "systemd-run");
        assert_eq!(
            wd_scoped.args,
            vec![
                "--user",
                "--scope",
                "--slice=app.slice",
                "--quiet",
                "--collect",
                "--",
                "waydroid",
                "app",
                "launch",
                "com.bilibili.azurlane"
            ]
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_podman_json_parsers_and_log_sanitizer_handle_real_shapes() {
        let docker_fixture = r#"{"ID":"550f1bdd6967","Image":"alas-conda","Names":"alas","Ports":"","State":"running","Status":"Up 20 hours"}
{"ID":"abc123def456","Image":"postgres:16","Names":"pg-local","Ports":"127.0.0.1:5432->5432/tcp","State":"exited","Status":"Exited (0) 3 days ago"}
"#;
        let docker = parse_docker_ps_json_lines(docker_fixture).unwrap();
        assert_eq!(docker.len(), 2);
        assert_eq!(docker[0].runtime, ContainerRuntime::Docker);
        assert_eq!(docker[0].name, "alas");
        assert_eq!(docker[0].state, ContainerState::Running);
        assert_eq!(docker[1].state, ContainerState::Exited);
        assert_eq!(docker[1].ports, "127.0.0.1:5432->5432/tcp");

        let podman_fixture = r#"[
  {
    "Id": "0123456789abcdef0123456789abcdef",
    "Names": ["web-proxy"],
    "Image": "docker.io/library/nginx:alpine",
    "State": "running",
    "Status": "Up 2 hours",
    "Ports": [{"host_ip":"127.0.0.1","host_port":8080,"container_port":80,"protocol":"tcp"}]
  },
  {
    "Id": "fedcba987654",
    "Names": ["redis-cache"],
    "Image": "redis:7",
    "State": "paused",
    "Ports": null
  }
]"#;
        let podman = parse_podman_ps_json(podman_fixture).unwrap();
        assert_eq!(podman.len(), 2);
        assert_eq!(podman[0].runtime, ContainerRuntime::Podman);
        assert_eq!(podman[0].name, "web-proxy");
        assert_eq!(podman[0].ports, "127.0.0.1:8080->80/tcp");
        assert_eq!(podman[1].state, ContainerState::Paused);
        assert_eq!(podman[1].status, "paused");

        assert!(parse_podman_ps_json("[]").unwrap().is_empty());
        assert!(parse_podman_ps_json("null").unwrap().is_empty());

        let mut noisy = String::new();
        for i in 1..=100 {
            noisy.push_str(&format!("\x1b[32mline {i}\x1b[0m\r\n"));
        }
        let cleaned = sanitize_container_logs(&noisy, 80);
        let lines: Vec<&str> = cleaned.lines().collect();
        assert_eq!(lines.len(), 80);
        assert_eq!(lines[0], "line 21");
        assert_eq!(lines[79], "line 100");
        assert!(!cleaned.contains('\x1b'));
    }

    #[test]
    fn waydroid_status_and_app_list_parsers_resolve_icons_and_sort_launcher_first() {
        let status_fixture = "\
Session:\tRUNNING
Container:\tRUNNING
Vendor type:\tMAINLINE
IP address:\t192.168.240.112
Session user:\tsample-user(1000)
Wayland display:\twayland-1
";
        let st = parse_waydroid_status_output(status_fixture, true);
        assert!(st.waydroid_installed);
        assert!(st.session_running);
        assert!(st.container_running);
        assert_eq!(st.ip_address.as_deref(), Some("192.168.240.112"));
        assert_eq!(st.wayland_display.as_deref(), Some("wayland-1"));
        assert_eq!(st.vendor_type.as_deref(), Some("MAINLINE"));

        let stopped = parse_waydroid_status_output("Session:\tSTOPPED\nContainer:\tSTOPPED\n", true);
        assert!(!stopped.session_running);
        assert!(!stopped.container_running);

        let tmp = make_temp_dir("selandia-wd-icons");
        let icon_file = tmp.join("com.bilibili.azurlane.png");
        fs::write(&icon_file, b"PNG").unwrap();

        let app_list_fixture = "\
Name: Google
packageName: com.google.android.googlequicksearchbox
categories:
\tandroid.intent.category.INFO
Name: 碧蓝航线
packageName: com.bilibili.azurlane
categories:
\tandroid.intent.category.LAUNCHER
Name: MT管理器
packageName: bin.mt.plus
categories:
\tandroid.intent.category.LAUNCHER
Name: BadApp
packageName: ;rm -rf /
";
        let apps = parse_waydroid_app_list_output(app_list_fixture, Some(&tmp));
        assert_eq!(apps.len(), 3);
        assert_eq!(apps[0].package_name, "bin.mt.plus");
        assert_eq!(apps[1].package_name, "com.bilibili.azurlane");
        assert_eq!(apps[1].icon_path.as_deref(), Some(icon_file.as_path()));
        // INFO-only app sorts after LAUNCHER apps
        assert_eq!(apps[2].package_name, "com.google.android.googlequicksearchbox");

        let _ = fs::remove_dir_all(&tmp);
    }
}
