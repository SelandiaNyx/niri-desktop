//! Display sanitization and dynamic CPU topology bounds helpers for the CPU affinity popover.
//!
//! - **Owns**: Bidi/control character stripping for untrusted `.desktop` titles, `/proc/cpuinfo`
//!   model strings, and live Waydroid cgroup cpuset text; sorting/deduping and online-core
//!   filtering for dynamic topologies (zero hardcoded core counts); overflow-safe grid indices.
//! - **Does NOT own**: GTK widget creation (`core_groups.rs`, `popover.rs`) or badge copy
//!   (`formatters.rs`).
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths, bounded outputs.

use std::collections::HashSet;

/// Maximum displayed character count (including trailing `'…'`) for app titles in the header.
pub(super) const CPU_APP_TITLE_MAX_CHARS: usize = 120;
/// Maximum displayed character count (including trailing `'…'`) for CPU model strings.
pub(super) const CPU_MODEL_MAX_CHARS: usize = 120;
/// Maximum displayed character count (including trailing `'…'`) for live cgroup cpuset text.
pub(super) const CPU_SET_DISPLAY_MAX_CHARS: usize = 64;

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format characters
/// that can spoof visual order or inject hidden tokens inside GTK labels, tooltips, or toasts.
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

/// Sanitize untrusted display text before placing it into GTK labels, tooltips, or toasts.
///
/// Order invariant: bare `\r`, `\n`, `\t`, and non-control whitespace are collapsed to a single
/// ASCII space **before** `char::is_control()` runs, so adjacent tokens never glue together.
/// All Unicode Bidi format controls and remaining C0/C1 control characters are stripped, leading
/// and trailing spaces are removed, and overlong strings are truncated to `max_chars` Unicode
/// scalar values ending with `'…'` (with any trailing space before `'…'` trimmed).
pub(super) fn sanitize_cpu_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is suppressed without a separate trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }

    while cleaned.ends_with(' ') {
        cleaned.pop();
    }

    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }

    let keep = max_chars.saturating_sub(1);
    let mut truncated: String = cleaned.chars().take(keep).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

/// Return a sorted, deduplicated copy of a CPU ID slice for order-independent matching.
pub(super) fn sorted_unique_ids(ids: &[u32]) -> Vec<u32> {
    let mut out = ids.to_vec();
    out.sort_unstable();
    out.dedup();
    out
}

/// Resolve initial selected CPU IDs from saved user preferences against the current host's
/// online CPU set.
///
/// Stale/offline IDs (e.g., after CPU hot-unplug or moving preferences across machines with
/// different core counts) are dropped so the selection badge can never exceed online cores.
/// If no saved IDs remain online (or no preference is saved), falls back to `all_online_ids`.
pub(super) fn initial_online_selection(
    saved_pref: Option<&[u32]>,
    online_set: &HashSet<u32>,
    all_online_ids: &[u32],
) -> HashSet<u32> {
    if let Some(ids) = saved_pref.filter(|v| !v.is_empty()) {
        let filtered: HashSet<u32> = if online_set.is_empty() {
            ids.iter().copied().collect()
        } else {
            ids.iter()
                .copied()
                .filter(|id| online_set.contains(id))
                .collect()
        };
        if !filtered.is_empty() {
            return filtered;
        }
    }
    all_online_ids.iter().copied().collect()
}

/// Filter a preset/target CPU ID slice to currently online cores (keeping an empty slice empty
/// so explicit "Clear" stays cleared).
pub(super) fn filter_online_selection(ids: &[u32], online_set: &HashSet<u32>) -> HashSet<u32> {
    if online_set.is_empty() {
        ids.iter().copied().collect()
    } else {
        ids.iter()
            .copied()
            .filter(|id| online_set.contains(id))
            .collect()
    }
}

/// Compute overflow-safe `(col, row)` GTK grid coordinates for a linear CPU index.
///
/// Returns `None` if `cols == 0` or if either coordinate cannot fit in `i32`.
pub(super) fn grid_position(idx: usize, cols: usize) -> Option<(i32, i32)> {
    let col = i32::try_from(idx.checked_rem(cols)?).ok()?;
    let row = i32::try_from(idx.checked_div(cols)?).ok()?;
    Some((col, row))
}
