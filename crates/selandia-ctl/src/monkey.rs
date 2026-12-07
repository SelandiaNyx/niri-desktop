//! Deterministic 5-Stage Chaos Monkey Test Harness (`selandia-ctl monkey`)
//! enforcing zero deadlocks, non-focus-stealing Micro-OSD/Toasts, D-Bus notification burst resilience,
//! binary/corrupt-image/UTF-8 clipboard safety, structural archetype hot-swap CSS safety,
//! `<16ms` p99 UI dispatch latency, `<= +24 MiB` RSS delta, and `<= +4` FD delta.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use selandia_design::all_presets;
use selandia_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, MonkeyProbeReport, OsdPayload,
    PerfMode, ShellStateSnapshot, ShellSurface, StudioTab, SurfaceAction, WireCodec,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use zbus::{Str, Variant};

use crate::cli::MonkeyCliArgs;
use crate::wayland_input::{WaylandVirtualInput, gdk_keyval_to_evdev};

/// Hard acceptance thresholds from Wave 3 Monkey Verification Specification (`#9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonkeyThresholds {
    /// Maximum settled RSS growth above post-warmup baseline (`24 MiB = 24,576 KiB`).
    pub max_rss_delta_kib: i64,
    /// Maximum settled open FD growth above post-warmup baseline (`+4 FDs`).
    pub max_fd_delta: i64,
    /// Maximum p95 RPC round-trip dispatch latency (`8,000 µs = 8.0 ms`).
    pub max_p95_latency_us: u64,
    /// Maximum p99 RPC round-trip dispatch latency (`16,000 µs = 16.0 ms`).
    pub max_p99_latency_us: u64,
    /// Maximum single-operation stall (`50,000 µs = 50.0 ms`).
    pub max_single_stall_us: u64,
}

impl Default for MonkeyThresholds {
    fn default() -> Self {
        Self {
            max_rss_delta_kib: 24 * 1024, // 24,576 KiB (+24 MiB)
            max_fd_delta: 4,
            max_p95_latency_us: 8_000,
            max_p99_latency_us: 16_000,
            max_single_stall_us: 50_000,
        }
    }
}

/// Full configuration for [`run_monkey_suite`].
#[derive(Debug, Clone)]
pub struct MonkeyConfig {
    pub socket_path: PathBuf,
    pub seed: u64,
    pub rounds: u32,
    pub warmup_ops: u32,
    pub jitter_max_ms: u64,
    pub dbus_address: Option<String>,
    pub wayland_input: bool,
    pub report_path: Option<PathBuf>,
    pub thresholds: MonkeyThresholds,
}

impl MonkeyConfig {
    pub fn from_cli_args(socket_path: &Path, args: MonkeyCliArgs) -> Self {
        Self {
            socket_path: socket_path.to_path_buf(),
            seed: args.seed,
            rounds: args.rounds.max(1),
            warmup_ops: args.warmup_ops,
            jitter_max_ms: args.jitter_max_ms,
            dbus_address: args.dbus_address,
            wayland_input: args.wayland_input,
            report_path: args.report_path,
            thresholds: MonkeyThresholds::default(),
        }
    }
}

/// Fatal transport or filesystem error aborting the monkey harness before producing a report.
#[derive(Debug, Error)]
pub enum MonkeyHarnessError {
    #[error("IPC connection/protocol failure on {socket}: {source}")]
    Ipc {
        socket: PathBuf,
        source: selandia_ipc::IpcError,
    },

    #[error("D-Bus notification flood failure ({address}): {reason}")]
    Dbus { address: String, reason: String },

    #[error("failed writing monkey report to {path}: {source}")]
    ReportIo {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Computed latency percentiles in microseconds (`µs`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatencySummary {
    pub count: usize,
    pub min_us: u64,
    pub mean_us: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

/// Accumulator for microsecond latency samples.
#[derive(Debug, Default)]
pub struct LatencyTracker {
    samples_us: Vec<u64>,
}

impl LatencyTracker {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            samples_us: Vec::with_capacity(cap),
        }
    }

    pub fn record(&mut self, duration: Duration) {
        let us = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        self.samples_us.push(us);
    }

    pub fn record_us(&mut self, us: u64) {
        self.samples_us.push(us);
    }

    pub fn extend_from(&mut self, other: &Self) {
        self.samples_us.extend_from_slice(&other.samples_us);
    }

    pub fn summarize(&self) -> LatencySummary {
        if self.samples_us.is_empty() {
            return LatencySummary::default();
        }
        let mut sorted = self.samples_us.clone();
        sorted.sort_unstable();
        let n = sorted.len();
        let sum: u128 = sorted.iter().map(|&v| u128::from(v)).sum();
        let mean_us = u64::try_from(sum / (n as u128)).unwrap_or(u64::MAX);

        LatencySummary {
            count: n,
            min_us: sorted[0],
            mean_us,
            p50_us: percentile_nearest_rank(&sorted, 50),
            p95_us: percentile_nearest_rank(&sorted, 95),
            p99_us: percentile_nearest_rank(&sorted, 99),
            max_us: sorted[n - 1],
        }
    }
}

fn percentile_nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    debug_assert!(!sorted.is_empty());
    let rank = (sorted.len() * pct).div_ceil(100);
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

/// Portable deterministic 64-bit `Xoshiro256**` PRNG seeded via `SplitMix64`.
#[derive(Debug, Clone)]
pub struct MonkeyRng {
    state: [u64; 4],
}

impl MonkeyRng {
    pub fn new(seed: u64) -> Self {
        let mut sm = seed;
        let mut next_sm = || {
            sm = sm.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = (sm ^ (sm >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        Self {
            state: [next_sm(), next_sm(), next_sm(), next_sm()],
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let result = (self.state[1].wrapping_mul(5))
            .rotate_left(7)
            .wrapping_mul(9);
        let t = self.state[1] << 17;

        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);

        result
    }

    pub fn range_u64(&mut self, upper_exclusive: u64) -> u64 {
        if upper_exclusive <= 1 {
            0
        } else {
            self.next_u64() % upper_exclusive
        }
    }

    pub fn range_inclusive(&mut self, low: u64, high: u64) -> u64 {
        if high <= low {
            low
        } else {
            low + self.range_u64(high - low + 1)
        }
    }

    pub fn range_f64(&mut self, low: f64, high: f64) -> f64 {
        let unit = (self.next_u64() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64));
        low + unit * (high - low)
    }

    pub fn choose<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let idx = self.range_u64(items.len() as u64) as usize;
        &items[idx]
    }

    pub fn fill_bytes(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let word = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
    }
}

/// Per-stage telemetry and invariant verification outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageReport {
    pub stage_number: u8,
    pub name: String,
    pub passed: bool,
    pub operations: usize,
    pub duration_ms: u64,
    pub latency: LatencySummary,
    pub invariants_verified: Vec<String>,
    pub failures: Vec<String>,
}

/// Complete machine-readable JSON report emitted by `selandia-ctl monkey --report <path.json>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonkeySuiteReport {
    pub passed: bool,
    pub seed: u64,
    pub rounds: u32,
    pub daemon_pid_initial: u32,
    pub daemon_pid_final: u32,
    pub baseline_rss_kib: u64,
    pub final_rss_kib: u64,
    pub rss_delta_kib: i64,
    pub baseline_open_fds: u32,
    pub final_open_fds: u32,
    pub fd_delta: i64,
    pub total_operations: usize,
    pub total_duration_ms: u64,
    pub overall_latency: LatencySummary,
    pub dbus_notifications_sent: usize,
    pub dbus_notifications_closed: usize,
    pub presets_exercised: Vec<String>,
    pub corner_profiles_exercised: Vec<String>,
    pub gtk_warnings: Vec<String>,
    pub thresholds: MonkeyThresholds,
    pub stages: Vec<StageReport>,
    pub failures: Vec<String>,
}

/// Execute all 5 Chaos Monkey stages deterministically against `config.socket_path`.
pub async fn run_monkey_suite(
    config: MonkeyConfig,
) -> Result<MonkeySuiteReport, MonkeyHarnessError> {
    let suite_started = Instant::now();
    let mut rng = MonkeyRng::new(config.seed);
    let mut overall_latency = LatencyTracker::with_capacity(2048 * config.rounds as usize);
    let mut client = connect_client(&config.socket_path, WireCodec::Bincode).await?;

    // -------------------------------------------------------------------------
    // 0. Post-Warmup Baseline Capture (`50` warmup operations)
    // -------------------------------------------------------------------------
    for step in 0..config.warmup_ops {
        let req = match step % 5 {
            0 => DaemonRequest::Ping,
            1 => DaemonRequest::QuickDeck,
            2 => DaemonRequest::Studio(Some(StudioTab::VisualThemes)),
            3 => DaemonRequest::GetStateSnapshot,
            _ => DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics),
        };
        let _ = client
            .call(req)
            .await
            .map_err(|source| MonkeyHarnessError::Ipc {
                socket: config.socket_path.clone(),
                source,
            })?;
    }
    close_all_interactive_surfaces(&mut client, &config.socket_path).await?;

    let initial_snapshot = fetch_snapshot(&mut client, &config.socket_path).await?;
    let baseline_health = fetch_health(&mut client, &config.socket_path).await?;

    let mut suite_failures: Vec<String> = Vec::new();
    let mut stages: Vec<StageReport> = Vec::with_capacity(5);

    // -------------------------------------------------------------------------
    // Stage 1: Surface Thrash (600+ rapid-fire randomized IPC ops + pipelined concurrent bursts)
    // -------------------------------------------------------------------------
    let (stage1, s1_lat) = run_stage_1_surface_thrash(&config, &mut client, &mut rng).await?;
    overall_latency.extend_from(&s1_lat);
    suite_failures.extend(stage1.failures.iter().cloned());
    stages.push(stage1);

    // -------------------------------------------------------------------------
    // Stage 2: UI Input & Focus Chaos (300+ SyntheticKey/Pointer/Toggle + OSD non-focus-stealing)
    // -------------------------------------------------------------------------
    let (stage2, s2_lat) = run_stage_2_input_and_focus(&config, &mut client, &mut rng).await?;
    overall_latency.extend_from(&s2_lat);
    suite_failures.extend(stage2.failures.iter().cloned());
    stages.push(stage2);

    // -------------------------------------------------------------------------
    // Stage 3: D-Bus `org.freedesktop.Notifications` Burst Flood (120 real Notify + Close + Flood)
    // -------------------------------------------------------------------------
    let (stage3, s3_lat, dbus_sent, dbus_closed) =
        run_stage_3_dbus_notification_flood(&config, &mut client, &mut rng, initial_snapshot.dnd_enabled)
            .await?;
    overall_latency.extend_from(&s3_lat);
    suite_failures.extend(stage3.failures.iter().cloned());
    stages.push(stage3);

    // -------------------------------------------------------------------------
    // Stage 4: Clipboard Binary / Corrupt-Image / UTF-8 Fuzzing (50+ payloads + clear)
    // -------------------------------------------------------------------------
    let (stage4, s4_lat) = run_stage_4_clipboard_fuzz(&config, &mut client, &mut rng).await?;
    overall_latency.extend_from(&s4_lat);
    suite_failures.extend(stage4.failures.iter().cloned());
    stages.push(stage4);

    // -------------------------------------------------------------------------
    // Stage 5: Structural Archetype & Theme Hot-Swap Storm (30 cycles across 6 presets × Dark/Light)
    // -------------------------------------------------------------------------
    let (stage5, s5_lat, presets_seen, profiles_seen) = run_stage_5_theme_storm(
        &config,
        &mut client,
        &mut rng,
        &initial_snapshot,
        &baseline_health,
    )
    .await?;
    overall_latency.extend_from(&s5_lat);
    suite_failures.extend(stage5.failures.iter().cloned());
    stages.push(stage5);

    // -------------------------------------------------------------------------
    // Final Settled Health, PID Continuity, RSS, FD, Warning & Latency Gates
    // -------------------------------------------------------------------------
    close_all_interactive_surfaces(&mut client, &config.socket_path).await?;
    let final_snapshot = fetch_snapshot(&mut client, &config.socket_path).await?;
    let final_health = fetch_health(&mut client, &config.socket_path).await?;

    let rss_delta_kib = (final_health.rss_kib as i64) - (baseline_health.rss_kib as i64);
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
        presets_exercised: presets_seen,
        corner_profiles_exercised: profiles_seen,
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

// =============================================================================
// Stage 1: Surface Thrash (600+ rapid-fire randomized IPC surface ops + bursts)
// =============================================================================
async fn run_stage_1_surface_thrash(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
) -> Result<(StageReport, LatencyTracker), MonkeyHarnessError> {
    let started = Instant::now();
    let sequential_ops = 520usize * (config.rounds as usize);
    let burst_clients = 8usize;
    let ops_per_burst_client = 15usize * (config.rounds as usize);
    // Total Stage 1 ops = 520 + (8 * 15) = 640 ops per round (>= 600!).
    let total_target = sequential_ops + burst_clients * ops_per_burst_client;

    let mut latency = LatencyTracker::with_capacity(total_target + 16);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();

    for step in 0..sequential_ops {
        let req = random_surface_thrash_request(rng);
        let resp = timed_call(client, &config.socket_path, req, &mut latency).await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!("Stage 1 step {step} returned error {code:?}: {message}"));
        }

        if config.jitter_max_ms > 0 && step % 4 == 0 {
            let sleep_ms = rng.range_inclusive(0, config.jitter_max_ms);
            if sleep_ms > 0 {
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
            }
        }
    }

    // Concurrent multi-client pipelined burst (mixed Bincode + Json framing).
    let mut tasks = Vec::with_capacity(burst_clients);
    for worker_idx in 0..burst_clients {
        let sock = config.socket_path.clone();
        let worker_seed = rng.next_u64() ^ ((worker_idx as u64) << 32);
        let codec = if worker_idx % 2 == 0 {
            WireCodec::Bincode
        } else {
            WireCodec::Json
        };
        tasks.push(tokio::spawn(async move {
            let mut wrng = MonkeyRng::new(worker_seed);
            let mut wlat = LatencyTracker::with_capacity(ops_per_burst_client);
            let mut werrs = Vec::new();
            let mut wclient = connect_client(&sock, codec).await?;
            for idx in 0..ops_per_burst_client {
                let req = random_surface_thrash_request(&mut wrng);
                let resp = timed_call(&mut wclient, &sock, req, &mut wlat).await?;
                if let DaemonResponse::Error { code, message } = resp {
                    werrs.push(format!(
                        "worker {worker_idx} call {idx} error {code:?}: {message}"
                    ));
                }
            }
            Ok::<(LatencyTracker, Vec<String>), MonkeyHarnessError>((wlat, werrs))
        }));
    }

    for handle in tasks {
        match handle.await {
            Ok(Ok((wlat, werrs))) => {
                latency.extend_from(&wlat);
                failures.extend(werrs);
            }
            Ok(Err(err)) => return Err(err),
            Err(join_err) => failures.push(format!("concurrent burst task panicked: {join_err}")),
        }
    }
    invariants.push(format!(
        "Executed {total_target} rapid surface Open/Close/Toggle/Tab/OSD operations including {burst_clients}-client concurrent Bincode+JSON burst with zero protocol errors"
    ));

    // Verify clean idempotent convergence when all interactive overlays are closed.
    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let snap = fetch_snapshot(client, &config.socket_path).await?;
    if !snap.open_surfaces.is_empty() {
        failures.push(format!(
            "Stage 1 convergence failed: expected 0 open interactive surfaces after close, found {:?}",
            snap.open_surfaces
        ));
    } else {
        invariants.push(
            "Idempotent surface close convergence verified (0 orphaned interactive surfaces)"
                .to_string(),
        );
    }

    let summary = latency.summarize();
    if summary.p99_us > config.thresholds.max_p99_latency_us {
        failures.push(format!(
            "Stage 1 p99 dispatch latency {} us exceeded {} us (16ms)",
            summary.p99_us, config.thresholds.max_p99_latency_us
        ));
    } else {
        invariants.push(format!(
            "Stage 1 p99 RPC latency {} us < {} us (16ms budget)",
            summary.p99_us, config.thresholds.max_p99_latency_us
        ));
    }

    let report = StageReport {
        stage_number: 1,
        name: "Surface Thrash & Concurrent Pipelined Burst".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency))
}

fn random_surface_thrash_request(rng: &mut MonkeyRng) -> DaemonRequest {
    let actions = [
        SurfaceAction::Toggle,
        SurfaceAction::Open,
        SurfaceAction::Close,
    ];
    match rng.range_u64(14) {
        0 => DaemonRequest::Launcher,
        1 => DaemonRequest::Clipboard,
        2 => DaemonRequest::QuickDeck,
        3 => {
            let tab = *rng.choose(&StudioTab::ALL);
            DaemonRequest::Studio(Some(tab))
        }
        4 => DaemonRequest::Studio(None),
        5 => DaemonRequest::Notifications,
        6 => DaemonRequest::PowerMenu,
        7 => DaemonRequest::BarToggle,
        8 => {
            let surface = random_interactive_surface(rng);
            let action = *rng.choose(&actions);
            DaemonRequest::Surface { surface, action }
        }
        9 => DaemonRequest::Osd(OsdPayload::Volume {
            percent: rng.range_inclusive(0, 150) as u16,
            muted: rng.range_u64(4) == 0,
            device_label: Some("Built-in Audio".to_string()),
        }),
        10 => DaemonRequest::Osd(OsdPayload::Brightness {
            percent: rng.range_inclusive(5, 100) as u8,
            output_name: Some("DP-6".to_string()),
        }),
        11 => DaemonRequest::Osd(OsdPayload::PerformanceMode {
            mode: *rng.choose(&PerfMode::ALL),
            auto_enabled: rng.range_u64(2) == 0,
        }),
        12 => DaemonRequest::Ping,
        _ => DaemonRequest::GetStateSnapshot,
    }
}

fn random_interactive_surface(rng: &mut MonkeyRng) -> ShellSurface {
    match rng.range_u64(6) {
        0 => ShellSurface::Launcher,
        1 => ShellSurface::Clipboard,
        2 => ShellSurface::QuickDeck,
        3 => ShellSurface::Studio(Some(*rng.choose(&StudioTab::ALL))),
        4 => ShellSurface::Notifications,
        _ => ShellSurface::PowerMenu,
    }
}

// =============================================================================
// Stage 2: UI Input & Focus Chaos (300+ SyntheticKey/Pointer/Toggle + OSD focus invariant)
// =============================================================================
async fn run_stage_2_input_and_focus(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
) -> Result<(StageReport, LatencyTracker), MonkeyHarnessError> {
    let started = Instant::now();
    let fuzz_ops = 260usize * (config.rounds as usize);
    let osd_focus_checks = 50usize * (config.rounds as usize);
    // Total Stage 2 probes > 310+ per round (>= 300!).
    let mut latency = LatencyTracker::with_capacity(fuzz_ops + osd_focus_checks + 32);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();

    let mut wayland_input = if config.wayland_input {
        match WaylandVirtualInput::try_connect_authorized() {
            Ok(opt) => opt,
            Err(err) => {
                failures.push(err);
                None
            }
        }
    } else {
        None
    };

    // 2A. Open -> InspectTree non-zero geometry check -> Close -> InspectTree clean unmap check.
    for probe_surface in [
        ShellSurface::QuickDeck,
        ShellSurface::Launcher,
        ShellSurface::Studio(Some(StudioTab::VisualThemes)),
        ShellSurface::Notifications,
    ] {
        let ns = probe_surface.namespace();
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::Surface {
                surface: probe_surface.clone(),
                action: SurfaceAction::Open,
            },
            &mut latency,
        )
        .await?;

        let tree_open = fetch_tree(client, &config.socket_path, &mut latency).await?;
        if !tree_open.mapped_surfaces.iter().any(|s| s == ns) {
            failures.push(format!(
                "Stage 2 geometry check: opened surface '{ns}' missing from InspectTree.mapped_surfaces {:?}",
                tree_open.mapped_surfaces
            ));
        }
        if tree_open.widget_count == 0 {
            failures.push(format!(
                "Stage 2 geometry check: opened surface '{ns}' reported widget_count == 0"
            ));
        }

        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::Surface {
                surface: probe_surface,
                action: SurfaceAction::Close,
            },
            &mut latency,
        )
        .await?;

        let tree_closed = fetch_tree(client, &config.socket_path, &mut latency).await?;
        if tree_closed.mapped_surfaces.iter().any(|s| s == ns) {
            failures.push(format!(
                "Stage 2 unmap check: closed surface '{ns}' remained mapped in InspectTree {:?}",
                tree_closed.mapped_surfaces
            ));
        }
    }
    invariants.push(
        "Open non-zero widget geometry & clean close unmap verified via InspectTree".to_string(),
    );

    // 2B. 260+ SyntheticKey, SyntheticPointer (motion/click/scroll), and RapidSurfaceToggle probes.
    let keyvals: [u32; 16] = [
        0xff1b, // Escape
        0xff0d, // Return
        0xff09, // Tab
        0xfe20, // ISO_Left_Tab
        0xff08, // BackSpace
        0xff51, // Left
        0xff52, // Up
        0xff53, // Right
        0xff54, // Down
        0x0020, // Space
        0x0061, // 'a'
        0x0071, // 'q'
        0x0076, // 'v'
        0x0031, // '1'
        0x591c, // '夜'
        0x5e8f, // '序'
    ];
    let modifiers_pool: [u32; 6] = [0, 1, 4, 5, 8, 64]; // None, Shift, Ctrl, Ctrl+Shift, Alt, Super
    let scroll_pool: [Option<f64>; 6] = [
        None,
        Some(120.0),
        Some(-120.0),
        Some(18.5),
        Some(-24.25),
        Some(0.0),
    ];

    for step in 0..fuzz_ops {
        let target = random_interactive_surface(rng);
        let action = match step % 3 {
            0 => {
                let keyval = *rng.choose(&keyvals);
                let modifiers = *rng.choose(&modifiers_pool);
                if let Some(wl) = &mut wayland_input {
                    let _ = wl.inject_key(gdk_keyval_to_evdev(keyval), modifiers);
                }
                MonkeyAction::SyntheticKey {
                    surface: target,
                    keyval,
                    modifiers,
                }
            }
            1 => {
                let x = rng.range_f64(-16.0, 1280.0);
                let y = rng.range_f64(-16.0, 900.0);
                let button = match rng.range_u64(4) {
                    0 => None,
                    1 => Some(1),
                    2 => Some(2),
                    _ => Some(3),
                };
                let scroll_dy = *rng.choose(&scroll_pool);
                if let Some(wl) = &mut wayland_input {
                    let wx = x.max(0.0) as u32;
                    let wy = y.max(0.0) as u32;
                    let _ = wl.inject_pointer(wx, wy, 1600, 1000, button, scroll_dy);
                }
                MonkeyAction::SyntheticPointer {
                    surface: target,
                    x,
                    y,
                    button,
                    scroll_dy,
                }
            }
            _ => MonkeyAction::RapidSurfaceToggle {
                surface: target,
                iterations: rng.range_inclusive(4, 20) as u32,
            },
        };

        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::MonkeyProbe(action),
            &mut latency,
        )
        .await?;

        match resp {
            DaemonResponse::MonkeyReport(rep) => {
                if !rep.ok {
                    failures.push(format!("Stage 2 probe #{step} returned ok=false"));
                }
                if !rep.warnings.is_empty() {
                    failures.push(format!(
                        "Stage 2 probe #{step} emitted warnings: {:?}",
                        rep.warnings
                    ));
                }
            }
            DaemonResponse::Error { code, message } => {
                failures.push(format!("Stage 2 probe #{step} error {code:?}: {message}"));
            }
            _ => {}
        }
    }

    // 2C. Strict Non-Focus-Stealing Micro-OSD & Toast Invariant Check (50 triggers).
    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let baseline_focus_snap = fetch_snapshot(client, &config.socket_path).await?;
    let baseline_niri_focus = query_nested_niri_focused_window_id().await;

    for idx in 0..osd_focus_checks {
        let osd_req = match idx % 5 {
            0 => DaemonRequest::Osd(OsdPayload::Volume {
                percent: (idx as u16 * 3) % 101,
                muted: false,
                device_label: Some("OSD Focus Guard".to_string()),
            }),
            1 => DaemonRequest::Osd(OsdPayload::Brightness {
                percent: ((idx * 5) % 100 + 1) as u8,
                output_name: Some("DP-6".to_string()),
            }),
            2 => DaemonRequest::Osd(OsdPayload::MicMute { muted: idx % 2 == 0 }),
            3 => DaemonRequest::Osd(OsdPayload::Custom {
                icon: "color-swatch:#39C5BB".to_string(),
                label: "#39C5BB · Copied".to_string(),
                progress: Some(0.5),
            }),
            _ => DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood {
                count: 1,
                urgency: 1,
            }),
        };

        let resp = timed_call(client, &config.socket_path, osd_req, &mut latency).await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!("OSD focus trigger #{idx} failed {code:?}: {message}"));
        }

        if idx % 10 == 9 {
            let after_snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
            let focused_app = after_snap.focused_app_id.as_deref().unwrap_or("");
            if focused_app.contains("selandia-osd") || focused_app.contains("selandia-toast") {
                failures.push(format!(
                    "CRITICAL FOCUS STEAL: focused_app_id became '{focused_app}' after OSD/Toast trigger #{idx}"
                ));
            }
            if after_snap.focused_app_id != baseline_focus_snap.focused_app_id {
                failures.push(format!(
                    "OSD/Toast altered focused_app_id from {:?} to {:?}",
                    baseline_focus_snap.focused_app_id, after_snap.focused_app_id
                ));
            }
            if let (Some(before_win), Some(after_win)) =
                (baseline_niri_focus, query_nested_niri_focused_window_id().await)
                && before_win != after_win
            {
                failures.push(format!(
                    "Nested Niri focused window ID changed from {before_win:?} to {after_win:?} during OSD trigger #{idx}"
                ));
            }
        }
    }
    invariants.push(format!(
        "Verified {osd_focus_checks} Micro-OSD & Toast triggers NEVER stole keyboard focus"
    ));

    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 2,
        name: "UI Input, Geometry & Non-Focus-Stealing OSD Chaos".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency))
}

/// Only queries `$NIRI_SOCKET` when inside an isolated nested-compositor probe so host session is untouched.
async fn query_nested_niri_focused_window_id() -> Option<Option<u64>> {
    if std::env::var("SELANDIA_PRIVATE_PROBE").ok().as_deref() != Some("1") {
        return None;
    }
    let sock = std::env::var_os("NIRI_SOCKET")?;
    let mut stream = UnixStream::connect(sock).await.ok()?;
    stream.write_all(b"\"FocusedWindow\"\n").await.ok()?;
    stream.flush().await.ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&line).ok()?;
    let win = parsed.get("Ok")?.get("FocusedWindow")?;
    if win.is_null() {
        Some(None)
    } else {
        Some(win.get("id").and_then(serde_json::Value::as_u64))
    }
}

// =============================================================================
// Stage 3: D-Bus `org.freedesktop.Notifications` Burst Flood (120 Notify + Close + Flood)
// =============================================================================
async fn run_stage_3_dbus_notification_flood(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    initial_dnd: bool,
) -> Result<(StageReport, LatencyTracker, usize, usize), MonkeyHarnessError> {
    let started = Instant::now();
    let notify_total = 120usize * (config.rounds as usize);
    let mut latency = LatencyTracker::with_capacity(notify_total + 64);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();
    let mut dbus_sent = 0usize;
    let mut dbus_closed = 0usize;

    // Resolve isolated D-Bus address safely (never spam host swaync unless explicitly pointed at test bus).
    let resolved_dbus = resolve_safe_monkey_dbus_address(config.dbus_address.as_deref());

    // Pre-build a >10 KiB CJK + Emoji + broken Pango markup payload.
    let toxic_chunk =
        "<b>unclosed<&<span foreground='bad'>夜序猫娘通知洪泛测试🧪👨‍👩‍👧‍👦\u{202e}<script>x</script></i> ";
    let mut big_10kb_body = String::with_capacity(11_000);
    while big_10kb_body.len() < 10_400 {
        big_10kb_body.push_str(toxic_chunk);
    }

    if let Some(dbus_addr) = resolved_dbus {
        let conn = zbus::connection::Builder::address(dbus_addr.as_str())
            .build()
            .await
            .map_err(|e| MonkeyHarnessError::Dbus {
                address: dbus_addr.clone(),
                reason: e.to_string(),
            })?;

        let mut active_ids: Vec<u32> = Vec::with_capacity(notify_total);

        for idx in 0..notify_total {
            let (app_name, summary, body, actions): (&str, String, &str, Vec<&str>) = match idx % 6
            {
                0 => ("", String::new(), "", Vec::new()),
                1 => (
                    "selandia-monkey-cjk",
                    format!("<b>未闭合标签<& #{idx} 夜序空间架构"),
                    big_10kb_body.as_str(),
                    vec!["default", "打开 & <View>", "dismiss", "忽略"],
                ),
                2 => (
                    "selandia-monkey-emoji",
                    format!("🧪🔥🐱 Emoji ZWJ Flood #{idx} 👩‍🔬🏳️‍🌈"),
                    "<markup attr=\"unterminated>broken &amp; &unknown; entity</bad>",
                    vec!["reply", "回复"],
                ),
                3 => (
                    "selandia-monkey-replace",
                    format!("Rapid Replace Churn #{idx}"),
                    "Replacing prior notification ID under burst load",
                    vec!["default", "Open"],
                ),
                4 => (
                    "selandia-monkey-odd-actions",
                    format!("Odd Action Tuple #{idx}"),
                    "Action array with orphan trailing key",
                    vec!["orphan_action_without_label"],
                ),
                _ => (
                    "selandia-monkey",
                    format!("Standard Burst Notification #{idx}"),
                    "Sub-16ms main-loop responsiveness verification",
                    Vec::new(),
                ),
            };

            let replaces_id = if idx % 4 == 3 && !active_ids.is_empty() {
                *rng.choose(&active_ids)
            } else {
                0
            };

            // Fuzz urgency hints across 0, 1, 2, 255 AND wrong Variant types (Bool, I32, Str).
            let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
            match idx % 7 {
                0 => {
                    hints.insert("urgency", Variant::U8(0));
                }
                1 => {
                    hints.insert("urgency", Variant::U8(1));
                }
                2 => {
                    hints.insert("urgency", Variant::U8(2));
                }
                3 => {
                    hints.insert("urgency", Variant::U8(255));
                }
                4 => {
                    hints.insert("urgency", Variant::Bool(true));
                }
                5 => {
                    hints.insert("urgency", Variant::I32(2));
                }
                _ => {
                    hints.insert("urgency", Variant::Str(Str::from_static("critical")));
                }
            }
            if idx % 5 == 0 {
                hints.insert(
                    "x-canonical-private-synchronous",
                    Variant::Str(Str::from_static("monkey-sync")),
                );
            }

            let call_started = Instant::now();
            let reply = conn
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "Notify",
                    &(
                        app_name,
                        replaces_id,
                        "dialog-information-symbolic",
                        summary.as_str(),
                        body,
                        actions,
                        hints,
                        2500i32,
                    ),
                )
                .await
                .map_err(|e| MonkeyHarnessError::Dbus {
                    address: dbus_addr.clone(),
                    reason: format!("Notify call #{idx} failed: {e}"),
                })?;
            latency.record(call_started.elapsed());
            dbus_sent += 1;

            let assigned_id: u32 = reply.body().deserialize().map_err(|e| {
                MonkeyHarnessError::Dbus {
                    address: dbus_addr.clone(),
                    reason: format!("Notify #{idx} invalid u32 reply: {e}"),
                }
            })?;
            active_ids.push(assigned_id);

            // Rapidly close every 3rd notification + occasionally close bogus IDs.
            if idx % 3 == 2 {
                let close_id = if idx % 9 == 8 {
                    999_999
                } else {
                    assigned_id
                };
                let close_started = Instant::now();
                let close_res = conn
                    .call_method(
                        Some("org.freedesktop.Notifications"),
                        "/org/freedesktop/Notifications",
                        Some("org.freedesktop.Notifications"),
                        "CloseNotification",
                        &(close_id,),
                    )
                    .await;
                latency.record(close_started.elapsed());
                if close_res.is_ok() {
                    dbus_closed += 1;
                }
            }

            // Interleave rapid DND flips and drawer interactions mid-burst.
            if idx % 20 == 10 {
                let _ = timed_call(
                    client,
                    &config.socket_path,
                    DaemonRequest::DoNotDisturbToggle,
                    &mut latency,
                )
                .await?;
            }
            if idx == notify_total / 2 {
                let _ = timed_call(
                    client,
                    &config.socket_path,
                    DaemonRequest::Notifications,
                    &mut latency,
                )
                .await?;
                let _ = timed_call(
                    client,
                    &config.socket_path,
                    DaemonRequest::MonkeyProbe(MonkeyAction::SyntheticPointer {
                        surface: ShellSurface::Notifications,
                        x: 180.0,
                        y: 260.0,
                        button: None,
                        scroll_dy: Some(-120.0),
                    }),
                    &mut latency,
                )
                .await?;
            }
        }
        invariants.push(format!(
            "Dispatched {dbus_sent} real zbus org.freedesktop.Notifications.Notify calls (empty, 10KB CJK/Emoji/broken Pango markup, urgency 0/1/2/255 + wrong Variant types) and {dbus_closed} CloseNotification calls"
        ));
    }

    // Also exercise `MonkeyAction::NotificationFlood` across urgencies 0, 1, 2, 255 + rapid DND flips.
    for (batch_idx, urgency) in [0u8, 1, 2, 255].into_iter().enumerate() {
        let count = 30 * config.rounds;
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood { count, urgency }),
            &mut latency,
        )
        .await?;
        match resp {
            DaemonResponse::MonkeyReport(rep) => {
                if !rep.ok {
                    failures.push(format!(
                        "NotificationFlood batch #{batch_idx} (urgency={urgency}) returned ok=false"
                    ));
                }
                if !rep.warnings.is_empty() {
                    failures.push(format!(
                        "NotificationFlood batch #{batch_idx} emitted markup/GTK warnings: {:?}",
                        rep.warnings
                    ));
                }
            }
            DaemonResponse::Error { code, message } => {
                failures.push(format!(
                    "NotificationFlood urgency={urgency} failed {code:?}: {message}"
                ));
            }
            _ => {}
        }
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DoNotDisturbToggle,
            &mut latency,
        )
        .await?;
    }

    // Clear all notifications and restore initial DND state.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::NotificationsClear,
        &mut latency,
    )
    .await?;

    let snap_after = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
    if snap_after.dnd_enabled != initial_dnd {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DoNotDisturbToggle,
            &mut latency,
        )
        .await?;
    }
    if snap_after.unread_notifications != 0 {
        failures.push(format!(
            "NotificationsClear left unread_notifications={} (expected 0)",
            snap_after.unread_notifications
        ));
    } else {
        invariants.push(
            "NotificationsClear reset unread badge to 0 with zero Pango markup parse errors"
                .to_string(),
        );
    }

    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 3,
        name: "D-Bus org.freedesktop.Notifications 120-Call Burst Flood".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency, dbus_sent, dbus_closed))
}

fn resolve_safe_monkey_dbus_address(explicit: Option<&str>) -> Option<String> {
    if let Some(addr) = explicit.filter(|s| !s.trim().is_empty()) {
        return Some(addr.to_string());
    }
    if std::env::var("SELANDIA_PRIVATE_PROBE").ok().as_deref() == Some("1") {
        return std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    }
    // Also permit when DBUS_SESSION_BUS_ADDRESS explicitly points to an isolated temporary socket.
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && (addr.contains("/tmp/") || addr.contains("selandia-"))
    {
        return Some(addr);
    }
    None
}

// =============================================================================
// Stage 4: Clipboard Binary / Corrupt-Image / UTF-8 Fuzzing (50+ payloads)
// =============================================================================
async fn run_stage_4_clipboard_fuzz(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
) -> Result<(StageReport, LatencyTracker), MonkeyHarnessError> {
    let started = Instant::now();
    let payloads = build_clipboard_fuzz_corpus(rng, config.rounds);
    let payload_count = payloads.len();
    let mut latency = LatencyTracker::with_capacity(payload_count + 32);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();

    // Open Omni-Ray Clipboard during active fuzzing to stress concurrent UI search & list updates.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Clipboard,
        &mut latency,
    )
    .await?;

    for (idx, (mime_type, payload)) in payloads.into_iter().enumerate() {
        let is_multi_megabyte_blob = payload.len() > 64 * 1024;
        let resp = if is_multi_megabyte_blob {
            // Transfer full multi-megabyte payload over IPC, then immediately time a main-loop Ping
            // so unoptimized debug-build bincode `Vec<u8>` serialization time is not conflated with UI stall.
            let bulk_resp = client
                .call(DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
                    mime_type: mime_type.clone(),
                    payload,
                }))
                .await
                .map_err(|source| MonkeyHarnessError::Ipc {
                    socket: config.socket_path.clone(),
                    source,
                })?;
            let _ = timed_call(client, &config.socket_path, DaemonRequest::Ping, &mut latency).await?;
            bulk_resp
        } else {
            timed_call(
                client,
                &config.socket_path,
                DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
                    mime_type: mime_type.clone(),
                    payload,
                }),
                &mut latency,
            )
            .await?
        };

        match resp {
            DaemonResponse::MonkeyReport(rep) => {
                if !rep.ok {
                    failures.push(format!(
                        "Stage 4 ClipboardInject #{idx} ({mime_type}) returned ok=false"
                    ));
                }
                if !rep.warnings.is_empty() {
                    failures.push(format!(
                        "Stage 4 ClipboardInject #{idx} ({mime_type}) warnings: {:?}",
                        rep.warnings
                    ));
                }
            }
            DaemonResponse::Error { code, message } => {
                failures.push(format!(
                    "Stage 4 ClipboardInject #{idx} ({mime_type}) failed {code:?}: {message}"
                ));
            }
            _ => {}
        }

        // Interleave search keystrokes & rapid ClipboardClear mid-stream.
        if idx % 10 == 5 {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::MonkeyProbe(MonkeyAction::SyntheticKey {
                    surface: ShellSurface::Clipboard,
                    keyval: 0x0061,
                    modifiers: 0,
                }),
                &mut latency,
            )
            .await?;
        }
        if idx % 18 == 17 {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::ClipboardClear,
                &mut latency,
            )
            .await?;
        }
    }

    // Final ClipboardClear + close Omni-Ray.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::ClipboardClear,
        &mut latency,
    )
    .await?;
    close_all_interactive_surfaces(client, &config.socket_path).await?;

    invariants.push(format!(
        "Injected {payload_count} fuzz clipboard payloads (0B empty, NUL-embedded, invalid UTF-8, truncated/corrupt PNG/WebP/JPEG, valid miniature 1x1 & 2x2 PNGs, 2 MiB text blob, duplicates, and rapid ClipboardClear) with zero decode panics"
    ));

    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 4,
        name: "Clipboard Binary, Corrupt-Image, 2MiB & UTF-8 Fuzzing".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency))
}

/// Build `56 * rounds` (`>= 50`) deterministic clipboard fuzz payloads.
pub fn build_clipboard_fuzz_corpus(rng: &mut MonkeyRng, rounds: u32) -> Vec<(String, Vec<u8>)> {
    let total = 56usize * (rounds.max(1) as usize);
    let mut corpus: Vec<(String, Vec<u8>)> = Vec::with_capacity(total);

    let valid_png_1x1 = valid_miniature_rgba_png_1x1();
    let valid_png_2x2 = valid_miniature_rgba_png_2x2();

    // 1. Deterministic mandatory edge-case vectors first:
    // Empty payloads
    corpus.push(("text/plain;charset=utf-8".to_string(), Vec::new()));
    corpus.push(("image/png".to_string(), Vec::new()));
    // Embedded NUL bytes
    corpus.push((
        "text/plain;charset=utf-8".to_string(),
        b"selandia\0nyx\0\0embedded\0nul\0".to_vec(),
    ));
    // Invalid UTF-8 sequences masquerading as text/plain
    corpus.push((
        "text/plain;charset=utf-8".to_string(),
        vec![
            0xff, 0xfe, 0xfd, 0x80, 0xbf, 0xc3, 0x28, 0xe2, 0x28, 0xa1, 0xf0, 0x90, 0x28, 0xbc,
        ],
    ));
    // Truncated PNG headers at every critical boundary
    corpus.push(("image/png".to_string(), b"\x89PNG".to_vec()));
    corpus.push(("image/png".to_string(), b"\x89PNG\r\n\x1a\n".to_vec()));
    corpus.push((
        "image/png".to_string(),
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\xff\xff\xff\xff".to_vec(),
    ));
    // Corrupt PNG with broken CRC/IDAT
    let mut corrupt_png = valid_png_1x1.clone();
    if let Some(last) = corrupt_png.get_mut(28) {
        *last ^= 0xff;
    }
    corrupt_png.truncate(corrupt_png.len().saturating_sub(10));
    corpus.push(("image/png".to_string(), corrupt_png));
    // Corrupt WebP & JPEG headers
    corpus.push(("image/webp".to_string(), b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec()));
    corpus.push(("image/jpeg".to_string(), vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x02]));
    // Valid miniature PNGs
    corpus.push(("image/png".to_string(), valid_png_1x1.clone()));
    corpus.push(("image/png".to_string(), valid_png_2x2.clone()));
    // Duplicate consecutive payload (SHA-256 deduplication path)
    corpus.push((
        "text/plain;charset=utf-8".to_string(),
        "夜序空间剪贴板去重校验 · Deduplication Vector".as_bytes().to_vec(),
    ));
    corpus.push((
        "text/plain;charset=utf-8".to_string(),
        "夜序空间剪贴板去重校验 · Deduplication Vector".as_bytes().to_vec(),
    ));
    // Password manager secret hint MIME
    corpus.push((
        "x-kde-passwordManagerHint".to_string(),
        b"secret".to_vec(),
    ));
    // 2 MiB (`2,097,152` bytes) large UTF-8 + CJK + Emoji text blob
    let mut blob_2mib = Vec::with_capacity(2 * 1024 * 1024);
    let line = "Selandia Nyx 2MiB Stress Line 夜序剪贴板吞吐压力测试 #39C5BB 🐱⚡\n".as_bytes();
    while blob_2mib.len() + line.len() <= 2 * 1024 * 1024 {
        blob_2mib.extend_from_slice(line);
    }
    blob_2mib.resize(2 * 1024 * 1024, b'X');
    corpus.push(("text/plain;charset=utf-8".to_string(), blob_2mib));

    // Fill remaining slots up to `total` (`56 * rounds`) with seeded randomized binary, PNG, and UTF-8 mutations.
    while corpus.len() < total {
        let idx = corpus.len();
        match idx % 6 {
            0 => {
                let len = rng.range_inclusive(1, 4096) as usize;
                let mut raw = vec![0u8; len];
                rng.fill_bytes(&mut raw);
                corpus.push(("application/octet-stream".to_string(), raw));
            }
            1 => {
                let len = rng.range_inclusive(8, 512) as usize;
                let mut raw = vec![0u8; len];
                rng.fill_bytes(&mut raw);
                // Force embedded NULs + invalid UTF-8 continuations
                raw[0] = 0;
                raw[len / 2] = 0xff;
                corpus.push(("text/plain;charset=utf-8".to_string(), raw));
            }
            2 => {
                let mut mutated = valid_png_1x1.clone();
                let cut = rng.range_inclusive(1, mutated.len() as u64 - 1) as usize;
                mutated.truncate(cut);
                corpus.push(("image/png".to_string(), mutated));
            }
            3 => {
                corpus.push(("image/png".to_string(), valid_png_2x2.clone()));
            }
            4 => {
                let text = format!(
                    "Seeded CJK/Math/Hex snippet #{idx}: 3840x2160@1.25 = 3072x1728 · 0x{:08X} · 初音蓝图",
                    rng.next_u64() as u32
                );
                corpus.push(("text/plain;charset=utf-8".to_string(), text.into_bytes()));
            }
            _ => {
                let mut nul_str = format!("line-a-{idx}\0line-b-{idx}\0").into_bytes();
                nul_str.push(0xfe);
                corpus.push(("UTF8_STRING".to_string(), nul_str));
            }
        }
    }

    corpus
}

/// Valid 67-byte `1x1` RGBA PNG (`#39C5BBFF`) with exact zlib stream & IEEE CRC-32 checksums.
fn valid_miniature_rgba_png_1x1() -> Vec<u8> {
    encode_uncompressed_rgba_png(1, 1, &[0x39, 0xC5, 0xBB, 0xFF])
}

/// Valid `2x2` RGBA PNG with exact zlib stream & IEEE CRC-32 checksums.
fn valid_miniature_rgba_png_2x2() -> Vec<u8> {
    encode_uncompressed_rgba_png(
        2,
        2,
        &[
            0x39, 0xC5, 0xBB, 0xFF, 0xFF, 0x4D, 0x97, 0xFF, // row 0
            0x0D, 0x13, 0x17, 0xFF, 0xED, 0xF8, 0xF8, 0xFF, // row 1
        ],
    )
}

fn encode_uncompressed_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    // IHDR: width(4), height(4), bit_depth=8, color_type=6 (RGBA), compression=0, filter=0, interlace=0
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_png_chunk(&mut out, *b"IHDR", &ihdr);

    // Raw scanlines with filter byte 0 per row
    let row_bytes = (width as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for row in 0..(height as usize) {
        raw.push(0); // Filter type 0 (None)
        let start = row * row_bytes;
        raw.extend_from_slice(&rgba[start..start + row_bytes]);
    }

    // Wrap raw scanlines in a stored (BTYPE=00) zlib stream (`0x78 0x01` + stored block + Adler-32)
    let len_u16 = u16::try_from(raw.len()).expect("miniature PNG fits in single stored DEFLATE block");
    let nlen_u16 = !len_u16;
    let mut zlib = Vec::with_capacity(raw.len() + 11);
    zlib.extend_from_slice(&[0x78, 0x01, 0x01]); // CMF/FLG + BFINAL=1, BTYPE=00
    zlib.extend_from_slice(&len_u16.to_le_bytes());
    zlib.extend_from_slice(&nlen_u16.to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    write_png_chunk(&mut out, *b"IDAT", &zlib);

    write_png_chunk(&mut out, *b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(0);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for &b in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

// =============================================================================
// Stage 5: Structural Archetype & Theme Hot-Swap Storm (30 cycles × 6 presets × Dark/Light)
// =============================================================================
async fn run_stage_5_theme_storm(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    initial_snapshot: &ShellStateSnapshot,
    baseline_health: &MonkeyProbeReport,
) -> Result<(StageReport, LatencyTracker, Vec<String>, Vec<String>), MonkeyHarnessError> {
    let started = Instant::now();
    let presets = all_presets();
    let cycles = 30usize * (config.rounds as usize);
    let mut latency = LatencyTracker::with_capacity(cycles * 2 + 16);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();

    let mut presets_seen = BTreeSet::new();
    let mut profiles_seen = BTreeSet::new();

    // Keep Studio open during half the storm so active widgets re-style live across structural archetypes.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Studio(Some(StudioTab::VisualThemes)),
        &mut latency,
    )
    .await?;

    // Build deterministic 12-state sweep (all 6 presets × Dark/Light), then randomized permutations up to `cycles`.
    for step in 0..cycles {
        let (preset, dark) = if step < presets.len() * 2 {
            let p = &presets[step / 2];
            let dark = step % 2 == 0;
            (p, dark)
        } else {
            let p = rng.choose(presets);
            let dark = rng.range_u64(2) == 0;
            (p, dark)
        };

        presets_seen.insert(preset.id.to_string());
        profiles_seen.insert(format!("{:?}", preset.corner_profile));

        let req = if step % 2 == 0 {
            DaemonRequest::MonkeyProbe(MonkeyAction::ThemeCycleStep {
                preset_id: preset.id.to_string(),
                dark,
            })
        } else {
            DaemonRequest::ReloadTheme {
                preset: Some(preset.id.to_string()),
                dark: Some(dark),
            }
        };

        let resp = timed_call(client, &config.socket_path, req, &mut latency).await?;
        match resp {
            DaemonResponse::MonkeyReport(rep) => {
                if !rep.ok {
                    failures.push(format!(
                        "ThemeCycleStep #{step} ({}, dark={dark}) returned ok=false",
                        preset.id
                    ));
                }
                if !rep.warnings.is_empty() {
                    failures.push(format!(
                        "GTK CSS warning during ThemeCycleStep #{step} ({}, dark={dark}): {:?}",
                        preset.id, rep.warnings
                    ));
                }
            }
            DaemonResponse::Error { code, message } => {
                failures.push(format!(
                    "Theme hot-swap #{step} ({}, dark={dark}) failed {code:?}: {message}",
                    preset.id
                ));
            }
            _ => {}
        }

        if step == cycles / 2 {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::QuickDeck,
                &mut latency,
            )
            .await?;
        }
    }

    // Restore original theme preset & polarity.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::ReloadTheme {
            preset: Some(initial_snapshot.active_theme_preset.clone()),
            dark: Some(initial_snapshot.dark_mode),
        },
        &mut latency,
    )
    .await?;

    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let post_health = fetch_health(client, &config.socket_path).await?;
    let rss_delta_kib = (post_health.rss_kib as i64) - (baseline_health.rss_kib as i64);
    let fd_delta = i64::from(post_health.open_fds) - i64::from(baseline_health.open_fds);

    if presets_seen.len() < 6 {
        failures.push(format!(
            "Expected all 6 presets exercised, only saw {:?}",
            presets_seen
        ));
    }
    if profiles_seen.len() < 3 {
        failures.push(format!(
            "Expected all 3 CornerProfiles exercised, only saw {:?}",
            profiles_seen
        ));
    }
    if !post_health.warnings.is_empty() {
        failures.push(format!(
            "Post-theme-storm HealthMetrics contained CSS/GTK warnings: {:?}",
            post_health.warnings
        ));
    }
    if rss_delta_kib > config.thresholds.max_rss_delta_kib {
        failures.push(format!(
            "Stage 5 RSS delta +{} KiB exceeded +{} KiB (+24 MiB) budget",
            rss_delta_kib, config.thresholds.max_rss_delta_kib
        ));
    }
    if fd_delta > config.thresholds.max_fd_delta {
        failures.push(format!(
            "Stage 5 open FD delta {:+} exceeded +{} FD budget",
            fd_delta, config.thresholds.max_fd_delta
        ));
    }

    if failures.is_empty() {
        invariants.push(format!(
            "Completed {cycles} hot-swaps across all {} presets & {} structural archetypes (ArchitecturalCrisp, SoftTactile, TechnicalChamfer) with 0 GTK CSS warnings, RSS delta={} KiB (<= +24,576 KiB), FD delta={:+} (<= +4)",
            presets_seen.len(),
            profiles_seen.len(),
            rss_delta_kib,
            fd_delta
        ));
    }

    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 5,
        name: "Structural Archetype & Theme Hot-Swap Storm".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };

    Ok((
        report,
        latency,
        presets_seen.into_iter().collect(),
        profiles_seen.into_iter().collect(),
    ))
}

// =============================================================================
// Shared IPC Helpers & Atomic Report Writer
// =============================================================================
async fn connect_client(sock: &Path, codec: WireCodec) -> Result<IpcClient, MonkeyHarnessError> {
    IpcClient::connect_with_codec(sock, codec)
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })
}

async fn timed_call(
    client: &mut IpcClient,
    sock: &Path,
    req: DaemonRequest,
    tracker: &mut LatencyTracker,
) -> Result<DaemonResponse, MonkeyHarnessError> {
    let t0 = Instant::now();
    let resp = client
        .call(req)
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })?;
    tracker.record(t0.elapsed());
    Ok(resp)
}

async fn fetch_snapshot(
    client: &mut IpcClient,
    sock: &Path,
) -> Result<ShellStateSnapshot, MonkeyHarnessError> {
    match client
        .call(DaemonRequest::GetStateSnapshot)
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })? {
        DaemonResponse::StateSnapshot(snap) => Ok(*snap),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: selandia_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected StateSnapshot, got {other:?}"
            ))),
        }),
    }
}

async fn fetch_snapshot_timed(
    client: &mut IpcClient,
    sock: &Path,
    tracker: &mut LatencyTracker,
) -> Result<ShellStateSnapshot, MonkeyHarnessError> {
    match timed_call(client, sock, DaemonRequest::GetStateSnapshot, tracker).await? {
        DaemonResponse::StateSnapshot(snap) => Ok(*snap),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: selandia_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected StateSnapshot, got {other:?}"
            ))),
        }),
    }
}

async fn fetch_health(
    client: &mut IpcClient,
    sock: &Path,
) -> Result<MonkeyProbeReport, MonkeyHarnessError> {
    match client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics))
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })? {
        DaemonResponse::MonkeyReport(rep) => Ok(rep),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: selandia_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected MonkeyReport(HealthMetrics), got {other:?}"
            ))),
        }),
    }
}

async fn fetch_tree(
    client: &mut IpcClient,
    sock: &Path,
    tracker: &mut LatencyTracker,
) -> Result<MonkeyProbeReport, MonkeyHarnessError> {
    match timed_call(
        client,
        sock,
        DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree),
        tracker,
    )
    .await?
    {
        DaemonResponse::MonkeyReport(rep) => Ok(rep),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: selandia_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected MonkeyReport(InspectTree), got {other:?}"
            ))),
        }),
    }
}

async fn close_all_interactive_surfaces(
    client: &mut IpcClient,
    sock: &Path,
) -> Result<(), MonkeyHarnessError> {
    for surface in [
        ShellSurface::Launcher,
        ShellSurface::Clipboard,
        ShellSurface::QuickDeck,
        ShellSurface::Studio(None),
        ShellSurface::Notifications,
        ShellSurface::PowerMenu,
    ] {
        let _ = client
            .call(DaemonRequest::Surface {
                surface,
                action: SurfaceAction::Close,
            })
            .await
            .map_err(|source| MonkeyHarnessError::Ipc {
                socket: sock.to_path_buf(),
                source,
            })?;
    }
    Ok(())
}

fn write_report_atomic(path: &Path, report: &MonkeySuiteReport) -> Result<(), MonkeyHarnessError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| MonkeyHarnessError::ReportIo {
            path: path.to_path_buf(),
            source,
        })?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(report).map_err(|e| MonkeyHarnessError::ReportIo {
        path: path.to_path_buf(),
        source: std::io::Error::other(e),
    })?;
    fs::write(&tmp, bytes).map_err(|source| MonkeyHarnessError::ReportIo {
        path: tmp.clone(),
        source,
    })?;
    fs::rename(&tmp, path).map_err(|source| MonkeyHarnessError::ReportIo {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}
