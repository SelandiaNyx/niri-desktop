//! Data types, catalog assembly, and multi-token fuzzy scoring for the `Ctrl+K` Jump Bar.
//!
//! - **What this file owns**: `JumpAction`, `JumpItem`, `ScoredJumpItem`, `StaticCardSpec`,
//!   `build_jump_catalog`, `search_jump_catalog`, `best_token_score`, and `is_subsequence`.
//! - **Does NOT own**: Static card tables (`catalog_core_domains`, `catalog_system_domains`)
//!   or GTK overlay widgets.

use niridesk_design::all_presets;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::NiriKeybind;

use super::catalog_core_domains::CORE_DOMAIN_CARDS;
use super::catalog_system_domains::SYSTEM_DOMAIN_CARDS;
use super::intents::{preferred, preset_requested};
use crate::i18n_helpers::{
    localize_keybind_category, localize_keybind_title, localize_keychord_badge,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpAction {
    /// Switch to `tab` and scroll/flash `card_id`.
    NavigateCard {
        tab: StudioTab,
        card_id: &'static str,
    },
    /// Jump to `Appearance` and immediately apply `preset_id`.
    ApplyThemePreset { preset_id: &'static str },
    /// Jump to `NotificationsKeybinds` and pre-fill the keybind search filter with `chord`.
    InspectKeybind { chord: String },
}

#[derive(Debug, Clone)]
pub struct JumpItem {
    pub title_zh: String,
    pub title_en: String,
    pub subtitle_zh: String,
    pub subtitle_en: String,
    pub badge_zh: String,
    pub badge_en: String,
    pub keywords: String,
    pub tab: StudioTab,
    pub action: JumpAction,
}

impl JumpItem {
    pub fn title(&self, locale: UiLocale) -> &str {
        match locale {
            UiLocale::ZhCn => &self.title_zh,
            UiLocale::EnUs => &self.title_en,
        }
    }

    pub fn subtitle(&self, locale: UiLocale) -> &str {
        match locale {
            UiLocale::ZhCn => &self.subtitle_zh,
            UiLocale::EnUs => &self.subtitle_en,
        }
    }

    pub fn badge(&self, locale: UiLocale) -> &str {
        match locale {
            UiLocale::ZhCn => &self.badge_zh,
            UiLocale::EnUs => &self.badge_en,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScoredJumpItem {
    pub item: JumpItem,
    pub score: i64,
}

#[derive(Clone, Copy)]
pub(super) struct StaticCardSpec {
    pub tab: StudioTab,
    pub card_id: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub sub_zh: &'static str,
    pub sub_en: &'static str,
    pub kw: &'static str,
}

/// Build the full searchable catalog for `Ctrl+K` across Home, all 10 domains, and all presets.
pub fn build_jump_catalog(keybinds: &[NiriKeybind]) -> Vec<JumpItem> {
    let mut catalog = Vec::with_capacity(CORE_DOMAIN_CARDS.len() + SYSTEM_DOMAIN_CARDS.len() + keybinds.len());

    for spec in CORE_DOMAIN_CARDS.iter().chain(SYSTEM_DOMAIN_CARDS.iter()) {
        catalog.push(JumpItem {
            title_zh: spec.zh.to_string(),
            title_en: spec.en.to_string(),
            subtitle_zh: spec.sub_zh.to_string(),
            subtitle_en: spec.sub_en.to_string(),
            badge_zh: spec.tab.label(UiLocale::ZhCn).to_string(),
            badge_en: spec.tab.label(UiLocale::EnUs).to_string(),
            keywords: spec.kw.to_string(),
            tab: spec.tab,
            action: JumpAction::NavigateCard {
                tab: spec.tab,
                card_id: spec.card_id,
            },
        });
    }

    // 2. All Curated WCAG AAA Design Presets
    for preset in all_presets() {
        catalog.push(JumpItem {
            title_zh: format!("应用主题预设：{}", preset.label_zh),
            title_en: format!("Apply Theme Preset: {}", preset.label_en),
            subtitle_zh: preset.tagline_zh.to_string(),
            subtitle_en: preset.tagline_en.to_string(),
            badge_zh: "主题预设".to_string(),
            badge_en: "Theme Preset".to_string(),
            keywords: format!(
                "{} {} {} {:?} preset theme 主题 预设",
                preset.id, preset.label_zh, preset.label_en, preset.corner_profile
            ),
            tab: StudioTab::Appearance,
            action: JumpAction::ApplyThemePreset {
                preset_id: preset.id,
            },
        });
    }

    // 3. Live Niri Keybinds
    for kb in keybinds {
        let title_zh = localize_keybind_title(kb, UiLocale::ZhCn);
        let title_en = localize_keybind_title(kb, UiLocale::EnUs);
        let cat_zh = localize_keybind_category(&kb.category, UiLocale::ZhCn);
        let cat_en = localize_keybind_category(&kb.category, UiLocale::EnUs);
        let badge_zh = localize_keychord_badge(&kb.chord, UiLocale::ZhCn);
        let badge_en = localize_keychord_badge(&kb.chord, UiLocale::EnUs);

        catalog.push(JumpItem {
            title_zh,
            title_en,
            subtitle_zh: format!("快捷键组：{cat_zh}"),
            subtitle_en: format!("Category: {cat_en}"),
            badge_zh,
            badge_en,
            keywords: format!(
                "{} {} {} {} keybind shortcut 快捷键",
                kb.chord,
                kb.category,
                kb.action_name(),
                kb.title.as_deref().unwrap_or("")
            ),
            tab: StudioTab::NotificationsKeybinds,
            action: JumpAction::InspectKeybind {
                chord: kb.chord.clone(),
            },
        });
    }

    catalog
}

/// Filter and rank `catalog` against a fuzzy query (`""` returns top curated cards).
/// Matches both Chinese and English queries regardless of the currently active UI language!
pub fn search_jump_catalog(catalog: &[JumpItem], query: &str, limit: usize) -> Vec<ScoredJumpItem> {
    if limit == 0 {
        return Vec::new();
    }
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return catalog
            .iter()
            .take(limit)
            .enumerate()
            .map(|(idx, item)| ScoredJumpItem {
                item: item.clone(),
                score: 1000 - (idx as i64),
            })
            .collect();
    }

    let tokens: Vec<&str> = q.split_whitespace().collect();
    let intent = preferred(&q);
    let mut results = Vec::new();

    for item in catalog {
        // Only an exact card ID or a complete request can override the
        // normal AND match. A fuzzy match must never trigger a preset.
        let score = if intent.is_some_and(|target| target.matches(item))
            || matches!(item.action, JumpAction::NavigateCard {card_id,..} if card_id == q)
        {
            // Strictly above the maximum 270 points per ordinary token.
            (tokens.len() as i64) * 300 + 25
        } else {
            if !preset_requested(item, &q) {
                continue;
            }
            let fields = search_fields(item);
            let Some(score) = tokens.iter().try_fold(0, |sum, tok| {
                let best = best_token_score(&fields, tok);
                (best > 0).then_some(sum + best)
            }) else {
                continue;
            };
            score
                + if matches!(item.action, JumpAction::InspectKeybind { .. }) {
                    0
                } else {
                    25
                }
        };
        // A broad query may match many shortcuts. Clone only visible rows.
        results.push((item, score));
    }

    results.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
    results
        .into_iter()
        .take(limit)
        .map(|(item, score)| ScoredJumpItem {
            item: item.clone(),
            score,
        })
        .collect()
}

// Fold each field once per search instead of once per query token.
fn search_fields(item: &JumpItem) -> [(String, i64); 7] {
    [
        (&item.title_zh, 150_i64),
        (&item.title_en, 145),
        (&item.badge_zh, 140),
        (&item.badge_en, 140),
        (&item.keywords, 115),
        (&item.subtitle_zh, 95),
        (&item.subtitle_en, 95),
    ]
    .map(|(s, weight)| (s.to_lowercase(), weight))
}

fn best_token_score(fields: &[(String, i64)], tok: &str) -> i64 {
    let mut best = 0_i64;
    for (lower, weight) in fields {
        if lower == tok {
            best = best.max(weight + 120);
        } else if lower.starts_with(tok) {
            best = best.max(weight + 80);
        } else if lower.contains(tok) {
            best = best.max(weight + 40);
        } else if is_subsequence(tok, lower) {
            best = best.max(weight / 2);
        }
    }
    best
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    if needle.chars().count() < 2 {
        return false;
    }
    let mut n_iter = needle.chars();
    let Some(mut target) = n_iter.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            match n_iter.next() {
                Some(next_c) => target = next_c,
                None => return true,
            }
        }
    }
    false
}
