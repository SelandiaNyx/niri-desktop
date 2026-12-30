//! Display sanitization, numeric metric clamping, and refresh-ticket guards for
//! `task_manager::card_shell`.
//!
//! - **Owns**: Whitespace-first Unicode Bidi/control stripping for backend refresh errors,
//!   non-finite/range clamping for `ProcessEntry` CPU and memory fields, and monotonic refresh
//!   generation ticket helpers.
//! - **Does NOT own**: Process names or widget manipulation. The sampler discards argv
//!   immediately after desktop identity and role matching, before this numeric pass.
//! - **Safety**: Pure deterministic helpers, zero `unsafe`, zero panicking paths.

use std::cell::Cell;

use niridesk_ipc::UiLocale;
use niridesk_sys::ProcessEntry;

/// Maximum displayed character count (including trailing `'…'`) for refresh error summaries.
pub(super) const REFRESH_ERROR_MAX_CHARS: usize = 200;

/// Upper sanity cap for a single process CPU percentage (1,000 logical CPUs at 100%).
pub(super) const MAX_PROCESS_CPU_PERCENT: f32 = 100_000.0;

/// Upper sanity cap for memory counters in KiB so `kib * 1024` never wraps or saturates.
pub(super) const MAX_PROCESS_MEM_KIB: u64 = u64::MAX / 1024;

/// Re-export the canonical single-line Bidi/control sanitizer for untrusted error text in GTK
/// labels and toasts (whitespace-first collapsing including VT/FF/NEL, canonical 17-char Bidi +
/// control stripping, scalar-bounded `'…'` truncation trimming trailing spaces before `'…'`).
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Format a localized, Bidi/control-sanitized error message for failed process refreshes.
pub(super) fn format_refresh_error(loc: UiLocale, raw_err: &str) -> String {
    let cleaned = sanitize_display_text(raw_err, REFRESH_ERROR_MAX_CHARS);
    if cleaned.is_empty() {
        return match loc {
            UiLocale::ZhCn => "刷新进程列表失败：未知错误".to_string(),
            UiLocale::EnUs => "Failed refreshing process list: unknown error".to_string(),
        };
    }
    match loc {
        UiLocale::ZhCn => format!("刷新进程列表失败：{cleaned}"),
        UiLocale::EnUs => format!("Failed refreshing process list: {cleaned}"),
    }
}

/// Clamp non-finite (`NaN`, `±Inf`), negative, or absurdly large CPU percentages.
pub(super) fn clamp_cpu_percent(raw: f32) -> f32 {
    if raw.is_finite() && raw >= 0.0 {
        raw.min(MAX_PROCESS_CPU_PERCENT)
    } else {
        0.0
    }
}

/// Clamp a KiB memory counter so downstream byte conversions (`* 1024`) stay exact.
pub(super) const fn clamp_mem_kib(raw: u64) -> u64 {
    if raw > MAX_PROCESS_MEM_KIB {
        MAX_PROCESS_MEM_KIB
    } else {
        raw
    }
}

/// Clamp numeric telemetry fields on sampled process entries without mutating raw identity fields.
pub(super) fn sanitize_process_entries(mut entries: Vec<ProcessEntry>) -> Vec<ProcessEntry> {
    for entry in &mut entries {
        entry.cpu_percent = clamp_cpu_percent(entry.cpu_percent);
        entry.rss_kib = clamp_mem_kib(entry.rss_kib);
        entry.pss_kib = entry.pss_kib.map(clamp_mem_kib);
    }
    entries
}

/// Acquire a monotonic refresh generation ticket if no refresh is currently in flight.
pub(super) fn begin_refresh_ticket(in_flight: &Cell<bool>, refresh_gen: &Cell<u64>) -> Option<u64> {
    if in_flight.replace(true) {
        return None;
    }
    let next = refresh_gen.get().wrapping_add(1);
    refresh_gen.set(next);
    Some(next)
}

/// Return `true` only when a completed refresh matches the latest issued generation.
pub(super) const fn should_apply_refresh_result(req_gen: u64, current_gen: u64) -> bool {
    req_gen == current_gen
}
