//! Read-only Snapper configuration discovery via `snapper --jsonout list-configs` and
//! `/etc/snapper/configs` directory fallback.
//!
//! # Responsibilities
//! - Enumerates valid, non-hidden Snapper config names with `"root"` ordered first.
//! - Queries live `snapper` CLI under `SUBPROCESS_PROBE_TIMEOUT` and falls back to reading
//!   `configs_dir` when `snapper` is unavailable, unprivileged, or returns no configs.
//!
//! # Safety & Invariants
//! - Filters every config name through `is_valid_snapper_config_name` to match Polkit validation.
//! - Never invokes Snapper mutations or requests privilege escalation.

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::super::polkit_ops::is_valid_snapper_config_name;
use crate::deep_kernel::{SUBPROCESS_PROBE_TIMEOUT, run_command_timeout};
use crate::system_ops::ensure_command_available;

pub(super) fn scan_snapper_configs_dir(configs_dir: &Path) -> Vec<String> {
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

pub(super) fn probe_live_snapper_configs(configs_dir: &Path) -> (bool, Vec<String>) {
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
