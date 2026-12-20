//! Bilingual (`zh_CN` + `en_US`) application fuzzy matcher and SQLite time-decayed frecency ranker.
//!
//! - **What this file owns**: `ScoredDesktopApp`, `rank_desktop_apps`, and `fuzzy_field_score`
//!   (exact, prefix, word-boundary substring, and contiguous-streak subsequence scoring weighted
//!   across localized names, binary basename, desktop ID, keywords, and comments).
//! - **Explicitly does NOT own**: `.desktop` scanning (`desktop_scanner.rs`), SQLite `app_frecency`
//!   storage (`db.rs`), or process launching (`launch_spec.rs`).
//! - **Stability invariants**: Pure deterministic scoring with total tie-break on `name_en` and
//!   bounded result truncation (`limit`); never mutates frecency state or performs I/O.

use std::collections::HashMap;
use std::path::Path;

use crate::db::AppFrecency;

use super::DesktopAppEntry;

#[derive(Debug, Clone, PartialEq)]
pub struct ScoredDesktopApp {
    pub app: DesktopAppEntry,
    pub score: f64,
}

/// Rank and filter installed applications using bilingual (`zh_CN` + `en_US`) fuzzy matching
/// combined with SQLite time-decayed launch frecency.
pub fn rank_desktop_apps(
    apps: &[DesktopAppEntry],
    query: &str,
    frecency: &HashMap<String, AppFrecency>,
    now_ms: i64,
    limit: usize,
) -> Vec<ScoredDesktopApp> {
    let q = query.trim().to_lowercase();
    let mut scored = Vec::new();

    for app in apps {
        let frec_boost = frecency
            .get(&app.desktop_id)
            .map_or(0.0, |f| f.score(now_ms));

        if q.is_empty() {
            scored.push(ScoredDesktopApp {
                app: app.clone(),
                score: 10.0 + frec_boost,
            });
            continue;
        }

        let mut best_match = 0.0_f64;
        best_match = best_match.max(fuzzy_field_score(&app.name_en, &q) * 1.25);
        if let Some(ref zh) = app.name_zh {
            best_match = best_match.max(fuzzy_field_score(zh, &q) * 1.30);
        }
        if let Some(bin) = app.exec_argv.first() {
            let bin_base = Path::new(bin)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(bin);
            best_match = best_match.max(fuzzy_field_score(bin_base, &q) * 1.10);
        }
        best_match = best_match.max(fuzzy_field_score(&app.desktop_id, &q) * 0.90);
        for kw in &app.keywords {
            best_match = best_match.max(fuzzy_field_score(kw, &q) * 0.95);
        }
        if let Some(ref c_zh) = app.comment_zh {
            best_match = best_match.max(fuzzy_field_score(c_zh, &q) * 0.70);
        }
        if let Some(ref c_en) = app.comment_en {
            best_match = best_match.max(fuzzy_field_score(c_en, &q) * 0.65);
        }

        if best_match > 0.0 {
            scored.push(ScoredDesktopApp {
                app: app.clone(),
                score: best_match + frec_boost,
            });
        }
    }

    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.app.name_en.cmp(&b.app.name_en))
    });
    scored.truncate(limit);
    scored
}

fn fuzzy_field_score(haystack: &str, needle_lower: &str) -> f64 {
    if haystack.is_empty() || needle_lower.is_empty() {
        return 0.0;
    }
    let hay_lower = haystack.to_lowercase();
    if hay_lower == needle_lower {
        return 240.0;
    }
    if hay_lower.starts_with(needle_lower) {
        return 190.0 - ((hay_lower.len() - needle_lower.len()).min(40) as f64 * 0.5);
    }
    if let Some(pos) = hay_lower.find(needle_lower) {
        let word_boundary = pos == 0
            || hay_lower[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric());
        return if word_boundary { 145.0 } else { 105.0 } - (pos.min(40) as f64 * 0.5);
    }

    // Subsequence fuzzy match (e.g., `alcr` -> `Alacritty`)
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let mut n_idx = 0_usize;
    let mut streak = 0_u32;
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
        subseq_score.min(85.0)
    } else {
        0.0
    }
}
