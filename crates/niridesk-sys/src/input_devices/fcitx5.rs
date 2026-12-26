//! Live `Fcitx5` input method diagnostics, `/proc` PID probing, and safe detached restart.
//!
//! - **What this file owns**: [`Fcitx5InputMethodItem`], [`Fcitx5GroupInfo`],
//!   [`Fcitx5ProfileSummary`], [`Fcitx5Diagnostics`], `~/.config/fcitx5/profile` INI parsing,
//!   UID-scoped `/proc` PID discovery, `fcitx5-configtool` launcher, and `fcitx5` safe restart
//!   (honoring `fcitx5.service` when active).
//! - **Does NOT own**: `/proc/bus/input/devices` parsing (`proc_input.rs`), extended MIME roles
//!   (`mime_roles.rs`), or profile mutation/addon management (`fcitx5_manager/`).
//! - **Safety boundaries**: Caps profile reads and subprocess output at `256 KiB` (via
//!   `run_command_output_bounded_async`), resolves absolute binaries, runs `systemctl --user` with
//!   `env_clear()` + validated `XDG_RUNTIME_DIR`/`DBUS_SESSION_BUS_ADDRESS` + `Stdio::null()`,
//!   enforces `FCITX5_RESTART_TIMEOUT` / `SUBPROCESS_TIMEOUT`, `kill_on_drop(true)`, and bounded
//!   reap, and executes only async-signal-safe `libc::setsid()` in `pre_exec`.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt, process::CommandExt};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use std::{env, fs};

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::fs_safe::{effective_uid, resolve_xdg_dir_private_fallback};
use crate::polkit::{PkexecError, SANITIZED_PKEXEC_PATH, run_command_output_bounded_async};
use crate::system_ops::{SystemOpsError, command_in_path};

use super::proc_input::{MAX_TEXT_FILE_BYTES, SUBPROCESS_TIMEOUT, read_bounded_utf8};

const PROC_ROOT_PATH: &str = "/proc";
const FCITX5_RESTART_TIMEOUT: Duration = Duration::from_secs(4);
const REAP_GRACE_TIMEOUT: Duration = Duration::from_millis(200);

/// Single configured input method entry inside a Fcitx5 profile group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5InputMethodItem {
    pub name: String,
    pub layout: Option<String>,
}

/// One profile group (`[Groups/N]`) from `~/.config/fcitx5/profile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5GroupInfo {
    pub group_name: String,
    pub default_layout: Option<String>,
    pub default_im: Option<String>,
    pub items: Vec<Fcitx5InputMethodItem>,
}

/// Parsed summary of `~/.config/fcitx5/profile`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5ProfileSummary {
    pub active_group: Option<String>,
    pub default_layout: Option<String>,
    pub default_im: Option<String>,
    pub configured_ims: Vec<String>,
    pub groups: Vec<Fcitx5GroupInfo>,
}

/// Live Fcitx5 installation, running daemon PID, profile IMs, and session environment status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5Diagnostics {
    pub binary_installed: bool,
    pub configtool_installed: bool,
    pub running_pid: Option<u32>,
    pub profile_path: PathBuf,
    pub profile_exists: bool,
    pub profile: Fcitx5ProfileSummary,
    pub env_xmodifiers: Option<String>,
    pub env_gtk_im_module: Option<String>,
    pub env_qt_im_module: Option<String>,
}

#[derive(Default)]
struct RawFcitxGroup {
    name: Option<String>,
    default_layout: Option<String>,
    default_im: Option<String>,
    items: BTreeMap<(u32, String), (Option<String>, Option<String>)>,
}

fn parse_ordered_index(key: &str) -> (u32, String) {
    match key.trim().parse::<u32>() {
        Ok(n) => (n, String::new()),
        Err(_) => (u32::MAX, key.trim().to_string()),
    }
}

/// Parse `~/.config/fcitx5/profile` INI content gracefully.
pub fn parse_fcitx5_profile(raw: &str) -> Fcitx5ProfileSummary {
    let mut raw_groups: BTreeMap<(u32, String), RawFcitxGroup> = BTreeMap::new();
    let mut group_order: BTreeMap<(u32, String), String> = BTreeMap::new();

    #[derive(Clone)]
    enum Section {
        None,
        Group((u32, String)),
        GroupItem((u32, String), (u32, String)),
        GroupOrder,
    }

    let mut section = Section::None;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = &line[1..line.len() - 1];
            if header == "GroupOrder" {
                section = Section::GroupOrder;
            } else if let Some(rest) = header.strip_prefix("Groups/") {
                if let Some((g_str, i_str)) = rest.split_once("/Items/") {
                    section = Section::GroupItem(
                        parse_ordered_index(g_str),
                        parse_ordered_index(i_str),
                    );
                } else if !rest.contains('/') {
                    section = Section::Group(parse_ordered_index(rest));
                } else {
                    section = Section::None;
                }
            } else {
                section = Section::None;
            }
            continue;
        }

        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();

        match &section {
            Section::None => {}
            Section::GroupOrder => {
                if !val.is_empty() {
                    group_order.insert(parse_ordered_index(key), val.to_string());
                }
            }
            Section::Group(g_key) => {
                let entry = raw_groups.entry(g_key.clone()).or_default();
                match key {
                    "Name" if !val.is_empty() => entry.name = Some(val.to_string()),
                    "Default Layout" if !val.is_empty() => {
                        entry.default_layout = Some(val.to_string());
                    }
                    "DefaultIM" if !val.is_empty() => entry.default_im = Some(val.to_string()),
                    _ => {}
                }
            }
            Section::GroupItem(g_key, i_key) => {
                let g_entry = raw_groups.entry(g_key.clone()).or_default();
                let item_entry = g_entry.items.entry(i_key.clone()).or_insert((None, None));
                match key {
                    "Name" if !val.is_empty() => item_entry.0 = Some(val.to_string()),
                    "Layout" if !val.is_empty() => item_entry.1 = Some(val.to_string()),
                    _ => {}
                }
            }
        }
    }

    let mut groups: Vec<Fcitx5GroupInfo> = raw_groups
        .into_iter()
        .map(|((_, fallback), g)| {
            let items = g
                .items
                .into_values()
                .filter_map(|(name_opt, layout)| {
                    name_opt.map(|name| Fcitx5InputMethodItem { name, layout })
                })
                .collect();
            Fcitx5GroupInfo {
                group_name: g.name.unwrap_or(fallback),
                default_layout: g.default_layout,
                default_im: g.default_im,
                items,
            }
        })
        .collect();

    if !group_order.is_empty() {
        let ordered_names: Vec<String> = group_order.into_values().collect();
        groups.sort_by_key(|g| {
            ordered_names
                .iter()
                .position(|n| n == &g.group_name)
                .unwrap_or(usize::MAX)
        });
    }

    let active_group = groups.first().map(|g| g.group_name.clone());
    let default_layout = groups.first().and_then(|g| g.default_layout.clone());
    let default_im = groups.first().and_then(|g| g.default_im.clone());

    let mut configured_ims = Vec::new();
    for g in &groups {
        for item in &g.items {
            if !configured_ims.iter().any(|existing| existing == &item.name) {
                configured_ims.push(item.name.clone());
            }
        }
    }

    Fcitx5ProfileSummary {
        active_group,
        default_layout,
        default_im,
        configured_ims,
        groups,
    }
}

/// Resolve `~/.config/fcitx5/profile` respecting `$XDG_CONFIG_HOME` (or UID-private `0700` dir).
pub fn default_fcitx5_profile_path() -> PathBuf {
    resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config").join("fcitx5/profile")
}

fn read_proc_real_uid(proc_pid_dir: &Path) -> Option<u32> {
    let status = read_bounded_utf8(&proc_pid_dir.join("status"), 16 * 1024)?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse::<u32>().ok();
        }
    }
    None
}

fn is_fcitx5_daemon_proc(proc_pid_dir: &Path) -> bool {
    if let Some(comm) = read_bounded_utf8(&proc_pid_dir.join("comm"), 256)
        && comm.trim() == "fcitx5"
    {
        return true;
    }
    if let Ok(bytes) =
        crate::fs_safe::read_bytes_bounded_strict(&proc_pid_dir.join("cmdline"), 64 * 1024, false)
        && let Some(first_nul) = bytes.split(|&b| b == 0).next()
        && let Ok(argv0) = std::str::from_utf8(first_nul)
    {
        let base = Path::new(argv0.trim())
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        return base == "fcitx5";
    }
    false
}

/// Scan `proc_root` for a running `fcitx5` daemon PID owned by `target_uid` (if provided).
pub fn probe_fcitx5_pid_in(proc_root: &Path, target_uid: Option<u32>) -> Option<u32> {
    let entries = fs::read_dir(proc_root).ok()?;
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let path = entry.path();
        if path.is_dir()
            && target_uid.is_none_or(|uid| read_proc_real_uid(&path) == Some(uid))
            && is_fcitx5_daemon_proc(&path)
        {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids.into_iter().next()
}

/// Return the preferred installed Fcitx5 GUI configuration binary, if any.
pub fn resolve_fcitx5_configtool_binary() -> Option<&'static str> {
    ["fcitx5-configtool", "fcitx5-config-qt"]
        .into_iter()
        .find(|bin| command_in_path(bin))
}

fn non_empty_env_var(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Inspect Fcitx5 status inside explicit `config_root` and `proc_root` directories (unit-testable).
pub fn probe_fcitx5_diagnostics_in(
    config_root: &Path,
    proc_root: &Path,
    target_uid: Option<u32>,
) -> Fcitx5Diagnostics {
    let profile_path = config_root.join("fcitx5/profile");
    let raw_profile = read_bounded_utf8(&profile_path, MAX_TEXT_FILE_BYTES);
    let profile_exists = raw_profile.is_some();
    let profile = raw_profile
        .as_deref()
        .map(parse_fcitx5_profile)
        .unwrap_or_default();

    Fcitx5Diagnostics {
        binary_installed: command_in_path("fcitx5"),
        configtool_installed: resolve_fcitx5_configtool_binary().is_some(),
        running_pid: probe_fcitx5_pid_in(proc_root, target_uid),
        profile_path,
        profile_exists,
        profile,
        env_xmodifiers: non_empty_env_var("XMODIFIERS"),
        env_gtk_im_module: non_empty_env_var("GTK_IM_MODULE"),
        env_qt_im_module: non_empty_env_var("QT_IM_MODULE"),
    }
}

/// Probe live Fcitx5 installation, running PID, and `~/.config/fcitx5/profile` input methods.
pub fn probe_fcitx5_diagnostics() -> Fcitx5Diagnostics {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    probe_fcitx5_diagnostics_in(&config_root, Path::new(PROC_ROOT_PATH), Some(effective_uid()))
}

/// Spawn `fcitx5-configtool` (or `fcitx5-config-qt`) detached in its own session.
pub fn open_fcitx5_config() -> Result<(), SystemOpsError> {
    let Some(bin) = resolve_fcitx5_configtool_binary() else {
        return Err(SystemOpsError::CommandFailed(
            "fcitx5-configtool is not installed".into(),
        ));
    };
    let mut cmd = std::process::Command::new(bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `pre_exec` runs in the forked child before `exec` and invokes only async-signal-safe `libc::setsid()`.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    let child_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(child)));
    let thread_slot = std::sync::Arc::clone(&child_slot);
    if let Err(err) = std::thread::Builder::new()
        .name("nd-fcitx5-reap".to_string())
        .stack_size(128 * 1024)
        .spawn(move || {
            let child_opt = thread_slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(mut c) = child_opt {
                let _ = c.wait();
            }
        })
    {
        // Thread creation failed (e.g. EAGAIN/RLIMIT_NPROC); kill and bounded-reap to avoid zombies.
        let child_opt = child_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut c) = child_opt {
            let _ = c.kill();
            let deadline = std::time::Instant::now() + REAP_GRACE_TIMEOUT;
            while std::time::Instant::now() < deadline {
                match c.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => std::thread::sleep(Duration::from_millis(15)),
                }
            }
        }
        return Err(SystemOpsError::Io(err));
    }
    Ok(())
}

fn resolve_bin_in_path(bin: &str) -> Option<PathBuf> {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return None;
    }
    env::split_paths(&env::var_os("PATH")?).find_map(|dir| {
        if !dir.is_absolute()
            || dir.as_os_str().as_bytes().contains(&0)
            || dir.components().any(|c| matches!(c, Component::ParentDir))
        {
            return None;
        }
        let cand = dir.join(bin);
        fs::metadata(&cand)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .then_some(cand)
    })
}

fn build_sanitized_systemctl_cmd(bin: &Path, args: &[&str]) -> Command {
    let no_ctrl = |v: &OsStr| !v.as_bytes().iter().any(|&b| b < 0x20 || b == 0x7f);
    let safe_rt = |v: &OsStr| {
        v.as_bytes().starts_with(b"/")
            && no_ctrl(v)
            && !Path::new(v)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
    };
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| safe_rt(v))
        .or_else(|| {
            let p = format!("/run/user/{}", effective_uid());
            Path::new(&p).is_dir().then_some(OsString::from(p))
        })
    {
        cmd.env("XDG_RUNTIME_DIR", dir);
    }
    if let Some(addr) = env::var_os("DBUS_SESSION_BUS_ADDRESS")
        .filter(|v| !v.as_bytes().iter().all(u8::is_ascii_whitespace) && no_ctrl(v))
    {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", addr);
    }
    cmd
}

async fn is_fcitx5_unit_active(systemctl_bin: &Path) -> bool {
    let mut cmd = build_sanitized_systemctl_cmd(
        systemctl_bin,
        &["--user", "is-active", "--quiet", "fcitx5.service"],
    );
    let Ok(mut child) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return false;
    };
    let Ok(wait_res) = tokio::time::timeout(SUBPROCESS_TIMEOUT, child.wait()).await else {
        let _ = child.start_kill();
        if tokio::time::timeout(REAP_GRACE_TIMEOUT, child.wait())
            .await
            .is_err()
        {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
        return false;
    };
    wait_res.is_ok_and(|st| st.success())
}

/// Safely restart or launch the user's `fcitx5` daemon and return its updated PID if running.
pub async fn restart_fcitx5() -> Result<Option<u32>, SystemOpsError> {
    let Some(fcitx5_bin) = resolve_bin_in_path("fcitx5") else {
        return Err(SystemOpsError::CommandFailed("fcitx5 is not installed".into()));
    };
    // Honor systemd user supervision if active (some desktop setups run `fcitx5.service`).
    let systemd_bin = match resolve_bin_in_path("systemctl") {
        Some(bin) if is_fcitx5_unit_active(&bin).await => Some(bin),
        _ => None,
    };
    let (cmd, label) = if let Some(bin) = systemd_bin {
        let args = ["--user", "restart", "fcitx5.service"];
        (build_sanitized_systemctl_cmd(&bin, &args), "systemctl restart fcitx5")
    } else {
        // Preserve session env (WAYLAND_DISPLAY/DISPLAY/DBUS/XDG_*/LANG) for the GUI IME daemon.
        let mut cmd = Command::new(fcitx5_bin);
        cmd.args(["-d", "-r"]);
        // SAFETY: `pre_exec` runs post-fork pre-exec and calls only async-signal-safe `libc::setsid()`.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        (cmd, "fcitx5 -d -r")
    };
    let output = run_command_output_bounded_async(cmd, FCITX5_RESTART_TIMEOUT, MAX_TEXT_FILE_BYTES, label)
        .await
        .map_err(|err| match err {
            PkexecError::TimedOut { .. } => SystemOpsError::CommandFailed(format!("{label} timed out")),
            PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
            other => SystemOpsError::CommandFailed(other.to_string()),
        })?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let fallback = format!("{label} exited with status {}", output.status);
        return Err(SystemOpsError::CommandFailed(if err.is_empty() { fallback } else { err }));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(probe_fcitx5_pid_in(Path::new(PROC_ROOT_PATH), Some(effective_uid())))
}
