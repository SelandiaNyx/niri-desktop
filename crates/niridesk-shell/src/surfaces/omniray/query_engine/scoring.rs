//! Bilingual fuzzy scoring and `>` Command & Settings Palette matching for Omni-Ray.
//!
//! ## What This Module Owns
//! - [`query_command_palette_with_model`], [`score_os_action`], [`score_studio_setting`], and
//!   character-count-fair [`fuzzy_token_score`] (so CJK multi-byte characters and ASCII characters
//!   receive identical length/position penalties).
//!
//! ## What This Module Does NOT Own
//! - Static catalog declarations (`commands_catalog/`) or LRU caches (`caches.rs`).

use std::cmp::Ordering;

use niridesk_ipc::UiLocale;

use super::super::commands_catalog::{OS_ACTIONS, OsActionEntry, STUDIO_SETTINGS, StudioSettingEntry};
use super::{MAX_COMMAND_PALETTE_RESULTS, OmniItem};
use crate::state::ShellModel;

/// Minimum relevance score required for commands/settings to surface alongside `.desktop` apps
/// during normal (non-`>`) search queries so 1-char app typing stays clean and signal-dense.
pub(super) const NORMAL_SEARCH_COMMAND_THRESHOLD: f64 = 120.0;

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

pub(super) fn score_os_action(action: &OsActionEntry, query: &str, allow_subseq: bool) -> Option<f64> {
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

pub(super) fn score_studio_setting(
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
            if s.is_finite() && s > best {
                best = s;
            }
        }
        if !best.is_finite() || best <= 0.0 {
            return None;
        }
        total += best;
    }
    Some(total / (tokens.len() as f64).sqrt())
}

pub(super) fn fuzzy_token_score(haystack: &str, needle_lower: &str, allow_subseq: bool) -> f64 {
    if haystack.is_empty() || needle_lower.is_empty() {
        return 0.0;
    }
    let hay_lower = haystack.to_lowercase();
    if hay_lower == needle_lower {
        return 245.0;
    }
    if hay_lower.starts_with(needle_lower) {
        let extra_chars = hay_lower
            .chars()
            .count()
            .saturating_sub(needle_lower.chars().count())
            .min(40);
        return 195.0 - (extra_chars as f64 * 0.4);
    }
    if let Some(pos) = hay_lower.find(needle_lower) {
        let char_pos = hay_lower[..pos].chars().count();
        let word_boundary = pos == 0
            || hay_lower[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric());
        if word_boundary {
            return 165.0 - (char_pos.min(40) as f64 * 0.3);
        }
        if needle_lower.chars().count() >= 2 {
            return 112.0 - (char_pos.min(40) as f64 * 0.3);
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
