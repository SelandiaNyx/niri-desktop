//! Installed kernel inventory scanners for `systemd-boot` entries and Arch `/boot/vmlinuz-*`
//! with world-readable `/usr/lib/modules/<kver>/pkgbase` fallback.
//!
//! # Responsibilities
//! - Parses `loader/entries/*.conf` using bounded reads and safe path resolution.
//! - Enumerates Arch kernels across `/boot/vmlinuz-*` and `/usr/lib/modules/<kver>/pkgbase`,
//!   keeping standard `linux` sorted first to match GRUB `10_linux` ordering.
//! - Determines which entry matches the currently running kernel string.
//!
//! # Safety & Invariants
//! - All config reads are capped at `MAX_BOOT_CONFIG_BYTES`.
//! - Gracefully handles unreadable or `0700` root-only `/boot` directories by falling back to
//!   `/usr/lib/modules`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::config_parse::{
    parse_systemd_boot_default, resolve_boot_relative_path, systemd_boot_entry_matches_default,
};
use super::{InstalledKernelEntry, MAX_BOOT_CONFIG_BYTES};
use crate::deep_kernel::{read_trimmed_file, strip_bidi_and_control};
use crate::fs_safe::read_string_bounded_strict;

fn is_safe_pkgbase(pkg: &str) -> bool {
    !pkg.is_empty()
        && pkg.len() <= 64
        && !pkg.starts_with('-')
        && !pkg.contains("..")
        && pkg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
}

pub(super) fn kernel_matches_running(running_kernel: &str, pkgbase: &str, kver: Option<&str>) -> bool {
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

pub(super) fn scan_systemd_boot_entries(
    boot_dir: &Path,
    running_kernel: &str,
) -> Vec<InstalledKernelEntry> {
    let default_pat =
        read_string_bounded_strict(&boot_dir.join("loader/loader.conf"), MAX_BOOT_CONFIG_BYTES, true)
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
        let Ok(raw) = read_string_bounded_strict(&path, MAX_BOOT_CONFIG_BYTES, true) else {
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
                    "title" if !val.is_empty() => {
                        let clean = strip_bidi_and_control(val);
                        if !clean.is_empty() {
                            title = Some(clean);
                        }
                    }
                    "linux" if !val.is_empty() => linux_rel = Some(val.to_string()),
                    "version" if !val.is_empty() => {
                        let clean = strip_bidi_and_control(val);
                        if !clean.is_empty() {
                            version = Some(clean);
                        }
                    }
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

pub(super) fn scan_arch_vmlinuz_kernels(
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
            let pkg = read_trimmed_file(&mod_path.join("pkgbase"))
                .filter(|p| is_safe_pkgbase(p))
                .unwrap_or_else(|| {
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
