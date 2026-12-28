//! Unit tests for `niridesk-ctl` human-readable formatters split under `format_human/tests/`.
//!
//! - **Owns**: Shared monkey-report fixture builders and submodule declarations.
//! - **Does NOT own**: End-to-end IPC dispatch tests (`crates/niridesk-ctl/src/tests/`).
//! - **Safety boundary**: Pure in-memory fixture structs; zero filesystem or daemon access.
//!
//! ## Submodules
//! - `snapshot_and_lists`: Monkey report summaries, numeric extremes, response/event variants,
//!   and `StateSnapshot` embedded-locale precedence.
//! - `status_and_sanitize`: `cast`/`perf`/`record` status, `localize_ack_message`, empty inputs,
//!   4096-char Unicode/CJK/SMP truncation, and ANSI/Bidi stripping.

use crate::monkey::{LatencySummary, MonkeySuiteReport, MonkeyThresholds, StageReport};

mod snapshot_and_lists;
mod status_and_sanitize;

pub(super) fn sample_latency(p95_us: u64, p99_us: u64) -> LatencySummary {
    LatencySummary {
        count: 10,
        min_us: 100,
        mean_us: 500,
        p50_us: 400,
        p95_us,
        p99_us,
        max_us: p99_us.saturating_add(200),
        ..LatencySummary::default()
    }
}

pub(super) fn base_monkey_report() -> MonkeySuiteReport {
    MonkeySuiteReport {
        passed: false,
        seed: 0x0123_4567_89AB_CDEF,
        rounds: 3,
        daemon_pid_initial: 1000,
        daemon_pid_final: 1000,
        baseline_rss_kib: 10_000,
        final_rss_kib: 10_256,
        rss_delta_kib: 256,
        baseline_open_fds: 20,
        final_open_fds: 21,
        fd_delta: 1,
        total_operations: 120,
        total_duration_ms: 4500,
        overall_latency: sample_latency(2_500, 4_250),
        dbus_notifications_sent: 0,
        dbus_notifications_closed: 0,
        sni_tray_items_tested: 0,
        wayland_keyboard_gate_verified: true,
        dock_edges_exercised: Vec::new(),
        rail_styles_exercised: Vec::new(),
        locales_exercised: Vec::new(),
        presets_exercised: Vec::new(),
        corner_profiles_exercised: Vec::new(),
        malformed_ipc_probes_passed: 0,
        studio_card_probes_passed: 0,
        gtk_warnings: Vec::new(),
        thresholds: MonkeyThresholds::default(),
        stages: vec![
            StageReport {
                stage_number: 1,
                name: "Baseline".to_string(),
                passed: true,
                operations: 60,
                duration_ms: 2000,
                latency: sample_latency(1_500, 2_000),
                invariants_verified: Vec::new(),
                failures: Vec::new(),
            },
            StageReport {
                stage_number: 2,
                name: "Burst".to_string(),
                passed: false,
                operations: 60,
                duration_ms: 2500,
                latency: sample_latency(3_000, 4_250),
                invariants_verified: Vec::new(),
                failures: Vec::new(),
            },
        ],
        failures: vec!["stage 2 latency".to_string()],
    }
}
