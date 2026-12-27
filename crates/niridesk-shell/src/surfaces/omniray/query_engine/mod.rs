//! Omni-Ray query evaluation, unified bilingual scoring, and bounded LRU/icon caches.
//!
//! ## What This Module Owns
//! - [`OmniItem`]: unified result model covering `.desktop` apps, clipboard summaries, Niri
//!   windows, math/unit/color evaluations, Studio deep-jump settings, and Instant OS Actions.
//! - [`build_omni_items_with_all`]: executes prefix routing (`>`, `:`, `;`, `.`, `!`) and unified
//!   fuzzy ranking across apps, OS actions, Studio settings, and instant expressions.
//! - [`format_relative_time`] (overflow-safe `saturating_sub`) and [`resolve_window_icon`] (with
//!   reverse-DNS tail fallback for Wayland `app_id`s like `org.mozilla.firefox`).
//!
//! ## Submodules
//! - [`caches`]: `TextureLruCache` and `BoundedIconCache`.
//! - [`scoring`]: CJK/ASCII char-count-fair fuzzy scoring and `>` command palette ranking.

mod caches;
mod scoring;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_v7;
#[cfg(test)]
mod tests_v8;
#[cfg(test)]
mod tests_v9;
#[cfg(test)]
mod tests_v10;
#[cfg(test)]
mod tests_v11;
#[cfg(test)]
mod tests_v12;
#[cfg(test)]
mod tests_v13;
#[cfg(test)]
mod tests_v14;
#[cfg(test)]
mod tests_v15;
#[cfg(test)]
mod tests_v16;
#[cfg(test)]
mod tests_v17;
#[cfg(test)]
mod tests_v18;
#[cfg(test)]
mod tests_v19;
#[cfg(test)]
mod tests_v20;
#[cfg(test)]
mod tests_v21;
#[cfg(test)]
mod tests_v22;
#[cfg(test)]
mod tests_v23;
#[cfg(test)]
mod tests_v24;
#[cfg(test)]
mod tests_v25;
#[cfg(test)]
mod tests_v26;
#[cfg(test)]
mod tests_v27;
#[cfg(test)]
mod tests_v28;
#[cfg(test)]
mod tests_v29;
#[cfg(test)]
mod tests_v30;
#[cfg(test)]
mod tests_v31;
#[cfg(test)]
mod tests_v32;
#[cfg(test)]
mod tests_v33;
#[cfg(test)]
mod tests_v34;
#[cfg(test)]
mod tests_v35;
#[cfg(test)]
mod tests_v36;
#[cfg(test)]
mod tests_v37;
#[cfg(test)]
mod tests_v38;
#[cfg(test)]
mod tests_v39;
#[cfg(test)]
mod tests_v40;
#[cfg(test)]
mod tests_v41;
#[cfg(test)]
mod tests_v42;
#[cfg(test)]
mod tests_v43;

use std::cmp::Ordering;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::apps_and_store::{
    EmojiEntry, SnippetCommand, SnippetEntry, parse_snippet_command, search_emojis,
    search_snippets,
};
use niridesk_sys::db::ClipboardCategory;
use niridesk_sys::{
    ClipboardSummary, DesktopAppEntry, MAX_CLIPBOARD_ENTRIES, NiriWindow, OmniEvalResult,
    eval_omni_expression, rank_desktop_apps,
};

use super::commands_catalog::{OS_ACTIONS, OsActionEntry, STUDIO_SETTINGS, StudioSettingEntry};
use super::power_modes::{
    FileSearchResult, UserProcessEntry, filter_cached_user_processes, score_window_fuzzy,
};
use crate::state::{OmniMode, ShellModel, now_epoch_ms};

#[cfg(test)]
pub(crate) use caches::TEXTURE_CACHE_CAP;
pub(crate) use caches::{APP_ICON_CACHE_CAP, BoundedIconCache, TextureLruCache};
#[cfg(test)]
pub(crate) use scoring::query_command_palette_only;
pub(crate) use scoring::query_command_palette_with_model;

use scoring::{NORMAL_SEARCH_COMMAND_THRESHOLD, score_os_action, score_studio_setting};

pub(crate) const MAX_DISPLAY_RESULTS: usize = 48;
pub(crate) const MAX_COMMAND_PALETTE_RESULTS: usize = 192;

/// Total descending comparator for Omni-Ray ranking scores.
///
/// Maps non-finite values (`NaN`, `+inf`, `-inf`) to `f64::NEG_INFINITY` before calling
/// [`f64::total_cmp`] so sorting preserves strict weak/total ordering (preventing driftsort
/// panics on `NaN`) and corrupted scores always sink below every finite value.
#[inline]
pub(super) fn cmp_score_desc(a: f64, b: f64) -> Ordering {
    let sa = if a.is_finite() { a } else { f64::NEG_INFINITY };
    let sb = if b.is_finite() { b } else { f64::NEG_INFINITY };
    sb.total_cmp(&sa)
}

/// Active Omni-Ray prefix power mode when the user starts a query with `>`, `:`, `;`, `.`, or `!`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PowerPrefix {
    None,
    Command,
    Emoji,
    Snippet,
    File,
    Process,
}

impl PowerPrefix {
    pub(crate) const fn icon_name(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Command => Some("preferences-system-symbolic"),
            Self::Emoji => Some("face-smile-symbolic"),
            Self::Snippet => Some("document-edit-symbolic"),
            Self::File => Some("folder-saved-search-symbolic"),
            Self::Process => Some("utilities-system-monitor-symbolic"),
        }
    }
}

pub(crate) fn detect_power_prefix(active_mode: OmniMode, query_trimmed: &str) -> PowerPrefix {
    if active_mode == OmniMode::Clipboard {
        return PowerPrefix::None;
    }
    match query_trimmed.as_bytes().first() {
        Some(b'>') => PowerPrefix::Command,
        Some(b':') => PowerPrefix::Emoji,
        Some(b';') => PowerPrefix::Snippet,
        Some(b'.') => PowerPrefix::File,
        Some(b'!') => PowerPrefix::Process,
        _ => PowerPrefix::None,
    }
}

#[derive(Debug, Clone)]
pub(crate) enum OmniItem {
    App(Box<DesktopAppEntry>),
    Clipboard(ClipboardSummary),
    Window(NiriWindow),
    Calc(OmniEvalResult),
    OsAction(&'static OsActionEntry, Option<&'static str>),
    StudioSetting(&'static StudioSettingEntry),
    Emoji(&'static EmojiEntry),
    Snippet(SnippetEntry),
    SnippetCmd(SnippetCommand),
    File(FileSearchResult),
    Process(UserProcessEntry),
}

pub(crate) fn effective_omni_mode(base_mode: OmniMode, query_trimmed: &str) -> OmniMode {
    if query_trimmed.starts_with('=') {
        OmniMode::Calc
    } else {
        base_mode
    }
}

#[cfg(test)]
pub(crate) fn build_omni_items(
    model: &ShellModel,
    active_mode: OmniMode,
    q_str: &str,
) -> Vec<OmniItem> {
    build_omni_items_with_extras(model, active_mode, q_str, &[], &[])
}

/// Extended builder supporting lazy snippets (`;`) and non-blocking file search results (`.`).
#[cfg(test)]
pub(crate) fn build_omni_items_with_extras(
    model: &ShellModel,
    active_mode: OmniMode,
    q_str: &str,
    snippets: &[SnippetEntry],
    file_results: &[FileSearchResult],
) -> Vec<OmniItem> {
    build_omni_items_with_all(
        model,
        active_mode,
        q_str,
        snippets,
        file_results,
        &[],
        ClipboardCategory::All,
        None,
    )
}

/// Filter pre-fetched clipboard summaries in memory by category and case-insensitive substring
/// query while strictly keeping pinned entries floated to the top (`pinned DESC, updated_at_ms DESC, id DESC`).
pub(crate) fn filter_clipboard_summaries(
    summaries: &[ClipboardSummary],
    query: &str,
    category: ClipboardCategory,
    limit: usize,
) -> Vec<ClipboardSummary> {
    if limit == 0 {
        return Vec::new();
    }
    let needle = query.trim().to_lowercase();
    let has_needle = !needle.is_empty();

    let mut matched: Vec<ClipboardSummary> = summaries
        .iter()
        .filter(|row| category.matches_summary(row))
        .filter(|row| {
            if !has_needle {
                return true;
            }
            row.text_preview
                .as_deref()
                .is_some_and(|p| p.to_lowercase().contains(&needle))
                || row.mime_type.to_lowercase().contains(&needle)
        })
        .cloned()
        .collect();

    matched.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
            .then_with(|| b.id.cmp(&a.id))
    });
    matched.truncate(limit);
    matched
}

/// Extended builder supporting lazy snippets (`;`), async file results (`.`), cached
/// process snapshots (`!`), and zero-DB-query in-memory Clipboard 2.0 category filtering.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_omni_items_with_all(
    model: &ShellModel,
    active_mode: OmniMode,
    q_str: &str,
    snippets: &[SnippetEntry],
    file_results: &[FileSearchResult],
    proc_results: &[UserProcessEntry],
    clip_category: ClipboardCategory,
    cached_clip_summaries: Option<&[ClipboardSummary]>,
) -> Vec<OmniItem> {
    let locale = model.locale();
    match detect_power_prefix(active_mode, q_str) {
        PowerPrefix::Command => {
            let cmd_q = q_str.trim_start_matches('>').trim();
            return query_command_palette_with_model(cmd_q, Some(model), locale);
        }
        PowerPrefix::Emoji => {
            let emoji_q = q_str.trim_start_matches(':').trim();
            return search_emojis(emoji_q, MAX_DISPLAY_RESULTS)
                .into_iter()
                .map(OmniItem::Emoji)
                .collect();
        }
        PowerPrefix::Snippet => {
            let after = q_str.trim_start_matches(';');
            let mut out = Vec::with_capacity(MAX_DISPLAY_RESULTS);
            if let Some(cmd) = parse_snippet_command(after) {
                out.push(OmniItem::SnippetCmd(cmd));
            }
            let filter_q = if after.trim().starts_with('+') || after.trim().starts_with('-') {
                ""
            } else {
                after.trim()
            };
            for s in
                search_snippets(snippets, filter_q, MAX_DISPLAY_RESULTS.saturating_sub(out.len()))
            {
                out.push(OmniItem::Snippet(s.clone()));
            }
            return out;
        }
        PowerPrefix::File => {
            return file_results
                .iter()
                .take(MAX_DISPLAY_RESULTS)
                .cloned()
                .map(OmniItem::File)
                .collect();
        }
        PowerPrefix::Process => {
            let proc_q = q_str.trim_start_matches('!').trim();
            return filter_cached_user_processes(proc_results, proc_q, MAX_DISPLAY_RESULTS)
                .into_iter()
                .map(OmniItem::Process)
                .collect();
        }
        PowerPrefix::None => {}
    }

    let mut next_items: Vec<OmniItem> = Vec::with_capacity(MAX_DISPLAY_RESULTS);

    if active_mode != OmniMode::Clipboard
        && !q_str.is_empty()
        && let Some(eval) = eval_omni_expression(q_str)
    {
        next_items.push(OmniItem::Calc(eval));
    }

    match active_mode {
        OmniMode::Apps => {
            let frec = model.store.app_frecencies().unwrap_or_default();
            let now = now_epoch_ms();
            let remaining = MAX_DISPLAY_RESULTS.saturating_sub(next_items.len());
            let ranked_apps = rank_desktop_apps(&model.desktop_apps, q_str, &frec, now, remaining);

            if q_str.is_empty() {
                for scored in ranked_apps {
                    next_items.push(OmniItem::App(Box::new(scored.app)));
                }
            } else {
                // Blend .desktop apps, Instant OS Actions, and Deep Studio Settings in a single
                // unified score order so high-confidence OS commands surface seamlessly.
                let mut merged: Vec<(f64, u8, usize, OmniItem)> =
                    Vec::with_capacity(ranked_apps.len() + 24);

                for (idx, scored) in ranked_apps.into_iter().enumerate() {
                    merged.push((scored.score, 2, idx, OmniItem::App(Box::new(scored.app))));
                }
                for (idx, action) in OS_ACTIONS.iter().enumerate() {
                    if let Some(score) = score_os_action(action, q_str, false)
                        && score >= NORMAL_SEARCH_COMMAND_THRESHOLD
                    {
                        let badge = action.live_state_badge(model, locale);
                        merged.push((score, 0, idx, OmniItem::OsAction(action, badge)));
                    }
                }
                for (idx, setting) in STUDIO_SETTINGS.iter().enumerate() {
                    if let Some(score) = score_studio_setting(setting, q_str, false)
                        && score >= NORMAL_SEARCH_COMMAND_THRESHOLD
                    {
                        merged.push((score, 1, idx, OmniItem::StudioSetting(setting)));
                    }
                }

                merged.sort_by(|a, b| {
                    cmp_score_desc(a.0, b.0)
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| a.2.cmp(&b.2))
                });
                for (_, _, _, item) in merged.into_iter().take(remaining) {
                    next_items.push(item);
                }
            }
        }
        OmniMode::Clipboard => {
            let owned_fallback: Vec<ClipboardSummary>;
            let source_slice = if let Some(cached) = cached_clip_summaries {
                cached
            } else {
                owned_fallback = model
                    .store
                    .recent_clipboard_summaries(MAX_CLIPBOARD_ENTRIES)
                    .unwrap_or_default();
                &owned_fallback
            };
            for r in filter_clipboard_summaries(
                source_slice,
                q_str,
                clip_category,
                MAX_DISPLAY_RESULTS,
            ) {
                next_items.push(OmniItem::Clipboard(r));
            }
        }
        OmniMode::Windows => {
            let mut scored_wins: Vec<(f64, NiriWindow)> = model
                .niri
                .windows
                .values()
                .filter_map(|w| score_window_fuzzy(w, q_str).map(|s| (s, w.clone())))
                .collect();
            scored_wins.sort_by(|a, b| {
                cmp_score_desc(a.0, b.0)
                    .then_with(|| b.1.is_focused.cmp(&a.1.is_focused))
                    .then_with(|| a.1.workspace_id.cmp(&b.1.workspace_id))
                    .then_with(|| a.1.id.cmp(&b.1.id))
            });
            for (_, w) in scored_wins.into_iter().take(MAX_DISPLAY_RESULTS) {
                next_items.push(OmniItem::Window(w));
            }
        }
        OmniMode::Calc => {}
    }

    next_items
}

pub(crate) fn format_relative_time(updated_ms: i64, now_ms: i64, loc: UiLocale) -> String {
    let diff_secs = now_ms.saturating_sub(updated_ms).max(0) / 1000;
    if diff_secs < 60 {
        tr(loc, "刚刚", "Just now").to_string()
    } else if diff_secs < 3600 {
        let m = diff_secs / 60;
        match loc {
            UiLocale::ZhCn => format!("{m} 分钟前"),
            UiLocale::EnUs => format!("{m} min ago"),
        }
    } else if diff_secs < 86_400 {
        let h = diff_secs / 3600;
        match loc {
            UiLocale::ZhCn => format!("{h} 小时前"),
            UiLocale::EnUs => format!("{h} hr ago"),
        }
    } else {
        let d = diff_secs / 86_400;
        match loc {
            UiLocale::ZhCn => format!("{d} 天前"),
            UiLocale::EnUs => format!("{d}d ago"),
        }
    }
}

pub(crate) fn resolve_window_icon<'a>(app_id: &str, apps: &'a [DesktopAppEntry]) -> Option<&'a str> {
    let norm = app_id.trim();
    if norm.is_empty() {
        return None;
    }
    let low = norm.to_ascii_lowercase();
    if let Some(icon) = apps
        .iter()
        .find(|a| {
            a.desktop_id.eq_ignore_ascii_case(norm)
                || a.desktop_id
                    .strip_suffix(".desktop")
                    .is_some_and(|s| s.eq_ignore_ascii_case(norm))
                || a.startup_wm_class
                    .as_deref()
                    .is_some_and(|wm| wm.eq_ignore_ascii_case(norm))
                || a.name_en.to_ascii_lowercase() == low
        })
        .and_then(|a| a.icon.as_deref())
    {
        return Some(icon);
    }

    // Secondary reverse-DNS tail fallback (e.g. `org.mozilla.firefox` -> `firefox`).
    if norm.contains('.')
        && let Some(tail) = norm.rsplit('.').next()
        && tail.len() >= 2
    {
        let tail_low = tail.to_ascii_lowercase();
        return apps
            .iter()
            .find(|a| {
                a.desktop_id
                    .strip_suffix(".desktop")
                    .is_some_and(|s| s.eq_ignore_ascii_case(tail))
                    || a.name_en.to_ascii_lowercase() == tail_low
            })
            .and_then(|a| a.icon.as_deref());
    }
    None
}
