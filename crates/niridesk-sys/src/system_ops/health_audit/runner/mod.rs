//! Concurrent 7-Layer read-only OS Health Audit orchestrator.
//!
//! Layers:
//! 1. Compositor & KDL
//! 2. GPU & VA-API (vendor-agnostic across Intel / AMD / NVIDIA)
//! 3. Audio PipeWire & high-sample-rate USB headroom guard
//! 4. Portal & D-Bus
//! 5. Fonts & Fcitx5
//! 6. Storage, Swap/ZRAM, THP & `.pacnew`/`.pacsave` maintenance
//! 7. Security, Polkit, Keyring & Niri/Session config integrity
//!
//! Submodules:
//! - [`sanitize_and_io`]: strict-absolute XDG/root validation, bounded `O_NONBLOCK` proc/sysfs
//!   readers (allowing `/proc/mounts` and `/sys/class/*` kernel symlinks), bounded line parsers,
//!   and whitespace-first Bidi/control text sanitization.
//! - [`probes`]: timeout-bounded concurrent async/blocking system probes.
//! - [`layers_desktop`]: Layers 1–5 item builders.
//! - [`layers_system`]: Layers 6–7 item builders.
//!
//! - **Safety boundary**: Strictly read-only; never runs `sudo`/`pkexec` or writes files.

mod layers_desktop;
mod layers_system;
mod probes;
mod sanitize_and_io;

#[cfg(test)]
mod tests;

use std::env;
use std::path::Path;

use super::super::current_unix_ms;
use super::types_and_guards::{AuditSeverity, SystemHealthAuditReport};
use crate::arch_maintenance::ETC_ROOT_PATH;
use layers_desktop::{
    build_layer1_compositor, build_layer2_gpu_vaapi, build_layer3_audio,
    build_layer4_portal_dbus, build_layer5_fonts_fcitx,
};
use layers_system::{build_layer6_storage_maintenance, build_layer7_security_integrity};
use probes::{
    run_async_service_probes, run_layer1_kdl_probe, run_niri_guards_probe, run_sync_probes,
};
use sanitize_and_io::{
    is_strict_absolute_path, resolve_strict_state_root_dir, resolve_strict_xdg_config_dir,
};

/// Run the complete 7-Layer read-only System Health Audit:
/// 1. Compositor & KDL
/// 2. GPU & VA-API
/// 3. Audio PipeWire
/// 4. Portal & D-Bus
/// 5. Fonts & Fcitx5
/// 6. Storage, Swap/ZRAM, THP & Arch Maintenance (`.pacnew`/`.pacsave`)
/// 7. Security, Polkit & Niri/Session Config Integrity
pub async fn run_seven_layer_health_audit(niri_dir: &Path) -> SystemHealthAuditReport {
    let xdg_dir = resolve_strict_xdg_config_dir().unwrap_or_default();
    run_seven_layer_health_audit_with_roots(niri_dir, &xdg_dir, Path::new(ETC_ROOT_PATH)).await
}

pub(crate) async fn run_seven_layer_health_audit_with_roots(
    niri_dir: &Path,
    xdg_config_dir: &Path,
    etc_root: &Path,
) -> SystemHealthAuditReport {
    let mut items = Vec::with_capacity(7);
    let niri_dir_owned = is_strict_absolute_path(niri_dir).then(|| niri_dir.to_path_buf());
    let xdg_dir_owned =
        is_strict_absolute_path(xdg_config_dir).then(|| xdg_config_dir.to_path_buf());
    let etc_root_owned = is_strict_absolute_path(etc_root).then(|| etc_root.to_path_buf());
    let state_root_owned = resolve_strict_state_root_dir();

    // Run independent layer probes concurrently so total audit latency tracks the slowest check, not their sum.
    let (kdl_result, niri_guards, sync_snap, svc_snap) = tokio::join!(
        run_layer1_kdl_probe(niri_dir_owned.clone()),
        run_niri_guards_probe(niri_dir_owned),
        run_sync_probes(xdg_dir_owned, etc_root_owned, state_root_owned),
        run_async_service_probes(),
    );

    let dbus_ok = env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty());

    items.push(build_layer1_compositor(kdl_result));
    items.push(build_layer2_gpu_vaapi(
        &sync_snap.gpus,
        &sync_snap.dri_vaapi_drivers,
        sync_snap.has_nvidia_nvdec,
        sync_snap.has_xe_psr_guard,
    ));
    items.push(build_layer3_audio(
        svc_snap.pw_ok,
        svc_snap.wp_ok,
        &sync_snap.pulse_ver,
        &svc_snap.audio_guard,
    ));
    items.push(build_layer4_portal_dbus(
        dbus_ok,
        svc_snap.portal_ok,
        sync_snap.portal_binary_present,
    ));
    items.push(build_layer5_fonts_fcitx(
        sync_snap.fcitx_installed,
        sync_snap.fonts_present,
    ));
    items.push(build_layer6_storage_maintenance(
        sync_snap.zram_active,
        sync_snap.swappiness,
        sync_snap.btrfs_async_discard,
        sync_snap.thp_mode,
        sync_snap.pac_pending_count,
    ));
    items.push(build_layer7_security_integrity(
        svc_snap.polkitd_ok,
        &svc_snap.sec,
        &niri_guards,
        &sync_snap.session_env,
        sync_snap.bootstrap_record,
    ));

    let ok_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Ok)
        .count();
    let warn_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Warn)
        .count();
    let error_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Error)
        .count();

    SystemHealthAuditReport {
        generated_at_ms: current_unix_ms(),
        ok_count,
        warn_count,
        error_count,
        items,
    }
}
