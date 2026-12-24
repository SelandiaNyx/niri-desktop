//! Bounded read-only sysfs/procfs/pacman probing for `kernel_tunables`.

use std::path::Path;

use super::{KernelTunablesSnapshot, PACMAN_CONF_PATH, PROC_SYS_VM_DIR, THP_SYSFS_DIR};

const MAX_SYSFS_TUNABLE_BYTES: usize = 4096;
const MAX_PACMAN_CONF_BYTES: usize = 512 * 1024;
const MAX_THP_TOKEN_LEN: usize = 32;

/// Extract the bracketed active token (e.g. `always [madvise] never` -> `"madvise"`), rejecting
/// control, Unicode Bidi, non-ASCII, or oversized tokens.
pub fn parse_thp_active_token(raw: &str) -> String {
    for token in raw.split_whitespace() {
        if let Some(active) = token.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            && !active.is_empty()
            && active.len() <= MAX_THP_TOKEN_LEN
            && active
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'_'))
        {
            return active.to_string();
        }
    }
    "unavailable".to_string()
}

fn read_sysfs_bounded(path: &Path) -> Option<String> {
    crate::fs_safe::read_string_bounded_strict(path, MAX_SYSFS_TUNABLE_BYTES, false).ok()
}

fn read_trimmed_u32(path: &Path) -> Option<u32> {
    read_sysfs_bounded(path)?.trim().parse::<u32>().ok()
}

fn read_trimmed_u64(path: &Path) -> Option<u64> {
    read_sysfs_bounded(path)?.trim().parse::<u64>().ok()
}

/// Parse `ParallelDownloads` and uncommented `Color` inside `[options]` of `/etc/pacman.conf`.
pub fn parse_pacman_conf_options(content: &str) -> (Option<u32>, bool) {
    let mut in_options = false;
    let mut parallel_downloads = None;
    let mut color_enabled = false;

    for raw in content.lines() {
        let uncommented = raw.split('#').next().unwrap_or("").trim();
        if uncommented.is_empty() {
            continue;
        }
        if uncommented.starts_with('[') && uncommented.ends_with(']') && uncommented.len() > 2 {
            let section = uncommented[1..uncommented.len() - 1].trim();
            in_options = section.eq_ignore_ascii_case("options");
            continue;
        }
        if !in_options {
            continue;
        }
        if uncommented == "Color" {
            color_enabled = true;
        } else if let Some((lhs, rhs)) = uncommented.split_once('=')
            && lhs.trim() == "ParallelDownloads"
            && let Ok(val) = rhs.trim().parse::<u32>()
        {
            parallel_downloads = Some(val);
        }
    }

    (parallel_downloads, color_enabled)
}

/// Probe live kernel THP, VM sysctl parameters, and `/etc/pacman.conf` in read-only mode.
pub fn probe_kernel_tunables() -> KernelTunablesSnapshot {
    probe_kernel_tunables_at(
        Path::new(THP_SYSFS_DIR),
        Path::new(PROC_SYS_VM_DIR),
        Path::new(PACMAN_CONF_PATH),
    )
}

/// Testable sysfs/procfs/pacman probe against explicit base directories.
pub fn probe_kernel_tunables_at(
    thp_dir: &Path,
    vm_dir: &Path,
    pacman_conf_path: &Path,
) -> KernelTunablesSnapshot {
    let thp_enabled = read_sysfs_bounded(&thp_dir.join("enabled"))
        .map(|s| parse_thp_active_token(&s))
        .unwrap_or_else(|| "unavailable".to_string());
    let thp_defrag = read_sysfs_bounded(&thp_dir.join("defrag"))
        .map(|s| parse_thp_active_token(&s))
        .unwrap_or_else(|| "unavailable".to_string());

    let vm_swappiness = read_trimmed_u32(&vm_dir.join("swappiness"));
    let vm_max_map_count = read_trimmed_u64(&vm_dir.join("max_map_count"));
    let vm_vfs_cache_pressure = read_trimmed_u32(&vm_dir.join("vfs_cache_pressure"));

    let (pacman_parallel_downloads, pacman_color_enabled) =
        crate::fs_safe::read_string_bounded_strict(pacman_conf_path, MAX_PACMAN_CONF_BYTES, false)
            .map(|txt| parse_pacman_conf_options(&txt))
            .unwrap_or((None, false));

    KernelTunablesSnapshot {
        thp_enabled,
        thp_defrag,
        vm_swappiness,
        vm_max_map_count,
        vm_vfs_cache_pressure,
        pacman_parallel_downloads,
        pacman_color_enabled,
    }
}
