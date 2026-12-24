//! Headless-safe 10-check self-test suite for `niridesk-stage --self-test`.
//!
//! # Responsibilities
//! - Executes strictly without `WAYLAND_DISPLAY` or `DISPLAY` so CI and minimal Arch hosts can
//!   validate every Phase 2 architectural invariant offline:
//!   1. `theme_ubo_256b_and_adaptive_fade` (`core_checks.rs`)
//!   2. `analytical_spring_and_refraction_controller` (`core_checks.rs`)
//!   3. `single_edge_layout_squircle_blur_and_gap_passthrough` (`core_checks.rs`)
//!   4. `glsl_shaders_and_cpu_sdf_parity` (`core_checks.rs`)
//!   5. `dmabuf_sysfs_and_d3cold_guard` (`core_checks.rs`)
//!   6. `passive_pipewire_fft_and_silence_gate` (`runtime_checks.rs`)
//!   7. `ipc_protocol_and_image_codecs` (`runtime_checks.rs`)
//!   8. `text_atlas_tray_cache_and_rail_idle_0fps` (`runtime_checks.rs`)
//!   9. `optical_micro_overlays_and_multi_output_manager` (`runtime_checks.rs`)
//!   10. `zero_forbidden_libraries_in_process` (bounded `/proc/self/maps` scan)
//!
//! # Non-Responsibilities
//! - Does NOT open `/dev/dri/*` nodes, connect to Wayland, or initialize EGL contexts.

mod core_checks;
mod runtime_checks;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// Maximum bytes read from `/proc/self/maps` during the forbidden-library audit (`4 MiB`).
const MAX_PROC_MAPS_BYTES: u64 = 4 * 1024 * 1024;

/// Result of one named self-test check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelfTestCheck {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// Complete report returned by [`run_self_test`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StageSelfTestReport {
    pub ok: bool,
    pub checks: Vec<SelfTestCheck>,
    pub forbidden_libs_found: Vec<String>,
}

const FORBIDDEN_LIBRARY_SUBSTRINGS: &[&str] = &[
    "libgtk-4",
    "libgdk-4",
    "libadwaita",
    "libmpv",
    "libddcutil",
    "libglycin",
    "libgdk_pixbuf",
];

/// Run all 10 headless-safe self-tests and return a structured report.
pub fn run_self_test() -> Result<StageSelfTestReport, String> {
    let mut checks = vec![
        check_result(
            "theme_ubo_256b_and_adaptive_fade",
            core_checks::check_theme_ubo_256b_and_adaptive_fade(),
        ),
        check_result(
            "analytical_spring_and_refraction_controller",
            core_checks::check_analytical_spring_and_refraction(),
        ),
        check_result(
            "single_edge_layout_squircle_blur_and_gap_passthrough",
            core_checks::check_layout_blur_and_passthrough(),
        ),
        check_result(
            "glsl_shaders_and_cpu_sdf_parity",
            core_checks::check_glsl_shaders_and_sdf(),
        ),
        check_result(
            "dmabuf_sysfs_and_d3cold_guard",
            core_checks::check_dmabuf_sysfs_and_d3cold_guard(),
        ),
        check_result(
            "passive_pipewire_fft_and_silence_gate",
            runtime_checks::check_passive_pipewire_fft_and_silence_gate(),
        ),
        check_result(
            "ipc_protocol_and_image_codecs",
            runtime_checks::check_ipc_protocol_and_image_codecs(),
        ),
        check_result(
            "text_atlas_tray_cache_and_rail_idle_0fps",
            runtime_checks::check_text_atlas_tray_cache_and_rail_idle(),
        ),
        check_result(
            "optical_micro_overlays_and_multi_output_manager",
            runtime_checks::check_optical_overlays_and_output_manager(),
        ),
    ];

    let forbidden_libs_found = scan_proc_maps_for_forbidden_libs()?;
    checks.push(SelfTestCheck {
        name: "zero_forbidden_libraries_in_process",
        passed: forbidden_libs_found.is_empty(),
        detail: if forbidden_libs_found.is_empty() {
            "0 forbidden libraries mapped in /proc/self/maps".to_string()
        } else {
            format!("forbidden libraries mapped: {forbidden_libs_found:?}")
        },
    });

    let ok = checks.iter().all(|c| c.passed);
    let report = StageSelfTestReport {
        ok,
        checks,
        forbidden_libs_found,
    };
    if ok {
        Ok(report)
    } else {
        let failed: Vec<&str> = report
            .checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| c.name)
            .collect();
        Err(format!("self-test failed checks: {failed:?}"))
    }
}

fn check_result(name: &'static str, outcome: Result<String, String>) -> SelfTestCheck {
    match outcome {
        Ok(detail) => SelfTestCheck {
            name,
            passed: true,
            detail,
        },
        Err(detail) => SelfTestCheck {
            name,
            passed: false,
            detail,
        },
    }
}

fn scan_proc_maps_for_forbidden_libs() -> Result<Vec<String>, String> {
    let file = std::fs::File::open("/proc/self/maps")
        .map_err(|err| format!("failed to open /proc/self/maps: {err}"))?;
    let mut buf = Vec::new();
    file.take(MAX_PROC_MAPS_BYTES)
        .read_to_end(&mut buf)
        .map_err(|err| format!("failed to read /proc/self/maps: {err}"))?;
    let maps = String::from_utf8_lossy(&buf);

    let mut found = Vec::new();
    for line in maps.lines() {
        for forbidden in FORBIDDEN_LIBRARY_SUBSTRINGS {
            if line.contains(forbidden) && !found.iter().any(|s: &String| s.contains(forbidden)) {
                let tail = line.split_whitespace().last().unwrap_or(forbidden);
                found.push(tail.to_string());
            }
        }
    }
    found.sort();
    Ok(found)
}

pub(super) struct SelfTestTempDir(PathBuf);

impl SelfTestTempDir {
    pub(super) fn new(prefix: &str) -> Result<Self, String> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        use std::sync::atomic::{AtomicU64, Ordering};

        static SEQ: AtomicU64 = AtomicU64::new(0);
        // SAFETY: `geteuid` has no preconditions and always succeeds.
        let euid = unsafe { libc::geteuid() };
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| {
                std::fs::symlink_metadata(dir)
                    .map(|m| m.is_dir() && m.uid() == euid && (m.mode() & 0o077) == 0)
                    .unwrap_or(false)
            })
            .unwrap_or_else(std::env::temp_dir);

        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!(
            "niridesk-stage-{prefix}-{}-{}-{seq}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("failed to create private temp dir '{}': {e}", dir.display()))?;
        Ok(Self(dir))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SelfTestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_self_test_suite_passes_all_10_checks() {
        let report = run_self_test().expect("all 10 self-test checks must pass");
        assert!(report.ok);
        assert_eq!(report.checks.len(), 10);
        assert!(report.forbidden_libs_found.is_empty());
    }

    #[test]
    fn self_test_temp_dir_uses_private_0700_mode_and_cleans_up_on_drop() {
        use std::os::unix::fs::MetadataExt;

        let guard = SelfTestTempDir::new("unit-mode").expect("create private temp dir");
        let path = guard.path().to_path_buf();
        let meta = std::fs::symlink_metadata(&path).expect("stat temp dir");
        assert!(meta.is_dir());
        assert_eq!(meta.mode() & 0o777, 0o700);
        drop(guard);
        assert!(!path.exists(), "SelfTestTempDir must remove dir on drop");
    }
}
