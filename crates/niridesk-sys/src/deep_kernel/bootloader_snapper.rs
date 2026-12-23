//! Universal `x86_64` Arch bootloader (`GRUB` / `systemd-boot`), installed kernel inventory,
//! default kernel switching, and Snapper snapshot creation via Polkit.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};
use super::scx_sched::{is_active_env_key, is_commented_env_key};
use super::{
    BOOT_DIR, EFI_LOADER_INFO_PATH, ETC_DEFAULT_GRUB_PATH, MODULES_DIR, PROC_CMDLINE_PATH,
    PROC_OSRELEASE_PATH, SNAPPER_CONFIGS_DIR, SUBPROCESS_PROBE_TIMEOUT,
    backup_etc_file_if_readable, read_trimmed_file, run_command_timeout, run_pkexec_sync,
};

const GRUB_DEFAULT_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f /etc/default/grub ]; then orig=$(mktemp); cp -p /etc/default/grub \"$orig\"; fi; \
newcfg=\"/boot/grub/grub.cfg.niridesk-new\"; \
cleanup() { rm -f \"$orig\" \"$newcfg\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" /etc/default/grub; \
if ! (grub-mkconfig -o \"$newcfg\" && [ -s \"$newcfg\" ] && mv -f \"$newcfg\" /boot/grub/grub.cfg); then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" /etc/default/grub; fi; \
  exit 1; \
fi";

/// Detected Linux bootloader type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootloaderKind {
    Grub,
    SystemdBoot,
    Unknown,
}

/// Discovered installed Arch kernel or systemd-boot entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledKernelEntry {
    pub id: String,
    pub display_name: String,
    pub vmlinuz_path: PathBuf,
    pub is_running: bool,
    pub is_default: bool,
}

/// Bootloader, kernel inventory, and Snapper Btrfs configuration status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootKernelStatus {
    pub bootloader: BootloaderKind,
    pub running_kernel: String,
    pub cmdline: String,
    pub installed_kernels: Vec<InstalledKernelEntry>,
    pub grub_default_entry: Option<String>,
    pub snapper_available: bool,
    pub snapper_configs: Vec<String>,
}

fn unquote_shell_var(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    trimmed.to_string()
}

fn parse_grub_var(grub_conf: &str, target_key: &str) -> Option<String> {
    for line in grub_conf.lines() {
        let uncommented = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = uncommented.split_once('=')
            && k.trim() == target_key
        {
            return Some(unquote_shell_var(v));
        }
    }
    None
}

fn parse_efi_loader_info(efivar_path: &Path) -> Option<String> {
    let bytes = fs::read(efivar_path).ok()?;
    // Linux efivarfs prefixes variable contents with a 4-byte attribute header.
    if bytes.len() <= 4 {
        return None;
    }
    let payload = &bytes[4..];
    let (chunks, _) = payload.as_chunks::<2>();
    let u16_words: Vec<u16> = chunks
        .iter()
        .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
        .take_while(|&w| w != 0)
        .collect();
    let decoded = String::from_utf16(&u16_words).ok()?;
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn kernel_matches_running(running_kernel: &str, pkgbase: &str, kver: Option<&str>) -> bool {
    if let Some(v) = kver
        && !v.is_empty()
        && v == running_kernel
    {
        return true;
    }
    if running_kernel.is_empty() {
        return false;
    }
    if let Some(flavor) = pkgbase.strip_prefix("linux-") {
        running_kernel.contains(&format!("-{flavor}"))
    } else if pkgbase == "linux" {
        running_kernel.contains("-arch")
            && !running_kernel.contains("-lts")
            && !running_kernel.contains("-zen")
            && !running_kernel.contains("-hardened")
    } else {
        false
    }
}

fn parse_systemd_boot_default(loader_conf_raw: &str) -> Option<String> {
    for line in loader_conf_raw.lines() {
        let uncommented = line.split('#').next().unwrap_or("").trim();
        let mut parts = uncommented.split_whitespace();
        if parts.next() == Some("default")
            && let Some(pattern) = parts.next()
        {
            return Some(pattern.to_string());
        }
    }
    None
}

fn systemd_boot_entry_matches_default(entry_id: &str, default_pattern: Option<&str>) -> bool {
    let Some(pat) = default_pattern else {
        return false;
    };
    if let Some(prefix) = pat.strip_suffix('*') {
        entry_id.starts_with(prefix)
    } else {
        entry_id == pat
    }
}

fn scan_systemd_boot_entries(
    boot_dir: &Path,
    running_kernel: &str,
) -> Vec<InstalledKernelEntry> {
    let default_pat = fs::read_to_string(boot_dir.join("loader/loader.conf"))
        .ok()
        .and_then(|s| parse_systemd_boot_default(&s));
    let entries_dir = boot_dir.join("loader/entries");
    let Ok(entries) = fs::read_dir(&entries_dir) else {
        return Vec::new();
    };

    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("conf") && p.is_file())
        .collect();
    files.sort();

    let mut out = Vec::new();
    for path in files {
        let Some(id) = path.file_name().and_then(|n| n.to_str()).map(ToString::to_string) else {
            continue;
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let mut title = None;
        let mut linux_rel = None;
        let mut version = None;

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((key, val)) = trimmed.split_once(char::is_whitespace) {
                let val = val.trim();
                match key {
                    "title" if !val.is_empty() => title = Some(val.to_string()),
                    "linux" if !val.is_empty() => linux_rel = Some(val.to_string()),
                    "version" if !val.is_empty() => version = Some(val.to_string()),
                    _ => {}
                }
            }
        }

        let rel_path = linux_rel.unwrap_or_else(|| "/vmlinuz-linux".to_string());
        let vmlinuz_path = boot_dir.join(rel_path.trim_start_matches('/'));
        let pkgbase = vmlinuz_path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("vmlinuz-"))
            .unwrap_or("linux");
        let display_name = match (title, version.as_deref()) {
            (Some(t), Some(v)) => format!("{t} ({v})"),
            (Some(t), None) => t,
            (None, Some(v)) => format!("{pkgbase} ({v})"),
            (None, None) => id.clone(),
        };
        let is_running = (!running_kernel.is_empty()
            && (display_name.contains(running_kernel) || id.contains(running_kernel)))
            || kernel_matches_running(running_kernel, pkgbase, version.as_deref());
        let is_default = systemd_boot_entry_matches_default(&id, default_pat.as_deref());

        out.push(InstalledKernelEntry {
            id,
            display_name,
            vmlinuz_path,
            is_running,
            is_default,
        });
    }
    out
}

fn scan_arch_vmlinuz_kernels(
    boot_dir: &Path,
    modules_dir: &Path,
    running_kernel: &str,
    grub_default_entry: Option<&str>,
) -> Vec<InstalledKernelEntry> {
    // Map `pkgbase` -> `(id, kver)` across `/boot/vmlinuz-*` (when `/boot` is readable) and
    // world-readable `/usr/lib/modules/<kver>/pkgbase` (so `0700` ESP mounts still enumerate cleanly).
    let mut by_pkg: BTreeMap<String, (Option<String>, PathBuf)> = BTreeMap::new();

    if let Ok(entries) = fs::read_dir(boot_dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if let Some(pkg) = fname.strip_prefix("vmlinuz-")
                && !pkg.is_empty()
                && entry.path().is_file()
            {
                by_pkg
                    .entry(pkg.to_string())
                    .or_insert_with(|| (None, entry.path()));
            }
        }
    }

    if let Ok(entries) = fs::read_dir(modules_dir) {
        for entry in entries.flatten() {
            let mod_path = entry.path();
            if !mod_path.is_dir() {
                continue;
            }
            let Some(kver) = entry.file_name().to_str().map(ToString::to_string) else {
                continue;
            };
            let pkg = read_trimmed_file(&mod_path.join("pkgbase")).unwrap_or_else(|| {
                if kver.contains("-lts") {
                    "linux-lts".to_string()
                } else if kver.contains("-zen") {
                    "linux-zen".to_string()
                } else if kver.contains("-hardened") {
                    "linux-hardened".to_string()
                } else {
                    "linux".to_string()
                }
            });
            let vmlinuz_path = boot_dir.join(format!("vmlinuz-{pkg}"));
            by_pkg
                .entry(pkg)
                .and_modify(|(existing_ver, _)| {
                    if existing_ver.as_deref() != Some(running_kernel) {
                        *existing_ver = Some(kver.clone());
                    }
                })
                .or_insert((Some(kver), vmlinuz_path));
        }
    }

    let mut entries_out: Vec<InstalledKernelEntry> = by_pkg
        .into_iter()
        .map(|(pkgbase, (kver, vmlinuz_path))| {
            let id = format!("vmlinuz-{pkgbase}");
            let display_name = match kver.as_deref() {
                Some(v) => format!("{pkgbase} ({v})"),
                None => pkgbase.clone(),
            };
            let is_running = kernel_matches_running(running_kernel, &pkgbase, kver.as_deref());
            let is_default = grub_default_entry.is_some_and(|def| {
                def == id
                    || def == pkgbase
                    || def.ends_with(&format!(" {pkgbase}"))
                    || def.contains(&format!("with Linux {pkgbase}"))
            });
            InstalledKernelEntry {
                id,
                display_name,
                vmlinuz_path,
                is_running,
                is_default,
            }
        })
        .collect();

    // Sort standard `linux` first (matches `10_linux` GRUB ordering), then alphabetically.
    entries_out.sort_by(|a, b| {
        (a.id != "vmlinuz-linux")
            .cmp(&(b.id != "vmlinuz-linux"))
            .then_with(|| a.id.cmp(&b.id))
    });

    if !entries_out.iter().any(|k| k.is_default)
        && grub_default_entry.is_some_and(|d| d == "0")
        && let Some(first) = entries_out.first_mut()
    {
        first.is_default = true;
    }

    entries_out
}

fn scan_snapper_configs_dir(configs_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(configs_dir) else {
        return Vec::new();
    };
    let mut configs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.is_empty() && !name.starts_with('.') && is_valid_snapper_config_name(&name) {
            configs.push(name);
        }
    }
    configs.sort_by(|a, b| (a != "root").cmp(&(b != "root")).then_with(|| a.cmp(b)));
    configs
}

fn probe_live_snapper_configs(configs_dir: &Path) -> (bool, Vec<String>) {
    let snapper_bin = ensure_command_available("snapper");
    let mut configs = Vec::new();
    if snapper_bin
        && let Ok(out) = run_command_timeout(
            "snapper",
            &["--jsonout", "list-configs"],
            SUBPROCESS_PROBE_TIMEOUT,
        )
        && out.status.success()
        && let Ok(json) = serde_json::from_slice::<Value>(&out.stdout)
        && let Some(arr) = json.get("configs").and_then(Value::as_array)
    {
        for item in arr {
            if let Some(cfg) = item.get("config").and_then(Value::as_str)
                && is_valid_snapper_config_name(cfg)
                && !configs.iter().any(|c| c == cfg)
            {
                configs.push(cfg.to_string());
            }
        }
    }
    if configs.is_empty() {
        configs = scan_snapper_configs_dir(configs_dir);
    } else {
        configs.sort_by(|a, b| (a != "root").cmp(&(b != "root")).then_with(|| a.cmp(b)));
    }
    (snapper_bin, configs)
}

/// Explicit filesystem paths for isolated unit testing of [`probe_boot_and_kernels_in`].
#[derive(Debug, Clone, Copy)]
pub struct BootProbePaths<'a> {
    pub boot_dir: &'a Path,
    pub etc_default_grub: &'a Path,
    pub modules_dir: &'a Path,
    pub osrelease_path: &'a Path,
    pub cmdline_path: &'a Path,
    pub snapper_configs_dir: &'a Path,
    pub efi_loader_info_path: Option<&'a Path>,
}

/// Testable bootloader, kernel inventory, and Snapper probe against explicit filesystem roots.
pub fn probe_boot_and_kernels_in(
    paths: &BootProbePaths<'_>,
    snapper_bin_present: bool,
) -> BootKernelStatus {
    let running_kernel = read_trimmed_file(paths.osrelease_path).unwrap_or_default();
    let cmdline = read_trimmed_file(paths.cmdline_path).unwrap_or_default();
    let grub_raw = fs::read_to_string(paths.etc_default_grub).ok();
    let grub_default_entry = grub_raw
        .as_deref()
        .and_then(|raw| parse_grub_var(raw, "GRUB_DEFAULT"));

    let efi_loader = paths.efi_loader_info_path.and_then(parse_efi_loader_info);
    let has_systemd_boot_files = paths.boot_dir.join("loader/loader.conf").is_file()
        || paths.boot_dir.join("loader/entries").is_dir()
        || efi_loader
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("systemd-boot"));
    let has_grub_files = paths.boot_dir.join("grub/grub.cfg").is_file()
        || efi_loader
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("grub"))
        || paths.etc_default_grub.is_file();

    let bootloader = if has_systemd_boot_files {
        BootloaderKind::SystemdBoot
    } else if has_grub_files {
        BootloaderKind::Grub
    } else {
        BootloaderKind::Unknown
    };

    let installed_kernels = if bootloader == BootloaderKind::SystemdBoot {
        let entries = scan_systemd_boot_entries(paths.boot_dir, &running_kernel);
        if entries.is_empty() {
            scan_arch_vmlinuz_kernels(
                paths.boot_dir,
                paths.modules_dir,
                &running_kernel,
                grub_default_entry.as_deref(),
            )
        } else {
            entries
        }
    } else {
        scan_arch_vmlinuz_kernels(
            paths.boot_dir,
            paths.modules_dir,
            &running_kernel,
            grub_default_entry.as_deref(),
        )
    };

    let snapper_configs = scan_snapper_configs_dir(paths.snapper_configs_dir);
    let snapper_available = snapper_bin_present || !snapper_configs.is_empty();

    BootKernelStatus {
        bootloader,
        running_kernel,
        cmdline,
        installed_kernels,
        grub_default_entry,
        snapper_available,
        snapper_configs,
    }
}

/// Probe live bootloader (`GRUB` / `systemd-boot`), running & installed kernels, and Snapper
/// configs with graceful degradation when `/boot` is `0700` root-only or `/proc/cmdline` is restricted.
pub fn probe_boot_and_kernels() -> BootKernelStatus {
    let paths = BootProbePaths {
        boot_dir: Path::new(BOOT_DIR),
        etc_default_grub: Path::new(ETC_DEFAULT_GRUB_PATH),
        modules_dir: Path::new(MODULES_DIR),
        osrelease_path: Path::new(PROC_OSRELEASE_PATH),
        cmdline_path: Path::new(PROC_CMDLINE_PATH),
        snapper_configs_dir: Path::new(SNAPPER_CONFIGS_DIR),
        efi_loader_info_path: Some(Path::new(EFI_LOADER_INFO_PATH)),
    };
    let mut status = probe_boot_and_kernels_in(&paths, ensure_command_available("snapper"));

    let (snapper_bin, live_configs) = probe_live_snapper_configs(Path::new(SNAPPER_CONFIGS_DIR));
    status.snapper_available = snapper_bin;
    if !live_configs.is_empty() {
        status.snapper_configs = live_configs;
    }
    status
}

fn format_grub_value(value: &str) -> String {
    let clean: String = value
        .chars()
        .filter(|&c| !matches!(c, '\r' | '\n' | '\0'))
        .collect();
    if !clean.is_empty()
        && clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        clean
    } else {
        let escaped = clean.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    }
}

fn patch_grub_key_line(existing: &str, key: &str, rendered_value: &str) -> String {
    let had_trailing_newline = existing.ends_with('\n');
    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();
    let new_line = format!("{key}={rendered_value}");

    let mut active_indices = Vec::new();
    let mut commented_idx = None;
    for (idx, line) in lines.iter().enumerate() {
        if is_active_env_key(line, key) {
            active_indices.push(idx);
        } else if commented_idx.is_none() && is_commented_env_key(line, key) {
            commented_idx = Some(idx);
        }
    }

    if let Some(&first_active) = active_indices.first() {
        lines[first_active] = new_line;
        for &dup_idx in active_indices.iter().skip(1) {
            lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
        }
    } else if let Some(c_idx) = commented_idx {
        lines[c_idx] = new_line;
    } else {
        lines.push(new_line);
    }

    let mut out = lines.join("\n");
    if (had_trailing_newline || !out.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Losslessly update `GRUB_DEFAULT` in `/etc/default/grub` while preserving all comments and
/// kernel command-line parameters (`GRUB_CMDLINE_LINUX_DEFAULT`, etc.).
pub fn patch_grub_default_line(existing: &str, default_value: &str) -> String {
    let formatted = format_grub_value(default_value);
    patch_grub_key_line(existing, "GRUB_DEFAULT", &formatted)
}

fn validate_kernel_id(kernel_id: &str) -> Result<String, SystemOpsError> {
    let clean = kernel_id.trim();
    if clean.is_empty()
        || clean.len() > 128
        || clean.starts_with('-')
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid kernel entry identifier '{clean}'"
        )));
    }
    Ok(clean.to_string())
}

/// Set the default boot kernel entry via Polkit (`grub-mkconfig` for GRUB or `bootctl set-default`
/// for `systemd-boot`), creating a backup of `/etc/default/grub` before mutating GRUB config.
pub fn set_default_kernel_via_polkit(kernel_id: &str) -> Result<(), SystemOpsError> {
    let clean_id = validate_kernel_id(kernel_id)?;
    let boot = probe_boot_and_kernels();
    if !boot.installed_kernels.is_empty()
        && clean_id != "0"
        && !boot
            .installed_kernels
            .iter()
            .any(|k| k.id == clean_id || k.id == format!("vmlinuz-{clean_id}"))
    {
        return Err(SystemOpsError::Validation(format!(
            "kernel '{clean_id}' was not found among installed kernels"
        )));
    }

    match boot.bootloader {
        BootloaderKind::SystemdBoot => {
            if !ensure_command_available("bootctl") {
                return Err(SystemOpsError::CommandFailed(
                    "bootctl is unavailable to set systemd-boot default entry".into(),
                ));
            }
            if clean_id.starts_with("vmlinuz-") {
                return Err(SystemOpsError::Validation(format!(
                    "'{clean_id}' is a kernel filename, not a readable systemd-boot loader entry ID (run with readable /boot/loader/entries or use bootctl set-default <entry.conf>)"
                )));
            }
            let args = vec![
                "bootctl".to_string(),
                "set-default".to_string(),
                clean_id,
            ];
            let _ = run_pkexec_sync(&args)?;
            Ok(())
        }
        BootloaderKind::Grub => {
            if !ensure_command_available("grub-mkconfig") || !ensure_command_available("install") {
                return Err(SystemOpsError::CommandFailed(
                    "grub-mkconfig or install is unavailable".into(),
                ));
            }
            let grub_path = Path::new(ETC_DEFAULT_GRUB_PATH);
            let existing = fs::read_to_string(grub_path)?;
            let distributor = parse_grub_var(&existing, "GRUB_DISTRIBUTOR")
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| "Arch".to_string());
            let distro_label = if distributor.ends_with("Linux") {
                distributor
            } else {
                format!("{distributor} Linux")
            };
            let disable_submenu = parse_grub_var(&existing, "GRUB_DISABLE_SUBMENU")
                .is_some_and(|v| matches!(v.as_str(), "y" | "yes" | "true" | "1"));

            let target_value = if clean_id == "0" {
                "0".to_string()
            } else {
                let pkg = clean_id.strip_prefix("vmlinuz-").unwrap_or(&clean_id);
                if disable_submenu {
                    format!("{distro_label}, with Linux {pkg}")
                } else {
                    format!("Advanced options for {distro_label}>{distro_label}, with Linux {pkg}")
                }
            };

            let mut patched = patch_grub_default_line(&existing, &target_value);
            // Force `GRUB_SAVEDEFAULT=false` when overriding `GRUB_DEFAULT` so Btrfs `/boot`
            // installations never fail with GRUB `sparse file not allowed` trying to write grubenv.
            patched = patch_grub_key_line(&patched, "GRUB_SAVEDEFAULT", "false");
            validate_ini_or_conf_text(&patched)?;

            backup_etc_file_if_readable(grub_path, "etc.grub")?;
            let staged = write_staged_polkit_file(patched.as_bytes())?;
            validate_staged_polkit_file(&staged.file_path)?;

            let args = vec![
                "/usr/bin/sh".to_string(),
                "-euc".to_string(),
                GRUB_DEFAULT_PKEXEC_SCRIPT.to_string(),
                "niridesk-grub-default".to_string(),
                staged.file_path.to_string_lossy().into_owned(),
            ];
            let _ = run_pkexec_sync(&args)?;
            Ok(())
        }
        BootloaderKind::Unknown => Err(SystemOpsError::CommandFailed(
            "could not detect GRUB or systemd-boot on this system".into(),
        )),
    }
}

fn is_valid_snapper_config_name(config: &str) -> bool {
    !config.is_empty()
        && config.len() <= 64
        && !config.starts_with('-')
        && config
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// Build validated `pkexec` argv for creating a numbered Snapper snapshot without invoking a shell.
pub fn build_snapper_create_polkit_args(
    config: &str,
    description: &str,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_cfg = config.trim();
    if !is_valid_snapper_config_name(clean_cfg) {
        return Err(SystemOpsError::Validation(format!(
            "invalid snapper config name '{clean_cfg}' (expected [a-zA-Z0-9_-])"
        )));
    }
    let clean_desc = description.trim();
    if clean_desc.is_empty()
        || clean_desc.len() > 200
        || clean_desc.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(
            "snapper snapshot description must be 1..=200 chars without control characters".into(),
        ));
    }
    Ok(vec![
        "snapper".to_string(),
        "-c".to_string(),
        clean_cfg.to_string(),
        "create".to_string(),
        "--print-number".to_string(),
        "--description".to_string(),
        clean_desc.to_string(),
    ])
}

/// Create a Btrfs Snapper snapshot via Polkit and return the newly allocated snapshot number.
pub fn create_snapper_snapshot_via_polkit(
    config: &str,
    description: &str,
) -> Result<String, SystemOpsError> {
    if !ensure_command_available("snapper") {
        return Err(SystemOpsError::CommandFailed(
            "snapper is not installed on this system".into(),
        ));
    }
    let args = build_snapper_create_polkit_args(config, description)?;
    let num = run_pkexec_sync(&args)?;
    if num.is_empty() || !num.chars().all(|c| c.is_ascii_digit()) {
        return Err(SystemOpsError::CommandFailed(format!(
            "unexpected snapper snapshot number output: '{num}'"
        )));
    }
    Ok(num)
}
