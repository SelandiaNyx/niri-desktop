//! Read-only fallback inventory. A BLS file, package directory, release
//! substring or vmlinuz filename alone is never a switchable boot entry.
//! Preserve separate installed releases with the same pkgbase. Missing or
//! hostile paths cannot turn into a fabricated default kernel.

use super::{
    InstalledKernelEntry, MAX_BOOT_CONFIG_BYTES, config_parse::resolve_boot_relative_path,
};
use crate::{deep_kernel::strip_bidi_and_control, fs_safe::read_string_bounded_strict};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 180
        && !value.starts_with(['.', '-'])
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+-.".contains(&b))
}

fn children(dir: &Path) -> Vec<String> {
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(items) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut result = items
        .take(512)
        .flatten()
        .filter_map(|item| item.file_name().into_string().ok().filter(|s| name(s)))
        .collect::<Vec<_>>();
    result.sort();
    result
}

fn display(value: &str) -> Option<String> {
    let clean = strip_bidi_and_control(value);
    (!clean.is_empty()).then(|| clean.chars().take(160).collect())
}

fn listed(boot: &Path, id: String, raw: &str) -> Option<InstalledKernelEntry> {
    let (mut title, mut version, mut path) = (None, None, None);
    for line in raw.lines() {
        let trimmed = line.trim_matches([' ', '\t']);
        let Some((key, val)) = trimmed.split_once([' ', '\t']) else {
            continue;
        };
        let val = val.trim_matches([' ', '\t']);
        match key {
            "title" => title = display(val),
            "version" => version = display(val),
            "linux" | "efi" | "uki" => {
                if path.is_some() {
                    return None;
                }
                path = Some(resolve_boot_relative_path(boot, val)?);
            }
            _ => {}
        }
    }
    let mut display_name = title.unwrap_or_else(|| id.clone());
    if let Some(version) = version {
        display_name.push_str(&format!(" ({version})"));
    }
    Some(InstalledKernelEntry {
        id,
        display_name,
        vmlinuz_path: path?,
        is_running: false,
        is_default: false,
    })
}

pub(super) fn scan_systemd_boot_entries(boot: &Path) -> Vec<InstalledKernelEntry> {
    if ![boot, boot.join("loader").as_path()]
        .into_iter()
        .all(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
    {
        return Vec::new();
    }
    let dir = boot.join("loader/entries");
    children(&dir)
        .into_iter()
        .filter(|n| n.ends_with(".conf"))
        .take(128)
        .filter_map(|id| {
            let raw =
                read_string_bounded_strict(&dir.join(&id), MAX_BOOT_CONFIG_BYTES, true).ok()?;
            listed(boot, id, &raw)
        })
        .collect()
}

fn regular(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

pub(super) fn scan_installed(
    boot: &Path,
    modules: &Path,
    running: &str,
) -> Vec<InstalledKernelEntry> {
    let mut images = BTreeMap::new();
    for filename in children(boot) {
        if let Some(pkg) = filename.strip_prefix("vmlinuz-").filter(|v| name(v))
            && regular(&boot.join(&filename))
        {
            images.insert(pkg.to_owned(), boot.join(filename));
        }
    }
    let mut entries = Vec::new();
    for release in children(modules).into_iter().take(128) {
        let dir = modules.join(&release);
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let Some(pkg) = read_string_bounded_strict(&dir.join("pkgbase"), 256, true)
            .ok()
            .map(|s| s.trim_end_matches('\n').to_owned())
            .filter(|s| name(s))
        else {
            continue;
        };
        // A shared package suffix does not prove which vmlinuz image
        // belongs to this particular installed module directory.
        let file = dir.join("vmlinuz");
        let vmlinuz_path = if regular(&file) { file } else { PathBuf::new() };
        entries.push(InstalledKernelEntry {
            display_name: format!("{pkg} ({release})"),
            is_running: release == running,
            id: release,
            vmlinuz_path,
            is_default: false,
        });
    }
    for (pkg, path) in images {
        entries.push(InstalledKernelEntry {
            display_name: pkg.clone(),
            id: format!("vmlinuz-{pkg}"),
            vmlinuz_path: path,
            is_running: false,
            is_default: false,
        });
    }
    entries
}
