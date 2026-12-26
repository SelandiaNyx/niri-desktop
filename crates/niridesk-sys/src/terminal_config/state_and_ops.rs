//! Terminal state persistence, `PATH`/shell/Starship probing, backup-first apply/reset
//! transactions, default-terminal switching, and detached test-window launching.
//!
//! - **What this file owns**: `load_terminal_studio_prefs[_in]`, `probe_terminal_studio_state[_in]`,
//!   `apply_terminal_studio_prefs[_in]`, `set_default_terminal_emulator[_in]`,
//!   `reset_terminal_overrides[_in]`, and `launch_test_terminal`.
//! - **Safety boundary**: Refuses to overwrite symlinked config files, writes backups under
//!   `config-backups/` prior to mutations, and invokes only async-signal-safe `libc::setsid()`
//!   inside `pre_exec`.

use std::env;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;

use serde_json::{Map, Value};

use super::alacritty_codec::{patch_alacritty_toml_imports, render_alacritty_overrides_toml};
use super::models::{
    ALACRITTY_OVERRIDES_REL, COMPONENTS_STATE_FILE, FOOT_OVERRIDES_REL, GHOSTTY_OVERRIDES_REL,
    InstalledTerminalInfo, KITTY_OVERRIDES_REL, KNOWN_SHELL_BASENAMES, MAX_CONFIG_FILE_BYTES,
    TERMINAL_STUDIO_STATE_FILE, TerminalApplyOutcome, TerminalKind, TerminalStudioPrefs,
    TerminalStudioState, is_bidi_or_format_char, sanitize_terminal_text,
};
use super::other_codecs::{
    patch_foot_ini_include, patch_ghostty_config_include, patch_kitty_conf_include,
    render_foot_overrides_ini, render_ghostty_overrides_conf, render_kitty_overrides_conf,
};
use crate::app_store_and_netsec::{parse_etc_passwd_for_uid, parse_etc_shells};
use crate::cmd_env::{SessionEnvScope, sanitized_std_command};
use crate::db::state_root_dir;
use crate::fs_safe::resolve_xdg_dir_private_fallback;
use crate::system_ops::{SystemOpsError, command_in_path, create_config_backup_bytes};

fn atomic_write_file(target: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    crate::fs_safe::atomic_write_bytes_strict(target, bytes, mode, true)
}

fn is_safe_path_str(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_control() || is_bidi_or_format_char(c))
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Option<String> {
    crate::fs_safe::read_string_bounded_strict(path, max_bytes, true).ok()
}

fn write_file_with_backup(
    target: &Path,
    backups_root: &Path,
    spec_id: &str,
    new_content: &str,
    mode: u32,
) -> Result<(), SystemOpsError> {
    match crate::fs_safe::read_bytes_bounded_strict(target, MAX_CONFIG_FILE_BYTES, true) {
        Ok(old_bytes) => {
            if old_bytes == new_content.as_bytes() {
                return Ok(());
            }
            create_config_backup_bytes(backups_root, spec_id, &old_bytes)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to overwrite symlinked or non-regular config file {}: {e}",
                target.display()
            )));
        }
        Err(e) => return Err(SystemOpsError::Io(e)),
    }
    atomic_write_file(target, new_content.as_bytes(), mode)?;
    Ok(())
}

/// Load persisted [`TerminalStudioPrefs`] from `state_root/terminal-studio.json`, returning defaults
/// cleanly if absent or malformed.
pub fn load_terminal_studio_prefs_in(state_root: &Path) -> TerminalStudioPrefs {
    let path = state_root.join(TERMINAL_STUDIO_STATE_FILE);
    read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES)
        .and_then(|raw| serde_json::from_str::<TerminalStudioPrefs>(&raw).ok())
        .and_then(|p| p.sanitized().ok())
        .unwrap_or_default()
}

/// Load persisted [`TerminalStudioPrefs`] from `$XDG_STATE_HOME/niridesk/terminal-studio.json`.
pub fn load_terminal_studio_prefs() -> TerminalStudioPrefs {
    load_terminal_studio_prefs_in(&state_root_dir())
}

fn read_components_terminal_pref(state_root: &Path) -> Option<String> {
    let path = state_root.join(COMPONENTS_STATE_FILE);
    let raw = read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES)?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("terminal")?
        .as_str()
        .map(sanitize_terminal_text)
        .filter(|s| !s.is_empty())
}

fn query_xdg_default_terminal() -> Option<String> {
    let mut cmd = sanitized_std_command("xdg-mime", SessionEnvScope::UserBus).ok()?;
    cmd.args(["query", "default", "x-scheme-handler/terminal"]);
    let out = crate::polkit::run_command_output_bounded_sync(
        cmd,
        std::time::Duration::from_secs(2),
        1024,
        "xdg-mime",
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = sanitize_terminal_text(&String::from_utf8_lossy(&out.stdout));
    if val.is_empty() { None } else { Some(val) }
}

fn resolve_current_login_shell() -> Option<String> {
    if let Some(shell) = env::var_os("SHELL")
        .and_then(|s| s.into_string().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| is_safe_path_str(s))
    {
        return Some(shell);
    }
    // SAFETY: `libc::geteuid()` is a thread-safe, infallible POSIX syscall.
    let euid = unsafe { libc::geteuid() };
    let passwd_raw =
        crate::fs_safe::read_string_bounded_strict(Path::new("/etc/passwd"), 512 * 1024, false)
            .ok()?;
    parse_etc_passwd_for_uid(&passwd_raw, euid)
        .map(|(_user, _real_name, shell)| shell)
        .filter(|s| is_safe_path_str(s))
}

fn discover_installed_shells_from(etc_shells_raw: &str) -> Vec<String> {
    let all = parse_etc_shells(etc_shells_raw);
    let mut matched = Vec::new();
    for shell_path in all {
        let base = Path::new(&shell_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if KNOWN_SHELL_BASENAMES.contains(&base) && !matched.contains(&shell_path) {
            matched.push(shell_path);
        }
    }
    matched
}

/// Probe installed terminals, active default, saved preferences, shells, and Starship inside
/// explicit filesystem roots (100% unit-testable).
pub fn probe_terminal_studio_state_in(
    config_root: &Path,
    state_root: &Path,
    etc_shells_path: &Path,
) -> TerminalStudioState {
    let prefs = load_terminal_studio_prefs_in(state_root);
    let comp_pref = read_components_terminal_pref(state_root);
    let xdg_pref = comp_pref.is_none().then(query_xdg_default_terminal).flatten();

    let mut terminals = Vec::with_capacity(TerminalKind::ALL.len());
    for kind in TerminalKind::ALL {
        let installed = command_in_path(kind.binary_name());
        let config_path = kind.config_rel_path().map(|rel| config_root.join(rel));
        let override_path = kind.override_rel_path().map(|rel| config_root.join(rel));
        let override_active = override_path.as_ref().is_some_and(|p| p.is_file());
        terminals.push(InstalledTerminalInfo {
            kind,
            binary: kind.binary_name().to_string(),
            display_name: kind.display_name().to_string(),
            installed,
            is_default: false,
            supports_overrides: kind.supports_overrides(),
            supports_live_reload: kind.supports_live_reload(),
            config_path,
            override_path,
            override_active,
        });
    }

    let raw_default = comp_pref.or(xdg_pref);
    let mut active_default = raw_default
        .as_deref()
        .and_then(TerminalKind::from_identifier);
    if active_default.is_none() {
        active_default = terminals.iter().find(|t| t.installed).map(|t| t.kind);
    }
    if let Some(def) = active_default {
        for item in &mut terminals {
            item.is_default = item.kind == def;
        }
    }

    let installed_shells = read_bounded_utf8(etc_shells_path, MAX_CONFIG_FILE_BYTES)
        .as_deref()
        .map(discover_installed_shells_from)
        .unwrap_or_default();

    let starship_config_path = config_root.join("starship.toml");
    let starship_config_exists = starship_config_path.is_file();

    TerminalStudioState {
        terminals,
        active_default,
        active_default_raw: raw_default,
        prefs,
        installed_shells,
        current_shell: resolve_current_login_shell(),
        starship_installed: command_in_path("starship"),
        starship_config_exists,
        starship_config_path,
    }
}

/// Probe the live terminal & shell studio state for the current user session.
pub fn probe_terminal_studio_state() -> TerminalStudioState {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    probe_terminal_studio_state_in(&config_root, &state_root_dir(), Path::new("/etc/shells"))
}

/// Atomically persist `prefs` into `state_root/terminal-studio.json` and materialize isolated
/// overrides for each terminal in `targets`.
pub fn apply_terminal_studio_prefs_in(
    config_root: &Path,
    state_root: &Path,
    backups_root: &Path,
    prefs: &TerminalStudioPrefs,
    targets: &[TerminalKind],
) -> Result<TerminalApplyOutcome, SystemOpsError> {
    let clean = prefs.sanitized()?;
    let state_file_path = state_root.join(TERMINAL_STUDIO_STATE_FILE);
    let state_json = serde_json::to_string_pretty(&clean)?;
    atomic_write_file(&state_file_path, state_json.as_bytes(), 0o600)?;

    let mut applied = Vec::new();
    for &kind in targets {
        if !kind.supports_overrides() {
            continue;
        }
        match kind {
            TerminalKind::Alacritty => {
                let ov_path = config_root.join(ALACRITTY_OVERRIDES_REL);
                let ov_toml = render_alacritty_overrides_toml(&clean)?;
                write_file_with_backup(&ov_path, backups_root, "alacritty.overrides", &ov_toml, 0o644)?;

                let main_path = config_root.join("alacritty/alacritty.toml");
                let existing = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
                let patched = patch_alacritty_toml_imports(&existing, clean.follow_niridesk_theme, true);
                write_file_with_backup(&main_path, backups_root, "alacritty.toml", &patched, 0o644)?;
                applied.push(kind);
            }
            TerminalKind::Foot => {
                let ov_path = config_root.join(FOOT_OVERRIDES_REL);
                let ov_ini = render_foot_overrides_ini(&clean)?;
                write_file_with_backup(&ov_path, backups_root, "foot.overrides", &ov_ini, 0o644)?;

                let main_path = config_root.join("foot/foot.ini");
                let existing = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
                let ov_path_str = ov_path.to_string_lossy().into_owned();
                if !is_safe_path_str(&ov_path_str) {
                    return Err(SystemOpsError::Validation(
                        "foot override path contains disallowed control or Bidi characters".into(),
                    ));
                }
                let patched = patch_foot_ini_include(&existing, &ov_path_str, true);
                write_file_with_backup(&main_path, backups_root, "foot.ini", &patched, 0o644)?;
                applied.push(kind);
            }
            TerminalKind::Kitty => {
                let ov_path = config_root.join(KITTY_OVERRIDES_REL);
                let ov_conf = render_kitty_overrides_conf(&clean)?;
                write_file_with_backup(&ov_path, backups_root, "kitty.overrides", &ov_conf, 0o644)?;

                let main_path = config_root.join("kitty/kitty.conf");
                let existing = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
                let patched = patch_kitty_conf_include(&existing, true);
                write_file_with_backup(&main_path, backups_root, "kitty.conf", &patched, 0o644)?;
                applied.push(kind);
            }
            TerminalKind::Ghostty => {
                let ov_path = config_root.join(GHOSTTY_OVERRIDES_REL);
                let ov_conf = render_ghostty_overrides_conf(&clean)?;
                write_file_with_backup(&ov_path, backups_root, "ghostty.overrides", &ov_conf, 0o644)?;

                let main_path = config_root.join("ghostty/config");
                let existing = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
                let patched = patch_ghostty_config_include(&existing, true);
                write_file_with_backup(&main_path, backups_root, "ghostty.config", &patched, 0o644)?;
                applied.push(kind);
            }
            TerminalKind::WezTerm | TerminalKind::Konsole | TerminalKind::GnomeTerminal => {}
        }
    }

    Ok(TerminalApplyOutcome {
        applied_terminals: applied,
        state_file_path,
    })
}

/// Persist `prefs` and materialize isolated overrides for every installed override-capable terminal.
pub fn apply_terminal_studio_prefs(
    prefs: &TerminalStudioPrefs,
) -> Result<TerminalApplyOutcome, SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let state_root = state_root_dir();
    let backups_root = state_root.join("config-backups");
    let targets: Vec<TerminalKind> = TerminalKind::ALL
        .into_iter()
        .filter(|k| k.supports_overrides() && command_in_path(k.binary_name()))
        .collect();
    apply_terminal_studio_prefs_in(&config_root, &state_root, &backups_root, prefs, &targets)
}

/// Atomically update `"terminal"` inside `state_root/components.json` while preserving all other
/// component keys (so `niridesk-ctl launch terminal` / `Mod+Return` switches immediately).
pub fn set_default_terminal_emulator_in(
    state_root: &Path,
    backups_root: &Path,
    kind: TerminalKind,
) -> Result<(), SystemOpsError> {
    let path = state_root.join(COMPONENTS_STATE_FILE);
    let mut obj: Map<String, Value> = read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES)
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    obj.insert(
        "terminal".to_string(),
        Value::String(kind.binary_name().to_string()),
    );
    let serialized = serde_json::to_string_pretty(&Value::Object(obj))?;
    write_file_with_backup(&path, backups_root, "niridesk.components", &serialized, 0o600)
}

/// Set the default terminal emulator in `$XDG_STATE_HOME/niridesk/components.json`.
pub fn set_default_terminal_emulator(kind: TerminalKind) -> Result<(), SystemOpsError> {
    let state_root = state_root_dir();
    let backups_root = state_root.join("config-backups");
    set_default_terminal_emulator_in(&state_root, &backups_root, kind)
}

/// Remove the isolated override drop-in for `kind` (backing it up first), cleanly remove its
/// managed include directive from the terminal's main config file while preserving existing
/// theme import preference and user lines, and reset persisted `terminal-studio.json` prefs.
pub fn reset_terminal_overrides_in(
    config_root: &Path,
    state_root: &Path,
    backups_root: &Path,
    kind: TerminalKind,
) -> Result<(), SystemOpsError> {
    if !kind.supports_overrides() {
        return Ok(());
    }
    let state_file = state_root.join(TERMINAL_STUDIO_STATE_FILE);
    let prev_follow_theme = load_terminal_studio_prefs_in(state_root).follow_niridesk_theme;
    if let Ok(old_bytes) =
        crate::fs_safe::read_bytes_bounded_strict(&state_file, MAX_CONFIG_FILE_BYTES, true)
    {
        create_config_backup_bytes(backups_root, "terminal-studio.reset", &old_bytes)?;
        let defaults = TerminalStudioPrefs {
            follow_niridesk_theme: prev_follow_theme,
            ..TerminalStudioPrefs::default()
        };
        let json = serde_json::to_string_pretty(&defaults)?;
        atomic_write_file(&state_file, json.as_bytes(), 0o600)?;
    }
    if let Some(ov_rel) = kind.override_rel_path() {
        let ov_path = config_root.join(ov_rel);
        if let Ok(old_bytes) =
            crate::fs_safe::read_bytes_bounded_strict(&ov_path, MAX_CONFIG_FILE_BYTES, true)
        {
            create_config_backup_bytes(
                backups_root,
                &format!("{}.overrides.reset", kind.binary_name()),
                &old_bytes,
            )?;
            fs::remove_file(&ov_path)?;
        }
    }

    match kind {
        TerminalKind::Alacritty => {
            let main_path = config_root.join("alacritty/alacritty.toml");
            if let Some(existing) = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES) {
                let keep_theme = prev_follow_theme || existing.contains("niri/theme/alacritty.toml");
                let patched = patch_alacritty_toml_imports(&existing, keep_theme, false);
                write_file_with_backup(&main_path, backups_root, "alacritty.toml", &patched, 0o644)?;
            }
        }
        TerminalKind::Foot => {
            let main_path = config_root.join("foot/foot.ini");
            if let Some(existing) = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES) {
                let ov_str = config_root
                    .join(FOOT_OVERRIDES_REL)
                    .to_string_lossy()
                    .into_owned();
                let patched = patch_foot_ini_include(&existing, &ov_str, false);
                write_file_with_backup(&main_path, backups_root, "foot.ini", &patched, 0o644)?;
            }
        }
        TerminalKind::Kitty => {
            let main_path = config_root.join("kitty/kitty.conf");
            if let Some(existing) = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES) {
                let patched = patch_kitty_conf_include(&existing, false);
                write_file_with_backup(&main_path, backups_root, "kitty.conf", &patched, 0o644)?;
            }
        }
        TerminalKind::Ghostty => {
            let main_path = config_root.join("ghostty/config");
            if let Some(existing) = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES) {
                let patched = patch_ghostty_config_include(&existing, false);
                write_file_with_backup(&main_path, backups_root, "ghostty.config", &patched, 0o644)?;
            }
        }
        TerminalKind::WezTerm | TerminalKind::Konsole | TerminalKind::GnomeTerminal => {}
    }
    Ok(())
}

/// Reset NiriDesk overrides for `kind` under `$XDG_CONFIG_HOME` with backup.
pub fn reset_terminal_overrides(kind: TerminalKind) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let state_root = state_root_dir();
    let backups_root = state_root.join("config-backups");
    reset_terminal_overrides_in(&config_root, &state_root, &backups_root, kind)
}

/// Spawn a detached test window for `kind` in its own POSIX session.
pub fn launch_test_terminal(kind: TerminalKind) -> Result<(), SystemOpsError> {
    let bin = kind.binary_name();
    let mut cmd = sanitized_std_command(bin, SessionEnvScope::WaylandSession).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            SystemOpsError::CommandFailed(format!("terminal emulator '{bin}' is not installed"))
        } else {
            SystemOpsError::Io(err)
        }
    })?;
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: `pre_exec` runs post-fork pre-exec and invokes only async-signal-safe `libc::setsid()`.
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
        .name("nd-term-reap".to_string())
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
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
            while std::time::Instant::now() < deadline {
                match c.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => std::thread::sleep(std::time::Duration::from_millis(15)),
                }
            }
        }
        return Err(SystemOpsError::Io(err));
    }
    Ok(())
}
