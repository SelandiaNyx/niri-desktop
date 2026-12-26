//! Character-count-fair CJK/ASCII fuzzy and acronym scorers for Omni-Ray.
//!
//! - **What this file owns**: `score_window_fuzzy`, `extract_acronym`, and `score_text_fuzzy`.
//! - **Fairness invariant**: Computes prefix-length and match-offset penalties using Unicode
//!   scalar counts (`chars().count()`), never UTF-8 byte lengths, eliminating the 3x penalty
//!   against Chinese/Japanese/Korean window titles and filenames.

use niridesk_sys::NiriWindow;

/// Fuzzy + acronym scorer for Windows mode (`Ctrl+3`).
/// Returns `Some(score)` if every whitespace-separated token matches `title` or `app_id`.
pub(crate) fn score_window_fuzzy(win: &NiriWindow, query: &str) -> Option<f64> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Some(if win.is_focused { 10.0 } else { 1.0 });
    }
    let title = win.title.as_deref().unwrap_or("");
    let app_id = win.app_id.as_deref().unwrap_or("");
    let title_acr = extract_acronym(title);
    let app_acr = extract_acronym(app_id);

    let mut total = 0.0_f64;
    for tok in &tokens {
        let s_title = score_text_fuzzy(title, tok) * 1.32;
        let s_app = score_text_fuzzy(app_id, tok) * 1.24;
        let s_acr = score_text_fuzzy(&title_acr, tok)
            .max(score_text_fuzzy(&app_acr, tok))
            * 1.05;
        let best = s_title.max(s_app).max(s_acr);
        if !best.is_finite() || best <= 0.0 {
            return None;
        }
        total += best;
    }
    let focus_bonus = if win.is_focused { 8.0 } else { 0.0 };
    Some(total / (tokens.len() as f64).sqrt() + focus_bonus)
}

/// Extract word-boundary and camelCase acronym characters in lowercase (e.g. `"Visual Studio Code"` -> `"vsc"`).
pub(crate) fn extract_acronym(text: &str) -> String {
    let mut out = String::new();
    let mut prev_is_sep = true;
    let mut prev_is_lower = false;
    for ch in text.chars() {
        if !ch.is_alphanumeric() {
            prev_is_sep = true;
            prev_is_lower = false;
            continue;
        }
        if prev_is_sep || (prev_is_lower && ch.is_uppercase()) {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
        prev_is_sep = false;
        prev_is_lower = ch.is_lowercase();
    }
    out
}

/// Shared fuzzy token scorer: exact > prefix > word-boundary > substring > contiguous-streak subsequence.
pub(crate) fn score_text_fuzzy(haystack: &str, needle_lower: &str) -> f64 {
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
            .saturating_sub(needle_lower.chars().count());
        return 195.0 - (extra_chars.min(40) as f64 * 0.4);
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
        return 112.0 - (char_pos.min(40) as f64 * 0.3);
    }

    if needle_lower.chars().count() < 2 {
        return 0.0;
    }
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let mut n_idx = 0usize;
    let mut streak = 0u32;
    let mut subseq = 0.0_f64;

    for ch in hay_lower.chars() {
        if n_idx < needle_chars.len() && ch == needle_chars[n_idx] {
            n_idx += 1;
            streak += 1;
            subseq += 8.0 + f64::from(streak * 3);
        } else {
            streak = 0;
        }
    }

    if n_idx == needle_chars.len() {
        subseq.min(82.0)
    } else {
        0.0
    }
}
