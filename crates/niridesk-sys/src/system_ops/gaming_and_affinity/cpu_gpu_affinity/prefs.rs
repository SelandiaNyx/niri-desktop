//! Compatibility API for the launcher and legacy CPU/GPU settings callers.
//! One shared app_preferences codec handles IDs, schema, aliases and snapshots.
//! Empty CPU masks and automatic GPU selection reset only the requested app.
//! This module never applies a live CPU mask or inspects hardware.

use std::collections::HashMap;
use std::path::Path;

use crate::app_preferences::{
    AppPreference, PreferenceKind, load_preferences, save_app_preference,
};
use crate::apps_and_store::GpuLaunchMode;
use crate::system_ops::SystemOpsError;

pub fn load_gpu_app_routing_prefs(state_dir: &Path) -> HashMap<String, GpuLaunchMode> {
    load_preferences(state_dir, PreferenceKind::Gpu)
        .into_iter()
        .filter_map(|(id, value)| match value {
            AppPreference::Gpu(mode) => Some((id, mode)),
            _ => None,
        })
        .collect()
}

pub fn set_gpu_app_routing_pref(
    state_dir: &Path,
    desktop_id: &str,
    mode: GpuLaunchMode,
) -> Result<(), SystemOpsError> {
    save_app_preference(state_dir, desktop_id, None, &AppPreference::Gpu(mode))?;
    Ok(())
}

pub fn load_cpu_affinity_prefs(state_dir: &Path) -> HashMap<String, Vec<u32>> {
    load_preferences(state_dir, PreferenceKind::Cpu)
        .into_iter()
        .filter_map(|(id, value)| match value {
            AppPreference::Cpu(cpus) => Some((id, cpus)),
            _ => None,
        })
        .collect()
}

pub fn set_cpu_affinity_pref(
    state_dir: &Path,
    desktop_id: &str,
    cpus: Option<&[u32]>,
) -> Result<(), SystemOpsError> {
    let value = AppPreference::Cpu(cpus.unwrap_or_default().to_vec());
    save_app_preference(state_dir, desktop_id, None, &value)?;
    Ok(())
}
