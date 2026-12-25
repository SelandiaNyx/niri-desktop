//! AUR helper (`paru`/`yay`), toolchain (`base-devel`/`git`), `[multilib]`/`[archlinuxcn]`
//! probing and safe interactive terminal installer command builder.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fs_safe::{read_string_bounded_strict, resolve_xdg_dir_strict};
use crate::system_ops::{SystemOpsError, command_in_path};
use super::helper_conf::{AurHelperPrefs, parse_paru_conf, parse_yay_config_json};
use super::{PACMAN_CONF_PATH, PACMAN_LOCAL_DB_PATH, PARU_CONF_REL_PATH, YAY_CONFIG_REL_PATH};

// ============================================================================
// 1. AUR & Toolchain Environment Probe
// ============================================================================

/// Injectable filesystem paths for [`probe_aur_environment_in`] unit tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurProbePaths {
    pub pacman_local_db: PathBuf,
    pub pacman_conf: PathBuf,
    pub paru_conf: PathBuf,
    pub yay_config_json: PathBuf,
}

impl AurProbePaths {
    /// Resolve standard Arch Linux system and XDG user configuration paths.
    pub fn system_default() -> Self {
        let config_dir = resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
            .unwrap_or_else(|_| PathBuf::from(".config"));
        Self {
            pacman_local_db: PathBuf::from(PACMAN_LOCAL_DB_PATH),
            pacman_conf: PathBuf::from(PACMAN_CONF_PATH),
            paru_conf: config_dir.join(PARU_CONF_REL_PATH),
            yay_config_json: config_dir.join(YAY_CONFIG_REL_PATH),
        }
    }
}

/// Snapshot of AUR helpers, build toolchain, relevant `/etc/pacman.conf` repos, and helper prefs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AurEnvironmentStatus {
    pub paru_installed: bool,
    pub yay_installed: bool,
    /// Preferred active helper (`"paru"` over `"yay"`, or `None` when neither is installed).
    pub active_helper: Option<String>,
    pub base_devel_installed: bool,
    pub git_installed: bool,
    pub curl_installed: bool,
    pub reflector_installed: bool,
    pub multilib_enabled: bool,
    pub archlinuxcn_enabled: bool,
    pub helper_prefs: AurHelperPrefs,
    /// Per-helper prefs read directly from `paru.conf` and `yay/config.json` so switching targets
    /// in Studio never displays/overwrites the other helper's settings.
    #[serde(default)]
    pub paru_prefs: AurHelperPrefs,
    #[serde(default)]
    pub yay_prefs: AurHelperPrefs,
    pub paru_conf_exists: bool,
    pub yay_conf_exists: bool,
}

/// Strip `<pkgver>-<pkgrel>` from a `/var/lib/pacman/local/<pkg>-<ver>-<rel>` directory name.
fn pacman_local_dir_to_pkg_name(dir_name: &str) -> Option<&str> {
    let (without_rel, _) = dir_name.rsplit_once('-')?;
    let (pkg_name, _) = without_rel.rsplit_once('-')?;
    (!pkg_name.is_empty()).then_some(pkg_name)
}

fn local_db_contains_package(local_db: &Path, target_pkg: &str) -> bool {
    let Ok(entries) = fs::read_dir(local_db) else {
        return false;
    };
    entries.flatten().any(|entry| {
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            return false;
        }
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        pacman_local_dir_to_pkg_name(&name_s) == Some(target_pkg)
    })
}

/// Read-only parser detecting whether `[multilib]` and `[archlinuxcn]` are uncommented in `pacman.conf`.
pub fn parse_pacman_conf_enabled_repos(raw: &str) -> (bool, bool) {
    let mut multilib = false;
    let mut archlinuxcn = false;

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // Strip inline comments after the closing bracket (`[multilib] # note`).
        let no_comment = trimmed.split('#').next().unwrap_or("").trim();
        match no_comment {
            "[multilib]" => multilib = true,
            "[archlinuxcn]" => archlinuxcn = true,
            _ => {}
        }
    }

    (multilib, archlinuxcn)
}

/// Probe the live host's AUR helpers, toolchain, `/etc/pacman.conf` repos, and helper preferences.
pub fn probe_aur_environment() -> AurEnvironmentStatus {
    let paths = AurProbePaths::system_default();
    probe_aur_environment_in(&paths, command_in_path)
}

/// Deterministic testable environment probe against injected paths and binary lookup closure.
pub fn probe_aur_environment_in(
    paths: &AurProbePaths,
    has_bin: impl Fn(&str) -> bool,
) -> AurEnvironmentStatus {
    let paru_installed = has_bin("paru");
    let yay_installed = has_bin("yay");
    let active_helper = if paru_installed {
        Some("paru".to_string())
    } else if yay_installed {
        Some("yay".to_string())
    } else {
        None
    };

    // Prefer exact `base-devel` package match; fall back to core build binaries for systems that
    // installed individual tools instead of the meta-package.
    let base_devel_installed = local_db_contains_package(&paths.pacman_local_db, "base-devel")
        || (has_bin("makepkg") && has_bin("gcc") && has_bin("patch"));

    let git_installed = has_bin("git");
    let curl_installed = has_bin("curl");
    let reflector_installed = has_bin("reflector");

    let (multilib_enabled, archlinuxcn_enabled) =
        read_string_bounded_strict(&paths.pacman_conf, 512 * 1024, false)
            .map(|raw| parse_pacman_conf_enabled_repos(&raw))
            .unwrap_or((false, false));

    let paru_raw = read_string_bounded_strict(&paths.paru_conf, 512 * 1024, false).ok();
    let yay_raw = read_string_bounded_strict(&paths.yay_config_json, 512 * 1024, false).ok();
    let paru_conf_exists = paru_raw.is_some();
    let yay_conf_exists = yay_raw.is_some();

    let paru_prefs = paru_raw
        .as_deref()
        .map(parse_paru_conf)
        .unwrap_or_default();
    let yay_prefs = yay_raw
        .as_deref()
        .and_then(|s| parse_yay_config_json(s).ok())
        .unwrap_or_default();

    let helper_prefs = match active_helper.as_deref() {
        Some("paru") => {
            if paru_conf_exists {
                paru_prefs.clone()
            } else if yay_conf_exists {
                yay_prefs.clone()
            } else {
                AurHelperPrefs::default()
            }
        }
        Some("yay") => {
            if yay_conf_exists {
                yay_prefs.clone()
            } else if paru_conf_exists {
                paru_prefs.clone()
            } else {
                AurHelperPrefs::default()
            }
        }
        _ => {
            if paru_conf_exists {
                paru_prefs.clone()
            } else if yay_conf_exists {
                yay_prefs.clone()
            } else {
                AurHelperPrefs::default()
            }
        }
    };

    AurEnvironmentStatus {
        paru_installed,
        yay_installed,
        active_helper,
        base_devel_installed,
        git_installed,
        curl_installed,
        reflector_installed,
        multilib_enabled,
        archlinuxcn_enabled,
        helper_prefs,
        paru_prefs,
        yay_prefs,
        paru_conf_exists,
        yay_conf_exists,
    }
}

// ============================================================================
// 2. One-Click Interactive AUR Helper Installer
// ============================================================================

/// Pre-built binary AUR helper options offered during onboarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AurHelperChoice {
    ParuBin,
    YayBin,
}

impl AurHelperChoice {
    pub const fn package_name(self) -> &'static str {
        match self {
            Self::ParuBin => "paru-bin",
            Self::YayBin => "yay-bin",
        }
    }

    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::ParuBin => "paru",
            Self::YayBin => "yay",
        }
    }

    pub const fn aur_git_url(self) -> &'static str {
        match self {
            Self::ParuBin => "https://aur.archlinux.org/paru-bin.git",
            Self::YayBin => "https://aur.archlinux.org/yay-bin.git",
        }
    }
}

/// Resolve an installed terminal emulator honoring `$TERMINAL` and all 6 Studio terminals.
pub(super) fn resolve_terminal_exec_argv() -> Result<Vec<String>, SystemOpsError> {
    crate::system_ops::resolve_installed_terminal_exec_argv()
}

// Static script receiving `url` as `$1` and `pkg` as `$2` (zero shell string interpolation).
// Strictly runs `pacman -Syu --needed` (never partial upgrade `-Sy`) and guarantees `mktemp -d`
// cleanup via `trap EXIT` before pausing so the user can inspect success/failure output.
const INSTALL_AUR_HELPER_SCRIPT: &str = r#"set -uo pipefail
url="$1"
pkg="$2"
echo "=== NiriDesk Studio: Installing $pkg ==="
echo "Step 1/3: Updating system & ensuring base-devel git (pacman -Syu --needed)"
if sudo pacman -Syu --needed base-devel git; then
  tmpdir="$(mktemp -d -t niridesk-aur-XXXXXX)" || exit 1
  trap 'rm -rf -- "$tmpdir"' EXIT
  echo "Step 2/3: Cloning $url"
  if git clone --depth 1 -- "$url" "$tmpdir/src"; then
    echo "Step 3/3: Building & installing $pkg (makepkg -si)"
    (cd -- "$tmpdir/src" && makepkg -si)
    rc=$?
  else
    rc=$?
  fi
else
  rc=$?
fi
echo
if [ "$rc" -eq 0 ]; then
  echo "Done! $pkg installed successfully."
else
  echo "Installation exited with status $rc."
fi
read -r -p "Press Enter to close... " _ || true
exit "$rc""#;

/// Build a safe interactive terminal `(program, args)` invocation to install `paru-bin` or `yay-bin`.
///
/// Always uses static enum values passed as positional arguments (`$1`, `$2`) to `bash -c` so
/// there are zero shell-injection vectors, and strictly invokes `sudo pacman -Syu --needed`.
pub fn build_aur_helper_install_command(choice: AurHelperChoice) -> (String, Vec<String>) {
    let mut prefix = resolve_terminal_exec_argv()
        .unwrap_or_else(|_| vec!["alacritty".to_string(), "-e".to_string()]);
    let term = prefix.remove(0);
    prefix.extend([
        "bash".to_string(),
        "-c".to_string(),
        INSTALL_AUR_HELPER_SCRIPT.to_string(),
        "_".to_string(),
        choice.aur_git_url().to_string(),
        choice.package_name().to_string(),
    ]);
    (term, prefix)
}

