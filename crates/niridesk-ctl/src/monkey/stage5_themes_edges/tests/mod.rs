//! Unit tests for Stage 5 pure contracts: island namespace verification,
//! fail-closed coverage/RSS/FD gating, restore-ack checks, pacing delays,
//! and theme-storm deterministic step selection.
//!
//! Pure in-memory tests with zero IPC sockets, zero GTK, zero `env::set_var`,
//! zero hardcoded host paths, and zero `niridesk-sys` dependency.

mod matrix_and_edges;
mod reclaim_and_guards;

use std::path::PathBuf;

use niridesk_design::all_presets;
use niridesk_ipc::{DockEdge, MonkeyProbeReport};

use super::super::types::{MonkeyConfig, MonkeyThresholds};
use super::gates::Stage5Coverage;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Representative 18 Unicode whitespace scalars spanning ASCII, C1, Latin-1,
/// Ogham, General Punctuation, Line/Paragraph separators, and Ideographic space.
const UNICODE_WS_18: [char; 18] = [
    '\t', '\n', '\u{000B}', '\u{000C}', '\r', ' ', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}', '\u{2002}',
];

const ALL_EDGES: [DockEdge; 4] = [
    DockEdge::Left,
    DockEdge::Right,
    DockEdge::Top,
    DockEdge::Bottom,
];

fn sample_health(rss_kib: u64, open_fds: u32, warnings: Vec<String>) -> MonkeyProbeReport {
    MonkeyProbeReport {
        ok: warnings.is_empty(),
        rss_kib,
        open_fds,
        mapped_surfaces: Vec::new(),
        widget_count: 0,
        last_dispatch_latency_us: 0,
        dropped_frames: 0,
        warnings,
    }
}

fn full_coverage(expected_presets: usize) -> Stage5Coverage {
    Stage5Coverage {
        edges_seen: ["left", "right", "top", "bottom"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        rail_styles_seen: ["floating_islands", "unified_spine"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        locales_seen: ["en_US", "zh_CN"].into_iter().map(str::to_string).collect(),
        presets_seen: all_presets()
            .iter()
            .take(expected_presets)
            .map(|p| p.id.to_string())
            .collect(),
        profiles_seen: ["ArchitecturalCrisp", "SoftTactile", "TechnicalChamfer"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    }
}

fn c0_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn dummy_config(wayland_input: bool, reclaim_settle_ms: u64) -> MonkeyConfig {
    MonkeyConfig {
        socket_path: PathBuf::from("nonexistent.sock"),
        seed: 1,
        rounds: 1,
        warmup_ops: 0,
        jitter_max_ms: 0,
        reclaim_settle_ms,
        dbus_address: None,
        wayland_input,
        report_path: None,
        thresholds: MonkeyThresholds::default(),
    }
}
