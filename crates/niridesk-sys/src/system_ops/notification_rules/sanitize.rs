//! Canonical 17-character Bidi/control text sanitization and rule-count/ID bounds for
//! `system_ops::notification_rules`.
//!
//! - **What this file owns**: Shared rule limits aligned with `crate::db::notifications_repo`
//!   (`MAX_NOTIFICATION_RULES = 512`, `MAX_NOTIFICATION_RULE_ID_BYTES = 256`), canonical 17-char
//!   Bidi/format stripping, whitespace-first label sanitization, and deterministic SwayNC ID
//!   normalization.
//! - **Explicitly does NOT touch**: Regex AST compilation (`regex_vm/`), SQLite queries, or
//!   quiet-hours DND scheduling (`dnd_schedule.rs`).

/// Maximum notification rules compiled, imported, loaded, or persisted (aligned with SQLite).
pub(super) const MAX_NOTIFICATION_RULES: usize = 512;
/// Maximum byte length of any notification rule ID (aligned with SQLite).
pub(super) const MAX_NOTIFICATION_RULE_ID_BYTES: usize = 256;
/// Maximum characters retained in sanitized notification rule display names.
pub(super) const MAX_NOTIFICATION_RULE_NAME_CHARS: usize = 128;
/// Maximum characters accepted in 1-click "Silence app" target names.
pub(super) const MAX_SILENCE_APP_NAME_CHARS: usize = 128;
/// Maximum characters kept in a slug prefix before appending a deterministic hash suffix.
const MAX_RULE_ID_SLUG_CHARS: usize = 96;
/// Maximum cumulative regex VM evaluation steps across all rules for a single notification.
pub(super) const MAX_EVAL_TOTAL_STEPS: usize = 262_144;

/// Return `true` for the canonical 17 Unicode Bidi override/isolate and invisible format chars.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize rule display text: strip canonical 17 Bidi/format chars, collapse whitespace BEFORE
/// `is_control()` (so `\t`/`\n`/`\r` turn into single spaces instead of gluing adjacent tokens),
/// strip remaining control characters, trim, and cap at `max_chars`.
pub(super) fn sanitize_notification_rule_label(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` so `\t`/`\n`/`\r` become spaces, not token glue.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Build a bounded lowercase ASCII slug + FNV-1a 64-bit hash for arbitrary rule keys or app names.
pub(super) fn fnv1a_hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Build a bounded ASCII slug (`<= MAX_RULE_ID_SLUG_CHARS`) plus flag indicating non-ASCII or truncation.
pub(super) fn bounded_ascii_slug(trimmed: &str) -> (String, bool) {
    let mut slug = String::new();
    let mut prev_dash = false;
    let mut needs_hash = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            if slug.len() >= MAX_RULE_ID_SLUG_CHARS {
                needs_hash = true;
                break;
            }
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else {
            if !ch.is_ascii() {
                needs_hash = true;
            }
            if !prev_dash && !slug.is_empty() {
                if slug.len() >= MAX_RULE_ID_SLUG_CHARS {
                    needs_hash = true;
                    break;
                }
                slug.push('-');
                prev_dash = true;
            }
        }
    }
    (slug.trim_matches('-').to_string(), needs_hash)
}

/// Preserve valid SwayNC rule IDs verbatim; normalize empty, oversized, or Bidi/control keys into
/// a collision-resistant ASCII ID within `MAX_NOTIFICATION_RULE_ID_BYTES`.
pub(super) fn sanitize_swaync_rule_id(raw_key: &str) -> String {
    let is_safe = !raw_key.is_empty()
        && raw_key.len() <= MAX_NOTIFICATION_RULE_ID_BYTES
        && !raw_key
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c));
    if is_safe {
        return raw_key.to_string();
    }
    let h = fnv1a_hash_str(raw_key);
    let (slug, _) = bounded_ascii_slug(raw_key.trim());
    if slug.is_empty() {
        format!("swaync-rule-{h:016x}")
    } else {
        format!("swaync-{slug}-{h:08x}")
    }
}
