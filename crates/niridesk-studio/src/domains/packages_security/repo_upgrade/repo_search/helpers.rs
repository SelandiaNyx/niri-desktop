//! Weak widget handles, monotonic search generation guard, query validation, and
//! display-only sanitization helpers for `packages_security::repo_upgrade::repo_search`.
//!
//! - **Owns**: `WeakRepoSearchWidgets`, `SearchGenState`, `SearchQueryError`,
//!   `validate_repo_search_query`, `sanitize_display_text`, `sanitize_aur_helper_display`,
//!   `sanitize_snapshot_id_display`, `sanitize_upgrade_log_tail`, `format_upgrade_result_banner`,
//!   `format_repo_search_summary`, and `format_repo_search_error`.
//! - **Does NOT own**: GTK widget construction, async command spawning, or package name
//!   sanitization (raw package names must stay untouched for `pacman`, `paru`/`yay`, and Polkit).
//! - **Safety invariant**: `sanitize_display_text` delegates to `sanitize_single_line` so
//!   `\r`/`\n`/`\t`/VT/FF/NEL and Unicode whitespace collapse to a single `' '` BEFORE
//!   `char::is_control()`, strips the 17 Unicode Bidi/invisible format scalars, and trims
//!   trailing spaces before appending `'…'`.

use std::cell::Cell;
use std::fmt::Display;
use std::rc::Rc;

use gtk4::glib;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PackageOpOutcome;

use crate::domains::sanitize::{is_bidi_or_invisible_format, sanitize_single_line};

pub(super) const MAX_REPO_SEARCH_RESULTS: usize = 40;
/// Matches `niridesk_sys::validate_arch_search_query` 128-byte limit.
pub(super) const MAX_REPO_SEARCH_QUERY_BYTES: usize = 128;
/// Matches `niridesk_sys::validate_arch_search_query` 16-term limit.
pub(super) const MAX_SEARCH_TERMS: usize = 16;
pub(super) const MAX_AUR_HELPER_DISPLAY_CHARS: usize = 64;
pub(super) const MAX_SNAP_ID_DISPLAY_CHARS: usize = 64;
pub(super) const MAX_ERROR_DISPLAY_CHARS: usize = 256;
pub(super) const MAX_LOG_LINE_DISPLAY_CHARS: usize = 512;
pub(super) const MAX_LOG_TAIL_LINES: usize = 200;

/// Weak references to `"pkg-repo-search"` sibling widgets so `trigger_search`,
/// `render_results`, signal closures, and async callbacks never form strong GTK cycles.
#[derive(Clone)]
pub(super) struct WeakRepoSearchWidgets {
    pub(super) entry: glib::WeakRef<gtk4::SearchEntry>,
    pub(super) aur_toggle: glib::WeakRef<gtk4::CheckButton>,
    pub(super) search_btn: glib::WeakRef<gtk4::Button>,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) results_list_box: glib::WeakRef<gtk4::Box>,
    pub(super) aur_badge: glib::WeakRef<gtk4::Label>,
}

/// Monotonic generation counter ensuring stale live-search responses never overwrite
/// newer queries, error states, or a destroyed card.
#[derive(Clone)]
pub(super) struct SearchGenState {
    current: Rc<Cell<u64>>,
}

impl SearchGenState {
    pub(super) fn new() -> Self {
        Self {
            current: Rc::new(Cell::new(0)),
        }
    }

    /// Advances the generation counter (wrapping on `u64::MAX`) and returns the new token.
    pub(super) fn bump(&self) -> u64 {
        let next = self.current.get().wrapping_add(1);
        self.current.set(next);
        next
    }

    /// Returns `true` iff `expected` is still the latest issued generation.
    pub(super) fn is_current(&self, expected: u64) -> bool {
        self.current.get() == expected
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchQueryError {
    Empty,
    TooLong,
    TooManyTerms,
    ControlChar,
    LeadingDash,
}

/// Validates and trims a raw package search query before spawning `search_arch_packages`.
///
/// Mirrors `niridesk_sys::validate_arch_search_query` bounds so invalid input fails
/// fast with localized UI copy without mutating valid query characters.
pub(super) fn validate_repo_search_query(raw: &str) -> Result<String, SearchQueryError> {
    // Reject all C0/DEL/C1 controls (including leading/trailing `\t`, `\r`, `\n`, VT, FF, NEL)
    // and canonical 17 Bidi/invisible format scalars BEFORE `trim()`.
    if raw
        .chars()
        .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch))
    {
        return Err(SearchQueryError::ControlChar);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SearchQueryError::Empty);
    }
    if trimmed.len() > MAX_REPO_SEARCH_QUERY_BYTES {
        return Err(SearchQueryError::TooLong);
    }
    if trimmed.starts_with('-') {
        return Err(SearchQueryError::LeadingDash);
    }
    if trimmed.split_whitespace().count() > MAX_SEARCH_TERMS {
        return Err(SearchQueryError::TooManyTerms);
    }
    if trimmed.split_whitespace().any(|t| t.starts_with('-')) {
        return Err(SearchQueryError::LeadingDash);
    }
    Ok(trimmed.to_string())
}

pub(super) fn format_search_query_error(err: SearchQueryError, loc: UiLocale) -> &'static str {
    match err {
        SearchQueryError::Empty => tr(
            loc,
            "请先输入软件包名称或关键词再搜索。",
            "Enter a package name or keyword before searching.",
        ),
        SearchQueryError::TooLong => tr(
            loc,
            "搜索关键词过长，请控制在 128 字节以内。",
            "Search query is too long; keep it within 128 bytes.",
        ),
        SearchQueryError::TooManyTerms => tr(
            loc,
            "搜索词数量过多，请控制在 16 个词以内。",
            "Too many search terms; keep it within 16 terms.",
        ),
        SearchQueryError::ControlChar => tr(
            loc,
            "搜索关键词包含非法控制字符，请移除后重试。",
            "Search query contains forbidden control characters.",
        ),
        SearchQueryError::LeadingDash => tr(
            loc,
            "搜索关键词不能以连字符 '-' 开头。",
            "Search terms must not start with '-'.",
        ),
    }
}

/// Sanitize untrusted text strictly for single-line UI display.
///
/// Delegates to [`sanitize_single_line`] so `\r`, `\n`, `\t`, VT, FF, NEL, and non-control
/// Unicode whitespace collapse into a single `' '` **before** filtering `char::is_control()`;
/// strips the 17 Unicode Bidi/invisible format controls; and trims trailing space before `'…'`
/// when visible output exceeds `max_chars`.
///
/// **Never** pass the returned string to `pacman`, `paru`/`yay`, or Polkit helpers.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    sanitize_single_line(raw, max_chars)
}

pub(super) fn sanitize_aur_helper_display(raw: Option<&str>) -> Option<String> {
    raw.map(|s| sanitize_display_text(s, MAX_AUR_HELPER_DISPLAY_CHARS))
        .filter(|s| !s.is_empty())
}

pub(super) fn sanitize_snapshot_id_display(raw: Option<&str>) -> Option<String> {
    raw.map(|s| sanitize_display_text(s, MAX_SNAP_ID_DISPLAY_CHARS))
        .filter(|s| !s.is_empty())
}

/// Sanitizes multi-line upgrade output strictly for display while keeping line breaks.
///
/// Each line passes through `sanitize_display_text` so `\r`, `\t`, Unicode whitespace,
/// Bidi format overrides, and ANSI/C0 controls are neutralized per line; blank-only tails
/// collapse to an empty string so no empty expander is shown.
pub(super) fn sanitize_upgrade_log_tail(raw: &str) -> String {
    use std::collections::VecDeque;

    // Scan from the end so arbitrarily huge logs keep only the last `MAX_LOG_TAIL_LINES`
    // non-blank lines (plus any earlier blank lines between them) without allocating all lines.
    let mut kept_rev: VecDeque<String> = VecDeque::with_capacity(MAX_LOG_TAIL_LINES);
    let mut saw_non_empty = false;
    let mut has_more_non_empty = false;

    for raw_line in raw.rsplit('\n') {
        let clean = sanitize_display_text(raw_line, MAX_LOG_LINE_DISPLAY_CHARS);
        if !saw_non_empty {
            if clean.is_empty() {
                continue;
            }
            saw_non_empty = true;
        }
        if kept_rev.len() >= MAX_LOG_TAIL_LINES {
            if !clean.is_empty() {
                has_more_non_empty = true;
                break;
            }
            continue;
        }
        kept_rev.push_front(clean);
    }

    while kept_rev.front().is_some_and(String::is_empty) {
        kept_rev.pop_front();
    }
    if kept_rev.is_empty() {
        return String::new();
    }

    let mut out = kept_rev.into_iter().collect::<Vec<_>>().join("\n");
    if has_more_non_empty {
        out.insert_str(0, "…\n");
    }
    out
}

pub(in crate::domains::packages_security) fn format_upgrade_result_banner(
    outcome: &PackageOpOutcome,
    loc: UiLocale,
) -> String {
    let safe_snap = sanitize_snapshot_id_display(outcome.snapshot_created.as_deref());
    match (outcome.success, safe_snap.as_deref(), loc) {
        (true, Some(snap_id), UiLocale::ZhCn) => {
            format!("已创建 Snapper 快照 #{snap_id} 并完成全系统更新。")
        }
        (true, None, UiLocale::ZhCn) => "已完成全系统更新。".to_string(),
        (false, Some(snap_id), UiLocale::ZhCn) => {
            format!("已创建 Snapper 快照 #{snap_id}，但系统更新未完全成功，请展开下方日志排查。")
        }
        (false, None, UiLocale::ZhCn) => {
            "全系统更新未成功，请展开下方输出日志排查原因。".to_string()
        }
        (true, Some(snap_id), UiLocale::EnUs) => {
            format!("Created Snapper root snapshot #{snap_id} and completed full system upgrade.")
        }
        (true, None, UiLocale::EnUs) => "Completed full system upgrade.".to_string(),
        (false, Some(snap_id), UiLocale::EnUs) => format!(
            "Created Snapper root snapshot #{snap_id}, but system upgrade reported errors; inspect log below."
        ),
        (false, None, UiLocale::EnUs) => {
            "System upgrade did not complete cleanly; inspect log output below.".to_string()
        }
    }
}

pub(in crate::domains::packages_security) fn format_repo_search_summary(
    count: usize,
    include_aur: bool,
    loc: UiLocale,
) -> String {
    match (include_aur, loc) {
        (true, UiLocale::ZhCn) => format!("检索到 {count} 个官方仓库与 AUR 匹配项"),
        (false, UiLocale::ZhCn) => format!("检索到 {count} 个官方仓库匹配项"),
        (true, UiLocale::EnUs) => format!("Found {count} official & AUR package matches"),
        (false, UiLocale::EnUs) => format!("Found {count} official repository matches"),
    }
}

pub(super) fn format_repo_search_error(err: &dyn Display, loc: UiLocale) -> String {
    let safe_err = sanitize_display_text(&err.to_string(), MAX_ERROR_DISPLAY_CHARS);
    match loc {
        UiLocale::ZhCn => format!("搜索软件源失败：{safe_err}"),
        UiLocale::EnUs => format!("Repository search failed: {safe_err}"),
    }
}
