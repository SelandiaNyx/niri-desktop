//! Omni-Ray query evaluation, unified bilingual scoring, and bounded LRU/icon caches.
//!
//! ## What This Module Owns
//! - [`OmniItem`]: unified result model covering `.desktop` apps, clipboard summaries, Niri
//!   windows, math/unit/color evaluations, Studio deep-jump settings, and Instant OS Actions.
//! - [`build_omni_items`]: executes `>` Command & Settings Palette queries as well as seamless
//!   unified fuzzy matching across apps, OS actions, Studio settings, and instant expressions.
//! - [`TextureLruCache`] and [`BoundedIconCache`]: memory-bounded caches for clipboard preview
//!   textures and pre-rasterized desktop app icons.
//! - [`resolve_window_icon`] and [`format_relative_time`].
//!
//! ## What This Module Does NOT Own
//! - Static catalog declarations (`commands_catalog.rs`).
//! - GTK4 row or preview pane rendering (`list_rendering.rs`).
//! - Window lifecycle or event handling (`mod.rs`).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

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

pub(crate) const MAX_DISPLAY_RESULTS: usize = 48;
pub(crate) const MAX_COMMAND_PALETTE_RESULTS: usize = 192;
pub(crate) const TEXTURE_CACHE_CAP: usize = 4;
pub(crate) const APP_ICON_CACHE_CAP: usize = 64;

/// Minimum relevance score required for commands/settings to surface alongside `.desktop` apps
/// during normal (non-`>`) search queries so 1-char app typing stays clean and signal-dense.
const NORMAL_SEARCH_COMMAND_THRESHOLD: f64 = 120.0;

#[derive(Default)]
pub(crate) struct TextureLruCache {
    pub entries: Vec<(i64, gdk4::Texture)>,
}

impl TextureLruCache {
    pub fn get(&mut self, id: i64) -> Option<gdk4::Texture> {
        let pos = self.entries.iter().position(|(k, _)| *k == id)?;
        let item = self.entries.remove(pos);
        let tex = item.1.clone();
        self.entries.push(item);
        Some(tex)
    }

    pub fn insert(&mut self, id: i64, tex: gdk4::Texture) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == id) {
            self.entries.remove(pos);
        } else if self.entries.len() >= TEXTURE_CACHE_CAP {
            self.entries.remove(0);
        }
        self.entries.push((id, tex));
    }
}

#[derive(Debug)]
pub(crate) struct BoundedIconCache<T> {
    cap: usize,
    entries: HashMap<String, T>,
    order: VecDeque<String>,
}

impl<T> BoundedIconCache<T> {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: HashMap::with_capacity(cap.min(256)),
            order: VecDeque::with_capacity(cap.min(256)),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.entries.get(key)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn insert(&mut self, key: String, val: T) {
        if self.cap == 0 {
            return;
        }
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), val);
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key);
            return;
        }
        while self.entries.len() >= self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else if let Some(any_key) = self.entries.keys().next().cloned() {
                self.entries.remove(&any_key);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, val);
    }

    pub(crate) fn retain_active(&mut self, active: &HashSet<&str>) {
        self.entries.retain(|k, _| active.contains(k.as_str()));
        self.order.retain(|k| active.contains(k.as_str()));
    }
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
            for s in search_snippets(snippets, filter_q, MAX_DISPLAY_RESULTS.saturating_sub(out.len()))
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
            let ranked_apps =
                rank_desktop_apps(&model.desktop_apps, q_str, &frec, now, remaining);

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
                    merged.push((
                        scored.score,
                        2,
                        idx,
                        OmniItem::App(Box::new(scored.app)),
                    ));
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
                    b.0.partial_cmp(&a.0)
                        .unwrap_or(Ordering::Equal)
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
                b.0.partial_cmp(&a.0)
                    .unwrap_or(Ordering::Equal)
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

/// Evaluate `>` Command & Settings Palette query against all [`OS_ACTIONS`] and [`STUDIO_SETTINGS`].
#[cfg(test)]
pub(crate) fn query_command_palette_only(cmd_query: &str) -> Vec<OmniItem> {
    query_command_palette_with_model(cmd_query, None, UiLocale::ZhCn)
}

pub(crate) fn query_command_palette_with_model(
    cmd_query: &str,
    model: Option<&ShellModel>,
    locale: UiLocale,
) -> Vec<OmniItem> {
    let trimmed = cmd_query.trim();
    if trimmed.is_empty() {
        let mut all = Vec::with_capacity(
            (OS_ACTIONS.len() + STUDIO_SETTINGS.len()).min(MAX_COMMAND_PALETTE_RESULTS),
        );
        for action in OS_ACTIONS {
            let badge = model.and_then(|m| action.live_state_badge(m, locale));
            all.push(OmniItem::OsAction(action, badge));
        }
        for setting in STUDIO_SETTINGS {
            all.push(OmniItem::StudioSetting(setting));
        }
        all.truncate(MAX_COMMAND_PALETTE_RESULTS);
        return all;
    }

    let mut scored: Vec<(f64, u8, usize, OmniItem)> = Vec::new();
    for (idx, action) in OS_ACTIONS.iter().enumerate() {
        if let Some(s) = score_os_action(action, trimmed, true) {
            let badge = model.and_then(|m| action.live_state_badge(m, locale));
            scored.push((s, 0, idx, OmniItem::OsAction(action, badge)));
        }
    }
    for (idx, setting) in STUDIO_SETTINGS.iter().enumerate() {
        if let Some(s) = score_studio_setting(setting, trimmed, true) {
            scored.push((s, 1, idx, OmniItem::StudioSetting(setting)));
        }
    }

    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    scored
        .into_iter()
        .take(MAX_COMMAND_PALETTE_RESULTS)
        .map(|(_, _, _, item)| item)
        .collect()
}

fn score_os_action(action: &OsActionEntry, query: &str, allow_subseq: bool) -> Option<f64> {
    // Give instant OS actions a slight priority edge over long settings descriptions on exact/prefix matches.
    let base = score_bilingual_fields(
        query,
        &[
            (action.title_zh, 1.32),
            (action.title_en, 1.28),
            (action.keywords, 1.08),
            (action.subtitle_zh, 0.72),
            (action.subtitle_en, 0.70),
        ],
        allow_subseq,
    )?;
    Some(base + 12.0)
}

fn score_studio_setting(
    setting: &StudioSettingEntry,
    query: &str,
    allow_subseq: bool,
) -> Option<f64> {
    score_bilingual_fields(
        query,
        &[
            (setting.title_zh, 1.28),
            (setting.title_en, 1.24),
            (setting.card_id, 1.22),
            (setting.tab.as_slug(), 1.05),
            (setting.tab.label(UiLocale::ZhCn), 1.05),
            (setting.tab.label(UiLocale::EnUs), 1.02),
            (setting.keywords, 1.04),
            (setting.subtitle_zh, 0.70),
            (setting.subtitle_en, 0.68),
        ],
        allow_subseq,
    )
}

fn score_bilingual_fields(
    query: &str,
    weighted_fields: &[(&str, f64)],
    allow_subseq: bool,
) -> Option<f64> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }

    let mut total = 0.0_f64;
    for tok in &tokens {
        let mut best = 0.0_f64;
        for &(field, weight) in weighted_fields {
            let s = fuzzy_token_score(field, tok, allow_subseq) * weight;
            if s > best {
                best = s;
            }
        }
        if best <= 0.0 {
            return None;
        }
        total += best;
    }
    Some(total / (tokens.len() as f64).sqrt())
}

fn fuzzy_token_score(haystack: &str, needle_lower: &str, allow_subseq: bool) -> f64 {
    if haystack.is_empty() || needle_lower.is_empty() {
        return 0.0;
    }
    let hay_lower = haystack.to_lowercase();
    if hay_lower == needle_lower {
        return 245.0;
    }
    if hay_lower.starts_with(needle_lower) {
        return 195.0 - ((hay_lower.len() - needle_lower.len()).min(40) as f64 * 0.4);
    }
    if let Some(pos) = hay_lower.find(needle_lower) {
        let word_boundary = pos == 0
            || hay_lower[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric());
        if word_boundary {
            return 165.0 - (pos.min(40) as f64 * 0.3);
        }
        if needle_lower.chars().count() >= 2 {
            return 112.0 - (pos.min(40) as f64 * 0.3);
        }
        return 0.0;
    }

    if !allow_subseq || needle_lower.chars().count() < 2 {
        return 0.0;
    }

    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let mut n_idx = 0usize;
    let mut streak = 0u32;
    let mut subseq_score = 0.0_f64;

    for ch in hay_lower.chars() {
        if n_idx < needle_chars.len() && ch == needle_chars[n_idx] {
            n_idx += 1;
            streak += 1;
            subseq_score += 8.0 + f64::from(streak * 3);
        } else {
            streak = 0;
        }
    }

    if n_idx == needle_chars.len() {
        subseq_score.min(82.0)
    } else {
        0.0
    }
}

pub(crate) fn format_relative_time(updated_ms: i64, now_ms: i64, loc: UiLocale) -> String {
    let diff_secs = ((now_ms - updated_ms).max(0)) / 1000;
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
    apps.iter()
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
}

#[cfg(test)]
mod tests {
    use niridesk_sys::{StateStore, UserDesktopState};

    use super::*;
    use crate::surfaces::omniray::commands_catalog::OsActionKind;

    #[test]
    fn command_palette_prefix_and_normal_fuzzy_search_rank_cleanly() {
        // 1. Bare `>` returns all OS actions first, followed by Studio settings
        let all_cmds = query_command_palette_only("");
        assert!(all_cmds.len() >= 12 + 32);
        assert!(matches!(all_cmds.first(), Some(OmniItem::OsAction(_, _))));
        assert!(all_cmds.iter().any(|i| matches!(i, OmniItem::StudioSetting(_))));

        // 2. Bilingual query matching across OS actions & Studio cards
        let vpn_hits = query_command_palette_only("vpn");
        assert!(vpn_hits.iter().any(|i| matches!(
            i,
            OmniItem::StudioSetting(s) if s.card_id == "net-vpn"
        )));

        let scx_hits = query_command_palette_only("内核调度");
        assert!(scx_hits.iter().any(|i| matches!(
            i,
            OmniItem::StudioSetting(s) if s.card_id == "perf-scx-silicon"
        )));

        let lock_hits = query_command_palette_only("lock");
        assert!(matches!(
            lock_hits.first(),
            Some(OmniItem::OsAction(a, _)) if a.kind == OsActionKind::LockScreen
        ));

        // 3. Normal unified search merges `.desktop` apps with high-signal OS actions & settings
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.desktop_apps = vec![DesktopAppEntry {
            desktop_id: "Alacritty.desktop".to_string(),
            desktop_path: std::path::PathBuf::from("/usr/share/applications/Alacritty.desktop"),
            name_en: "Alacritty".to_string(),
            name_zh: Some("Alacritty 终端".to_string()),
            generic_name: None,
            comment_en: Some("Terminal".to_string()),
            comment_zh: Some("终端".to_string()),
            icon: Some("utilities-terminal-symbolic".to_string()),
            exec_raw: "alacritty".to_string(),
            exec_argv: vec!["alacritty".to_string()],
            working_dir: None,
            terminal: false,
            categories: vec!["System".to_string()],
            keywords: vec!["terminal".to_string()],
            startup_wm_class: None,
            prefers_dgpu: false,
        }];

        // Empty query keeps pure .desktop apps first
        let empty_apps = build_omni_items(&model, OmniMode::Apps, "");
        assert_eq!(empty_apps.len(), 1);
        assert!(matches!(empty_apps[0], OmniItem::App(_)));

        // Typing `alacritty` surfaces Alacritty #1 without command noise
        let app_hits = build_omni_items(&model, OmniMode::Apps, "alacritty");
        assert!(matches!(app_hits.first(), Some(OmniItem::App(_))));

        // Typing `锁屏` surfaces LockScreen action cleanly
        let zh_lock = build_omni_items(&model, OmniMode::Apps, "锁屏");
        assert!(matches!(
            zh_lock.first(),
            Some(OmniItem::OsAction(a, _)) if a.kind == OsActionKind::LockScreen
        ));

        // Typing `wireguard` surfaces net-vpn Studio setting cleanly
        let wg_hits = build_omni_items(&model, OmniMode::Apps, "wireguard");
        assert!(wg_hits.iter().any(|i| matches!(
            i,
            OmniItem::StudioSetting(s) if s.card_id == "net-vpn"
        )));

        // Bare `>` surfaces all 14 OS actions + all 86 Studio settings without truncation
        assert_eq!(all_cmds.len(), OS_ACTIONS.len() + STUDIO_SETTINGS.len());

        // Wave 5-6 Studio cards resolve cleanly in `>` command palette
        for (query, expected_card) in [
            ("flatpak", "pkg-flatpak-sandbox"),
            ("waydroid", "pkg-live-containers"),
            ("mirrorlist", "pkg-mirrorlist"),
            ("iommu", "perf-device-tree"),
            ("app-profiles", "perf-app-profiles"),
            ("磁盘读写", "perf-net-disk-io"),
            ("会话环境变量", "configs-user-env"),
            ("迁移包", "configs-portable-bundle"),
            ("coredump", "storage-snapper-coredump"),
            ("fwupd", "pkg-firmware-trust"),
            ("cups", "net-cups-printers"),
            ("wakeup", "perf-wakeup-sources"),
            ("accessibility", "appearance-accessibility"),
            ("rail modules", "appearance-rail-modules"),
            ("endurance", "perf-power-endurance"),
        ] {
            let hits = query_command_palette_only(query);
            assert!(
                hits.iter().any(|i| matches!(
                    i,
                    OmniItem::StudioSetting(s) if s.card_id == expected_card
                )),
                "expected '{expected_card}' for palette query '{query}'"
            );
        }
    }

    #[test]
    fn power_prefixes_route_cleanly_and_os_action_live_badges_are_single_language() {
        use niridesk_design::validate_single_language_copy;

        assert_eq!(detect_power_prefix(OmniMode::Apps, ">lock"), PowerPrefix::Command);
        assert_eq!(detect_power_prefix(OmniMode::Apps, ":cat"), PowerPrefix::Emoji);
        assert_eq!(detect_power_prefix(OmniMode::Apps, ";date"), PowerPrefix::Snippet);
        assert_eq!(detect_power_prefix(OmniMode::Apps, ".notes"), PowerPrefix::File);
        assert_eq!(detect_power_prefix(OmniMode::Apps, "!firefox"), PowerPrefix::Process);
        assert_eq!(detect_power_prefix(OmniMode::Apps, "alacritty"), PowerPrefix::None);
        // Prefixes never hijack Clipboard mode search
        assert_eq!(detect_power_prefix(OmniMode::Clipboard, ":cat"), PowerPrefix::None);
        assert_eq!(detect_power_prefix(OmniMode::Clipboard, "!proc"), PowerPrefix::None);

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.dnd_enabled = true;
        model.night_light_enabled = true;
        model.snapshot.audio_muted = true;

        for action in OS_ACTIONS {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                if let Some(badge) = action.live_state_badge(&model, loc) {
                    assert_eq!(
                        validate_single_language_copy(loc, badge),
                        Ok(()),
                        "live badge '{badge}' failed purity for {:?} in {:?}",
                        action.kind,
                        loc
                    );
                }
            }
        }
        let dnd_action = OS_ACTIONS
            .iter()
            .find(|a| a.kind == OsActionKind::ToggleDnd)
            .unwrap();
        assert_eq!(dnd_action.live_state_badge(&model, UiLocale::ZhCn), Some("已开启"));
        assert_eq!(dnd_action.live_state_badge(&model, UiLocale::EnUs), Some("ON"));

        let emoji_hits = build_omni_items(&model, OmniMode::Apps, ":fire");
        assert!(emoji_hits.iter().any(|i| matches!(i, OmniItem::Emoji(e) if e.glyph == "🔥")));

        let snip_cmd_hits = build_omni_items(&model, OmniMode::Apps, ";+ hi = hello world");
        assert!(matches!(snip_cmd_hits.first(), Some(OmniItem::SnippetCmd(_))));
    }

    #[test]
    fn clipboard_in_memory_filter_keeps_pinned_on_top_and_partitions_categories() {
        let mk = |id: i64, mime: &str, preview: Option<&str>, pinned: bool, ts: i64| {
            ClipboardSummary {
                id,
                mime_type: mime.to_string(),
                content_hash: format!("{id:064x}"),
                payload_len: preview.map_or(128, str::len),
                text_preview: preview.map(str::to_string),
                width: None,
                height: None,
                pinned,
                updated_at_ms: ts,
            }
        };

        let sample = vec![
            mk(1, "text/plain", Some("old pinned note"), true, 100),
            mk(2, "text/plain", Some("newer text note"), false, 500),
            mk(3, "text/plain", Some("https://niri.example.org/docs"), false, 400),
            mk(4, "image/png", None, false, 600),
            mk(5, "text/plain", Some("javascript:alert(1)"), false, 300),
            mk(6, "text/plain", Some("http://localhost:8080"), true, 50),
        ];

        let all = filter_clipboard_summaries(&sample, "", ClipboardCategory::All, 20);
        let all_ids: Vec<i64> = all.iter().map(|r| r.id).collect();
        // Pinned rows strictly lead (sorted newest-first among themselves), then unpinned newest-first
        assert_eq!(all_ids, vec![1, 6, 4, 2, 3, 5]);

        let pinned = filter_clipboard_summaries(&sample, "", ClipboardCategory::Pinned, 20);
        assert_eq!(pinned.iter().map(|r| r.id).collect::<Vec<_>>(), vec![1, 6]);

        let links = filter_clipboard_summaries(&sample, "", ClipboardCategory::Links, 20);
        assert_eq!(links.iter().map(|r| r.id).collect::<Vec<_>>(), vec![6, 3]);

        let images = filter_clipboard_summaries(&sample, "", ClipboardCategory::Images, 20);
        assert_eq!(images.iter().map(|r| r.id).collect::<Vec<_>>(), vec![4]);

        let text = filter_clipboard_summaries(&sample, "", ClipboardCategory::Text, 20);
        assert_eq!(text.iter().map(|r| r.id).collect::<Vec<_>>(), vec![1, 2, 5]);

        // Case-insensitive query combined with category filter
        let q_links = filter_clipboard_summaries(&sample, "LOCALHOST", ClipboardCategory::Links, 20);
        assert_eq!(q_links.iter().map(|r| r.id).collect::<Vec<_>>(), vec![6]);
        let q_miss = filter_clipboard_summaries(&sample, "niri", ClipboardCategory::Text, 20);
        assert!(q_miss.is_empty());

        // Respects display limit
        let capped = filter_clipboard_summaries(&sample, "", ClipboardCategory::All, 2);
        assert_eq!(capped.iter().map(|r| r.id).collect::<Vec<_>>(), vec![1, 6]);
    }

    #[test]
    fn filter_clipboard_summaries_handles_zero_limit_mime_search_and_cjk_queries() {
        let sample = vec![
            ClipboardSummary {
                id: 1,
                mime_type: "text/plain;charset=utf-8".to_string(),
                content_hash: "1".repeat(64),
                payload_len: 12,
                text_preview: Some("你好世界".to_string()),
                width: None,
                height: None,
                pinned: false,
                updated_at_ms: 100,
            },
            ClipboardSummary {
                id: 2,
                mime_type: "image/png".to_string(),
                content_hash: "2".repeat(64),
                payload_len: 512,
                text_preview: None,
                width: Some(64),
                height: Some(64),
                pinned: false,
                updated_at_ms: 200,
            },
        ];
        assert!(filter_clipboard_summaries(&sample, "", ClipboardCategory::All, 0).is_empty());
        assert_eq!(
            filter_clipboard_summaries(&sample, "你好", ClipboardCategory::Text, 10)
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            vec![1]
        );
        assert_eq!(
            filter_clipboard_summaries(&sample, "IMAGE/PNG", ClipboardCategory::All, 10)
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            vec![2]
        );
    }
}
