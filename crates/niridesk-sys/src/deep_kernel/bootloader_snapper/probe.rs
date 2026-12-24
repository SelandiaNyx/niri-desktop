//! Read-only Arch bootloader (`GRUB` / `systemd-boot`), kernel inventory, and Snapper config
//! discovery using bounded `fs_safe` reads and traversal-safe `systemd-boot` entry paths.
//!
//! # Responsibilities
//! - Parses `efivarfs` `LoaderInfo`, `/etc/default/grub`, `loader/loader.conf`, and entry `.conf`
//!   files with explicit byte caps.
//! - Enumerates installed kernels from `/boot/vmlinuz-*` and `/usr/lib/modules/<kver>/pkgbase`.
//! - Probes available Snapper configurations via `snapper --jsonout` or `/etc/snapper/configs`.
//!
//! # Safety & Invariants
//! - Rejects `..`, root/prefix, and NUL components when resolving `systemd-boot` `linux` paths.
//! - Gracefully degrades when `/boot` is `0700` root-only or optional tools are absent.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::polkit_ops::is_valid_snapper_config_name;
use crate::deep_kernel::{
    BOOT_DIR, EFI_LOADER_INFO_PATH, ETC_DEFAULT_GRUB_PATH, MODULES_DIR, PROC_CMDLINE_PATH,
    PROC_OSRELEASE_PATH, SNAPPER_CONFIGS_DIR, SUBPROCESS_PROBE_TIMEOUT, read_trimmed_file,
    run_command_timeout,
};
use crate::fs_safe::{read_bytes_bounded_strict, read_string_bounded_strict};
use crate::system_ops::ensure_command_available;

pub(super) const MAX_EFIVAR_BYTES: usize = 64 * 1024;
pub(super) const MAX_BOOT_CONFIG_BYTES: usize = 512 * 1024;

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

pub(super) fn parse_grub_var(grub_conf: &str, target_key: &str) -> Option<String> {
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
    let bytes = read_bytes_bounded_strict(efivar_path, MAX_EFIVAR_BYTES, false).ok()?;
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

/// Resolve a `systemd-boot` `linux` entry path safely within `boot_dir`, falling back to
/// `boot_dir/vmlinuz-linux` if the value is empty, contains NUL, or escapes via `..`/prefix.
pub(super) fn resolve_boot_relative_path(boot_dir: &Path, rel_path: &str) -> PathBuf {
    let fallback = boot_dir.join("vmlinuz-linux");
    if rel_path.contains('\0') {
        return fallback;
    }
    let trimmed = rel_path.trim_start_matches('/');
    if trimmed.is_empty() {
        return fallback;
    }
    let mut joined = boot_dir.to_path_buf();
    let mut has_normal = false;
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                joined.push(seg);
                has_normal = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return fallback;
            }
        }
    }
    if has_normal { joined } else { fallback }
}

fn scan_systemd_boot_entries(boot_dir: &Path, running_kernel: &str) -> Vec<InstalledKernelEntry> {
    let default_pat =
        read_string_bounded_strict(&boot_dir.join("loader/loader.conf"), MAX_BOOT_CONFIG_BYTES, false)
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
        let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToString::to_string)
        else {
            continue;
        };
        let Ok(raw) = read_string_bounded_strict(&path, MAX_BOOT_CONFIG_BYTES, false) else {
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
        let vmlinuz_path = resolve_boot_relative_path(boot_dir, &rel_path);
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
    let grub_raw = read_string_bounded_strict(paths.etc_default_grub, MAX_BOOT_CONFIG_BYTES, false)
        .ok();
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
