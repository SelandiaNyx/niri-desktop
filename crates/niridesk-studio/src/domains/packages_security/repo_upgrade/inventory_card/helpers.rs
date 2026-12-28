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
    pub(super) check_tool: glib::WeakRef<gtk4::Button>,
    pub(super) fakeroot: glib::WeakRef<gtk4::Button>,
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

pub(super) fn update_metric(
    status: niridesk_sys::RepositoryUpdateStatus,
    count: usize,
    loc: niridesk_ipc::UiLocale,
) -> String {
    use niridesk_design::tr;
    use niridesk_sys::RepositoryUpdateStatus as Status;
    match status {
        Status::Checked => count.to_string(),
        Status::Unchecked => tr(loc, "未检查", "Unchecked").into(),
        Status::ToolMissing | Status::FakerootMissing => tr(loc, "缺少工具", "Unavailable").into(),
        Status::Failed => tr(loc, "检查失败", "Check failed").into(),
    }
}

pub(super) fn update_feedback(
    status: niridesk_sys::RepositoryUpdateStatus,
    count: usize,
    loc: niridesk_ipc::UiLocale,
) -> String {
    use niridesk_design::tr;
    use niridesk_ipc::UiLocale;
    use niridesk_sys::RepositoryUpdateStatus as Status;
    match status {
        Status::Checked if count == 0 => tr(
            loc,
            "仓库中没有待更新的软件包。",
            "No pending repository updates.",
        )
        .into(),
        Status::Checked => match loc {
            UiLocale::ZhCn => format!("有 {count} 个软件包可更新。"),
            UiLocale::EnUs => format!("Pending package updates — {count}"),
        },
        Status::Unchecked => tr(
            loc,
            "检查更新会联网读取仓库信息，不会修改系统软件包。",
            "Checking updates contacts repositories without changing system packages.",
        )
        .into(),
        Status::ToolMissing => tr(
            loc,
            "缺少更新检查工具，可安装 pacman-contrib 后重试。",
            "Install pacman-contrib to check for updates.",
        )
        .into(),
        Status::FakerootMissing => tr(
            loc,
            "缺少检查所需的 fakeroot，可安装后重试。",
            "Install fakeroot to check for updates.",
        )
        .into(),
        Status::Failed => tr(
            loc,
            "未能确认可用更新，请检查网络与软件源后重试。",
            "Could not verify updates. Check your connection and repositories, then retry.",
        )
        .into(),
    }
}
