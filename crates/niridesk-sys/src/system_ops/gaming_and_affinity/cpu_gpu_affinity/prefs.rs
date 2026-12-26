//! Symlink-safe persistence for per-app GPU routing (`gpu_app_prefs.json`) and CPU affinity
//! (`cpu_affinity_prefs.json`) state files.
//!
//! - **What this file owns**: JSON schemas, app/desktop ID validation, strict `O_NOFOLLOW`
//!   bounded loaders, and symlink-rejecting `0o600` atomic writers.
//! - **Explicitly does NOT own**: GPU PCI enumeration, live `sched_setaffinity`, or CPU topology
//!   discovery.
//! - **Safety invariant**: Rejects symlinks on both reads and writes, enforces a 512 KiB read
//!   ceiling, validates desktop/app IDs against traversal and control bytes, and bounds CPU IDs
//!   to `< libc::CPU_SETSIZE`.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::has_control_or_bidi;
use crate::apps_and_store::GpuLaunchMode;
use crate::fs_safe::{atomic_write_bytes_strict, read_bytes_bounded_strict};
use crate::system_ops::{SystemOpsError, current_unix_ms};

const MAX_PREFS_JSON_BYTES: usize = 512 * 1024;
const MAX_APP_ID_BYTES: usize = 256;
const MAX_PREF_ENTRIES: usize = 2048;
const GPU_PREFS_FILENAME: &str = "gpu_app_prefs.json";
const CPU_PREFS_FILENAME: &str = "cpu_affinity_prefs.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GpuPrefJsonRecord {
    mode: String,
    #[serde(default)]
    updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CpuAffinityJsonRecord {
    cpus: Vec<u32>,
    updated_at_ms: u64,
}

/// Validate a desktop/app ID key before storing or trusting it from state JSON.
/// Rejects empty strings, oversized keys, path separators, `..`, and control characters.
fn validate_app_id(desktop_id: &str) -> Result<(), SystemOpsError> {
    if desktop_id.trim().is_empty() {
        return Err(SystemOpsError::Validation(
            "application ID must not be empty".into(),
        ));
    }
    if desktop_id.len() > MAX_APP_ID_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "application ID exceeds {MAX_APP_ID_BYTES} bytes"
        )));
    }
    if desktop_id.contains("..")
        || desktop_id.chars().any(|c| c == '/' || c == '\\' || c == '\0')
        || has_control_or_bidi(desktop_id)
    {
        return Err(SystemOpsError::Validation(
            "application ID contains forbidden path, control, or Bidi characters".into(),
        ));
    }
    Ok(())
}

/// Load per-app GPU routing preferences (`dGPU` vs `iGPU` vs `Auto`) from `gpu_app_prefs.json`.
pub fn load_gpu_app_routing_prefs(state_dir: &Path) -> HashMap<String, GpuLaunchMode> {
    let path = state_dir.join(GPU_PREFS_FILENAME);
    let Ok(bytes) = read_bytes_bounded_strict(&path, MAX_PREFS_JSON_BYTES, true) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, Value>>(&bytes) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (desktop_id, val) in raw.into_iter().take(MAX_PREF_ENTRIES) {
        if validate_app_id(&desktop_id).is_err() {
            continue;
        }
        let mode_str = val
            .get("mode")
            .and_then(Value::as_str)
            .or_else(|| val.as_str())
            .unwrap_or("auto");
        map.insert(desktop_id, GpuLaunchMode::from_legacy_str(mode_str));
    }
    map
}

/// Update or remove a per-application GPU routing rule in `gpu_app_prefs.json`.
pub fn set_gpu_app_routing_pref(
    state_dir: &Path,
    desktop_id: &str,
    mode: GpuLaunchMode,
) -> Result<(), SystemOpsError> {
    validate_app_id(desktop_id)?;

    let mut current = load_gpu_app_routing_prefs(state_dir);
    if mode == GpuLaunchMode::Auto {
        current.remove(desktop_id);
    } else {
        current.insert(desktop_id.to_string(), mode);
    }

    let now_ms = current_unix_ms();
    let mut serialized: HashMap<String, GpuPrefJsonRecord> = HashMap::with_capacity(current.len());
    for (k, m) in current {
        let slug = match m {
            GpuLaunchMode::Dgpu => "dgpu",
            GpuLaunchMode::Igpu => "igpu",
            GpuLaunchMode::Auto => "auto",
        };
        serialized.insert(
            k,
            GpuPrefJsonRecord {
                mode: slug.to_string(),
                updated_at_ms: now_ms,
            },
        );
    }
    let mut bytes = serde_json::to_vec_pretty(&serialized)?;
    bytes.push(b'\n');
    atomic_write_bytes_strict(&state_dir.join(GPU_PREFS_FILENAME), &bytes, 0o600, true)?;
    Ok(())
}

/// Load per-application CPU core affinity rules (`desktop_id -> sorted logical CPU IDs`)
/// from `cpu_affinity_prefs.json`.
pub fn load_cpu_affinity_prefs(state_dir: &Path) -> HashMap<String, Vec<u32>> {
    let path = state_dir.join(CPU_PREFS_FILENAME);
    let Ok(bytes) = read_bytes_bounded_strict(&path, MAX_PREFS_JSON_BYTES, true) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, CpuAffinityJsonRecord>>(&bytes) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(raw.len().min(MAX_PREF_ENTRIES));
    for (desktop_id, rec) in raw.into_iter().take(MAX_PREF_ENTRIES) {
        if validate_app_id(&desktop_id).is_err() {
            continue;
        }
        let mut cpus: Vec<u32> = rec
            .cpus
            .into_iter()
            .filter(|&id| usize::try_from(id).is_ok_and(|idx| idx < libc::CPU_SETSIZE as usize))
            .collect();
        cpus.sort_unstable();
        cpus.dedup();
        if !cpus.is_empty() {
            map.insert(desktop_id, cpus);
        }
    }
    map
}

/// Update or remove (`cpus = None` or empty) a per-application CPU core binding rule
/// in `cpu_affinity_prefs.json`.
pub fn set_cpu_affinity_pref(
    state_dir: &Path,
    desktop_id: &str,
    cpus: Option<&[u32]>,
) -> Result<(), SystemOpsError> {
    validate_app_id(desktop_id)?;

    let mut current = load_cpu_affinity_prefs(state_dir);
    match cpus {
        Some(list) if !list.is_empty() => {
            let mut clean = list.to_vec();
            clean.sort_unstable();
            clean.dedup();
            if clean
                .iter()
                .any(|&id| !usize::try_from(id).is_ok_and(|idx| idx < libc::CPU_SETSIZE as usize))
            {
                return Err(SystemOpsError::Validation(
                    "CPU ID exceeds libc::CPU_SETSIZE".into(),
                ));
            }
            current.insert(desktop_id.to_string(), clean);
        }
        _ => {
            current.remove(desktop_id);
        }
    }

    let now_ms = current_unix_ms();
    let mut serialized: HashMap<String, CpuAffinityJsonRecord> =
        HashMap::with_capacity(current.len());
    for (k, v) in current {
        serialized.insert(
            k,
            CpuAffinityJsonRecord {
                cpus: v,
                updated_at_ms: now_ms,
            },
        );
    }
    let mut bytes = serde_json::to_vec_pretty(&serialized)?;
    bytes.push(b'\n');
    atomic_write_bytes_strict(&state_dir.join(CPU_PREFS_FILENAME), &bytes, 0o600, true)?;
    Ok(())
}
