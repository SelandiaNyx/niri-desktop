//! Universal x86_64 Arch Linux kernel & package-manager tunables with read-only sysfs/procfs
//! probing, pure-Rust lossless config patchers, backup-first persistence, and Polkit elevation.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::system_ops::{
    SystemOpsError, create_config_backup_bytes, ensure_command_available, run_pkexec_args,
    validate_ini_or_conf_text, validate_staged_polkit_file, write_staged_polkit_file,
};

pub const THP_TMPFILES_PATH: &str = "/etc/tmpfiles.d/99-niridesk-thp-madvise.conf";
pub const SYSCTL_STUDIO_PATH: &str = "/etc/sysctl.d/99-niridesk-studio.conf";
pub const PACMAN_CONF_PATH: &str = "/etc/pacman.conf";

const THP_SYSFS_DIR: &str = "/sys/kernel/mm/transparent_hugepage";
const PROC_SYS_VM_DIR: &str = "/proc/sys/vm";

// Roll back to prior file content (or remove newly created file) if live apply fails so broken
// sysctl / tmpfiles configs never persist across reboot.
const THP_APPLY_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" \"$2\"; \
if ! systemd-tmpfiles --create \"$2\"; then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  exit 1; \
fi";
const SYSCTL_APPLY_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" \"$2\"; \
if ! sysctl --load=\"$2\"; then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  exit 1; \
fi";

/// Snapshot of live kernel memory / THP settings and `/etc/pacman.conf` options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelTunablesSnapshot {
    pub thp_enabled: String,
    pub thp_defrag: String,
    pub vm_swappiness: Option<u32>,
    pub vm_max_map_count: Option<u64>,
    pub vm_vfs_cache_pressure: Option<u32>,
    pub pacman_parallel_downloads: Option<u32>,
    pub pacman_color_enabled: bool,
}

impl Default for KernelTunablesSnapshot {
    fn default() -> Self {
        Self {
            thp_enabled: "unavailable".to_string(),
            thp_defrag: "unavailable".to_string(),
            vm_swappiness: None,
            vm_max_map_count: None,
            vm_vfs_cache_pressure: None,
            pacman_parallel_downloads: None,
            pacman_color_enabled: false,
        }
    }
}

/// Extract the bracketed active token (e.g. `always [madvise] never` -> `"madvise"`).
pub fn parse_thp_active_token(raw: &str) -> String {
    for token in raw.split_whitespace() {
        if let Some(active) = token.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            && !active.is_empty()
        {
            return active.to_string();
        }
    }
    "unavailable".to_string()
}

fn read_trimmed_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse::<u32>().ok()
}

fn read_trimmed_u64(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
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
    let thp_enabled = fs::read_to_string(thp_dir.join("enabled"))
        .map(|s| parse_thp_active_token(&s))
        .unwrap_or_else(|_| "unavailable".to_string());
    let thp_defrag = fs::read_to_string(thp_dir.join("defrag"))
        .map(|s| parse_thp_active_token(&s))
        .unwrap_or_else(|_| "unavailable".to_string());

    let vm_swappiness = read_trimmed_u32(&vm_dir.join("swappiness"));
    let vm_max_map_count = read_trimmed_u64(&vm_dir.join("max_map_count"));
    let vm_vfs_cache_pressure = read_trimmed_u32(&vm_dir.join("vfs_cache_pressure"));

    let (pacman_parallel_downloads, pacman_color_enabled) =
        crate::fs_safe::read_string_bounded_strict(pacman_conf_path, 512 * 1024, false)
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

/// Validate a Transparent Huge Pages policy string (`"madvise"`, `"always"`, or `"never"`).
pub fn validate_thp_mode(mode: &str) -> Result<&'static str, SystemOpsError> {
    match mode.trim() {
        "madvise" => Ok("madvise"),
        "always" => Ok("always"),
        "never" => Ok("never"),
        other => Err(SystemOpsError::Validation(format!(
            "invalid THP mode '{other}' (expected madvise, always, or never)"
        ))),
    }
}

/// Render `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf` using `w-` so kernels without THP
/// or read-only sysfs degrade safely at boot.
pub fn render_thp_tmpfiles_conf(mode: &str) -> Result<String, SystemOpsError> {
    let canonical = validate_thp_mode(mode)?;
    let defrag = match canonical {
        "madvise" => "defer+madvise",
        "always" => "madvise",
        "never" => "never",
        _ => "defer+madvise",
    };
    Ok(format!(
        "# Managed by NiriDesk Studio · Universal x86_64 Arch Linux THP Policy\n\
         # Uses `w-` so kernels without CONFIG_TRANSPARENT_HUGEPAGE ignore safely.\n\
         w- /sys/kernel/mm/transparent_hugepage/enabled - - - - {canonical}\n\
         w- /sys/kernel/mm/transparent_hugepage/defrag - - - - {defrag}\n"
    ))
}

/// Validate safe ranges for `vm.swappiness` (`0..=200`, matching Linux kernel & ZRAM `150..=180`),
/// `vm.max_map_count`, and `vm.vfs_cache_pressure`.
pub fn validate_vm_tunables(
    swappiness: u32,
    max_map_count: u64,
    vfs_cache_pressure: u32,
) -> Result<(), SystemOpsError> {
    if swappiness > 200 {
        return Err(SystemOpsError::Validation(format!(
            "vm.swappiness {swappiness} out of safe range (expected 0..=200)"
        )));
    }
    if !(65_530..=2_147_483_642).contains(&max_map_count) {
        return Err(SystemOpsError::Validation(format!(
            "vm.max_map_count {max_map_count} out of safe range (expected 65530..=2147483642)"
        )));
    }
    if !(10..=200).contains(&vfs_cache_pressure) {
        return Err(SystemOpsError::Validation(format!(
            "vm.vfs_cache_pressure {vfs_cache_pressure} out of safe range (expected 10..=200)"
        )));
    }
    Ok(())
}

/// Render `/etc/sysctl.d/99-niridesk-studio.conf`.
pub fn render_sysctl_studio_conf(
    swappiness: u32,
    max_map_count: u64,
    vfs_cache_pressure: u32,
) -> String {
    format!(
        "# Managed by NiriDesk Studio · Virtual Memory & Gaming Mapping Tunables\n\
         vm.swappiness = {swappiness}\n\
         vm.max_map_count = {max_map_count}\n\
         vm.vfs_cache_pressure = {vfs_cache_pressure}\n"
    )
}

/// Validate `ParallelDownloads` range (`1..=32`).
pub fn validate_pacman_parallel_downloads(parallel_downloads: u32) -> Result<(), SystemOpsError> {
    if !(1..=32).contains(&parallel_downloads) {
        return Err(SystemOpsError::Validation(format!(
            "ParallelDownloads {parallel_downloads} out of safe range (expected 1..=32)"
        )));
    }
    Ok(())
}

fn is_commented_pacman_key(raw_line: &str, key: &str, require_eq: bool) -> bool {
    let trimmed = raw_line.trim_start();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return false;
    };
    let rest = after_hash.trim_start();
    let Some(tail) = rest.strip_prefix(key) else {
        return false;
    };
    let tail_trim = tail.trim_start();
    if require_eq {
        tail_trim.starts_with('=')
    } else {
        tail_trim.is_empty() || tail_trim.starts_with('#')
    }
}

fn is_active_pacman_key(raw_line: &str, key: &str, require_eq: bool) -> bool {
    let uncommented = raw_line.split('#').next().unwrap_or("").trim();
    if uncommented.is_empty() {
        return false;
    }
    if require_eq {
        uncommented
            .split_once('=')
            .is_some_and(|(lhs, _)| lhs.trim() == key)
    } else {
        uncommented == key
    }
}

/// Losslessly patch `ParallelDownloads` and `Color` inside `[options]` of `/etc/pacman.conf`,
/// preserving all comments, repository blocks, `SigLevel`, `HoldPkg`, and custom options.
pub fn patch_pacman_conf_options(existing: &str, parallel_downloads: u32, color: bool) -> String {
    let had_trailing_newline = existing.ends_with('\n');
    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();

    let mut options_header_idx: Option<usize> = None;
    let mut options_end_idx: usize = lines.len();

    for (idx, line) in lines.iter().enumerate() {
        let uncommented = line.split('#').next().unwrap_or("").trim();
        if uncommented.starts_with('[') && uncommented.ends_with(']') && uncommented.len() > 2 {
            let section = uncommented[1..uncommented.len() - 1].trim();
            if options_header_idx.is_none() && section.eq_ignore_ascii_case("options") {
                options_header_idx = Some(idx);
            } else if options_header_idx.is_some() {
                options_end_idx = idx;
                break;
            }
        }
    }

    let Some(header_idx) = options_header_idx else {
        let mut prefix = vec![
            "[options]".to_string(),
            format!("ParallelDownloads = {parallel_downloads}"),
        ];
        if color {
            prefix.push("Color".to_string());
        }
        if !lines.is_empty() {
            prefix.push(String::new());
            prefix.extend(lines);
        }
        let mut out = prefix.join("\n");
        if had_trailing_newline || !out.is_empty() {
            out.push('\n');
        }
        return out;
    };

    let body_start = header_idx + 1;
    let mut active_pd_indices = Vec::new();
    let mut commented_pd_idx = None;
    let mut active_color_indices = Vec::new();
    let mut commented_color_idx = None;

    for (idx, line) in lines.iter().enumerate().take(options_end_idx).skip(body_start) {
        if is_active_pacman_key(line, "ParallelDownloads", true) {
            active_pd_indices.push(idx);
        } else if commented_pd_idx.is_none()
            && is_commented_pacman_key(line, "ParallelDownloads", true)
        {
            commented_pd_idx = Some(idx);
        }

        if is_active_pacman_key(line, "Color", false) {
            active_color_indices.push(idx);
        } else if commented_color_idx.is_none()
            && is_commented_pacman_key(line, "Color", false)
        {
            commented_color_idx = Some(idx);
        }
    }

    let mut append_lines = Vec::new();

    if let Some(&first_active) = active_pd_indices.first() {
        lines[first_active] = format!("ParallelDownloads = {parallel_downloads}");
        for &dup_idx in active_pd_indices.iter().skip(1) {
            lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
        }
    } else if let Some(c_idx) = commented_pd_idx {
        lines[c_idx] = format!("ParallelDownloads = {parallel_downloads}");
    } else {
        append_lines.push(format!("ParallelDownloads = {parallel_downloads}"));
    }

    if let Some(&first_active) = active_color_indices.first() {
        lines[first_active] = if color {
            "Color".to_string()
        } else {
            "#Color".to_string()
        };
        for &dup_idx in active_color_indices.iter().skip(1) {
            lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
        }
    } else if let Some(c_idx) = commented_color_idx {
        if color {
            lines[c_idx] = "Color".to_string();
        }
    } else if color {
        append_lines.push("Color".to_string());
    }

    if !append_lines.is_empty() {
        let mut insert_pos = options_end_idx;
        while insert_pos > body_start && lines[insert_pos - 1].trim().is_empty() {
            insert_pos -= 1;
        }
        lines.splice(insert_pos..insert_pos, append_lines);
    }

    let mut out = lines.join("\n");
    if (had_trailing_newline || !existing.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Build validated `pkexec` argv for writing & activating `THP_TMPFILES_PATH`.
pub fn build_thp_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        THP_APPLY_PKEXEC_SCRIPT.to_string(),
        "niridesk-thp-apply".to_string(),
        staged_path.to_string_lossy().into_owned(),
        THP_TMPFILES_PATH.to_string(),
    ])
}

/// Build validated `pkexec` argv for installing `SYSCTL_STUDIO_PATH` and running `sysctl --load`.
pub fn build_sysctl_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        SYSCTL_APPLY_PKEXEC_SCRIPT.to_string(),
        "niridesk-sysctl-apply".to_string(),
        staged_path.to_string_lossy().into_owned(),
        SYSCTL_STUDIO_PATH.to_string(),
    ])
}

/// Build validated `pkexec` argv for atomically installing `/etc/pacman.conf` (no shell).
pub fn build_pacman_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        staged_path.to_string_lossy().into_owned(),
        PACMAN_CONF_PATH.to_string(),
    ])
}

fn backup_existing_etc_file_if_readable(target: &Path, spec_id: &str) -> Result<(), SystemOpsError> {
    if let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(target, 512 * 1024, false) {
        let backups_root = state_root_dir().join("config-backups");
        let _ = create_config_backup_bytes(&backups_root, spec_id, &bytes)?;
    }
    Ok(())
}

/// Apply Transparent Huge Pages policy (`"madvise" | "always" | "never"`), backing up any existing
/// `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf` and activating immediately via Polkit.
pub async fn apply_thp_mode_via_polkit(mode: &str) -> Result<(), SystemOpsError> {
    let rendered = render_thp_tmpfiles_conf(mode)?;
    if !ensure_command_available("install") || !ensure_command_available("systemd-tmpfiles") {
        return Err(SystemOpsError::CommandFailed(
            "install or systemd-tmpfiles is unavailable".into(),
        ));
    }
    backup_existing_etc_file_if_readable(Path::new(THP_TMPFILES_PATH), "etc.thp_madvise")?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_thp_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}

/// Persist and live-apply `vm.swappiness`, `vm.max_map_count`, and `vm.vfs_cache_pressure` via Polkit.
pub async fn apply_vm_tunables_via_polkit(
    swappiness: u32,
    max_map_count: u64,
    vfs_cache_pressure: u32,
) -> Result<(), SystemOpsError> {
    validate_vm_tunables(swappiness, max_map_count, vfs_cache_pressure)?;
    if !ensure_command_available("install") || !ensure_command_available("sysctl") {
        return Err(SystemOpsError::CommandFailed(
            "install or sysctl is unavailable".into(),
        ));
    }
    let rendered = render_sysctl_studio_conf(swappiness, max_map_count, vfs_cache_pressure);
    backup_existing_etc_file_if_readable(Path::new(SYSCTL_STUDIO_PATH), "etc.sysctl_studio")?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_sysctl_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}

/// Patch `ParallelDownloads` and `Color` in `/etc/pacman.conf` while saving a local backup first.
pub async fn apply_pacman_options_via_polkit(
    parallel_downloads: u32,
    color: bool,
) -> Result<(), SystemOpsError> {
    validate_pacman_parallel_downloads(parallel_downloads)?;
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed("install is unavailable".into()));
    }
    let pacman_path = Path::new(PACMAN_CONF_PATH);
    let existing = crate::fs_safe::read_string_bounded_strict(pacman_path, 512 * 1024, false)?;
    let patched = patch_pacman_conf_options(&existing, parallel_downloads, color);
    validate_ini_or_conf_text(&patched)?;

    let backups_root = state_root_dir().join("config-backups");
    create_config_backup_bytes(&backups_root, "etc.pacman", existing.as_bytes())?;

    let staged = write_staged_polkit_file(patched.as_bytes())?;
    let args = build_pacman_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn probes_thp_vm_and_pacman_options_gracefully() {
        let tmp = unique_tmp_dir("kt-probe");
        let thp = tmp.join("thp");
        let vm = tmp.join("vm");
        fs::create_dir_all(&thp).unwrap();
        fs::create_dir_all(&vm).unwrap();
        fs::write(thp.join("enabled"), "always [madvise] never\n").unwrap();
        fs::write(thp.join("defrag"), "always defer [defer+madvise] madvise never\n").unwrap();
        fs::write(vm.join("swappiness"), "60\n").unwrap();
        fs::write(vm.join("max_map_count"), "1048576\n").unwrap();
        fs::write(vm.join("vfs_cache_pressure"), "50\n").unwrap();

        let pac = tmp.join("pacman.conf");
        fs::write(
            &pac,
            "# Arch pacman\n[options]\n#Color\nParallelDownloads = 8\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n",
        )
        .unwrap();

        let snap = probe_kernel_tunables_at(&thp, &vm, &pac);
        assert_eq!(snap.thp_enabled, "madvise");
        assert_eq!(snap.thp_defrag, "defer+madvise");
        assert_eq!(snap.vm_swappiness, Some(60));
        assert_eq!(snap.vm_max_map_count, Some(1_048_576));
        assert_eq!(snap.vm_vfs_cache_pressure, Some(50));
        assert_eq!(snap.pacman_parallel_downloads, Some(8));
        assert!(!snap.pacman_color_enabled);

        // Missing paths degrade gracefully without panicking
        let missing = probe_kernel_tunables_at(&tmp.join("missing1"), &tmp.join("missing2"), &tmp.join("missing3"));
        assert_eq!(missing.thp_enabled, "unavailable");
        assert_eq!(missing.thp_defrag, "unavailable");
        assert_eq!(missing.vm_swappiness, None);
        assert_eq!(missing.pacman_parallel_downloads, None);
        assert!(!missing.pacman_color_enabled);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn thp_and_sysctl_render_and_validate_safe_ranges() {
        let madvise_conf = render_thp_tmpfiles_conf("madvise").unwrap();
        assert!(madvise_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise"));
        assert!(madvise_conf.contains("w- /sys/kernel/mm/transparent_hugepage/defrag - - - - defer+madvise"));

        let always_conf = render_thp_tmpfiles_conf("always").unwrap();
        assert!(always_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - always"));
        let never_conf = render_thp_tmpfiles_conf("never").unwrap();
        assert!(never_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - never"));
        assert!(render_thp_tmpfiles_conf("bogus").is_err());

        assert!(validate_vm_tunables(0, 1_048_576, 50).is_ok());
        assert!(validate_vm_tunables(60, 1_048_576, 50).is_ok());
        assert!(validate_vm_tunables(180, 1_048_576, 50).is_ok());
        assert!(validate_vm_tunables(200, 1_048_576, 50).is_ok());
        assert!(validate_vm_tunables(201, 1_048_576, 50).is_err());
        assert!(validate_vm_tunables(60, 1000, 50).is_err());
        assert!(validate_vm_tunables(60, 2_147_483_643, 50).is_err());
        assert!(validate_vm_tunables(60, 1_048_576, 9).is_err());
        assert!(validate_vm_tunables(60, 1_048_576, 201).is_err());

        let sysctl = render_sysctl_studio_conf(60, 1_048_576, 50);
        assert!(sysctl.contains("vm.swappiness = 60\n"));
        assert!(sysctl.contains("vm.max_map_count = 1048576\n"));
        assert!(sysctl.contains("vm.vfs_cache_pressure = 50\n"));
        validate_ini_or_conf_text(&sysctl).unwrap();
    }

    #[test]
    fn patch_pacman_conf_preserves_comments_repos_and_handles_all_cases() {
        let sample = "\
# /etc/pacman.conf
[options]
# Keep my comments intact
HoldPkg     = pacman glibc
#Color
ILoveCandy
#ParallelDownloads = 5
SigLevel    = Required DatabaseOptional

[core]
Include = /etc/pacman.d/mirrorlist

[custom-local]
SigLevel = Optional TrustAll
Server = file:///srv/repo
";
        let enabled = patch_pacman_conf_options(sample, 10, true);
        assert!(enabled.contains("# Keep my comments intact\n"));
        assert!(enabled.contains("ILoveCandy\n"));
        assert!(enabled.contains("\nColor\n"));
        assert!(enabled.contains("\nParallelDownloads = 10\n"));
        assert!(enabled.contains("[custom-local]\nSigLevel = Optional TrustAll\n"));
        let (pd, col) = parse_pacman_conf_options(&enabled);
        assert_eq!(pd, Some(10));
        assert!(col);

        let disabled = patch_pacman_conf_options(&enabled, 5, false);
        assert!(disabled.contains("\n#Color\n"));
        assert!(disabled.contains("\nParallelDownloads = 5\n"));
        let (pd2, col2) = parse_pacman_conf_options(&disabled);
        assert_eq!(pd2, Some(5));
        assert!(!col2);

        // Missing options keys are appended cleanly inside [options] before [extra]
        let minimal = "[options]\nHoldPkg = pacman glibc\n\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n";
        let added = patch_pacman_conf_options(minimal, 8, true);
        let (pd3, col3) = parse_pacman_conf_options(&added);
        assert_eq!(pd3, Some(8));
        assert!(col3);
        let opts_pos = added.find("ParallelDownloads = 8").unwrap();
        let extra_pos = added.find("[extra]").unwrap();
        assert!(opts_pos < extra_pos);

        // Polkit argv builders validate staged files without invoking pkexec
        let staged = write_staged_polkit_file(b"test\n").unwrap();
        let thp_args = build_thp_polkit_args(&staged.file_path).unwrap();
        assert!(thp_args.iter().any(|a| a.contains("systemd-tmpfiles --create")));
        assert_eq!(thp_args.last().map(String::as_str), Some(THP_TMPFILES_PATH));

        let sysctl_args = build_sysctl_polkit_args(&staged.file_path).unwrap();
        assert!(sysctl_args.iter().any(|a| a.contains("sysctl --load")));
        assert_eq!(sysctl_args.last().map(String::as_str), Some(SYSCTL_STUDIO_PATH));

        let pac_args = build_pacman_polkit_args(&staged.file_path).unwrap();
        assert_eq!(pac_args[0], "install");
        assert_eq!(pac_args[1], "-Dm0644");
        assert_eq!(pac_args[3], PACMAN_CONF_PATH);
    }
}
