//! Core configuration, error, telemetry, deterministic PRNG, and JSON report schemas for
//! `niridesk_ctl::monkey`.
//!
//! Owns `MonkeyThresholds`, `MonkeyConfig`, `MonkeyHarnessError`, `LatencySummary`,
//! `LatencyTracker`, `MonkeyRng` (`Xoshiro256**` seeded by `SplitMix64`), `StageReport`, and
//! `MonkeySuiteReport`.
//! Does NOT perform IPC I/O or run individual stress stages.
//! Compatibility invariant: newly added report fields carry `#[serde(default)]` so pre-existing
//! JSON reports remain readable without migration.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cli::MonkeyCliArgs;

/// Hard acceptance thresholds for Monkey Verification.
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

/// Default wait window (ms) after closing interactive overlays before sampling settled RSS/FDs.
///
/// Covers `niridesk-shell`'s `240ms` surface-burst defer + `48..165ms` frame-clock-safe deferred
/// unmap + `350ms` post-unmap `WidgetExt::unrealize` & `malloc_trim(0)` reclamation timer.
pub const DEFAULT_RECLAIM_SETTLE_MS: u64 = 850;

/// Full configuration for [`super::run_monkey_suite`].
#[derive(Debug, Clone)]
pub struct MonkeyConfig {
    pub socket_path: PathBuf,
    pub seed: u64,
    pub rounds: u32,
    pub warmup_ops: u32,
    pub jitter_max_ms: u64,
    pub reclaim_settle_ms: u64,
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
            reclaim_settle_ms: DEFAULT_RECLAIM_SETTLE_MS,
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
    #[error("isolated test session required")]
    Isolation,
    #[error("IPC connection/protocol failure on {socket}: {source}")]
    Ipc {
        socket: PathBuf,
        source: niridesk_ipc::IpcError,
    },

    #[error("D-Bus notification/SNI failure ({address}): {reason}")]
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
    /// Static operation name and zero-based index in the unsorted samples.
    /// Older JSON reports have neither field. No input data is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_index: Option<usize>,
}

/// Accumulator for microsecond latency samples.
#[derive(Debug, Default)]
pub struct LatencyTracker {
    samples_us: Vec<u64>,
    peak: Option<(usize, u64, Option<&'static str>)>,
}

/// Hard cap on initial sample pre-allocation (8 MiB) so huge `rounds` cannot OOM-abort.
const MAX_INITIAL_LATENCY_CAP: usize = 1_048_576;

impl LatencyTracker {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            samples_us: Vec::with_capacity(cap.min(MAX_INITIAL_LATENCY_CAP)),
            peak: None,
        }
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.samples_us.capacity()
    }

    pub fn record(&mut self, duration: Duration) {
        self.record_us(u64::try_from(duration.as_micros()).unwrap_or(u64::MAX));
    }

    pub fn record_us(&mut self, us: u64) {
        self.note_peak(self.samples_us.len(), us, None);
        self.samples_us.push(us);
    }

    pub(super) fn record_named(&mut self, name: &'static str, duration: Duration) {
        let us = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        self.note_peak(self.samples_us.len(), us, Some(name));
        self.samples_us.push(us);
    }

    fn note_peak(&mut self, index: usize, us: u64, name: Option<&'static str>) {
        if self.peak.is_none_or(|(_, high, _)| us > high) {
            self.peak = Some((index, us, name));
        }
    }

    pub fn extend_from(&mut self, other: &Self) {
        if let Some((index, us, name)) = other.peak {
            self.note_peak(self.samples_us.len().saturating_add(index), us, name);
        }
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
            peak_operation: self.peak.and_then(|(_, _, name)| name.map(str::to_owned)),
            peak_index: self.peak.map(|(i, _, _)| i),
        }
    }
}

/// Nearest-rank percentile using `u128` multiplication so large sample counts never overflow.
fn percentile_nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let pct_clamped = pct.clamp(1, 100);
    let rank = ((sorted.len() as u128 * pct_clamped as u128).div_ceil(100)) as usize;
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
        // Shift down to 53 mantissa bits so the conversion into IEEE-754 f64 is uniform in [0, 1).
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

/// Complete machine-readable JSON report emitted by `niridesk-ctl monkey --report <path.json>`.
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
    #[serde(default)]
    pub sni_tray_items_tested: usize,
    #[serde(default)]
    pub wayland_keyboard_gate_verified: bool,
    #[serde(default)]
    pub dock_edges_exercised: Vec<String>,
    #[serde(default)]
    pub rail_styles_exercised: Vec<String>,
    #[serde(default)]
    pub locales_exercised: Vec<String>,
    pub presets_exercised: Vec<String>,
    pub corner_profiles_exercised: Vec<String>,
    #[serde(default)]
    pub malformed_ipc_probes_passed: usize,
    #[serde(default)]
    pub studio_card_probes_passed: usize,
    pub gtk_warnings: Vec<String>,
    pub thresholds: MonkeyThresholds,
    pub stages: Vec<StageReport>,
    pub failures: Vec<String>,
}
