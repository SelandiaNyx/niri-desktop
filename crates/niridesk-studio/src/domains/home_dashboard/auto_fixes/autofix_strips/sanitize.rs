//! Pure display sanitization and text formatters for Home Card 1 attention strips.
//!
//! - **Owns**: [`sanitize_display_text`], bounded character limits, and formatters for
//!   `.pacnew`/`.pacsave` sample path summaries, wireless permission device lists, and wireless
//!   remediation toast errors.
//! - **Does NOT own**: GTK widgets, async scans, Polkit calls, or raw audit finding IDs /
//!   deep-jump targets (those stay untouched verbatim in classifiers and navigation closures).
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths. Collapses `\r`, `\n`,
//!   `\t`, and non-control whitespace **before** checking `is_control()` so line-breaking controls
//!   normalize to single spaces while Bidi spoofing marks, zero-width formatters, BOM (`U+FEFF`),
//!   and C0/C1 controls are stripped, and trims trailing spaces immediately before `'…'` on
//!   truncation.

use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) per `.pacnew`/`.pacsave` path.
pub(super) const PACNEW_PATH_MAX_CHARS: usize = 96;
/// Maximum displayed character count (including trailing `'…'`) per wireless peripheral name.
pub(super) const WIRELESS_NAME_MAX_CHARS: usize = 64;
/// Maximum displayed character count (including trailing `'…'`) for toast error payloads.
pub(super) const TOAST_ERROR_MAX_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi overrides/isolates/marks, zero-width formatters
/// (`ZWSP`/`ZWNJ`/`ZWJ`/`WJ`), and BOM (`U+FEFF`) that can spoof visual order or hide
/// invisible characters inside GTK labels, tooltips, or toast notifications.
const fn is_bidi_format_char(c: char) -> bool {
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

/// Sanitize untrusted external text (paths, device descriptors, OS/Polkit stderr) for safe
/// single-line display inside GTK labels, tooltips, or toast notifications.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace runs into a single ASCII
///   space **before** filtering `is_control()`, trimming leading and trailing spaces.
/// - Strips Unicode Bidi overrides/isolates/marks, zero-width formatters, and BOM
///   (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`)
///   and remaining C0/C1 control characters.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            prev_space = true;
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let need_space = prev_space && !cleaned.is_empty();
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            cleaned.push(' ');
            out_len += 1;
        }
        cleaned.push(c);
        out_len += 1;
        prev_space = false;
    }

    if !truncated {
        return cleaned;
    }

    while out_len >= max_chars && cleaned.pop().is_some() {
        out_len -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

/// Format bounded, sanitized `.pacnew`/`.pacsave` sample paths with optional `(+N)` overflow.
///
/// Returns `None` when no non-empty sanitized paths remain so the caller hides the sample label.
pub(super) fn format_pacnew_samples_text(
    sample_paths: &[String],
    extra_count: usize,
) -> Option<String> {
    let cleaned: Vec<String> = sample_paths
        .iter()
        .map(|p| sanitize_display_text(p, PACNEW_PATH_MAX_CHARS))
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let joined = cleaned.join(", ");
    if extra_count > 0 {
        Some(format!("{joined} (+{extra_count})"))
    } else {
        Some(joined)
    }
}

/// Format bounded, sanitized wireless peripheral names requiring udev read permissions.
///
/// Returns `None` when no non-empty sanitized names remain so the caller omits the device label.
pub(super) fn format_wireless_perm_devices(names: &[&str]) -> Option<String> {
    let cleaned: Vec<String> = names
        .iter()
        .map(|n| sanitize_display_text(n, WIRELESS_NAME_MAX_CHARS))
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.join(", "))
    }
}

/// Format a sanitized single-language toast message for wireless readiness fix errors.
pub(super) fn format_wireless_fix_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_display_text(err, TOAST_ERROR_MAX_CHARS);
    match (loc, safe.is_empty()) {
        (UiLocale::ZhCn, true) => "修复未能完成：未知错误".to_string(),
        (UiLocale::ZhCn, false) => format!("修复未能完成：{safe}"),
        (UiLocale::EnUs, true) => "The fix did not complete: unknown error".to_string(),
        (UiLocale::EnUs, false) => format!("The fix did not complete: {safe}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_all_canonical_invisible_bidi_and_bom_chars() {
        let hostile = concat!(
            "\u{FEFF}A\u{200B}B\u{200C}C\u{200D}D\u{2060}E",
            "\u{061C}\u{200E}\u{200F}",
            "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
            "\u{2066}\u{2067}\u{2068}\u{2069}",
            "\0\x07\x1B\x7F\u{0085}\u{009B}F",
        );
        assert_eq!(sanitize_display_text(hostile, 64), "ABCDEF");
        for ch in [
            '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
            '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}', '\u{FEFF}',
        ] {
            assert!(is_bidi_format_char(ch));
        }
    }

    #[test]
    fn invisible_chars_yield_empty_and_do_not_count_toward_cap() {
        let invisible_only = concat!(
            " \r\n\t\u{00A0}",
            "\u{FEFF}\u{200B}\u{200C}\u{200D}\u{2060}",
            "\u{061C}\u{200E}\u{200F}\u{202E}\u{2066}\u{2069}",
            "\0\x07\u{0085}\u{009F} ",
        );
        assert_eq!(sanitize_display_text(invisible_only, 64), "");
        assert_eq!(
            sanitize_display_text("\u{FEFF}ab\u{200B}cd\u{200C}ef\u{200D}\u{2060}", 6),
            "abcdef"
        );
        assert_eq!(
            sanitize_display_text("abcd\u{200B} ef\u{FEFF}gh", 6),
            "abcd…"
        );
    }

    #[test]
    fn formatters_strip_zero_width_wj_and_bom_before_fallback() {
        let invisible = "\u{FEFF}\u{200B}\u{200C}\u{200D}\u{2060}\u{061C}\u{202E}\0\r\n ";
        assert_eq!(format_pacnew_samples_text(&[invisible.to_string()], 0), None);
        assert_eq!(
            format_wireless_perm_devices(&["\u{FEFF}Razer\u{200B}\u{2060} Viper\u{200D}"]),
            Some("Razer Viper".to_string())
        );
        assert_eq!(
            format_wireless_fix_error(invisible, UiLocale::ZhCn),
            "修复未能完成：未知错误"
        );
        assert_eq!(
            format_wireless_fix_error(invisible, UiLocale::EnUs),
            "The fix did not complete: unknown error"
        );
    }
}
