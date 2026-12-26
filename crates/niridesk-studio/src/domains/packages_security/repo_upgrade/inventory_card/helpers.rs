//! Weak widget handles, monotonic refresh guard state, and display-only sanitization helpers
//! for `packages_security::repo_upgrade::inventory_card`.
//!
//! - **Owns**: `WeakInventoryWidgets`, `RefreshGuardState`, `sanitize_display_text`,
//!   `sanitize_aur_helper_display`, `format_orphan_preview`, and `format_pending_updates_text`.
//! - **Does NOT own**: GTK card construction, async command spawning, or package name validation
//!   (raw package identifiers must always be passed unsanitized to `niridesk-sys` command builders).
//! - **Safety invariant**: sanitization collapses `\r`, `\n`, `\t`, and Unicode whitespace BEFORE
//!   checking `char::is_control()` so line breaks never glue adjacent tokens together, strips Unicode
//!   Bidi format controls, and trims trailing spaces before appending `'…'`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::glib;

pub(super) const MAX_ORPHAN_PREVIEW_ITEMS: usize = 12;
pub(super) const MAX_ORPHAN_NAME_DISPLAY_CHARS: usize = 128;
pub(super) const MAX_PENDING_UPDATE_ITEMS: usize = 60;
pub(super) const MAX_PENDING_UPDATE_LINE_CHARS: usize = 200;
pub(super) const MAX_AUR_HELPER_DISPLAY_CHARS: usize = 64;
pub(super) const MAX_TOOL_PKG_DISPLAY_CHARS: usize = 128;

/// Weak references to `"pkg-inventory"` sibling widgets so signal closures, async callbacks,
/// and cross-card refresh hooks never form strong GTK reference cycles.
#[derive(Clone)]
pub(super) struct WeakInventoryWidgets {
    pub(super) sum_grid: glib::WeakRef<gtk4::Grid>,
    pub(super) upd_expander: glib::WeakRef<gtk4::Expander>,
    pub(super) tools_box: glib::WeakRef<gtk4::Box>,
    pub(super) cmd_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) clean_orphans_btn: glib::WeakRef<gtk4::Button>,
    pub(super) aur_badge: glib::WeakRef<gtk4::Label>,
    pub(super) check_upd_btn: glib::WeakRef<gtk4::Button>,
}

/// Coordinates overlapping `checkupdates` probes against newer cross-card inventory refreshes.
///
/// - `refresh_gen` monotonically increments on every check launch and external inventory refresh.
/// - `check_busy` guarantees at most one `checkupdates` probe runs at a time even if triggered
///   programmatically before GTK updates button sensitivity.
#[derive(Clone)]
pub(super) struct RefreshGuardState {
    refresh_gen: Rc<Cell<u64>>,
    check_busy: Rc<Cell<bool>>,
}

impl RefreshGuardState {
    pub(super) fn new() -> Self {
        Self {
            refresh_gen: Rc::new(Cell::new(0)),
            check_busy: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn bump_gen(&self) -> u64 {
        let next = self.refresh_gen.get().wrapping_add(1);
        self.refresh_gen.set(next);
        next
    }

    pub(super) fn try_begin_check(&self) -> Option<u64> {
        if self.check_busy.replace(true) {
            return None;
        }
        Some(self.bump_gen())
    }

    /// Always releases `check_busy` and returns `true` iff a check was active and
    /// `expected_gen` is still current.
    pub(super) fn finish_check(&self, expected_gen: u64) -> bool {
        let was_busy = self.check_busy.replace(false);
        was_busy && self.refresh_gen.get() == expected_gen
    }
}

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

pub(super) fn sanitize_aur_helper_display(raw: Option<&str>) -> Option<String> {
    raw.and_then(|s| {
        crate::domains::sanitize::sanitize_single_line_optional(s, MAX_AUR_HELPER_DISPLAY_CHARS)
    })
}

pub(super) fn format_orphan_preview(
    orphans: &[String],
    max_items: usize,
    item_max_chars: usize,
) -> String {
    if orphans.is_empty() {
        return String::new();
    }
    if max_items == 0 || item_max_chars == 0 {
        return format!("(+{})", orphans.len());
    }
    let preview_items: Vec<String> = orphans
        .iter()
        .take(max_items)
        .map(|item| sanitize_display_text(item, item_max_chars))
        .filter(|item| !item.is_empty())
        .collect();
    let mut preview = preview_items.join(", ");
    if orphans.len() > max_items {
        let extra = orphans.len() - max_items;
        if preview.is_empty() {
            preview.push_str(&format!("(+{extra})"));
        } else {
            preview.push_str(&format!(" … (+{extra})"));
        }
    }
    preview
}

pub(super) fn format_pending_updates_text(
    updates: &[String],
    max_items: usize,
    item_max_chars: usize,
) -> String {
    if updates.is_empty() {
        return String::new();
    }
    if max_items == 0 || item_max_chars == 0 {
        return format!("... (+{})", updates.len());
    }
    let shown: Vec<String> = updates
        .iter()
        .take(max_items)
        .map(|line| sanitize_display_text(line, item_max_chars))
        .filter(|line| !line.is_empty())
        .collect();
    let mut text = shown.join("\n");
    if updates.len() > max_items {
        let extra = updates.len() - max_items;
        if text.is_empty() {
            text.push_str(&format!("... (+{extra})"));
        } else {
            text.push_str(&format!("\n... (+{extra})"));
        }
    }
    text
}
