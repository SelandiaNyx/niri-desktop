//! Bounded, read-only Fcitx5 profile diagnostics. Production discovery goes
//! through the verified session monitor in fcitx5_manager. An alternate proc
//! tree supplies display hints only. Neither path consumes process arguments,
//! starts a daemon or sends a reload request. The optional configuration
//! tool uses the desktop launcher only after an explicit click.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{env, fs};

use serde::{Deserialize, Serialize};

use super::proc_input::{MAX_TEXT_FILE_BYTES, read_bounded_utf8};
use super::strip_bidi_and_control_capped;
use crate::cmd_env::{SessionEnvScope, sanitized_std_command};
use crate::fs_safe::{resolve_xdg_dir_private_fallback, resolve_xdg_dir_strict};
use crate::system_ops::SystemOpsError;

mod program;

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
    let mut group_order = BTreeMap::new();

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
                    section =
                        Section::GroupItem(parse_ordered_index(g_str), parse_ordered_index(i_str));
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
                let clean = strip_bidi_and_control_capped(val, 160);
                if !clean.is_empty()
                    && let Some(index) = crate::fcitx5_manager::list_index(key)
                {
                    group_order.insert(index, clean);
                }
            }
            Section::Group(g_key) => {
                let entry = raw_groups.entry(g_key.clone()).or_default();
                let clean = strip_bidi_and_control_capped(val, 160);
                if !clean.is_empty() {
                    match key {
                        "Name" => entry.name = Some(clean),
                        "Default Layout" => entry.default_layout = Some(clean),
                        "DefaultIM" => entry.default_im = Some(clean),
                        _ => {}
                    }
                }
            }
            Section::GroupItem(g_key, i_key) => {
                let g_entry = raw_groups.entry(g_key.clone()).or_default();
                let item_entry = g_entry.items.entry(i_key.clone()).or_insert((None, None));
                let clean = strip_bidi_and_control_capped(val, 160);
                if !clean.is_empty() {
                    match key {
                        "Name" => item_entry.0 = Some(clean),
                        "Layout" => item_entry.1 = Some(clean),
                        _ => {}
                    }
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
        // A hand-written profile can hold thousands of groups. Avoid a
        // linear scan of the order array for every comparison. As before,
        // the first rank wins and unlisted groups retain their relative order.
        let mut rank = BTreeMap::new();
        for (index, (key, name)) in group_order.into_iter().enumerate() {
            if key as usize != index {
                break;
            }
            rank.entry(name).or_insert(index);
        }
        groups.sort_by_cached_key(|g| rank.get(&g.group_name).copied().unwrap_or(usize::MAX));
    }

    let active_group = groups.first().map(|g| g.group_name.clone());
    let default_layout = groups.first().and_then(|g| g.default_layout.clone());
    let default_im = groups.first().and_then(|g| g.default_im.clone());

    let mut configured_ims = Vec::new();
    let mut seen = BTreeSet::new();
    for g in &groups {
        for item in &g.items {
            if seen.insert(item.name.as_str()) {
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

/// Only an unambiguous exact match is useful for a diagnostic. Neither
/// argv[0] nor the task name proves that a PID is a safe control target.
pub fn probe_fcitx5_pid_in(proc_root: &Path, target_uid: Option<u32>) -> Option<u32> {
    let mut found = None;
    for (index, entry) in fs::read_dir(proc_root).ok()?.enumerate() {
        if index >= 65_536 {
            return None;
        }
        let entry = entry.ok()?;
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let path = entry.path();
        if pid != 0
            && entry.file_type().ok()?.is_dir()
            && target_uid.is_none_or(|uid| read_proc_real_uid(&path) == Some(uid))
            && read_bounded_utf8(&path.join("comm"), 256)
                .is_some_and(|name| matches!(name.as_str(), "fcitx5" | "fcitx5\n"))
            && found.replace(pid).is_some()
        {
            return None;
        }
    }
    found
}

/// Return the preferred installed Fcitx5 GUI configuration binary, if any.
pub fn resolve_fcitx5_configtool_binary() -> Option<&'static str> {
    program::preferences().map(|(name, _)| name)
}

fn non_empty_env_var(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|s| strip_bidi_and_control_capped(&s, 256))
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
    Fcitx5Diagnostics::for_scope(
        Some(config_root),
        raw_profile.as_deref(),
        probe_fcitx5_pid_in(proc_root, target_uid),
    )
}

impl Fcitx5Diagnostics {
    /// Consume the bytes already captured by the reviewer. In particular,
    /// obtaining session metadata must not reopen a user's files or read argv.
    pub(crate) fn for_scope(root: Option<&Path>, raw: Option<&str>, pid: Option<u32>) -> Self {
        Self {
            binary_installed: program::native("fcitx5").is_some(),
            configtool_installed: resolve_fcitx5_configtool_binary().is_some(),
            running_pid: pid,
            profile_path: root.map(|p| p.join("fcitx5/profile")).unwrap_or_default(),
            profile_exists: raw.is_some(),
            profile: raw.map(parse_fcitx5_profile).unwrap_or_default(),
            env_xmodifiers: non_empty_env_var("XMODIFIERS"),
            env_gtk_im_module: non_empty_env_var("GTK_IM_MODULE"),
            env_qt_im_module: non_empty_env_var("QT_IM_MODULE"),
        }
    }
}
/// Probe live Fcitx5 installation, running PID, and `~/.config/fcitx5/profile` input methods.
pub fn probe_fcitx5_diagnostics() -> Fcitx5Diagnostics {
    crate::fcitx5_manager::Fcitx5Snapshot::readiness()
}

/// Launch only an explicitly requested ancillary desktop app. It belongs
/// to the user, not to a settings probe. Route it through the shared exit
/// watcher and recheck the absolute program selected for this invocation.
pub fn open_fcitx5_config() -> Result<(), SystemOpsError> {
    let (bin, path) =
        program::preferences().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
    let mut cmd = sanitized_std_command(bin, SessionEnvScope::WaylandSession)?;
    // env_clear would otherwise send a separate preferences app to
    // ~/.config even if Studio is editing a different XDG installation.
    cmd.env(
        "XDG_CONFIG_HOME",
        resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")?,
    );
    cmd.env(
        "XDG_DATA_HOME",
        resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")?,
    );
    if cmd.get_program() != path.as_os_str() || program::native(bin) != Some(path) {
        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into());
    }
    crate::desktop_launch::spawn(cmd, None)?;
    Ok(())
}
