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

    /// Always releases `check_busy` and returns `true` iff `expected_gen` is still current.
    pub(super) fn finish_check(&self, expected_gen: u64) -> bool {
        self.check_busy.set(false);
        self.refresh_gen.get() == expected_gen
    }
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

/// Sanitize untrusted command/package text strictly for UI display.
///
/// Collapses `\r`/`\n`/`\t` and whitespace runs into a single `' '` BEFORE filtering
/// `is_control()`, strips Unicode Bidi format controls, and trims any trailing space before
/// appending `'…'` when visible text exceeds `max_chars`.
///
/// **Never** pass the returned string to `pacman`, `paru`/`yay`, or Polkit helpers.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    let mut truncated = false;

    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Collapse CR/LF/TAB and Unicode whitespace BEFORE `is_control()` so line breaks and tabs
        // become a single separator instead of concatenating adjacent tokens.
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if !prev_ws {
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        if prev_ws && !out.is_empty() {
            if count + 1 >= max_chars {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    if truncated {
        // Reserve one character slot for the trailing ellipsis so output never exceeds `max_chars`.
        while count >= max_chars && out.pop().is_some() {
            count -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    } else if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn sanitize_aur_helper_display(raw: Option<&str>) -> Option<String> {
    raw.map(|s| sanitize_display_text(s, MAX_AUR_HELPER_DISPLAY_CHARS))
        .filter(|s| !s.is_empty())
}

pub(super) fn format_orphan_preview(
    orphans: &[String],
    max_items: usize,
    item_max_chars: usize,
) -> String {
    let preview_items: Vec<String> = orphans
        .iter()
        .take(max_items)
        .map(|item| sanitize_display_text(item, item_max_chars))
        .collect();
    let mut preview = preview_items.join(", ");
    if orphans.len() > max_items {
        preview.push_str(&format!(" … (+{})", orphans.len() - max_items));
    }
    preview
}

pub(super) fn format_pending_updates_text(
    updates: &[String],
    max_items: usize,
    item_max_chars: usize,
) -> String {
    let shown: Vec<String> = updates
        .iter()
        .take(max_items)
        .map(|line| sanitize_display_text(line, item_max_chars))
        .collect();
    let mut text = shown.join("\n");
    if updates.len() > max_items {
        let extra = updates.len() - max_items;
        text.push_str(&format!("\n... (+{extra})"));
    }
    text
}
