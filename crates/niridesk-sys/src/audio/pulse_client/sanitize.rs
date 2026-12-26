//! Single-line Bidi/control sanitization and length bounds for untrusted `libpulse` strings.
//!
//! - **What this file owns**: [`sanitize_audio_text`] and length constants for display/metadata
//!   fields arriving from PipeWire/PulseAudio sinks, sources, streams, cards, and server info.
//! - **Explicitly does NOT own**: Protocol identifier preservation (`sink.name`, `source.name`,
//!   `card.name`, `profile.name`), which must remain exact for `libpulse` lookup/mutation calls.
//! - **Security invariants**: Strips the canonical 17 Unicode Bidi/zero-width format characters
//!   (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`),
//!   collapses whitespace BEFORE `is_control()` so `\t`/`\n`/`\r` do not glue tokens, drops
//!   remaining control chars, trims trailing whitespace, and caps length in Unicode scalar values.

/// Maximum character length for user-facing audio descriptions, app names, media titles, and server names.
pub(in crate::audio) const MAX_AUDIO_DESC_CHARS: usize = 256;

/// Maximum character length for short audio metadata (`binary_name`, `icon_name`, `driver`, `bus_raw`, version).
pub(in crate::audio) const MAX_AUDIO_META_CHARS: usize = 128;

/// Return `true` for the canonical 17 Unicode Bidi control/isolate marks and zero-width format chars
/// (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
fn is_bidi_or_format_char(c: char) -> bool {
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

/// Strip Bidi/format and control characters, collapse whitespace into single ASCII spaces,
/// trim edges, and truncate to `max_chars` Unicode scalar values. Returns `None` if empty.
pub(in crate::audio) fn sanitize_audio_text(raw: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` because `\t`, `\n`, `\r`, `\x0B`, `\x0C` match both.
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

    while out.ends_with(' ') {
        out.pop();
    }
    (!out.is_empty()).then_some(out)
}
