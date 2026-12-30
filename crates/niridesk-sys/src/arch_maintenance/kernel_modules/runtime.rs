//! Bounded display parsing for /proc/modules. No probing other files,
//! package helpers or live module mutations. A malformed identity is
//! discarded rather than converted into a different actionable name.
//! The shared LiveModules guard separately verifies the entire unedited
//! kernel output before a blacklist addition can be approved.

use super::super::pac_files::sanitize_display_path;
use super::ModuleError;
use niridesk_config::kernel_modules::{MAX_PARSED_MODULES, MAX_PROC_MODULES_BYTES, validate_name};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const PROC_MODULES_PATH: &str = "/proc/modules";
const MAX_HOLDERS_PER_MODULE: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelModuleState {
    Live,
    Loading,
    Unloading,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedKernelModule {
    pub name: String,
    pub memory_bytes: u64,
    /// None if CONFIG_MODULE_UNLOAD is disabled or usage is unknown.
    pub refcount: Option<i64>,
    pub holders: Vec<String>,
    pub state: KernelModuleState,
}

pub(super) fn read(path: &Path) -> Result<String, ModuleError> {
    crate::fs_safe::read_string_bounded_strict(path, MAX_PROC_MODULES_BYTES, true)
        .map_err(|_| ModuleError::RuntimeUnavailable)
}

fn parse_line(line: &str) -> Option<LoadedKernelModule> {
    let mut parts = line.split_ascii_whitespace();
    let name = parts.next()?;
    validate_name(name).ok()?;
    let memory_bytes = parts.next()?.parse().ok()?;
    let refcount = parts.next()?.parse().ok();
    let holders = parts
        .next()?
        .split(',')
        .filter(|s| !s.is_empty() && *s != "-")
        .take(MAX_HOLDERS_PER_MODULE)
        .map(|s| sanitize_display_path(s, 64))
        .filter(|s| !s.is_empty())
        .collect();
    let state = match parts.next()? {
        "Live" => KernelModuleState::Live,
        "Loading" => KernelModuleState::Loading,
        "Unloading" => KernelModuleState::Unloading,
        other => KernelModuleState::Unknown(sanitize_display_path(other, 32)),
    };
    Some(LoadedKernelModule {
        name: name.into(),
        memory_bytes,
        refcount,
        holders,
        state,
    })
}

pub fn parse_proc_modules(raw: &str) -> Vec<LoadedKernelModule> {
    raw.lines()
        .filter_map(parse_line)
        .take(MAX_PARSED_MODULES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denied_truncated_and_symlinked_sources_are_not_empty_tables() {
        let fixture = crate::fs_safe::transaction::PrivateStage::in_runtime("module-probe").unwrap();
        let dir = fixture.path();
        let path = dir.join("modules");
        assert_eq!(read(&path), Err(ModuleError::RuntimeUnavailable));
        std::fs::write(&path, "test 1 - - Live 0x0\n").unwrap();
        assert_eq!(parse_proc_modules(&read(&path).unwrap())[0].refcount, None);
        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read(&link), Err(ModuleError::RuntimeUnavailable));
        std::fs::write(&path, vec![b'x'; MAX_PROC_MODULES_BYTES + 1]).unwrap();
        assert_eq!(read(&path), Err(ModuleError::RuntimeUnavailable));
    }
}
