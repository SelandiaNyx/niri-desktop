//! Fast sub-millisecond Unix socket CLI controller (`niridesk-ctl`), summary-only diagnostic
//! bundle exporter (`doctor`), and deterministic 5-Stage Chaos Monkey Test Harness for NiriDesk.
//!
//! - **Owns**: Thin library facade exposing `actions`, `cli`, `completions`, `doctor`, `monkey`,
//!   and `wayland_input` modules.
//! - **Does NOT own**: `niridesk-sys` heavy backends, GTK/Adw UI widgets, or daemon runtime state.
//! - **Safety & latency boundaries**: Zero-GTK CLI binary targeting `< 0.5 ms` Unix socket RPC.

pub mod actions;
pub mod cli;
pub mod completions;
pub mod doctor;
pub mod monkey;
pub mod wayland_input;

#[cfg(test)]
pub mod mock_daemon;

#[cfg(test)]
mod tests;

pub use actions::{
    CtlError, LaunchPlan, LockOutcome, PickedColor, dispatch_picked_color_to_shell,
    execute_invocation, find_executable_in_path, format_event_human, format_perf_status_human,
    format_picked_color_osd_label, format_record_status_human, format_response_human,
    parse_niri_picked_color, prepare_lock_with_fallback, resolve_active_cli_locale,
    resolve_launch_plan, resolve_lock_fallback_binary,
};
pub use cli::{
    CliCommand, CliInvocation, CliParseError, ColorFormat, DoctorCliArgs, HELP_TEXT, HELP_TEXT_ZH,
    LaunchCategory, MonkeyCliArgs, OutputFormat, help_text_for_locale, parse_cli,
    parse_cli_request, resolve_studio_tab_alias,
};
pub use completions::{CompletionShell, generate_completion};
pub use doctor::{DoctorBundleOutcome, DoctorReport, run_doctor, write_doctor_bundle};
pub use monkey::{
    LatencySummary, LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, MonkeySuiteReport,
    MonkeyThresholds, StageReport, build_clipboard_fuzz_corpus, run_monkey_suite,
};
