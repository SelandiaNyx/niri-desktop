//! Display sanitization, numeric metric clamping, and refresh-ticket guards for
//! `task_manager::card_shell`.
//!
//! - **Owns**: Whitespace-first Unicode Bidi/control stripping for backend refresh errors,
//!   non-finite/range clamping for `ProcessEntry` CPU and memory fields, and monotonic refresh
//!   generation ticket helpers.
//! - **Does NOT own**: Process name/cmdline mutations (raw strings remain intact for search,
//!   icon matching, and group aggregation) or GTK widget manipulation.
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

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format characters
/// that can spoof visual order or inject hidden tokens inside GTK labels or toast banners.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted error text for single-line GTK label and toast display.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace BEFORE checking `char::is_control()`
///   so line breaks and tabs become word separators instead of smashing tokens together.
/// - Strips Unicode Bidi overrides/isolates/marks and remaining C0/C1 control characters.
/// - Trims leading/trailing spaces and truncates to `max_chars` Unicode scalar values ending with
///   `'…'`, trimming any trailing space immediately before `'…'`.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            prev_space = true;
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let need_space = prev_space && !cleaned.is_empty();
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            cleaned.push(' ');
            out_len += 1;
        }
        cleaned.push(c);
        out_len += 1;
        prev_space = false;
    }

    if !truncated {
        return cleaned;
    }

    while out_len >= max_chars && cleaned.pop().is_some() {
        out_len -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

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
