//! Bounded window slicing and cue-proximity scoring for OTP extraction.
//!
//! - **Responsibility**: Enforces an `O(1)` head+tail scan budget on oversized notification
//!   payloads, fast-paths digit-free windows without allocating, and ranks surviving candidates
//!   by numeric purity, length (favoring 6-digit codes), cue strength, and proximity.
//! - **Bounds**: Scans at most `MAX_OTP_SCAN_BYTES` (`2048` = `1536` head + `512` tail) per field
//!   and rejects candidates farther than `140` bytes from any cue or followed by duration units.
//! - **Explicitly does NOT do**: Defining cue tables, token normalization, or neighbor rejection.

use super::cues::{collect_cue_positions, has_any_strong_cue, has_valid_generic_code_cue};
use super::filters::is_rejected_by_neighbors;
use super::tokenize::{normalize_token, tokenize_candidates};
use super::{ceil_char_boundary, floor_char_boundary};

/// Bounded scan budget so multi-KiB adversarial notification bodies stay strictly `O(1)` per call
/// while still catching OTP codes located near either the beginning or the end of a long message.
pub(super) const MAX_OTP_SCAN_BYTES: usize = 2048;
pub(super) const OTP_HEAD_WINDOW_BYTES: usize = 1536;
pub(super) const OTP_TAIL_WINDOW_BYTES: usize = 512;

fn has_at_least_two_ascii_digits(bytes: &[u8]) -> bool {
    let mut digits = 0u8;
    for &b in bytes {
        if b.is_ascii_digit() {
            digits += 1;
            if digits >= 2 {
                return true;
            }
        }
    }
    false
}

/// Scan a single notification field (`summary` or `body`) within the bounded head/tail budget.
pub(super) fn scan_single_text(text: &str) -> Option<String> {
    if text.len() > MAX_OTP_SCAN_BYTES {
        let head_end = floor_char_boundary(text, OTP_HEAD_WINDOW_BYTES);
        if let Some(code) = scan_bounded_window(&text[..head_end]) {
            return Some(code);
        }
        let tail_start = ceil_char_boundary(text, text.len().saturating_sub(OTP_TAIL_WINDOW_BYTES));
        return scan_bounded_window(&text[tail_start..]);
    }
    scan_bounded_window(text)
}

fn scan_bounded_window(text: &str) -> Option<String> {
    // Every accepted OTP format contains at least 2 ASCII digits, so digit-free windows skip
    // lowercasing and all cue scans with zero heap allocation.
    if !has_at_least_two_ascii_digits(text.as_bytes()) {
        return None;
    }
    // All English cues/markers are lowercase ASCII and Chinese cues are caseless, so ASCII folding
    // avoids full Unicode case-mapping tables while preserving exact cue semantics.
    let lower = text.to_ascii_lowercase();
    let has_strong_cue = has_any_strong_cue(&lower);
    let has_generic_code = has_valid_generic_code_cue(&lower);

    if !has_strong_cue && !has_generic_code {
        return None;
    }

    // Collect cue byte positions so we prefer tokens closest to an OTP keyword when multiple
    // numbers appear in the same notification (e.g. "有效时间 5 分钟，验证码 482913").
    let cue_positions = collect_cue_positions(&lower);
    let mut best: Option<(i32, usize, String)> = None;

    for (start, end, raw_tok) in tokenize_candidates(text) {
        let Some((normalized, is_numeric_only)) = normalize_token(text, start, end, raw_tok) else {
            continue;
        };

        if is_rejected_by_neighbors(text, &lower, start, end, &normalized, is_numeric_only) {
            continue;
        }

        // Alphanumeric tokens require a strong cue and at least 2 ASCII digits to avoid picking
        // random words or identifiers like "PASS" or "VER1".
        if !is_numeric_only {
            let digits = normalized.bytes().filter(u8::is_ascii_digit).count();
            if !has_strong_cue || digits < 2 {
                continue;
            }
        }

        // If only generic "code" appeared (no strong cue), demand pure 4-8 digit tokens that
        // aren't followed by obvious non-OTP units.
        if !has_strong_cue && !is_numeric_only {
            continue;
        }

        let min_dist = cue_positions
            .iter()
            .map(|&cp| {
                if start >= cp {
                    start - cp
                } else {
                    cp.saturating_sub(end)
                }
            })
            .min()
            .unwrap_or(usize::MAX);

        // Score higher for 6-digit pure numeric codes and closer proximity to the cue keyword.
        let mut score: i32 = 0;
        if is_numeric_only {
            score += 40;
            match normalized.len() {
                6 => score += 30,
                4 => score += 12,
                5 | 7 | 8 => score += 18,
                _ => {}
            }
        } else {
            score += 20;
        }
        if has_strong_cue {
            score += 20;
        }
        if min_dist <= 24 {
            score += 35;
        } else if min_dist <= 64 {
            score += 18;
        } else if min_dist > 140 {
            // Very distant from any OTP keyword -> likely unrelated number.
            continue;
        }
        // Slight penalty for immediate duration suffixes like "5分钟" (though length>=4 already
        // filters most durations).
        let after = &lower[end..];
        if after.trim_start().starts_with("分钟")
            || after.trim_start().starts_with("min")
            || after.trim_start().starts_with("sec")
            || after.trim_start().starts_with("秒")
        {
            continue;
        }

        let replace = match &best {
            None => true,
            Some((best_score, best_dist, _)) => {
                score > *best_score || (score == *best_score && min_dist < *best_dist)
            }
        };
        if replace {
            best = Some((score, min_dist, normalized));
        }
    }

    best.map(|(_, _, code)| code)
}
