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

/// Re-export the canonical single-line Bidi/control sanitizer for untrusted display text in GTK
/// labels, tooltips, and toasts (whitespace-first collapsing including VT/FF/NEL, canonical
/// 17-char Bidi + control stripping, scalar-bounded `'…'` truncation trimming preceding spaces).
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_cpu_display_text;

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
/// When `online_set` is empty (degraded sysfs enumeration), returns an empty set so the badge
/// stays `0 / 0` and unverified IDs cannot be applied against an empty topology.
/// If no saved IDs remain online (or no preference is saved) on a non-empty host, falls back to
/// `all_online_ids`.
pub(super) fn initial_online_selection(
    saved_pref: Option<&[u32]>,
    online_set: &HashSet<u32>,
    all_online_ids: &[u32],
) -> HashSet<u32> {
    if online_set.is_empty() {
        return HashSet::new();
    }
    if let Some(ids) = saved_pref.filter(|v| !v.is_empty()) {
        let filtered = filter_online_selection(ids, online_set);
        if !filtered.is_empty() {
            return filtered;
        }
    }
    all_online_ids.iter().copied().collect()
}

/// Filter a preset/target CPU ID slice to currently online cores (keeping an empty slice empty
/// so explicit "Clear" stays cleared).
///
/// When `online_set` is empty (degraded sysfs enumeration), returns an empty set so callers
/// never display or apply unverified CPU IDs exceeding online core count (`selected <= online`).
pub(super) fn filter_online_selection(ids: &[u32], online_set: &HashSet<u32>) -> HashSet<u32> {
    if online_set.is_empty() {
        return HashSet::new();
    }
    ids.iter()
        .copied()
        .filter(|id| online_set.contains(id))
        .collect()
}

/// Compute overflow-safe `(col, row)` GTK grid coordinates for a linear CPU index.
///
/// Returns `None` if `cols == 0` or if either coordinate cannot fit in `i32`.
pub(super) fn grid_position(idx: usize, cols: usize) -> Option<(i32, i32)> {
    let col = i32::try_from(idx.checked_rem(cols)?).ok()?;
    let row = i32::try_from(idx.checked_div(cols)?).ok()?;
    Some((col, row))
}
