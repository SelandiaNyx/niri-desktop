//! Shared state handles, monotonic refresh/busy guards, display-only Bidi/control sanitization,
//! and RTT merge/preservation helpers for `packages_security::repo_upgrade::mirrorlist_card`.
//!
//! - **Owns**: `WeakMirrorlistWidgets`, `MirrorlistGuardState`, `MirrorlistState`,
//!   `sanitize_display_text`, `merge_benchmark_results`, and `preserve_rtt_across_reload`.
//! - **Does NOT own**: GTK card construction, signal wiring, or Polkit command execution.
//! - **Safety invariants**:
//!   - `WeakMirrorlistWidgets` holds `glib::WeakRef` handles only to prevent strong GTK cycles.
//!   - `sanitize_display_text` collapses `\r`/`\n`/`\t` and Unicode whitespace BEFORE
//!     `char::is_control()`, strips Unicode Bidi format controls, and trims trailing spaces before
//!     `'…'`. It is strictly for display (errors/toasts); raw mirror URLs in `ArchMirrorEntry` are
//!     NEVER modified so Polkit validation and writes remain lossless and fail-closed.
//!   - `ArchMirrorEntry::rtt_ms` is integer `Option<u64>` (no float `NaN`/`Inf` representation);
//!     `u64::MAX` is reserved as the unreachable sort sentinel in `niridesk-sys`, so RTT helpers
//!     reject `u64::MAX` and non-`Reachable` statuses when computing fastest RTT or preserving badges.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_sys::{
    ArchMirrorEntry, ArchMirrorlistDocument, MirrorProbeStatus, MirrorRegionPreset,
};

pub(super) const MAX_ERROR_DISPLAY_CHARS: usize = 200;

pub(super) type PresetWeakButtons =
    Rc<RefCell<Vec<(MirrorRegionPreset, glib::WeakRef<gtk4::Button>)>>>;

/// Weak references to `"pkg-mirrorlist"` sibling widgets so signal closures and async callbacks
/// never form strong GTK reference cycles (notably avoiding `bench_btn <-> save_btn` and
/// `preset_btn -> preset_btns -> preset_btn` leaks).
#[derive(Clone)]
pub(super) struct WeakMirrorlistWidgets {
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) reload_btn: glib::WeakRef<gtk4::Button>,
    pub(super) bench_btn: glib::WeakRef<gtk4::Button>,
    pub(super) sort_btn: glib::WeakRef<gtk4::Button>,
    pub(super) save_btn: glib::WeakRef<gtk4::Button>,
    pub(super) preset_btns: PresetWeakButtons,
}

impl WeakMirrorlistWidgets {
    pub(super) fn set_status_text(&self, text: &str, is_error: Option<bool>) {
        if let Some(st) = self.status_lbl.upgrade() {
            match is_error {
                Some(true) => st.add_css_class("error"),
                Some(false) => st.remove_css_class("error"),
                None => {}
            }
            st.set_text(text);
        }
    }

    pub(super) fn set_busy_controls(&self, busy: bool, ro: bool) {
        self.set_controls_state(busy, busy, true, ro);
    }

    pub(super) fn set_controls_state(&self, busy: bool, load_in_flight: bool, probed: bool, ro: bool) {
        let can_mutate = !busy && !ro && probed;
        if let Some(b) = self.bench_btn.upgrade() {
            b.set_sensitive(can_mutate);
        }
        if let Some(r) = self.reload_btn.upgrade() {
            r.set_sensitive(!busy && !load_in_flight);
        }
        if let Some(s) = self.sort_btn.upgrade() {
            s.set_sensitive(can_mutate);
        }
        if let Some(sv) = self.save_btn.upgrade() {
            sv.set_sensitive(can_mutate);
        }
        let preset_snap = self.preset_btns.borrow().clone();
        for (_, weak_btn) in preset_snap {
            if let Some(btn) = weak_btn.upgrade() {
                btn.set_sensitive(can_mutate);
            }
        }
    }

    pub(super) fn set_active_preset(&self, active: Option<MirrorRegionPreset>) {
        // Snapshot weak list before calling GTK APIs so RefCell is never held across callbacks.
        let preset_snap = self.preset_btns.borrow().clone();
        for (preset, weak_btn) in preset_snap {
            if let Some(btn) = weak_btn.upgrade() {
                crate::domains::set_pill_active(&btn, active == Some(preset));
            }
        }
    }
}

/// Coordinates overlapping mirrorlist reloads against user edits (presets, sorts), benchmarks,
/// and Polkit saves.
///
/// - `refresh_gen` increments monotonically on every reload, preset merge, sort, benchmark, or
///   save start so stale background reloads never overwrite newer user state.
/// - `busy` is shared directly with `mirrorlist_helpers::build_mirrorlist_render_fn` so row
///   controls reflect active benchmark/save operations without changing the helper signature.
#[derive(Clone)]
pub(super) struct MirrorlistGuardState {
    refresh_gen: Rc<Cell<u64>>,
    busy: Rc<Cell<bool>>,
    load_in_flight: Rc<Cell<bool>>,
}

impl MirrorlistGuardState {
    pub(super) fn new() -> Self {
        Self {
            refresh_gen: Rc::new(Cell::new(0)),
            busy: Rc::new(Cell::new(false)),
            load_in_flight: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn current_gen(&self) -> u64 {
        self.refresh_gen.get()
    }

    pub(super) fn busy_cell(&self) -> &Rc<Cell<bool>> {
        &self.busy
    }

    pub(super) fn is_busy(&self) -> bool {
        self.busy.get()
    }

    pub(super) fn bump_gen(&self) -> u64 {
        let next = self.refresh_gen.get().wrapping_add(1);
        self.refresh_gen.set(next);
        next
    }

    pub(super) fn try_begin_load(&self) -> Option<u64> {
        if self.busy.get() || self.load_in_flight.replace(true) {
            return None;
        }
        Some(self.bump_gen())
    }

    /// Releases `load_in_flight` and returns `(is_current, is_busy)`.
    pub(super) fn finish_load(&self, expected_gen: u64) -> (bool, bool) {
        self.load_in_flight.set(false);
        (self.refresh_gen.get() == expected_gen, self.busy.get())
    }

    pub(super) fn try_begin_busy(&self) -> Option<u64> {
        if self.busy.replace(true) {
            return None;
        }
        Some(self.bump_gen())
    }

    /// Always releases `busy` and returns `true` iff `expected_gen` is still current.
    pub(super) fn finish_busy(&self, expected_gen: u64) -> bool {
        self.busy.set(false);
        self.refresh_gen.get() == expected_gen
    }
}

/// Shared mutable card state passed to signal-wiring modules.
#[derive(Clone)]
pub(super) struct MirrorlistState {
    pub(super) doc: Rc<RefCell<ArchMirrorlistDocument>>,
    pub(super) entries: Rc<RefCell<Vec<ArchMirrorEntry>>>,
    pub(super) probed_once: Rc<Cell<bool>>,
    pub(super) guard: MirrorlistGuardState,
    pub(super) render_fn: Rc<dyn Fn()>,
}

fn is_bidi_format_char(c: char) -> bool {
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

/// Sanitize untrusted error/status text strictly for UI display.
///
/// Collapses `\r`, `\n`, `\t`, and Unicode whitespace runs into a single ASCII `' '` *before*
/// checking `char::is_control()`, strips Unicode Bidi format controls and remaining control chars,
/// trims trailing spaces before `'…'`, and strictly bounds output to `max_chars` scalar values.
///
/// **Never** pass the returned string to `save_mirrorlist_via_polkit` or mirror URL fields.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::new();
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse CR/LF/TAB and Unicode whitespace BEFORE `is_control()` so line breaks and tabs
        // become word separators instead of gluing adjacent tokens together.
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if out_len > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }

        let need = usize::from(pending_space) + 1;
        if out_len + need > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        if max_chars == 1 {
            out.clear();
            out.push('…');
        } else {
            while out_len >= max_chars && out.pop().is_some() {
                out_len -= 1;
            }
            while out.ends_with(' ') {
                out.pop();
            }
            out.push('…');
        }
    }

    out
}

/// Guard integer RTT values against the `u64::MAX` sentinel and non-reachable probe statuses.
pub(super) fn normalize_rtt_ms(status: MirrorProbeStatus, rtt_ms: Option<u64>) -> Option<u64> {
    if status != MirrorProbeStatus::Reachable {
        return None;
    }
    rtt_ms.filter(|&ms| ms < u64::MAX)
}

/// Merge measured RTT/status into `current` strictly by entry `id`, preserving user order,
/// enable flags, and raw URLs. Returns `(reachable_count, fastest_rtt_ms, total_count)`.
pub(super) fn merge_benchmark_results(
    current: &mut [ArchMirrorEntry],
    benchmarked: Vec<ArchMirrorEntry>,
) -> (usize, Option<u64>, usize) {
    let probed_map: HashMap<usize, (Option<u64>, MirrorProbeStatus, Option<String>)> = benchmarked
        .into_iter()
        .map(|e| (e.id, (normalize_rtt_ms(e.probe_status, e.rtt_ms), e.probe_status, e.probe_detail)))
        .collect();

    for e in current.iter_mut() {
        if let Some((rtt, st, det)) = probed_map.get(&e.id) {
            e.rtt_ms = *rtt;
            e.probe_status = *st;
            e.probe_detail = det.clone();
        }
    }

    let reachable = current
        .iter()
        .filter(|e| e.probe_status == MirrorProbeStatus::Reachable)
        .count();
    let fastest_ms = current
        .iter()
        .filter_map(|e| normalize_rtt_ms(e.probe_status, e.rtt_ms))
        .min();
    (reachable, fastest_ms, current.len())
}

/// Preserve measured RTT badges across a post-save reload by matching raw mirror URLs verbatim.
pub(super) fn preserve_rtt_across_reload(
    current: &[ArchMirrorEntry],
    reloaded: &mut [ArchMirrorEntry],
) {
    let rtt_map: HashMap<&str, (Option<u64>, MirrorProbeStatus)> = current
        .iter()
        .map(|e| {
            (
                e.url.as_str(),
                (normalize_rtt_ms(e.probe_status, e.rtt_ms), e.probe_status),
            )
        })
        .collect();

    for e in reloaded.iter_mut() {
        if let Some(&(rtt, st)) = rtt_map.get(e.url.as_str()) {
            e.rtt_ms = rtt;
            e.probe_status = st;
        }
    }
}
