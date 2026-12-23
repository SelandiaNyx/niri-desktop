//! Arch Linux AUR Onboarding, Regional Mirror Presets, Helper Config Patcher, and
//! Deprecated / Orphaned / Out-of-Date Foreign Package Replacement Engine (`aur_onboarding`).
//!
//! - **What this file owns**:
//!   1. **AUR & Toolchain Environment Probe**: Read-only detection of `paru`/`yay`, `base-devel`
//!      (via local pacman DB directory check or `makepkg`+`gcc`+`patch` fallback), `git`, `curl`,
//!      `reflector`, `[multilib]`/`[archlinuxcn]` sections in `/etc/pacman.conf`, and existing
//!      `paru.conf` / `yay/config.json` preferences.
//!   2. **One-Click Interactive AUR Helper Installer**: Builds safe `(program, args)` terminal
//!      commands for `paru-bin` or `yay-bin` (strictly `sudo pacman -Syu --needed base-devel git`,
//!      private `mktemp -d`, `makepkg -si`, trap cleanup, zero shell interpolation).
//!   3. **Curated Regional Arch Mirror Presets**: Universal presets (`ChinaMainland`,
//!      `GlobalFastly`, `AsiaPacific`, `Europe`, `NorthAmerica`) and case-insensitive deduplicating
//!      merger into [`ArchMirrorlistDocument`].
//!   4. **AUR Helper Behavior & Mirror Config**: Lossless patchers and atomic backup-backed writers
//!      for `~/.config/paru/paru.conf` (`[options]`) and `~/.config/yay/config.json`, strictly
//!      requiring `https://` for custom `aur_url`.
//!   5. **Foreign Package Health Audit & Replacement Engine**: Batched AUR RPC v5 `info` + `search`
//!      and official `pacman -Ss` cross-referencing to flag removed, orphaned, and out-of-date
//!      foreign packages, normalize stems, rank up to 4 replacement candidates per item, and build
//!      safe positional-arg terminal migration commands (`pacman -Syu --needed` / helper `-S`, then
//!      `pacman -Rn`, never `-Sy <pkg>` or `-Rns`).
//! - **Explicitly does NOT touch**: Never modifies `/etc/pacman.conf` or `/etc/pacman.d/mirrorlist`
//!   directly, never runs `sudo` silently in the background, never invokes `pacman -Sy <pkg>` or
//!   `pacman -Rns`, and never performs network calls or system writes during unit tests.
//! - **Fault-isolation & safety boundaries**: Offline hosts degrade cleanly with
//!   `aur_reachable: false`; all `curl` calls pass `-q --disable --proto =https --proto-redir =https`;
//!   package names pass [`validate_arch_package_name`] and core OS removals are blocked via
//!   [`is_protected_core_package`]; helper config writes reject symlinks and save backups first.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::app_store_and_netsec::repo_upgrade::{
    RepoSearchResult, is_protected_core_package, parse_pacman_ss_output, validate_arch_package_name,
};
use crate::arch_mirrors_bundle::{ArchMirrorEntry, ArchMirrorlistDocument, MirrorProbeStatus};
use crate::db::state_root_dir;
use crate::fs_safe::{atomic_write_bytes_strict, resolve_xdg_dir_strict};
use crate::system_ops::{
    ConfigBackupMeta, SystemOpsError, command_in_path, create_config_backup_bytes,
};

const PACMAN_LOCAL_DB_PATH: &str = "/var/lib/pacman/local";
const PACMAN_CONF_PATH: &str = "/etc/pacman.conf";
const PARU_CONF_REL_PATH: &str = "paru/paru.conf";
const YAY_CONFIG_REL_PATH: &str = "yay/config.json";
const OFFICIAL_AUR_URL: &str = "https://aur.archlinux.org";
const AUR_RPC_V5_BASE: &str = "https://aur.archlinux.org/rpc/v5";

const AUR_INFO_BATCH_SIZE: usize = 80;
const AUR_CURL_MAX_TIME_SECS: u64 = 8;
const AUR_SUBPROCESS_GUARD_TIMEOUT: Duration = Duration::from_secs(12);
const PACMAN_CMD_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_REPLACEMENT_AUDIT_PKGS: usize = 24;
const MAX_AUDIT_CONCURRENCY: usize = 4;
const MAX_REPLACEMENTS_PER_PKG: usize = 4;
const MIN_NORMALIZED_STEM_LEN: usize = 2;

/// Suffixes stripped iteratively (longest-first) by [`normalize_package_stem`] so `-bin`/`-git`
/// variants map back to their upstream package stem when searching for maintained replacements.
const PACKAGE_VARIANT_SUFFIXES: &[&str] = &[
    "-latest-bin",
    "-appimage",
    "-electron",
    "-nightly",
    "-wayland",
    "-latest",
    "-stable",
    "-alpha",
    "-beta",
    "-bin",
    "-git",
    "-svn",
    "-pre",
    "-hg",
    "-rc",
];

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

    let (multilib_enabled, archlinuxcn_enabled) = fs::read_to_string(&paths.pacman_conf)
        .map(|raw| parse_pacman_conf_enabled_repos(&raw))
        .unwrap_or((false, false));

    let paru_raw = fs::read_to_string(&paths.paru_conf).ok();
    let yay_raw = fs::read_to_string(&paths.yay_config_json).ok();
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
fn resolve_terminal_exec_argv() -> Result<Vec<String>, SystemOpsError> {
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

// ============================================================================
// 3. Curated Arch Regional Mirror Presets
// ============================================================================

/// Universal regional Arch Linux official mirror groups for one-click onboarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorRegionPreset {
    ChinaMainland,
    GlobalFastly,
    AsiaPacific,
    Europe,
    NorthAmerica,
}

/// One curated mirror entry within a [`MirrorRegionPresetSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MirrorPresetUrl {
    pub label: &'static str,
    pub url: &'static str,
}

/// Static descriptor for a regional Arch Linux mirror preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MirrorRegionPresetSpec {
    pub preset: MirrorRegionPreset,
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub region_header: &'static str,
    pub mirrors: &'static [MirrorPresetUrl],
}

const CHINA_MAINLAND_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "USTC (China)",
        url: "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "TUNA (China)",
        url: "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "BFSU (China)",
        url: "https://mirrors.bfsu.edu.cn/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "NJU (China)",
        url: "https://mirror.nju.edu.cn/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Aliyun (China)",
        url: "https://mirrors.aliyun.com/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Tencent (China)",
        url: "https://mirrors.cloud.tencent.com/archlinux/$repo/os/$arch",
    },
];

const GLOBAL_FASTLY_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "Fastly Global CDN",
        url: "https://fastly.mirror.pkgbuild.com/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Arch GeoMirror",
        url: "https://geo.mirror.pkgbuild.com/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Rackspace Global",
        url: "https://mirror.rackspace.com/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Kernel.org",
        url: "https://mirrors.kernel.org/archlinux/$repo/os/$arch",
    },
];

const ASIA_PACIFIC_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "Japan (Yamagata Univ.)",
        url: "https://ftp.yz.yamagata-u.ac.jp/pub/linux/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Japan (JAIST)",
        url: "https://ftp.jaist.ac.jp/pub/Linux/ArchLinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Singapore (NUS)",
        url: "https://download.nus.edu.sg/mirror/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Taiwan (NCHC)",
        url: "https://free.nchc.org.tw/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Hong Kong (xTom)",
        url: "https://mirror.xtom.com.hk/archlinux/$repo/os/$arch",
    },
];

const EUROPE_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "Germany (FAU)",
        url: "https://ftp.fau.de/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Germany (Hetzner)",
        url: "https://mirror.hetzner.com/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Netherlands (Leaseweb)",
        url: "https://mirror.nl.leaseweb.net/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "France (OVH)",
        url: "https://archlinux.mirrors.ovh.net/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "United Kingdom (Bytemark)",
        url: "https://mirror.bytemark.co.uk/archlinux/$repo/os/$arch",
    },
];

const NORTH_AMERICA_MIRRORS: &[MirrorPresetUrl] = &[
    MirrorPresetUrl {
        label: "United States (MIT)",
        url: "https://mirrors.mit.edu/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "United States (Rackspace)",
        url: "https://mirror.rackspace.com/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "United States (Kernel.org)",
        url: "https://mirrors.kernel.org/archlinux/$repo/os/$arch",
    },
    MirrorPresetUrl {
        label: "Canada (Waterloo CS Club)",
        url: "https://mirror.csclub.uwaterloo.ca/archlinux/$repo/os/$arch",
    },
];

const MIRROR_REGION_PRESETS: &[MirrorRegionPresetSpec] = &[
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::ChinaMainland,
        label_zh: "中国大陆高校与云镜像",
        label_en: "China Mainland",
        region_header: "China (NiriDesk Preset)",
        mirrors: CHINA_MAINLAND_MIRRORS,
    },
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::GlobalFastly,
        label_zh: "全球 CDN 智能加速",
        label_en: "Global CDN",
        region_header: "Global (NiriDesk Preset)",
        mirrors: GLOBAL_FASTLY_MIRRORS,
    },
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::AsiaPacific,
        label_zh: "亚太区域镜像",
        label_en: "Asia-Pacific",
        region_header: "Asia-Pacific (NiriDesk Preset)",
        mirrors: ASIA_PACIFIC_MIRRORS,
    },
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::Europe,
        label_zh: "欧洲骨干镜像",
        label_en: "Europe",
        region_header: "Europe (NiriDesk Preset)",
        mirrors: EUROPE_MIRRORS,
    },
    MirrorRegionPresetSpec {
        preset: MirrorRegionPreset::NorthAmerica,
        label_zh: "北美镜像",
        label_en: "North America",
        region_header: "North America (NiriDesk Preset)",
        mirrors: NORTH_AMERICA_MIRRORS,
    },
];

/// Return all curated universal Arch Linux regional mirror presets.
pub fn curated_mirror_region_presets() -> &'static [MirrorRegionPresetSpec] {
    MIRROR_REGION_PRESETS
}

/// Prepend enabled mirrors from `preset` into `doc.entries`, deduplicating case-insensitively
/// by URL while preserving every existing mirror entry cleanly after the preset entries.
pub fn merge_mirror_preset_into_doc(
    doc: &ArchMirrorlistDocument,
    preset: MirrorRegionPreset,
) -> Vec<ArchMirrorEntry> {
    let Some(spec) = MIRROR_REGION_PRESETS.iter().find(|s| s.preset == preset) else {
        return doc.entries.clone();
    };

    let mut seen_urls = HashSet::with_capacity(spec.mirrors.len() + doc.entries.len());
    let mut merged = Vec::with_capacity(spec.mirrors.len() + doc.entries.len());

    for item in spec.mirrors {
        let key = item.url.to_ascii_lowercase();
        if seen_urls.insert(key) {
            merged.push(ArchMirrorEntry {
                id: merged.len(),
                url: item.url.to_string(),
                enabled: true,
                region_header: Some(spec.region_header.to_string()),
                comment_header: Some(item.label.to_string()),
                rtt_ms: None,
                probe_status: MirrorProbeStatus::Untested,
                probe_detail: None,
            });
        }
    }

    for existing in &doc.entries {
        let key = existing.url.to_ascii_lowercase();
        if seen_urls.insert(key) {
            let mut cloned = existing.clone();
            cloned.id = merged.len();
            merged.push(cloned);
        }
    }

    merged
}

// ============================================================================
// 4. AUR Helper Behavior & Mirror Config (`paru.conf` & `yay/config.json`)
// ============================================================================

/// Curated AUR endpoint preset metadata for Studio UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AurUrlPreset {
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub url: &'static str,
    pub note_zh: &'static str,
    pub note_en: &'static str,
}

const AUR_URL_PRESETS: &[AurUrlPreset] = &[AurUrlPreset {
    label_zh: "AUR 官方源 (默认)",
    label_en: "Official AUR (Default)",
    url: OFFICIAL_AUR_URL,
    note_zh: "AUR 的 RPC 与 Git 接口默认直接走官方源；仅在你有可信镜像时才需填写自定义 HTTPS 地址。",
    note_en: "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
}];

/// Return curated AUR URL presets (official upstream plus guidance for optional custom HTTPS mirror).
pub fn curated_aur_url_presets() -> &'static [AurUrlPreset] {
    AUR_URL_PRESETS
}

/// Shared behavior and endpoint preferences mapped to `paru.conf` and `yay/config.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AurHelperPrefs {
    pub bottom_up: bool,
    pub sudo_loop: bool,
    pub devel: bool,
    pub clean_after: bool,
    pub aur_url: Option<String>,
}

/// Strictly validate a custom AUR base URL: `https://` only, no `http://`, no userinfo,
/// no control/whitespace/shell characters, valid ASCII hostname or bracketed IPv6, optional port.
pub fn validate_aur_url(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(SystemOpsError::Validation(
            "AUR URL must be between 1 and 256 characters".into(),
        ));
    }
    if trimmed.starts_with('-')
        || trimmed.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '"' | '\'' | '`' | ';' | '|' | '&' | '<' | '>' | '#' | '\\' | '$' | '?'
                )
        })
    {
        return Err(SystemOpsError::Validation(format!(
            "AUR URL contains invalid whitespace or shell characters: {trimmed:?}"
        )));
    }

    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(SystemOpsError::Validation(format!(
            "AUR URL must begin with https://: {trimmed:?}"
        )));
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "https" {
        return Err(SystemOpsError::Validation(format!(
            "unsupported AUR URL scheme '{scheme}' (only https:// is permitted)"
        )));
    }
    if rest.is_empty() {
        return Err(SystemOpsError::Validation(format!(
            "AUR URL is missing host: {trimmed:?}"
        )));
    }

    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(SystemOpsError::Validation(format!(
            "AUR URL has empty host or forbidden userinfo: {trimmed:?}"
        )));
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((v6, tail)) = after_open.split_once(']') else {
            return Err(SystemOpsError::Validation(format!(
                "unclosed IPv6 bracket in AUR URL: {trimmed:?}"
            )));
        };
        if v6.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(SystemOpsError::Validation(format!(
                "invalid IPv6 host in AUR URL: {trimmed:?}"
            )));
        }
        if !tail.is_empty() {
            let Some(port_s) = tail.strip_prefix(':') else {
                return Err(SystemOpsError::Validation(format!(
                    "invalid trailing characters after IPv6 host in AUR URL: {trimmed:?}"
                )));
            };
            if port_s.parse::<u16>().ok().filter(|&p| p > 0).is_none() {
                return Err(SystemOpsError::Validation(format!(
                    "invalid port in AUR URL: {trimmed:?}"
                )));
            }
        }
    } else {
        let host = authority.rsplit_once(':').map_or(authority, |(h, _)| h);
        if host.is_empty()
            || host.starts_with('.')
            || host.ends_with('.')
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid host '{host}' in AUR URL"
            )));
        }
        if let Some((_, port_s)) = authority.rsplit_once(':')
            && port_s.parse::<u16>().ok().filter(|&p| p > 0).is_none()
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid port in AUR URL: {trimmed:?}"
            )));
        }
    }

    Ok(format!("https://{rest}"))
}

fn validate_optional_aur_url(raw: Option<&str>) -> Result<Option<String>, SystemOpsError> {
    match raw {
        None => Ok(None),
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                validate_aur_url(trimmed).map(Some)
            }
        }
    }
}

fn paru_section_header(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if trimmed.starts_with('#') {
        return None;
    }
    let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?.trim();
    (!inner.is_empty()).then_some(inner)
}

fn paru_line_flag_name(line: &str) -> Option<(bool, &str)> {
    let trimmed = line.trim();
    let (active, body) = if let Some(after) = trimmed.strip_prefix('#') {
        (false, after.trim())
    } else {
        (true, trimmed)
    };
    if body.is_empty() || body.contains('=') {
        return None;
    }
    // Strict match: reject prose comments like `# BottomUp makes results appear from bottom`.
    let code_only = body.split('#').next().unwrap_or("").trim();
    if code_only.is_empty() || code_only.contains(char::is_whitespace) {
        return None;
    }
    Some((active, code_only))
}

fn paru_line_kv(line: &str) -> Option<(bool, &str, &str)> {
    let trimmed = line.trim();
    let (active, body) = if let Some(after) = trimmed.strip_prefix('#') {
        (false, after.trim())
    } else {
        (true, trimmed)
    };
    let (k, v) = body.split_once('=')?;
    let key = k.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }
    Some((active, key, v.trim()))
}

/// Parse `~/.config/paru/paru.conf` `[options]` flags into [`AurHelperPrefs`].
pub fn parse_paru_conf(raw: &str) -> AurHelperPrefs {
    let mut prefs = AurHelperPrefs::default();
    let mut in_options = false;

    for line in raw.lines() {
        if let Some(section) = paru_section_header(line) {
            in_options = section.eq_ignore_ascii_case("options");
            continue;
        }
        if !in_options {
            continue;
        }
        if let Some((active, key, val)) = paru_line_kv(line) {
            if active && key.eq_ignore_ascii_case("AurUrl") {
                prefs.aur_url = validate_aur_url(val).ok();
            }
            continue;
        }
        if let Some((active, flag)) = paru_line_flag_name(line) {
            match flag {
                "BottomUp" => prefs.bottom_up = active,
                "SudoLoop" => prefs.sudo_loop = active,
                "Devel" => prefs.devel = active,
                "CleanAfter" => prefs.clean_after = active,
                _ => {}
            }
        }
    }

    prefs
}

/// Losslessly patch `[options]` inside `paru.conf`, preserving all unknown user lines, comments,
/// and other sections (such as `[bin]`).
pub fn patch_paru_conf(existing: &str, prefs: &AurHelperPrefs) -> Result<String, SystemOpsError> {
    let valid_url = validate_optional_aur_url(prefs.aur_url.as_deref())?;
    let flag_targets = [
        ("BottomUp", prefs.bottom_up),
        ("SudoLoop", prefs.sudo_loop),
        ("Devel", prefs.devel),
        ("CleanAfter", prefs.clean_after),
    ];

    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();

    let mut seen_flags = [false; 4];
    let mut seen_aur_url = false;
    let mut in_options = false;
    let mut options_found = false;
    let mut options_end_idx: Option<usize> = None;

    for (idx, line) in lines.iter_mut().enumerate() {
        if let Some(section) = paru_section_header(line) {
            if in_options && options_end_idx.is_none() {
                options_end_idx = Some(idx);
            }
            in_options = section.eq_ignore_ascii_case("options");
            if in_options {
                options_found = true;
            }
            continue;
        }
        if !in_options {
            continue;
        }
        if let Some((_active, key, old_val)) = paru_line_kv(line)
            && key.eq_ignore_ascii_case("AurUrl")
        {
            seen_aur_url = true;
            *line = match &valid_url {
                Some(url) => format!("AurUrl = {url}"),
                None => format!("#AurUrl = {old_val}"),
            };
            continue;
        }
        if let Some((_active, flag)) = paru_line_flag_name(line) {
            for (fi, (name, desired)) in flag_targets.iter().enumerate() {
                if flag == *name {
                    seen_flags[fi] = true;
                    *line = if *desired {
                        (*name).to_string()
                    } else {
                        format!("#{name}")
                    };
                    break;
                }
            }
        }
    }

    let mut additions = Vec::new();
    for (fi, (name, desired)) in flag_targets.iter().enumerate() {
        if !seen_flags[fi] && *desired {
            additions.push((*name).to_string());
        }
    }
    if !seen_aur_url
        && let Some(url) = valid_url
    {
        additions.push(format!("AurUrl = {url}"));
    }

    if options_found {
        if !additions.is_empty() {
            let insert_at = options_end_idx.unwrap_or(lines.len());
            // Insert before trailing blank lines right above the next section header.
            let mut adj = insert_at;
            while adj > 0 && lines[adj - 1].trim().is_empty() {
                adj -= 1;
            }
            for (offset, item) in additions.into_iter().enumerate() {
                lines.insert(adj + offset, item);
            }
        }
    } else if !additions.is_empty() {
        let mut prefix = vec!["[options]".to_string()];
        prefix.extend(additions);
        if !lines.is_empty() {
            prefix.push(String::new());
        }
        prefix.extend(lines);
        lines = prefix;
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// Parse `~/.config/yay/config.json` into [`AurHelperPrefs`].
pub fn parse_yay_config_json(raw: &str) -> Result<AurHelperPrefs, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(AurHelperPrefs::default());
    }
    let val: Value = serde_json::from_str(trimmed)?;
    let obj = val.as_object().ok_or_else(|| {
        SystemOpsError::Validation("yay config.json root must be a JSON object".into())
    })?;
    let aur_url = obj
        .get("aururl")
        .and_then(Value::as_str)
        .and_then(|s| validate_aur_url(s).ok());
    Ok(AurHelperPrefs {
        bottom_up: obj.get("bottomup").and_then(Value::as_bool).unwrap_or(false),
        sudo_loop: obj.get("sudoloop").and_then(Value::as_bool).unwrap_or(false),
        devel: obj.get("devel").and_then(Value::as_bool).unwrap_or(false),
        clean_after: obj
            .get("cleanAfter")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        aur_url,
    })
}

/// Losslessly merge [`AurHelperPrefs`] into `yay`'s `config.json`, preserving all unrelated keys.
pub fn patch_yay_config_json(
    existing: &str,
    prefs: &AurHelperPrefs,
) -> Result<String, SystemOpsError> {
    let valid_url = validate_optional_aur_url(prefs.aur_url.as_deref())?;
    let mut obj: Map<String, Value> = if existing.trim().is_empty() {
        Map::new()
    } else {
        let parsed: Value = serde_json::from_str(existing).map_err(|e| {
            SystemOpsError::Validation(format!("invalid existing yay config.json: {e}"))
        })?;
        match parsed {
            Value::Object(map) => map,
            _ => {
                return Err(SystemOpsError::Validation(
                    "yay config.json root must be a JSON object".into(),
                ));
            }
        }
    };

    obj.insert("bottomup".to_string(), Value::Bool(prefs.bottom_up));
    obj.insert("sudoloop".to_string(), Value::Bool(prefs.sudo_loop));
    obj.insert("devel".to_string(), Value::Bool(prefs.devel));
    obj.insert("cleanAfter".to_string(), Value::Bool(prefs.clean_after));
    match valid_url {
        Some(url) => {
            obj.insert("aururl".to_string(), Value::String(url));
        }
        None => {
            obj.remove("aururl");
        }
    }

    let mut rendered = serde_json::to_string_pretty(&Value::Object(obj))?;
    rendered.push('\n');
    Ok(rendered)
}

/// Back up (when existing) and atomically write `~/.config/paru/paru.conf` (`0o600`, no symlinks).
pub fn save_paru_conf(prefs: &AurHelperPrefs) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    let config_dir = resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .map_err(|e| SystemOpsError::PermissionDenied(e.to_string()))?;
    let target = config_dir.join(PARU_CONF_REL_PATH);
    let backups_root = state_root_dir().join("config-backups");
    save_paru_conf_in(&target, &backups_root, prefs)
}

/// Testable backup + atomic write helper for `paru.conf`.
pub fn save_paru_conf_in(
    target: &Path,
    backups_root: &Path,
    prefs: &AurHelperPrefs,
) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    let (existing, backup) = if let Ok(bytes) = fs::read(target) {
        let meta = create_config_backup_bytes(backups_root, "paru.conf", &bytes)?;
        (String::from_utf8_lossy(&bytes).into_owned(), Some(meta))
    } else {
        (String::new(), None)
    };
    let patched = patch_paru_conf(&existing, prefs)?;
    atomic_write_bytes_strict(target, patched.as_bytes(), 0o600, true)?;
    Ok(backup)
}

/// Back up (when existing) and atomically write `~/.config/yay/config.json` (`0o600`, no symlinks).
pub fn save_yay_config_json(
    prefs: &AurHelperPrefs,
) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    let config_dir = resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .map_err(|e| SystemOpsError::PermissionDenied(e.to_string()))?;
    let target = config_dir.join(YAY_CONFIG_REL_PATH);
    let backups_root = state_root_dir().join("config-backups");
    save_yay_config_json_in(&target, &backups_root, prefs)
}

/// Testable backup + atomic write helper for `yay/config.json`.
pub fn save_yay_config_json_in(
    target: &Path,
    backups_root: &Path,
    prefs: &AurHelperPrefs,
) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    let (existing, backup) = if let Ok(bytes) = fs::read(target) {
        let meta = create_config_backup_bytes(backups_root, "yay.config_json", &bytes)?;
        (String::from_utf8_lossy(&bytes).into_owned(), Some(meta))
    } else {
        (String::new(), None)
    };
    let patched = patch_yay_config_json(&existing, prefs)?;
    atomic_write_bytes_strict(target, patched.as_bytes(), 0o600, true)?;
    Ok(backup)
}

// ============================================================================
// 5. Deprecated / Orphaned / Out-of-Date Audit & Upstream Replacement Engine
// ============================================================================

/// Health classification for an installed foreign (`pacman -Qm`) package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ForeignPackageHealthStatus {
    RemovedFromAur,
    Orphaned,
    OutOfDate { flagged_epoch: u64 },
    Healthy,
}

/// Foreign package discovered locally via `pacman -Qm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledForeignPkg {
    pub name: String,
    pub version: String,
    pub description: String,
}

/// Normalized package record parsed from AUR RPC v5 JSON (`info` or `search`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AurRpcPackageInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub maintainer: Option<String>,
    pub num_votes: u64,
    pub popularity: f64,
    pub out_of_date: Option<u64>,
    pub provides: Vec<String>,
    pub replaces: Vec<String>,
    pub conflicts: Vec<String>,
}

/// Ranked official-repo or maintained-AUR replacement suggestion for a flagged package.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageReplacementCandidate {
    pub repo: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub maintainer: Option<String>,
    pub num_votes: u64,
    pub popularity: f64,
    pub is_official: bool,
    pub is_installed: bool,
    pub out_of_date: Option<u64>,
    pub score: i64,
    pub match_reason_zh: String,
    pub match_reason_en: String,
}

/// One deprecated, orphaned, or out-of-date foreign package plus suggested replacements.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlaggedPackageAuditItem {
    pub name: String,
    pub installed_version: String,
    pub installed_desc: String,
    pub status: ForeignPackageHealthStatus,
    pub aur_version: Option<String>,
    pub aur_url: String,
    pub maintainer: Option<String>,
    pub num_votes: u64,
    pub replacements: Vec<PackageReplacementCandidate>,
}

/// Full audit summary returned by [`audit_foreign_packages_and_replacements`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeprecatedPackagesAuditReport {
    pub total_foreign: usize,
    pub flagged: Vec<FlaggedPackageAuditItem>,
    pub healthy_count: usize,
    pub aur_reachable: bool,
    pub warning: Option<String>,
}

/// Iteratively strip packaging/channel suffixes (`-latest-bin`, `-bin`, `-git`, `-beta`, etc.)
/// while keeping a non-empty stem of at least `2` characters.
pub fn normalize_package_stem(name: &str) -> String {
    let mut stem = name.trim().to_ascii_lowercase();
    loop {
        let mut stripped = false;
        for suffix in PACKAGE_VARIANT_SUFFIXES {
            if let Some(prefix) = stem.strip_suffix(suffix)
                && prefix.len() >= MIN_NORMALIZED_STEM_LEN
            {
                stem = prefix.to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    stem
}

/// Percent-encode a string strictly as an RFC 3986 path segment for AUR RPC v5 search URLs.
pub fn url_encode_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(nibble_to_upper_hex(byte >> 4));
            out.push(nibble_to_upper_hex(byte & 0x0f));
        }
    }
    out
}

fn nibble_to_upper_hex(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => '0',
    }
}

/// Validate `pkg` and return its canonical AUR package webpage URL.
pub fn aur_package_web_url(pkg: &str) -> Result<String, SystemOpsError> {
    validate_arch_package_name(pkg)?;
    Ok(format!("{OFFICIAL_AUR_URL}/packages/{pkg}"))
}

fn parse_string_array_field(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Pure parser for AUR RPC v5 JSON responses (`info` and `search` endpoints).
pub fn parse_aur_rpc_v5_results(json_str: &str) -> Result<Vec<AurRpcPackageInfo>, SystemOpsError> {
    let root: Value = serde_json::from_str(json_str)?;
    let obj = root.as_object().ok_or_else(|| {
        SystemOpsError::Validation("AUR RPC v5 response root must be a JSON object".into())
    })?;

    if obj.get("type").and_then(Value::as_str) == Some("error") {
        let msg = obj
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown AUR RPC error");
        return Err(SystemOpsError::CommandFailed(format!(
            "AUR RPC v5 error: {msg}"
        )));
    }

    let Some(results) = obj.get("results").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(results.len());
    for item in results {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(name) = rec
            .get("Name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let version = rec
            .get("Version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let description = rec
            .get("Description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let maintainer = rec
            .get("Maintainer")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let num_votes = rec.get("NumVotes").and_then(Value::as_u64).unwrap_or(0);
        let popularity = rec
            .get("Popularity")
            .and_then(Value::as_f64)
            .filter(|p| p.is_finite())
            .unwrap_or(0.0);
        let out_of_date = rec.get("OutOfDate").and_then(Value::as_u64);

        out.push(AurRpcPackageInfo {
            name: name.to_string(),
            version,
            description,
            maintainer,
            num_votes,
            popularity,
            out_of_date,
            provides: parse_string_array_field(rec, "Provides"),
            replaces: parse_string_array_field(rec, "Replaces"),
            conflicts: parse_string_array_field(rec, "Conflicts"),
        });
    }

    Ok(out)
}

/// Classify a foreign package's health from its optional AUR RPC `info` record.
pub fn classify_foreign_package(info: Option<&AurRpcPackageInfo>) -> ForeignPackageHealthStatus {
    match info {
        None => ForeignPackageHealthStatus::RemovedFromAur,
        Some(rec) if rec.maintainer.is_none() => ForeignPackageHealthStatus::Orphaned,
        Some(rec) => match rec.out_of_date {
            Some(ts) => ForeignPackageHealthStatus::OutOfDate { flagged_epoch: ts },
            None => ForeignPackageHealthStatus::Healthy,
        },
    }
}

/// Parse `pacman -Qm` stdout (`<pkg> <version>` per line) into [`InstalledForeignPkg`] entries.
pub fn parse_pacman_qm_output(stdout: &str) -> Vec<InstalledForeignPkg> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let Some(version) = parts.next() else {
            continue;
        };
        if validate_arch_package_name(name).is_ok() {
            out.push(InstalledForeignPkg {
                name: name.to_string(),
                version: version.to_string(),
                description: String::new(),
            });
        }
    }
    out
}

fn dep_spec_matches_target(spec: &str, target_lower: &str) -> bool {
    let bare = spec
        .split(['=', '<', '>'])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    !bare.is_empty() && bare == target_lower
}

/// Pure scorer combining official `pacman -Ss` hits and AUR RPC v5 search results into the top 4
/// replacement candidates for a flagged foreign package.
///
/// Ranking priority:
/// 1. Official repository exact/stem matches (`is_official == true`),
/// 2. Healthy maintained AUR packages declaring `Replaces` / `Provides` or exact stem matches,
/// 3. Popularity & vote count as tie-breakers.
pub fn rank_replacement_candidates(
    flagged_name: &str,
    flagged_stem: &str,
    official_hits: &[RepoSearchResult],
    aur_hits: &[AurRpcPackageInfo],
    installed_names: &HashSet<String>,
) -> Vec<PackageReplacementCandidate> {
    let flagged_lower = flagged_name.trim().to_ascii_lowercase();
    let stem_lower = flagged_stem.trim().to_ascii_lowercase();
    let stem_prefix = format!("{stem_lower}-");

    let mut by_name: HashMap<String, PackageReplacementCandidate> = HashMap::new();

    for hit in official_hits {
        if hit.is_aur {
            continue;
        }
        let name_lower = hit.name.to_ascii_lowercase();
        if name_lower == flagged_lower {
            continue;
        }
        let hit_stem = normalize_package_stem(&hit.name);
        let (match_bonus, reason_zh, reason_en) = if name_lower == stem_lower {
            (500, "官方源同名正统包", "Exact official repo package")
        } else if hit_stem == stem_lower {
            (350, "官方源同源替代包", "Official repo matching stem")
        } else if name_lower.starts_with(&stem_prefix) || name_lower.contains(&stem_lower) {
            (120, "官方源相关软件包", "Related official package")
        } else {
            continue;
        };

        let is_installed = hit.installed || installed_names.contains(&hit.name);
        let score = 1000 + match_bonus + if is_installed { 10 } else { 0 };
        let cand = PackageReplacementCandidate {
            repo: hit.repo.clone(),
            name: hit.name.clone(),
            version: hit.version.clone(),
            description: hit.description.clone(),
            maintainer: Some("Arch Official".to_string()),
            num_votes: 0,
            popularity: 0.0,
            is_official: true,
            is_installed,
            out_of_date: None,
            score,
            match_reason_zh: reason_zh.to_string(),
            match_reason_en: reason_en.to_string(),
        };
        by_name
            .entry(name_lower)
            .and_modify(|prev| {
                if cand.score > prev.score {
                    *prev = cand.clone();
                }
            })
            .or_insert(cand);
    }

    for info in aur_hits {
        let name_lower = info.name.to_ascii_lowercase();
        if name_lower == flagged_lower {
            continue;
        }
        // Keep official repo entry if the same name exists in both sources.
        if by_name.get(&name_lower).is_some_and(|c| c.is_official) {
            continue;
        }

        let declares_replaces = info
            .replaces
            .iter()
            .any(|r| dep_spec_matches_target(r, &flagged_lower) || dep_spec_matches_target(r, &stem_lower));
        let declares_provides = info
            .provides
            .iter()
            .any(|p| dep_spec_matches_target(p, &flagged_lower) || dep_spec_matches_target(p, &stem_lower));

        // Skip orphaned AUR packages unless they explicitly declare `Replaces` for this package.
        if info.maintainer.is_none() && !declares_replaces {
            continue;
        }

        let info_stem = normalize_package_stem(&info.name);
        let exact_stem = name_lower == stem_lower;
        let matching_stem = info_stem == stem_lower;
        let prefix_match = name_lower.starts_with(&stem_prefix);

        if !declares_replaces && !declares_provides && !exact_stem && !matching_stem && !prefix_match {
            continue;
        }

        let health_base = if info.maintainer.is_none() {
            -200
        } else if info.out_of_date.is_some() {
            50
        } else {
            400
        };

        let mut bonus = 0_i64;
        let (reason_zh, reason_en) = if declares_replaces {
            bonus += 320;
            ("声明替代该包 (Replaces)", "Declares replaces match")
        } else if declares_provides {
            bonus += 220;
            ("声明提供该包 (Provides)", "Declares provides match")
        } else if exact_stem {
            bonus += 280;
            ("AUR 同名维护包", "Maintained AUR exact stem")
        } else if matching_stem {
            bonus += 200;
            ("AUR 同源维护替代", "Maintained AUR matching stem")
        } else {
            bonus += 100;
            ("AUR 相关维护包", "Related maintained AUR package")
        };

        // Reward exact/matching stem even when `Replaces`/`Provides` also matched.
        if declares_replaces || declares_provides {
            if exact_stem {
                bonus += 100;
            } else if matching_stem {
                bonus += 60;
            }
        }

        let popularity_bonus = (info.popularity.clamp(0.0, 20.0) * 5.0).round() as i64;
        let votes_bonus = (info.num_votes.min(500) as i64) / 10;
        let is_installed = installed_names.contains(&info.name);
        let score = health_base + bonus + popularity_bonus + votes_bonus + if is_installed { 10 } else { 0 };

        let cand = PackageReplacementCandidate {
            repo: "aur".to_string(),
            name: info.name.clone(),
            version: info.version.clone(),
            description: info.description.clone(),
            maintainer: info.maintainer.clone(),
            num_votes: info.num_votes,
            popularity: info.popularity,
            is_official: false,
            is_installed,
            out_of_date: info.out_of_date,
            score,
            match_reason_zh: reason_zh.to_string(),
            match_reason_en: reason_en.to_string(),
        };

        by_name
            .entry(name_lower)
            .and_modify(|prev| {
                if cand.score > prev.score {
                    *prev = cand.clone();
                }
            })
            .or_insert(cand);
    }

    let mut ranked: Vec<PackageReplacementCandidate> = by_name.into_values().collect();
    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.is_official.cmp(&a.is_official))
            .then_with(|| b.popularity.total_cmp(&a.popularity))
            .then_with(|| b.num_votes.cmp(&a.num_votes))
            .then_with(|| a.name.cmp(&b.name))
    });
    ranked.truncate(MAX_REPLACEMENTS_PER_PKG);
    ranked
}

async fn run_aur_curl_get(url: &str) -> Result<String, SystemOpsError> {
    let mut cmd = Command::new("curl");
    // `-q` MUST be first so `~/.curlrc` cannot alter proxy/TLS/protocol settings.
    // Enforce HTTPS-only on both initial request and redirects.
    cmd.args([
        "-q",
        "--disable",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "-fsSL",
        "--max-time",
        &AUR_CURL_MAX_TIME_SECS.to_string(),
        "--",
        url,
    ])
    .env("LC_ALL", "C")
    .stdin(Stdio::null())
    .kill_on_drop(true);

    let out = tokio::time::timeout(AUR_SUBPROCESS_GUARD_TIMEOUT, cmd.output())
        .await
        .map_err(|_| SystemOpsError::CommandFailed("AUR curl request timed out".into()))??;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let code = out.status.code().unwrap_or(-1);
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("curl exited with status {code}")
        } else {
            stderr
        }));
    }

    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn load_local_descriptions_and_names(local_db: &Path) -> (HashMap<String, String>, HashSet<String>) {
    let mut descs = HashMap::new();
    let mut names = HashSet::new();
    let Ok(entries) = fs::read_dir(local_db) else {
        return (descs, names);
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(entry.path().join("desc")) else {
            continue;
        };
        let mut name = String::new();
        let mut desc = String::new();
        let mut section: Option<&str> = None;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                section = None;
                continue;
            }
            if trimmed.starts_with('%') && trimmed.ends_with('%') {
                section = Some(trimmed);
                continue;
            }
            match section {
                Some("%NAME%") if name.is_empty() => name = trimmed.to_string(),
                Some("%DESC%") if desc.is_empty() => desc = trimmed.to_string(),
                _ => {}
            }
        }
        if !name.is_empty() {
            names.insert(name.clone());
            if !desc.is_empty() {
                descs.insert(name, desc);
            }
        }
    }
    (descs, names)
}

async fn search_official_repo_for_stem(stem: &str) -> Vec<RepoSearchResult> {
    if stem.is_empty() || stem.starts_with('-') || !command_in_path("pacman") {
        return Vec::new();
    }
    let mut cmd = Command::new("pacman");
    cmd.args(["-Ss", "--color", "never", "--", stem])
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(PACMAN_CMD_TIMEOUT, cmd.output()).await else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_pacman_ss_output(&String::from_utf8_lossy(&out.stdout))
        .into_iter()
        .filter(|r| !r.is_aur)
        .collect()
}

fn status_severity_rank(status: &ForeignPackageHealthStatus) -> u8 {
    match status {
        ForeignPackageHealthStatus::RemovedFromAur => 0,
        ForeignPackageHealthStatus::Orphaned => 1,
        ForeignPackageHealthStatus::OutOfDate { .. } => 2,
        ForeignPackageHealthStatus::Healthy => 3,
    }
}

/// Audit all installed foreign (`pacman -Qm`) packages against AUR RPC v5 in bounded batches
/// (`<= 80` packages/request) and discover official-repo or maintained-AUR replacements for up to
/// 24 flagged packages with bounded concurrency (`<= 4`).
///
/// Degrades gracefully on offline hosts or missing `curl`/`pacman` without ever panicking or
/// mutating system state.
pub async fn audit_foreign_packages_and_replacements() -> DeprecatedPackagesAuditReport {
    if !command_in_path("pacman") {
        return DeprecatedPackagesAuditReport {
            total_foreign: 0,
            flagged: Vec::new(),
            healthy_count: 0,
            aur_reachable: false,
            warning: Some("pacman binary is unavailable in PATH".to_string()),
        };
    }

    let qm_out = tokio::time::timeout(
        PACMAN_CMD_TIMEOUT,
        Command::new("pacman")
            .arg("-Qm")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;

    let mut foreign_pkgs = match qm_out {
        Ok(Ok(out)) if out.status.success() => {
            parse_pacman_qm_output(&String::from_utf8_lossy(&out.stdout))
        }
        // `pacman -Qm` exits 1 with empty stdout when zero foreign packages are installed.
        Ok(Ok(out)) if out.status.code() == Some(1) && out.stdout.is_empty() => Vec::new(),
        Ok(Ok(out)) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return DeprecatedPackagesAuditReport {
                total_foreign: 0,
                flagged: Vec::new(),
                healthy_count: 0,
                aur_reachable: false,
                warning: Some(if err.is_empty() {
                    "pacman -Qm exited with an error".to_string()
                } else {
                    err
                }),
            };
        }
        Ok(Err(e)) => {
            return DeprecatedPackagesAuditReport {
                total_foreign: 0,
                flagged: Vec::new(),
                healthy_count: 0,
                aur_reachable: false,
                warning: Some(e.to_string()),
            };
        }
        Err(_) => {
            return DeprecatedPackagesAuditReport {
                total_foreign: 0,
                flagged: Vec::new(),
                healthy_count: 0,
                aur_reachable: false,
                warning: Some("pacman -Qm timed out".to_string()),
            };
        }
    };

    let total_foreign = foreign_pkgs.len();
    if total_foreign == 0 {
        return DeprecatedPackagesAuditReport {
            total_foreign: 0,
            flagged: Vec::new(),
            healthy_count: 0,
            aur_reachable: true,
            warning: None,
        };
    }

    if !command_in_path("curl") {
        return DeprecatedPackagesAuditReport {
            total_foreign,
            flagged: Vec::new(),
            healthy_count: 0,
            aur_reachable: false,
            warning: Some("curl binary is unavailable for AUR RPC queries".to_string()),
        };
    }

    let (local_descs, installed_names) = tokio::task::spawn_blocking(|| {
        load_local_descriptions_and_names(Path::new(PACMAN_LOCAL_DB_PATH))
    })
    .await
    .unwrap_or_default();

    for pkg in &mut foreign_pkgs {
        if let Some(desc) = local_descs.get(&pkg.name) {
            pkg.description = desc.clone();
        }
    }

    // Batch `info` lookups at <= 80 packages per HTTP GET so URL lengths stay well inside limits.
    let mut aur_map: HashMap<String, AurRpcPackageInfo> = HashMap::new();
    let mut queried_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut any_batch_ok = false;
    let mut last_err: Option<String> = None;

    for chunk in foreign_pkgs.chunks(AUR_INFO_BATCH_SIZE) {
        let query = chunk
            .iter()
            .map(|p| format!("arg[]={}", url_encode_path_segment(&p.name)))
            .collect::<Vec<_>>()
            .join("&");
        let url = format!("{AUR_RPC_V5_BASE}/info?{query}");
        match run_aur_curl_get(&url).await {
            Ok(body) => match parse_aur_rpc_v5_results(&body) {
                Ok(records) => {
                    any_batch_ok = true;
                    for p in chunk {
                        queried_names.insert(p.name.to_ascii_lowercase());
                    }
                    for rec in records {
                        aur_map.insert(rec.name.to_ascii_lowercase(), rec);
                    }
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            },
            Err(e) => {
                last_err = Some(e.to_string());
                if !any_batch_ok {
                    break;
                }
            }
        }
    }

    if !any_batch_ok {
        return DeprecatedPackagesAuditReport {
            total_foreign,
            flagged: Vec::new(),
            healthy_count: 0,
            aur_reachable: false,
            warning: last_err.or_else(|| Some("AUR RPC v5 is unreachable".to_string())),
        };
    }

    let mut healthy_count = 0_usize;
    let mut flagged = Vec::new();
    for pkg in &foreign_pkgs {
        let key = pkg.name.to_ascii_lowercase();
        // Never falsely flag packages from a batch whose RPC request failed!
        if !queried_names.contains(&key) {
            continue;
        }
        let aur_info = aur_map.get(&key);
        let status = classify_foreign_package(aur_info);
        if status == ForeignPackageHealthStatus::Healthy {
            healthy_count += 1;
            continue;
        }
        let aur_url = aur_package_web_url(&pkg.name)
            .unwrap_or_else(|_| format!("{OFFICIAL_AUR_URL}/packages/{}", url_encode_path_segment(&pkg.name)));
        flagged.push(FlaggedPackageAuditItem {
            name: pkg.name.clone(),
            installed_version: pkg.version.clone(),
            installed_desc: pkg.description.clone(),
            status,
            aur_version: aur_info.map(|r| r.version.clone()),
            aur_url,
            maintainer: aur_info.and_then(|r| r.maintainer.clone()),
            num_votes: aur_info.map_or(0, |r| r.num_votes),
            replacements: Vec::new(),
        });
    }

    flagged.sort_by(|a, b| {
        status_severity_rank(&a.status)
            .cmp(&status_severity_rank(&b.status))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut warning = if flagged.len() > MAX_REPLACEMENT_AUDIT_PKGS {
        Some(format!(
            "Replacement discovery limited to the top {MAX_REPLACEMENT_AUDIT_PKGS} of {} flagged packages",
            flagged.len()
        ))
    } else {
        None
    };
    if let Some(err) = last_err {
        warning = Some(match warning {
            Some(w) => format!("{w}; partial AUR error: {err}"),
            None => format!("Partial AUR error: {err}"),
        });
    }

    let audit_limit = flagged.len().min(MAX_REPLACEMENT_AUDIT_PKGS);
    let sem = Arc::new(Semaphore::new(MAX_AUDIT_CONCURRENCY));
    let installed_arc = Arc::new(installed_names);
    let mut set = JoinSet::new();

    for (idx, item) in flagged.iter().take(audit_limit).enumerate() {
        let permit_sem = Arc::clone(&sem);
        let installed_ref = Arc::clone(&installed_arc);
        let pkg_name = item.name.clone();
        set.spawn(async move {
            let _permit = permit_sem.acquire_owned().await;
            let stem = normalize_package_stem(&pkg_name);
            let search_url = format!("{AUR_RPC_V5_BASE}/search/{}", url_encode_path_segment(&stem));
            let (official_hits, aur_hits) = tokio::join!(
                search_official_repo_for_stem(&stem),
                async {
                    match run_aur_curl_get(&search_url).await {
                        Ok(body) => parse_aur_rpc_v5_results(&body).unwrap_or_default(),
                        Err(_) => Vec::new(),
                    }
                }
            );
            let replacements = rank_replacement_candidates(
                &pkg_name,
                &stem,
                &official_hits,
                &aur_hits,
                &installed_ref,
            );
            (idx, replacements)
        });
    }

    while let Some(joined) = set.join_next().await {
        if let Ok((idx, replacements)) = joined
            && let Some(slot) = flagged.get_mut(idx)
        {
            slot.replacements = replacements;
        }
    }

    DeprecatedPackagesAuditReport {
        total_foreign,
        flagged,
        healthy_count,
        aur_reachable: true,
        warning,
    }
}

// Static migration scripts receiving `old_pkg` strictly as `$1` and `new_pkg` strictly as `$2`.
// Never interpolate package names into shell strings, never run `pacman -Sy <pkg>`, and never `-Rns`.
const MIGRATE_OFFICIAL_SCRIPT: &str = r#"set -uo pipefail
old_pkg="$1"
new_pkg="$2"
echo "=== NiriDesk Studio: Migrate $old_pkg -> $new_pkg (official repo) ==="
if sudo pacman -Syu --needed -- "$new_pkg"; then
  if pacman -Q -- "$old_pkg" >/dev/null 2>&1; then
    echo
    echo "Removing old package $old_pkg (pacman -Rn)..."
    sudo pacman -Rn -- "$old_pkg"
    rc=$?
  else
    echo "$old_pkg is no longer installed (already replaced)."
    rc=0
  fi
else
  rc=$?
fi
echo
read -r -p "Press Enter to close... " _ || true
exit "$rc""#;

const MIGRATE_AUR_PARU_SCRIPT: &str = r#"set -uo pipefail
old_pkg="$1"
new_pkg="$2"
echo "=== NiriDesk Studio: Migrate $old_pkg -> $new_pkg (AUR via paru) ==="
if paru -S -- "$new_pkg"; then
  if pacman -Q -- "$old_pkg" >/dev/null 2>&1; then
    echo
    echo "Removing old package $old_pkg (pacman -Rn)..."
    sudo pacman -Rn -- "$old_pkg"
    rc=$?
  else
    echo "$old_pkg is no longer installed (already replaced)."
    rc=0
  fi
else
  rc=$?
fi
echo
read -r -p "Press Enter to close... " _ || true
exit "$rc""#;

const MIGRATE_AUR_YAY_SCRIPT: &str = r#"set -uo pipefail
old_pkg="$1"
new_pkg="$2"
echo "=== NiriDesk Studio: Migrate $old_pkg -> $new_pkg (AUR via yay) ==="
if yay -S -- "$new_pkg"; then
  if pacman -Q -- "$old_pkg" >/dev/null 2>&1; then
    echo
    echo "Removing old package $old_pkg (pacman -Rn)..."
    sudo pacman -Rn -- "$old_pkg"
    rc=$?
  else
    echo "$old_pkg is no longer installed (already replaced)."
    rc=0
  fi
else
  rc=$?
fi
echo
read -r -p "Press Enter to close... " _ || true
exit "$rc""#;

/// Build a safe interactive terminal command vector migrating `old_pkg` -> `new_pkg`.
///
/// Strictly validates both package names with [`validate_arch_package_name`], rejects identical
/// source/target names, blocks protected core OS packages via [`is_protected_core_package`],
/// passes package names solely as positional args (`$1`, `$2`) to a static `bash -c` script,
/// uses `pacman -Syu --needed` for official targets (never `-Sy <pkg>`), and uses `pacman -Rn`
/// for old-package removal (never `-Rns`).
pub fn build_terminal_migrate_package_command(
    old_pkg: &str,
    new_pkg: &str,
    new_is_aur: bool,
) -> Result<Vec<String>, SystemOpsError> {
    validate_arch_package_name(old_pkg)?;
    validate_arch_package_name(new_pkg)?;
    if old_pkg == new_pkg {
        return Err(SystemOpsError::Validation(format!(
            "old and new package names must differ ('{old_pkg}')"
        )));
    }
    if is_protected_core_package(old_pkg) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to migrate/remove protected core package '{old_pkg}'"
        )));
    }

    let mut argv = resolve_terminal_exec_argv()?;
    let script = if new_is_aur {
        if command_in_path("paru") {
            MIGRATE_AUR_PARU_SCRIPT
        } else if command_in_path("yay") {
            MIGRATE_AUR_YAY_SCRIPT
        } else {
            return Err(SystemOpsError::CommandFailed(
                "no AUR helper (paru or yay) is installed for AUR replacement migration".into(),
            ));
        }
    } else {
        MIGRATE_OFFICIAL_SCRIPT
    };

    argv.extend([
        "bash".to_string(),
        "-c".to_string(),
        script.to_string(),
        "_".to_string(),
        old_pkg.to_string(),
        new_pkg.to_string(),
    ]);
    Ok(argv)
}

// ============================================================================
// Unit Tests (100% offline, zero real network or system mutations)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch_mirrors_bundle::{parse_mirrorlist, render_mirrorlist};
    use crate::system_ops::current_unix_ms;
    use std::os::unix::fs::PermissionsExt;

    fn make_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-aur-onboard-{tag}-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn env_probe_detects_helpers_base_devel_repos_and_prefs() {
        let tmp = make_temp_dir("probe");
        let local_db = tmp.join("local");
        fs::create_dir_all(local_db.join("base-devel-1-3")).unwrap();
        fs::create_dir_all(local_db.join("git-2.49.0-1")).unwrap();

        let pacman_conf = tmp.join("pacman.conf");
        fs::write(
            &pacman_conf,
            "[options]\nParallelDownloads = 5\n# [multilib]\n[multilib] # enabled\n#[archlinuxcn]\n",
        )
        .unwrap();

        let paru_conf = tmp.join("paru.conf");
        fs::write(
            &paru_conf,
            "[options]\nBottomUp\n#SudoLoop\nDevel\nAurUrl = https://aur.archlinux.org\n",
        )
        .unwrap();

        let yay_conf = tmp.join("config.json");
        let paths = AurProbePaths {
            pacman_local_db: local_db,
            pacman_conf,
            paru_conf,
            yay_config_json: yay_conf,
        };

        let status = probe_aur_environment_in(&paths, |bin| matches!(bin, "paru" | "git" | "curl"));
        assert!(status.paru_installed);
        assert!(!status.yay_installed);
        assert_eq!(status.active_helper.as_deref(), Some("paru"));
        assert!(status.base_devel_installed);
        assert!(status.git_installed);
        assert!(status.curl_installed);
        assert!(!status.reflector_installed);
        assert!(status.multilib_enabled);
        assert!(!status.archlinuxcn_enabled);
        assert!(status.paru_conf_exists);
        assert!(!status.yay_conf_exists);
        assert!(status.helper_prefs.bottom_up);
        assert!(!status.helper_prefs.sudo_loop);
        assert!(status.helper_prefs.devel);
        assert_eq!(
            status.helper_prefs.aur_url.as_deref(),
            Some("https://aur.archlinux.org")
        );

        // False positive guard: `base-devel-extra-1-1` alone must NOT count as `base-devel`.
        let local_db2 = tmp.join("local2");
        fs::create_dir_all(local_db2.join("base-devel-extra-1-1")).unwrap();
        let paths2 = AurProbePaths {
            pacman_local_db: local_db2,
            ..paths
        };
        let status2 = probe_aur_environment_in(&paths2, |bin| bin == "yay");
        assert_eq!(status2.active_helper.as_deref(), Some("yay"));
        assert!(!status2.base_devel_installed);

        // Fallback check: `makepkg` + `gcc` + `patch` satisfies `base_devel_installed`.
        let status3 =
            probe_aur_environment_in(&paths2, |bin| matches!(bin, "makepkg" | "gcc" | "patch"));
        assert!(status3.base_devel_installed);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn aur_helper_install_command_uses_syu_needed_and_positional_args() {
        let (_prog, paru_args) = build_aur_helper_install_command(AurHelperChoice::ParuBin);
        let script = &paru_args[3];
        assert!(script.contains("sudo pacman -Syu --needed base-devel git"));
        assert!(!script.contains("pacman -Sy "));
        assert!(script.contains("mktemp -d"));
        assert!(script.contains("makepkg -si"));
        assert!(script.contains("rm -rf -- \"$tmpdir\""));
        assert_eq!(paru_args[5], "https://aur.archlinux.org/paru-bin.git");
        assert_eq!(paru_args[6], "paru-bin");

        let (_prog2, yay_args) = build_aur_helper_install_command(AurHelperChoice::YayBin);
        assert_eq!(yay_args[5], "https://aur.archlinux.org/yay-bin.git");
        assert_eq!(yay_args[6], "yay-bin");
    }

    #[test]
    fn mirror_presets_prepend_dedup_and_render_cleanly() {
        let presets = curated_mirror_region_presets();
        assert_eq!(presets.len(), 5);

        let raw = "## Existing\n#Server = https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch\nServer = https://example.org/archlinux/$repo/os/$arch\n";
        let doc = parse_mirrorlist(raw);
        let merged = merge_mirror_preset_into_doc(&doc, MirrorRegionPreset::ChinaMainland);

        // 6 China preset mirrors + 1 non-duplicate existing mirror (TUNA deduplicated case-insensitively).
        assert_eq!(merged.len(), 7);
        assert!(merged[0].url.contains("mirrors.ustc.edu.cn"));
        assert!(merged[0].enabled);
        assert!(merged.last().unwrap().url.contains("example.org"));
        assert_eq!(merged.iter().enumerate().filter(|(i, e)| e.id != *i).count(), 0);

        let rendered = render_mirrorlist(&doc, &merged).unwrap();
        assert!(rendered.contains("Server = https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch"));
        assert!(rendered.contains("Server = https://example.org/archlinux/$repo/os/$arch"));
    }

    #[test]
    fn aur_url_validation_accepts_https_and_rejects_http_and_injection() {
        assert_eq!(
            validate_aur_url("https://aur.archlinux.org/").unwrap(),
            "https://aur.archlinux.org"
        );
        assert!(validate_aur_url("https://mirror.example.com:8443/aur").is_ok());
        assert!(validate_aur_url("http://aur.archlinux.org").is_err());
        assert!(validate_aur_url("file:///etc/passwd").is_err());
        assert!(validate_aur_url("https://user:pass@aur.archlinux.org").is_err());
        assert!(validate_aur_url("https://aur.archlinux.org;id").is_err());
        assert!(validate_aur_url("https://aur.archlinux.org\nEvil").is_err());
        assert!(validate_aur_url("-o /tmp/pwn").is_err());
        assert!(!curated_aur_url_presets().is_empty());
    }

    #[test]
    fn paru_conf_and_yay_json_roundtrip_and_preserve_unknown_entries() {
        let orig_paru = "# User comment\n[options]\nPgpFetch\n#BottomUp\nSudoLoop\nAurUrl = https://old.example.com\n\n[bin]\nFileManager = yazi\n";
        let prefs = AurHelperPrefs {
            bottom_up: true,
            sudo_loop: false,
            devel: true,
            clean_after: true,
            aur_url: Some("https://aur.archlinux.org".to_string()),
        };
        let patched = patch_paru_conf(orig_paru, &prefs).unwrap();
        assert!(patched.contains("PgpFetch"));
        assert!(patched.contains("FileManager = yazi"));
        assert!(patched.contains("\nBottomUp\n"));
        assert!(patched.contains("\n#SudoLoop\n"));
        assert!(patched.contains("\nDevel\n"));
        assert!(patched.contains("\nCleanAfter\n"));
        assert!(patched.contains("AurUrl = https://aur.archlinux.org"));
        assert_eq!(parse_paru_conf(&patched), prefs);

        // Clearing `aur_url` comments out the previous URL without deleting it.
        let cleared = AurHelperPrefs {
            aur_url: None,
            ..prefs.clone()
        };
        let patched_cleared = patch_paru_conf(&patched, &cleared).unwrap();
        assert!(patched_cleared.contains("#AurUrl = https://aur.archlinux.org"));
        assert_eq!(parse_paru_conf(&patched_cleared).aur_url, None);

        // Yay config.json preserves unrelated keys.
        let orig_yay = r#"{"sortby":"votes","requestsplitn":150,"bottomup":false}"#;
        let patched_yay = patch_yay_config_json(orig_yay, &prefs).unwrap();
        let val: Value = serde_json::from_str(&patched_yay).unwrap();
        assert_eq!(val["sortby"], "votes");
        assert_eq!(val["requestsplitn"], 150);
        assert_eq!(val["bottomup"], true);
        assert_eq!(val["sudoloop"], false);
        assert_eq!(val["devel"], true);
        assert_eq!(val["cleanAfter"], true);
        assert_eq!(val["aururl"], "https://aur.archlinux.org");
        assert_eq!(parse_yay_config_json(&patched_yay).unwrap(), prefs);

        // Atomic backup-backed saves write mode 0o600 and create backup files.
        let tmp = make_temp_dir("save");
        let backups = tmp.join("backups");
        let paru_path = tmp.join("paru.conf");
        let yay_path = tmp.join("config.json");
        fs::write(&paru_path, orig_paru).unwrap();
        fs::write(&yay_path, orig_yay).unwrap();

        let b1 = save_paru_conf_in(&paru_path, &backups, &prefs).unwrap();
        let b2 = save_yay_config_json_in(&yay_path, &backups, &prefs).unwrap();
        assert!(b1.is_some());
        assert!(b2.is_some());
        assert_eq!(
            fs::symlink_metadata(&paru_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::symlink_metadata(&yay_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normalize_stem_strips_variant_suffixes_iteratively_with_min_len() {
        assert_eq!(normalize_package_stem("antigravity-latest-bin"), "antigravity");
        assert_eq!(normalize_package_stem("visual-studio-code-bin"), "visual-studio-code");
        assert_eq!(normalize_package_stem("google-chrome-beta"), "google-chrome");
        assert_eq!(normalize_package_stem("mytool-git-bin"), "mytool");
        assert_eq!(normalize_package_stem("a-bin"), "a-bin");
        assert_eq!(normalize_package_stem("neovim"), "neovim");
    }

    #[test]
    fn aur_rpc_parser_and_health_classifier_handle_all_states() {
        let sample = r#"{
            "version": 5,
            "type": "multiinfo",
            "resultcount": 3,
            "results": [
                {
                    "Name": "healthy-pkg",
                    "Version": "2.0.0-1",
                    "Description": "Active tool",
                    "Maintainer": "alice",
                    "NumVotes": 42,
                    "Popularity": 3.5,
                    "OutOfDate": null,
                    "Provides": ["healthy=2.0"],
                    "Replaces": [],
                    "Conflicts": []
                },
                {
                    "Name": "orphan-pkg",
                    "Version": "1.0.0-1",
                    "Description": "Abandoned",
                    "Maintainer": null,
                    "NumVotes": 5,
                    "Popularity": 0.1,
                    "OutOfDate": null
                },
                {
                    "Name": "stale-pkg",
                    "Version": "0.9-1",
                    "Description": "Flagged old",
                    "Maintainer": "bob",
                    "NumVotes": 10,
                    "Popularity": 1.2,
                    "OutOfDate": 1730000000
                }
            ]
        }"#;

        let parsed = parse_aur_rpc_v5_results(sample).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(
            classify_foreign_package(Some(&parsed[0])),
            ForeignPackageHealthStatus::Healthy
        );
        assert_eq!(
            classify_foreign_package(Some(&parsed[1])),
            ForeignPackageHealthStatus::Orphaned
        );
        assert_eq!(
            classify_foreign_package(Some(&parsed[2])),
            ForeignPackageHealthStatus::OutOfDate {
                flagged_epoch: 1730000000
            }
        );
        assert_eq!(
            classify_foreign_package(None),
            ForeignPackageHealthStatus::RemovedFromAur
        );

        let err_json = r#"{"version":5,"type":"error","error":"Too many package results."}"#;
        assert!(parse_aur_rpc_v5_results(err_json).is_err());
    }

    #[test]
    fn replacement_ranker_prioritizes_official_then_maintained_aur_and_skips_self() {
        let official = vec![RepoSearchResult {
            repo: "extra".to_string(),
            name: "foo".to_string(),
            version: "3.1.0-1".to_string(),
            description: "Official foo".to_string(),
            installed: false,
            is_aur: false,
        }];
        let aur = vec![
            AurRpcPackageInfo {
                name: "foo-latest-bin".to_string(),
                version: "2.0-1".to_string(),
                description: "Self".to_string(),
                maintainer: None,
                ..Default::default()
            },
            AurRpcPackageInfo {
                name: "foo-bin".to_string(),
                version: "3.1.0-1".to_string(),
                description: "Maintained bin".to_string(),
                maintainer: Some("carol".to_string()),
                num_votes: 120,
                popularity: 8.5,
                provides: vec!["foo=3.1.0".to_string()],
                ..Default::default()
            },
            AurRpcPackageInfo {
                name: "foo-dead-git".to_string(),
                version: "1.0-1".to_string(),
                description: "Orphan git".to_string(),
                maintainer: None,
                ..Default::default()
            },
            AurRpcPackageInfo {
                name: "foo-next-bin".to_string(),
                version: "3.2.0-1".to_string(),
                description: "Explicit replacement".to_string(),
                maintainer: Some("dave".to_string()),
                num_votes: 30,
                popularity: 4.0,
                replaces: vec!["foo-latest-bin".to_string()],
                ..Default::default()
            },
        ];

        let ranked = rank_replacement_candidates(
            "foo-latest-bin",
            "foo",
            &official,
            &aur,
            &HashSet::new(),
        );
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].name, "foo");
        assert!(ranked[0].is_official);
        assert_eq!(ranked[1].name, "foo-next-bin");
        assert_eq!(ranked[2].name, "foo-bin");
        assert!(!ranked.iter().any(|c| c.name == "foo-latest-bin"));
        assert!(!ranked.iter().any(|c| c.name == "foo-dead-git"));
    }

    #[test]
    fn migration_command_blocks_core_and_injection_and_uses_safe_flags() {
        let off = build_terminal_migrate_package_command("foo-latest-bin", "foo", false).unwrap();
        let off_script = &off[4];
        assert!(off_script.contains("sudo pacman -Syu --needed -- \"$new_pkg\""));
        assert!(off_script.contains("sudo pacman -Rn -- \"$old_pkg\""));
        assert!(!off_script.contains("-Sy "));
        assert!(!off_script.contains("-Rns"));
        assert_eq!(off[6], "foo-latest-bin");
        assert_eq!(off[7], "foo");

        let aur = build_terminal_migrate_package_command("foo-latest-bin", "foo-bin", true).unwrap();
        let aur_script = &aur[4];
        assert!(aur_script.contains("-S -- \"$new_pkg\""));
        assert!(aur_script.contains("sudo pacman -Rn -- \"$old_pkg\""));
        assert!(!aur_script.contains("-Rns"));

        assert!(build_terminal_migrate_package_command("systemd", "foo", false).is_err());
        assert!(build_terminal_migrate_package_command("foo", "foo", false).is_err());
        assert!(build_terminal_migrate_package_command("foo;id", "bar", false).is_err());
        assert!(build_terminal_migrate_package_command("foo", "--noconfirm", false).is_err());
        assert_eq!(
            aur_package_web_url("paru-bin").unwrap(),
            "https://aur.archlinux.org/packages/paru-bin"
        );
        assert!(aur_package_web_url("../evil").is_err());
    }
}
