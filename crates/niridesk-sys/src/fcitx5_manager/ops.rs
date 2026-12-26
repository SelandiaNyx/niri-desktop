//! Fcitx5 Persistence Operations, Electron Wayland IME Flags, State Probe & Safe Reload
//! (`fcitx5_manager::ops`).
//!
//! - **What this file owns**: Backed-up disk writers for `profile`/`config`/`classicui.conf`/
//!   `pinyin.conf`/`cloudpinyin.conf`, isolated marked-block management for
//!   `{electron,chromium,chrome}-flags.conf`, full-state aggregation, safe `fcitx5-remote -r`
//!   reload with restart fallback, and one-click ready setup.
//! - **Safety boundaries**: Refuses destructive stripping when `# BEGIN` lacks a matching `# END`;
//!   caps reads at `256 KiB`; never modifies live `$HOME` inside unit tests.

use std::env;
use std::path::Path;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::db::state_root_dir;
use crate::fs_safe::resolve_xdg_dir_private_fallback;
use crate::input_devices::{probe_fcitx5_diagnostics_in, probe_fcitx5_pid_in, restart_fcitx5};
use crate::polkit::run_command_output_bounded_async;
use crate::system_ops::{SystemOpsError, command_in_path};

use super::config_codec::{
    parse_fcitx5_core_config, parse_fcitx5_pinyin_config, parse_fcitx5_ui_config,
    render_fcitx5_core_config, render_fcitx5_pinyin_configs, render_fcitx5_profile_ims,
    render_fcitx5_ui_config,
};
use super::discovery::{
    probe_fcitx5_installed_packages_in, read_bounded_utf8, scan_available_fcitx5_ims_in,
};
use super::ini_primitives::write_file_with_backup;
use super::models::{
    ElectronWaylandImeStatus, Fcitx5CoreConfig, Fcitx5FullState, Fcitx5PinyinConfig,
    Fcitx5ReadyPresetOutcome, Fcitx5ShareInputState, Fcitx5UiConfig,
};
use super::{
    ELECTRON_FLAGS_FILENAMES, ELECTRON_IME_BEGIN_MARKER, ELECTRON_IME_END_MARKER,
    ELECTRON_WAYLAND_IME_FLAGS, FCITX5_REMOTE_TIMEOUT, FCITX5_SYSTEM_IM_DIR,
    MAX_CONFIG_FILE_BYTES, PACMAN_LOCAL_DB_ROOT, PROC_ROOT_PATH,
};

/// Save `ims` into `<config_root>/fcitx5/profile` with backup into `backups_root`.
pub fn save_fcitx5_profile_ims_in(
    config_root: &Path,
    backups_root: &Path,
    ims: &[String],
    default_layout: &str,
) -> Result<(), SystemOpsError> {
    let target = config_root.join("fcitx5/profile");
    let existing = read_bounded_utf8(&target, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let rendered = render_fcitx5_profile_ims(&existing, ims, default_layout)?;
    write_file_with_backup(&target, backups_root, "fcitx5.profile", &rendered)
}

/// Save `ims` into `~/.config/fcitx5/profile` with backup.
pub fn save_fcitx5_profile_ims(ims: &[String], default_layout: &str) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    save_fcitx5_profile_ims_in(&config_root, &backups_root, ims, default_layout)
}

/// Save [`Fcitx5CoreConfig`] into `<config_root>/fcitx5/config` with backup into `backups_root`.
pub fn save_fcitx5_core_config_in(
    config_root: &Path,
    backups_root: &Path,
    cfg: &Fcitx5CoreConfig,
) -> Result<(), SystemOpsError> {
    let target = config_root.join("fcitx5/config");
    let existing = read_bounded_utf8(&target, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let rendered = render_fcitx5_core_config(&existing, cfg)?;
    write_file_with_backup(&target, backups_root, "fcitx5.config", &rendered)
}

/// Save [`Fcitx5CoreConfig`] into `~/.config/fcitx5/config` with backup.
pub fn save_fcitx5_core_config(cfg: &Fcitx5CoreConfig) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    save_fcitx5_core_config_in(&config_root, &backups_root, cfg)
}

/// Save [`Fcitx5UiConfig`] into `<config_root>/fcitx5/conf/classicui.conf` with backup.
pub fn save_fcitx5_ui_config_in(
    config_root: &Path,
    backups_root: &Path,
    cfg: &Fcitx5UiConfig,
) -> Result<(), SystemOpsError> {
    let target = config_root.join("fcitx5/conf/classicui.conf");
    let existing = read_bounded_utf8(&target, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let rendered = render_fcitx5_ui_config(&existing, cfg)?;
    write_file_with_backup(&target, backups_root, "fcitx5.classicui", &rendered)
}

/// Save [`Fcitx5UiConfig`] into `~/.config/fcitx5/conf/classicui.conf` with backup.
pub fn save_fcitx5_ui_config(cfg: &Fcitx5UiConfig) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    save_fcitx5_ui_config_in(&config_root, &backups_root, cfg)
}

/// Save [`Fcitx5PinyinConfig`] into `conf/pinyin.conf` and `conf/cloudpinyin.conf` with backup.
pub fn save_fcitx5_pinyin_config_in(
    config_root: &Path,
    backups_root: &Path,
    cfg: &Fcitx5PinyinConfig,
) -> Result<(), SystemOpsError> {
    let pinyin_path = config_root.join("fcitx5/conf/pinyin.conf");
    let cloud_path = config_root.join("fcitx5/conf/cloudpinyin.conf");
    let existing_pinyin =
        read_bounded_utf8(&pinyin_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let existing_cloud = read_bounded_utf8(&cloud_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let (pinyin_out, cloud_out) =
        render_fcitx5_pinyin_configs(&existing_pinyin, &existing_cloud, cfg)?;
    write_file_with_backup(&pinyin_path, backups_root, "fcitx5.pinyin", &pinyin_out)?;
    write_file_with_backup(&cloud_path, backups_root, "fcitx5.cloudpinyin", &cloud_out)
}

/// Save [`Fcitx5PinyinConfig`] into `~/.config/fcitx5/conf/{pinyin,cloudpinyin}.conf` with backup.
pub fn save_fcitx5_pinyin_config(cfg: &Fcitx5PinyinConfig) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    save_fcitx5_pinyin_config_in(&config_root, &backups_root, cfg)
}

/// Non-destructively insert, update, or remove the isolated NiriDesk Wayland IME block inside an
/// Electron/Chromium `*-flags.conf` file while preserving every other user flag and comment.
///
/// If `# BEGIN` is present without a matching `# END`, refuses destructive stripping and keeps
/// every user line intact.
pub fn patch_electron_wayland_ime_flags_text(existing: &str, enabled: bool) -> String {
    let lines: Vec<&str> = existing.lines().collect();
    let begin_idx = lines
        .iter()
        .position(|l| l.trim() == ELECTRON_IME_BEGIN_MARKER);
    let end_idx = begin_idx.and_then(|b| {
        lines[b + 1..]
            .iter()
            .position(|l| l.trim() == ELECTRON_IME_END_MARKER)
            .map(|rel| b + 1 + rel)
    });

    let mut kept_lines: Vec<&str> = if let (Some(b), Some(e)) = (begin_idx, end_idx) {
        lines
            .iter()
            .enumerate()
            .filter(|(idx, _)| *idx < b || *idx > e)
            .map(|(_, l)| *l)
            .collect()
    } else if begin_idx.is_some() {
        // Unbalanced BEGIN marker without END: NEVER wipe user flags to EOF!
        if !enabled {
            return if existing.ends_with('\n') || existing.is_empty() {
                existing.to_string()
            } else {
                format!("{existing}\n")
            };
        }
        lines.into_iter().collect()
    } else {
        lines
            .into_iter()
            .filter(|l| l.trim() != ELECTRON_IME_END_MARKER)
            .collect()
    };

    // Trim trailing empty lines before conditionally appending the managed block.
    while kept_lines.last().is_some_and(|l| l.trim().is_empty()) {
        kept_lines.pop();
    }

    let mut out = kept_lines.join("\n");
    if enabled {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(ELECTRON_IME_BEGIN_MARKER);
        out.push('\n');
        for flag in ELECTRON_WAYLAND_IME_FLAGS {
            out.push_str(flag);
            out.push('\n');
        }
        out.push_str(ELECTRON_IME_END_MARKER);
        out.push('\n');
    } else if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn flags_text_has_wayland_ime(raw: &str) -> bool {
    let has_enable = raw.lines().any(|l| l.trim() == "--enable-wayland-ime");
    let has_v3 = raw
        .lines()
        .any(|l| l.trim() == "--wayland-text-input-version=3");
    has_enable && has_v3
}

/// Probe Electron/Chromium/Chrome Wayland IME flag status inside `config_root`.
pub fn probe_electron_wayland_ime_flags_in(config_root: &Path) -> ElectronWaylandImeStatus {
    let mut states = [false; 3];
    let mut managed_paths = Vec::with_capacity(ELECTRON_FLAGS_FILENAMES.len());
    for (idx, filename) in ELECTRON_FLAGS_FILENAMES.iter().enumerate() {
        let path = config_root.join(filename);
        if let Some(raw) = read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES) {
            states[idx] = flags_text_has_wayland_ime(&raw);
        }
        managed_paths.push(path);
    }
    ElectronWaylandImeStatus {
        enabled: states.iter().all(|&b| b),
        electron_flags_enabled: states[0],
        chromium_flags_enabled: states[1],
        chrome_flags_enabled: states[2],
        managed_paths,
    }
}

/// Enable or disable the isolated NiriDesk Wayland IME block across user Electron/Chromium/Chrome
/// flag files inside `config_root` (creating backups in `backups_root` before overwriting).
pub fn set_electron_wayland_ime_flags_in(
    config_root: &Path,
    backups_root: &Path,
    enabled: bool,
) -> Result<ElectronWaylandImeStatus, SystemOpsError> {
    for filename in ELECTRON_FLAGS_FILENAMES {
        let target = config_root.join(filename);
        let existing_opt = read_bounded_utf8(&target, MAX_CONFIG_FILE_BYTES);
        if !enabled && existing_opt.is_none() {
            continue;
        }
        let existing = existing_opt.unwrap_or_default();
        let patched = patch_electron_wayland_ime_flags_text(&existing, enabled);
        let spec_id = format!("fcitx5.{filename}");
        if !enabled && patched.is_empty() && existing.is_empty() {
            continue;
        }
        write_file_with_backup(&target, backups_root, &spec_id, &patched)?;
    }
    Ok(probe_electron_wayland_ime_flags_in(config_root))
}

/// Enable or disable Electron/Chromium/Chrome Wayland IME flags under `$XDG_CONFIG_HOME`.
pub fn set_electron_wayland_ime_flags(
    enabled: bool,
) -> Result<ElectronWaylandImeStatus, SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    set_electron_wayland_ime_flags_in(&config_root, &backups_root, enabled)
}

/// Collect the full Fcitx5 state inside explicit filesystem roots (100% unit-testable).
pub fn probe_fcitx5_full_state_in(
    config_root: &Path,
    proc_root: &Path,
    target_uid: Option<u32>,
    pacman_local_db_root: &Path,
    system_im_dir: &Path,
) -> Fcitx5FullState {
    let diagnostics = probe_fcitx5_diagnostics_in(config_root, proc_root, target_uid);
    let installed_packages = probe_fcitx5_installed_packages_in(pacman_local_db_root);
    let available_ims = scan_available_fcitx5_ims_in(system_im_dir);

    let core = read_bounded_utf8(&config_root.join("fcitx5/config"), MAX_CONFIG_FILE_BYTES)
        .as_deref()
        .map(parse_fcitx5_core_config)
        .unwrap_or_default();

    let ui = read_bounded_utf8(
        &config_root.join("fcitx5/conf/classicui.conf"),
        MAX_CONFIG_FILE_BYTES,
    )
    .as_deref()
    .map(parse_fcitx5_ui_config)
    .unwrap_or_default();

    let pinyin_raw = read_bounded_utf8(
        &config_root.join("fcitx5/conf/pinyin.conf"),
        MAX_CONFIG_FILE_BYTES,
    );
    let cloud_raw = read_bounded_utf8(
        &config_root.join("fcitx5/conf/cloudpinyin.conf"),
        MAX_CONFIG_FILE_BYTES,
    );
    let pinyin_available = installed_packages.fcitx5_chinese_addons
        || available_ims.iter().any(|im| im.id == "pinyin")
        || pinyin_raw.is_some();
    let pinyin = parse_fcitx5_pinyin_config(
        pinyin_raw.as_deref(),
        cloud_raw.as_deref(),
        pinyin_available,
    );

    let electron_status = probe_electron_wayland_ime_flags_in(config_root);
    let wayland_session = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let xmod_fcitx = diagnostics
        .env_xmodifiers
        .as_deref()
        .is_some_and(|v| v.to_ascii_lowercase().contains("fcitx"));
    let wayland_env_ready = wayland_session && xmod_fcitx;

    Fcitx5FullState {
        diagnostics,
        installed_packages,
        available_ims,
        core,
        ui,
        pinyin,
        electron_ime_flags_enabled: electron_status.enabled,
        wayland_env_ready,
    }
}

/// Probe the live Fcitx5 full state for the current user session.
pub fn probe_fcitx5_full_state() -> Fcitx5FullState {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    // SAFETY: `libc::geteuid()` is an infallible, thread-safe POSIX syscall.
    let euid = unsafe { libc::geteuid() };
    probe_fcitx5_full_state_in(
        &config_root,
        Path::new(PROC_ROOT_PATH),
        Some(euid),
        Path::new(PACMAN_LOCAL_DB_ROOT),
        Path::new(FCITX5_SYSTEM_IM_DIR),
    )
}

const MAX_FCITX5_REMOTE_OUTPUT_BYTES: usize = 256 * 1024;

/// Reload a running `fcitx5` daemon via `fcitx5-remote -r` when active (avoiding stale-memory
/// overwrites on exit), or fall back to [`restart_fcitx5`] when stopped or `fcitx5-remote` is absent.
pub async fn reload_or_restart_fcitx5() -> Result<Option<u32>, SystemOpsError> {
    // SAFETY: `libc::geteuid()` is an infallible, thread-safe POSIX syscall.
    let euid = unsafe { libc::geteuid() };
    let running_pid = probe_fcitx5_pid_in(Path::new(PROC_ROOT_PATH), Some(euid));

    if running_pid.is_some()
        && let Ok(mut remote_cmd) =
            sanitized_tokio_command("fcitx5-remote", SessionEnvScope::UserBus)
    {
        remote_cmd.arg("-r");
        // `sanitized_tokio_command` clears env and forwards only validated `UserBus` variables
        // (`DBUS_SESSION_BUS_ADDRESS`, `XDG_RUNTIME_DIR`) so `fcitx5-remote` reaches the running
        // user daemon; bounded runner handles stdio + kill_on_drop + timeout.
        let out = run_command_output_bounded_async(
            remote_cmd,
            FCITX5_REMOTE_TIMEOUT,
            MAX_FCITX5_REMOTE_OUTPUT_BYTES,
            "fcitx5-remote -r",
        )
        .await;

        if let Ok(output) = out
            && output.status.success()
        {
            return Ok(probe_fcitx5_pid_in(Path::new(PROC_ROOT_PATH), Some(euid)));
        }
    }

    restart_fcitx5().await
}

/// Write NiriDesk's recommended ready-to-type Fcitx5 profile, core, UI, and Electron Wayland IME
/// configs into explicit directories (unit-testable without spawning `fcitx5`).
pub fn apply_fcitx5_ready_preset_in(
    config_root: &Path,
    backups_root: &Path,
    prefer_rime: bool,
) -> Result<(String, ElectronWaylandImeStatus), SystemOpsError> {
    let selected_im = if prefer_rime { "rime" } else { "pinyin" }.to_string();
    let ims = vec!["keyboard-us".to_string(), selected_im.clone()];
    save_fcitx5_profile_ims_in(config_root, backups_root, &ims, "us")?;

    let core = Fcitx5CoreConfig {
        trigger_keys: vec!["Control+space".to_string()],
        share_input_state: Fcitx5ShareInputState::Program,
        page_size: 7,
        preedit_enabled_by_default: true,
        show_im_info_on_focus: true,
        active_by_default: false,
    };
    save_fcitx5_core_config_in(config_root, backups_root, &core)?;

    // Preserve any user-chosen ClassicUI font while standardizing crisp Wayland DPI + theme defaults.
    let existing_ui = read_bounded_utf8(
        &config_root.join("fcitx5/conf/classicui.conf"),
        MAX_CONFIG_FILE_BYTES,
    )
    .as_deref()
    .map(parse_fcitx5_ui_config)
    .unwrap_or_default();
    let ui = Fcitx5UiConfig {
        vertical_candidate_list: false,
        theme: "niridesk".to_string(),
        font: existing_ui.font,
        per_screen_dpi: true,
        enable_fractional_scale: true,
        prefer_text_icon: false,
        use_im_lang_for_text: true,
    };
    save_fcitx5_ui_config_in(config_root, backups_root, &ui)?;

    let electron_flags = set_electron_wayland_ime_flags_in(config_root, backups_root, true)?;
    Ok((selected_im, electron_flags))
}

/// One-click ready setup: configures profile (`keyboard-us` + `rime` or `pinyin`), sane core/UI
/// defaults, enables Electron Wayland IME flags, and reloads or starts `fcitx5`.
pub async fn apply_fcitx5_ready_preset(
    prefer_rime: bool,
) -> Result<Fcitx5ReadyPresetOutcome, SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    let (selected_im, electron_flags) = tokio::task::spawn_blocking(move || {
        apply_fcitx5_ready_preset_in(&config_root, &backups_root, prefer_rime)
    })
    .await
    .map_err(|err| SystemOpsError::CommandFailed(format!("fcitx5 preset task failed: {err}")))??;

    let running_pid = if command_in_path("fcitx5") {
        reload_or_restart_fcitx5().await.ok().flatten()
    } else {
        None
    };

    Ok(Fcitx5ReadyPresetOutcome {
        selected_im,
        running_pid,
        electron_flags,
    })
}
