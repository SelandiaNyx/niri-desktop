//! Deterministic 5-Stage Chaos Monkey Test Harness (`niridesk-ctl monkey`).
//!
//! Orchestrates all five stress stages against a live or mock `niridesk-shell` Unix IPC socket:
//! - Stage 1 (`stage1_surfaces` + `malformed_ipc`): rapid surface thrash, concurrent Bincode+JSON
//!   bursts, malformed wire framing fuzz (incl. trailing-byte rejection), and `OpenStudioCard` fuzz.
//! - Stage 2 (`stage2_input`): `InspectTree` open/unmap checks, authorized Wayland
//!   `zwp_virtual_keyboard_v1` gate, synthetic input fuzz, and non-focus-stealing OSD/Toast checks.
//! - Stage 3 (`stage3_dbus_sni`): `org.freedesktop.Notifications` flood & 4-item SNI/DBusMenu churn.
//! - Stage 4 (`stage4_clipboard`): binary, corrupt-image, 2 MiB, duplicate, secret, and UTF-8 fuzz.
//! - Stage 5 (`stage5_themes_edges`): Spatial Glass v2 `RailStyle` × 4-edge `DockEdge` matrix,
//!   dual-locale switching, and all 19 WCAG AAA presets (`38` Dark/Light swaps).
//!
//! Does NOT own CLI parsing (`crate::cli`), IPC wire types (`niridesk-ipc`), or live daemon code
//! (`niridesk-shell`). All acceptance gates (PID continuity, zero warnings, `<16ms` p99,
//! `<= +24 MiB` RSS delta, `<= +4` FD delta) fail closed in the emitted [`MonkeySuiteReport`].

mod helpers;
mod malformed_ipc;
mod stage1_surfaces;
mod stage2_input;
mod stage3_dbus_sni;
mod stage4_clipboard;
mod stage5_themes_edges;
mod types;

#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use niridesk_ipc::{
    DaemonRequest, MonkeyAction, OsdPayload, ShellSurface, StudioTab, SurfaceAction, WireCodec,
};

pub(crate) use self::helpers::write_report_atomic;
use self::helpers::{
    close_all_interactive_surfaces, connect_client, fetch_snapshot, wait_for_reclaim_settled,
};
use self::malformed_ipc::{
    run_desktop_mode_validation_fuzz, run_malformed_ipc_fuzz, run_studio_card_validation_fuzz,
};
use self::stage1_surfaces::run_stage_1_surface_thrash;
use self::stage2_input::run_stage_2_input_and_focus;
use self::stage3_dbus_sni::run_stage_3_dbus_notification_and_sni_tray;
use self::stage4_clipboard::run_stage_4_clipboard_fuzz;
use self::stage5_themes_edges::run_stage_5_theme_dock_locale_storm;

pub use self::stage4_clipboard::build_clipboard_fuzz_corpus;
pub use self::types::{
    LatencySummary, LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, MonkeySuiteReport,
    MonkeyThresholds, StageReport,
};

/// Compute signed RSS delta (`final_kib - baseline_kib`) using `i128` arithmetic clamped to
/// `i64::MIN..=i64::MAX`, avoiding wraparound or debug overflow on extreme `u64` readings.
fn compute_rss_delta_kib(baseline_kib: u64, final_kib: u64) -> i64 {
    let delta = i128::from(final_kib) - i128::from(baseline_kib);
    i64::try_from(delta).unwrap_or(if delta.is_negative() {
        i64::MIN
    } else {
        i64::MAX
    })
}

/// Compute initial `LatencyTracker` capacity without overflowing `usize` for large round counts.
fn initial_latency_capacity(rounds: u32) -> usize {
    2048usize.saturating_mul(rounds as usize)
}

/// Execute all 5 Chaos Monkey stages deterministically against `config.socket_path`.
pub async fn run_monkey_suite(
    config: MonkeyConfig,
) -> Result<MonkeySuiteReport, MonkeyHarnessError> {
    let suite_started = Instant::now();
    let mut rng = MonkeyRng::new(config.seed);
    let mut overall_latency = LatencyTracker::with_capacity(initial_latency_capacity(config.rounds));
    let mut client = connect_client(&config.socket_path, WireCodec::Bincode).await?;

    // -------------------------------------------------------------------------
    // 0. Post-Warmup Baseline Capture (`warmup_ops` operations)
    // -------------------------------------------------------------------------
    // Exercise every lazy interactive surface family once during warmup so one-time process-level
    // library/GPU atlas initialization (`gvfs`, `glycin`, GSK glyph atlas) settles before capturing
    // `baseline_health`, while keeping Stages 1-5 strictly gated on steady-state leaks.
    for step in 0..config.warmup_ops {
        let req = match step % 10 {
            0 => DaemonRequest::Ping,
            1 => DaemonRequest::Launcher,
            2 => DaemonRequest::Clipboard,
            3 => DaemonRequest::QuickDeck,
            4 => DaemonRequest::AiDrawer,
            5 => DaemonRequest::Notifications,
            6 => DaemonRequest::PowerMenu,
            7 => DaemonRequest::Studio(Some(StudioTab::Appearance)),
            8 => DaemonRequest::GetStateSnapshot,
            _ => DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics),
        };
        let _ = client
            .call(req)
            .await
            .map_err(|source| MonkeyHarnessError::Ipc {
                socket: config.socket_path.clone(),
                source,
            })?;
        // Give lazy Omni-Ray icon rasterization & GSK atlas allocation one brief idle turn on a
        // real daemon before closing warmup surfaces (skipped in fast `reclaim_settle_ms == 0` mocks).
        if step == 1 && config.reclaim_settle_ms > 0 {
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }
    if config.warmup_ops > 0 && config.reclaim_settle_ms > 0 {
        let warmup_osd = OsdPayload::Volume {
            percent: 50,
            muted: false,
            device_label: None,
        };
        let _ = client
            .call(DaemonRequest::Surface {
                surface: ShellSurface::Osd(warmup_osd.clone()),
                action: SurfaceAction::Open,
            })
            .await
            .map_err(|source| MonkeyHarnessError::Ipc {
                socket: config.socket_path.clone(),
                source,
            })?;
        let _ = client
            .call(DaemonRequest::Surface {
                surface: ShellSurface::Osd(warmup_osd),
                action: SurfaceAction::Close,
            })
            .await
            .map_err(|source| MonkeyHarnessError::Ipc {
                socket: config.socket_path.clone(),
                source,
            })?;
    }
    close_all_interactive_surfaces(&mut client, &config.socket_path).await?;

    let initial_snapshot = fetch_snapshot(&mut client, &config.socket_path).await?;
    let baseline_health =
        wait_for_reclaim_settled(&mut client, &config.socket_path, config.reclaim_settle_ms)
            .await?;

    let mut suite_failures: Vec<String> = Vec::new();
    let mut stages: Vec<StageReport> = Vec::with_capacity(5);

    // -------------------------------------------------------------------------
    // Stage 1: Surface Thrash + Malformed IPC Framing & OpenStudioCard Fuzz
    // -------------------------------------------------------------------------
    let (mut stage1, mut s1_lat) =
        run_stage_1_surface_thrash(&config, &mut client, &mut rng, initial_snapshot.locale).await?;
    // Allow deferred overlay unmaps from Stage 1A to drain before Stage 1B's post-probe `Ping`
    // latency gates run (skipped in fast `reclaim_settle_ms == 0` mock runs).
    if config.reclaim_settle_ms > 0 {
        let _ = wait_for_reclaim_settled(
            &mut client,
            &config.socket_path,
            config.reclaim_settle_ms.min(150),
        )
        .await?;
    }
    let malformed_outcome = run_malformed_ipc_fuzz(&config, &mut client, &mut s1_lat).await?;
    let card_outcome = run_studio_card_validation_fuzz(&config, &mut client, &mut s1_lat).await?;
    let mode_fuzz_outcome =
        run_desktop_mode_validation_fuzz(&config, &mut client, &mut s1_lat).await?;
    close_all_interactive_surfaces(&mut client, &config.socket_path).await?;

    // Fold Stage 1B framing & validation invariants into Stage 1 so `stages.len()` stays 5
    // for backward compatibility with existing JSON report consumers.
    stage1.operations += malformed_outcome.probes_executed
        + card_outcome.probes_executed
        + mode_fuzz_outcome.probes_executed;
    stage1.invariants_verified.extend(malformed_outcome.invariants);
    stage1.invariants_verified.extend(card_outcome.invariants);
    stage1.invariants_verified.extend(mode_fuzz_outcome.invariants);
    stage1.failures.extend(malformed_outcome.failures);
    stage1.failures.extend(card_outcome.failures);
    stage1.failures.extend(mode_fuzz_outcome.failures);
    stage1.latency = s1_lat.summarize();
    stage1.passed = stage1.failures.is_empty();

    overall_latency.extend_from(&s1_lat);
    suite_failures.extend(stage1.failures.iter().cloned());
    stages.push(stage1);

    // -------------------------------------------------------------------------
    // Stage 2: UI Input, Real Wayland `zwp_virtual_keyboard_v1` Gate & Non-Focus-Stealing OSD
    // -------------------------------------------------------------------------
    let (stage2, s2_lat, wl_kbd_verified) =
        run_stage_2_input_and_focus(&config, &mut client, &mut rng, &initial_snapshot).await?;
    overall_latency.extend_from(&s2_lat);
    suite_failures.extend(stage2.failures.iter().cloned());
    stages.push(stage2);

    // -------------------------------------------------------------------------
    // Stage 3: D-Bus `org.freedesktop.Notifications` Burst Flood + 4-Item SNI Tray Chaos
    // -------------------------------------------------------------------------
    let (stage3, s3_lat, dbus_sent, dbus_closed, sni_tested) =
        run_stage_3_dbus_notification_and_sni_tray(
            &config,
            &mut client,
            &mut rng,
            initial_snapshot.dnd_enabled,
        )
        .await?;
    overall_latency.extend_from(&s3_lat);
    suite_failures.extend(stage3.failures.iter().cloned());
    stages.push(stage3);

    // -------------------------------------------------------------------------
    // Stage 4: Clipboard Binary / Corrupt-Image / UTF-8 Fuzzing (56+ payloads + clear)
    // -------------------------------------------------------------------------
    let (stage4, s4_lat) = run_stage_4_clipboard_fuzz(&config, &mut client, &mut rng).await?;
    overall_latency.extend_from(&s4_lat);
    suite_failures.extend(stage4.failures.iter().cloned());
    stages.push(stage4);

    // -------------------------------------------------------------------------
    // Stage 5: Spatial Glass v2 Island Matrix, Dual-Locale & 19-Preset × Dark/Light Storm
    // -------------------------------------------------------------------------
    let stage5_out = run_stage_5_theme_dock_locale_storm(
        &config,
        &mut client,
        &mut rng,
        &initial_snapshot,
        &baseline_health,
    )
    .await?;
    overall_latency.extend_from(&stage5_out.latency);
    suite_failures.extend(stage5_out.report.failures.iter().cloned());
    stages.push(stage5_out.report);

    // -------------------------------------------------------------------------
    // Final Settled Health, PID Continuity, RSS, FD, Warning & Latency Gates
    // -------------------------------------------------------------------------
    close_all_interactive_surfaces(&mut client, &config.socket_path).await?;
    let final_snapshot = fetch_snapshot(&mut client, &config.socket_path).await?;
    let final_health =
        wait_for_reclaim_settled(&mut client, &config.socket_path, config.reclaim_settle_ms)
            .await?;

    let rss_delta_kib = compute_rss_delta_kib(baseline_health.rss_kib, final_health.rss_kib);
    let fd_delta = i64::from(final_health.open_fds) - i64::from(baseline_health.open_fds);

    if final_snapshot.daemon_pid != initial_snapshot.daemon_pid {
        suite_failures.push(format!(
            "daemon PID changed during monkey run ({} -> {}), indicating crash/restart",
            initial_snapshot.daemon_pid, final_snapshot.daemon_pid
        ));
    }
    if !final_health.ok {
        suite_failures.push("final HealthMetrics reported ok=false".to_string());
    }
    if !final_health.warnings.is_empty() {
        suite_failures.push(format!(
            "daemon reported {} GTK/CSS/runtime warning(s): {:?}",
            final_health.warnings.len(),
            final_health.warnings
        ));
    }
    if rss_delta_kib > config.thresholds.max_rss_delta_kib {
        suite_failures.push(format!(
            "settled RSS delta +{} KiB exceeds +{} KiB (+24 MiB) leak gate",
            rss_delta_kib, config.thresholds.max_rss_delta_kib
        ));
    }
    if fd_delta > config.thresholds.max_fd_delta {
        suite_failures.push(format!(
            "settled open FD delta {:+} exceeds +{} FD leak gate",
            fd_delta, config.thresholds.max_fd_delta
        ));
    }

    let overall_summary = overall_latency.summarize();
    if overall_summary.p95_us > config.thresholds.max_p95_latency_us {
        suite_failures.push(format!(
            "overall p95 RPC latency {} us exceeds {} us (8ms) gate",
            overall_summary.p95_us, config.thresholds.max_p95_latency_us
        ));
    }
    if overall_summary.p99_us > config.thresholds.max_p99_latency_us {
        suite_failures.push(format!(
            "overall p99 RPC latency {} us exceeds {} us (16ms) gate",
            overall_summary.p99_us, config.thresholds.max_p99_latency_us
        ));
    }
    if overall_summary.max_us > config.thresholds.max_single_stall_us {
        suite_failures.push(format!(
            "max single RPC stall {} us exceeds {} us (50ms) gate",
            overall_summary.max_us, config.thresholds.max_single_stall_us
        ));
    }

    let total_operations: usize = stages.iter().map(|s| s.operations).sum();
    let passed = suite_failures.is_empty() && stages.iter().all(|s| s.passed);

    let report = MonkeySuiteReport {
        passed,
        seed: config.seed,
        rounds: config.rounds,
        daemon_pid_initial: initial_snapshot.daemon_pid,
        daemon_pid_final: final_snapshot.daemon_pid,
        baseline_rss_kib: baseline_health.rss_kib,
        final_rss_kib: final_health.rss_kib,
        rss_delta_kib,
        baseline_open_fds: baseline_health.open_fds,
        final_open_fds: final_health.open_fds,
        fd_delta,
        total_operations,
        total_duration_ms: u64::try_from(suite_started.elapsed().as_millis()).unwrap_or(u64::MAX),
        overall_latency: overall_summary,
        dbus_notifications_sent: dbus_sent,
        dbus_notifications_closed: dbus_closed,
        sni_tray_items_tested: sni_tested,
        wayland_keyboard_gate_verified: wl_kbd_verified,
        dock_edges_exercised: stage5_out.edges_seen,
        rail_styles_exercised: stage5_out.rail_styles_seen,
        locales_exercised: stage5_out.locales_seen,
        presets_exercised: stage5_out.presets_seen,
        corner_profiles_exercised: stage5_out.profiles_seen,
        malformed_ipc_probes_passed: malformed_outcome.probes_passed,
        studio_card_probes_passed: card_outcome.probes_passed,
        gtk_warnings: final_health.warnings,
        thresholds: config.thresholds,
        stages,
        failures: suite_failures,
    };

    if let Some(report_path) = &config.report_path {
        write_report_atomic(report_path, &report)?;
    }

    Ok(report)
}
