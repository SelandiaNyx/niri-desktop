//! Fcitx5 Persistence Operations, Electron Wayland IME Flags, State Probe & Safe Reload
//! (`fcitx5_manager::ops`).
//!
//! Legacy entry points funnel into the typed, bounded batch writer. A
//! recipient switch or new cloud upload needs a separate explicit review.
//! The compatibility reload API never restarts an active daemon.

use std::env;
use std::path::Path;

use crate::input_devices::probe_fcitx5_diagnostics_in;
use crate::system_ops::SystemOpsError;

use super::config_codec::{parse_fcitx5_core_config, parse_fcitx5_ui_config};
use super::discovery::{
    probe_fcitx5_installed_packages_in, read_bounded_utf8, scan_available_fcitx5_ims_in,
};
use super::models::{
    ElectronWaylandImeStatus, Fcitx5CoreConfig, Fcitx5FullState, Fcitx5PinyinConfig,
    Fcitx5ReadyPresetOutcome, Fcitx5UiConfig,
};
use super::{
    ELECTRON_FLAGS_FILENAMES, ELECTRON_IME_BEGIN_MARKER, ELECTRON_IME_END_MARKER,
    ELECTRON_WAYLAND_IME_FLAGS, Fcitx5Edit, Fcitx5Snapshot, MAX_CONFIG_FILE_BYTES,
};

fn commit(snapshot: &Fcitx5Snapshot, edit: Fcitx5Edit) -> Result<(), SystemOpsError> {
    let review = snapshot.review(edit)?;
    if review.cloud_recipient()?.is_some() {
        return Err(SystemOpsError::PermissionDenied(
            "cloud input requires confirmation".into(),
        ));
    }
    Ok(review.commit()?)
}

fn profile(ims: &[String], layout: &str) -> Fcitx5Edit {
    Fcitx5Edit::Profile {
        ims: ims.to_owned(),
        layout: layout.into(),
        default: None,
    }
}

pub fn save_fcitx5_profile_ims_in(
    root: &Path,
    backups: &Path,
    ims: &[String],
    layout: &str,
) -> Result<(), SystemOpsError> {
    commit(&Fcitx5Snapshot::at(root, backups), profile(ims, layout))
}

pub fn save_fcitx5_profile_ims(ims: &[String], layout: &str) -> Result<(), SystemOpsError> {
    commit(&Fcitx5Snapshot::open()?, profile(ims, layout))
}

pub fn save_fcitx5_core_config_in(
    root: &Path,
    backups: &Path,
    cfg: &Fcitx5CoreConfig,
) -> Result<(), SystemOpsError> {
    commit(
        &Fcitx5Snapshot::at(root, backups),
        Fcitx5Edit::Core(cfg.clone()),
    )
}

pub fn save_fcitx5_core_config(cfg: &Fcitx5CoreConfig) -> Result<(), SystemOpsError> {
    commit(&Fcitx5Snapshot::open()?, Fcitx5Edit::Core(cfg.clone()))
}

fn panel(cfg: &Fcitx5UiConfig) -> Fcitx5Edit {
    Fcitx5Edit::Panel {
        ui: cfg.clone(),
        page_size: None,
    }
}

pub fn save_fcitx5_ui_config_in(
    root: &Path,
    backups: &Path,
    cfg: &Fcitx5UiConfig,
) -> Result<(), SystemOpsError> {
    commit(&Fcitx5Snapshot::at(root, backups), panel(cfg))
}

pub fn save_fcitx5_ui_config(cfg: &Fcitx5UiConfig) -> Result<(), SystemOpsError> {
    commit(&Fcitx5Snapshot::open()?, panel(cfg))
}

pub fn save_fcitx5_pinyin_config_in(
    root: &Path,
    backups: &Path,
    cfg: &Fcitx5PinyinConfig,
) -> Result<(), SystemOpsError> {
    commit(
        &Fcitx5Snapshot::at(root, backups),
        Fcitx5Edit::Pinyin(cfg.clone()),
    )
}

pub fn save_fcitx5_pinyin_config(cfg: &Fcitx5PinyinConfig) -> Result<(), SystemOpsError> {
    commit(&Fcitx5Snapshot::open()?, Fcitx5Edit::Pinyin(cfg.clone()))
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
    commit(
        &Fcitx5Snapshot::at(config_root, backups_root),
        Fcitx5Edit::Electron(enabled),
    )?;
    Ok(probe_electron_wayland_ime_flags_in(config_root))
}

pub fn set_electron_wayland_ime_flags(
    enabled: bool,
) -> Result<ElectronWaylandImeStatus, SystemOpsError> {
    let snapshot = Fcitx5Snapshot::open()?;
    commit(&snapshot, Fcitx5Edit::Electron(enabled))?;
    Ok(probe_electron_wayland_ime_flags_in(snapshot.root()))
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
    let pinyin = super::batch::pinyin::effective(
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
    Fcitx5Snapshot::probe().0
}

/// Kept for existing callers. Only requests a core reload if already running.
/// A failed reload is not permission to terminate or start a daemon.
pub async fn reload_or_restart_fcitx5() -> Result<Option<u32>, SystemOpsError> {
    Ok(super::batch::runtime::reload().await?)
}

pub fn apply_fcitx5_ready_preset_in(
    config_root: &Path,
    backups_root: &Path,
    prefer_rime: bool,
) -> Result<(String, ElectronWaylandImeStatus), SystemOpsError> {
    let snapshot = Fcitx5Snapshot::at(config_root, backups_root);
    commit(&snapshot, Fcitx5Edit::Ready { prefer_rime })?;
    Ok((
        (if prefer_rime { "rime" } else { "pinyin" }).into(),
        probe_electron_wayland_ime_flags_in(config_root),
    ))
}

pub async fn apply_fcitx5_ready_preset(
    prefer_rime: bool,
) -> Result<Fcitx5ReadyPresetOutcome, SystemOpsError> {
    tokio::task::spawn_blocking(move || {
        let snapshot = Fcitx5Snapshot::open()?;
        commit(&snapshot, Fcitx5Edit::Ready { prefer_rime })?;
        Ok(Fcitx5ReadyPresetOutcome {
            selected_im: (if prefer_rime { "rime" } else { "pinyin" }).into(),
            running_pid: None,
            electron_flags: probe_electron_wayland_ime_flags_in(snapshot.root()),
        })
    })
    .await
    .map_err(|_| {
        SystemOpsError::CommandFailed("Fcitx5 preset: verify files before retrying".into())
    })?
}
