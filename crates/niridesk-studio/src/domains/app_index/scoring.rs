//! Multi-token search scoring with exact, prefix, token-boundary, and substring weights.
//!
//! What this file owns:
//! - [`score_search_match`] ranking primary (title/name/ID) fields higher than secondary
//!   (description/command/keywords) fields and rejecting queries with any unmatched token.
//!
//! What this file does NOT own: `.desktop` indexing (`matching.rs`) or icon lookup
//! (`package_icons.rs`).

/// Score a multi-token search query against primary (title/name/ID) and secondary
/// (description/command/keywords) fields. Returns `None` if any whitespace-separated token
/// fails to match, or `Some(score)` ranked higher for exact / prefix / primary matches.
pub fn score_search_match(
    query: &str,
    primary_fields: &[&str],
    secondary_fields: &[&str],
) -> Option<u32> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    let primary_lower: Vec<String> = primary_fields
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();
    let secondary_lower: Vec<String> = secondary_fields
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();

    let mut total: u32 = 0;
    for tok in trimmed.split_whitespace() {
        let tok_l = tok.to_lowercase();
        let mut best: u32 = 0;

        for field in &primary_lower {
            if *field == tok_l {
                best = best.max(120);
            } else if field.starts_with(&tok_l) {
                best = best.max(85);
            } else if contains_at_token_boundary(field, &tok_l) {
                best = best.max(65);
            } else if field.contains(&tok_l) {
                best = best.max(45);
            }
        }
        if best == 0 {
            for field in &secondary_lower {
                if *field == tok_l {
                    best = best.max(35);
                } else if contains_at_token_boundary(field, &tok_l) {
                    best = best.max(25);
                } else if field.contains(&tok_l) {
                    best = best.max(15);
                }
            }
        }
        if best == 0 {
            return None;
        }
        total = total.saturating_add(best);
    }
    Some(total)
}

fn contains_at_token_boundary(haystack: &str, needle: &str) -> bool {
    for (idx, _) in haystack.match_indices(needle) {
        if idx == 0 {
            return true;
        }
        if let Some(prev) = haystack[..idx].chars().next_back()
            && matches!(prev, ' ' | '-' | '_' | '.' | '/' | ':' | '(' | '[')
        {
            return true;
        }
    }
    false
}
