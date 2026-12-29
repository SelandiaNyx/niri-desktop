//! Passive boot-card discovery reads only local Snapper configuration names.
//! Calling 'snapper list-configs' unconditionally would D-Bus-activate
//! snapperd even when no snapshot view was requested. Do not follow links,
//! infer a root configuration, create snapshots or interpret file contents.

use super::super::polkit_ops::is_valid_snapper_config_name;
use std::fs;
use std::path::Path;

pub(super) fn scan_snapper_configs_dir(configs_dir: &Path) -> Vec<String> {
    if !configs_dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(configs_dir) else {
        return Vec::new();
    };
    let mut configs = Vec::new();
    for entry in entries.take(256).flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if is_valid_snapper_config_name(&name) {
            configs.push(name);
        }
    }
    configs.sort_by(|a, b| (a != "root").cmp(&(b != "root")).then_with(|| a.cmp(b)));
    configs
}
