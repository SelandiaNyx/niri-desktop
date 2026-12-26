//! Pure volume/gain clamping and Bidi/control-safe display sanitization for `routing_card`.
//!
//! - **Owns**: Over-amplification bounds ([`MASTER_BASE_MAX_PERCENT`], [`MASTER_OVERAMP_MAX_PERCENT`],
//!   [`MIC_MAX_PERCENT`]), [`master_max_percent`], [`clamp_level_percent`],
//!   [`sanitize_display_text`], and [`format_device_display_name`].
//! - **Does NOT own**: GTK widgets, async audio IPC, or raw PipeWire/Pulse sink/source identifiers
//!   (`sink.name` / `src.name` remain untouched so routing commands always target the exact node).
//! - **Safety**: Pure, zero `unsafe`, zero panicking paths. Collapses `\r`, `\n`, `\t`, and
//!   non-control whitespace into a single ASCII space **before** checking `is_control()` so line
//!   breaks and tabs remain word separators while Bidi spoofing marks and C0/C1 controls vanish.

use niridesk_ipc::UiLocale;

use crate::i18n_helpers::localize_audio_device_name;

/// Standard upper bound for master output volume when 150% over-amplification is disabled.
pub(super) const MASTER_BASE_MAX_PERCENT: u16 = 100;

/// Upper bound for master output volume when 150% over-amplification is enabled.
pub(super) const MASTER_OVERAMP_MAX_PERCENT: u16 = 150;

/// Upper bound for default microphone input gain slider.
pub(super) const MIC_MAX_PERCENT: u16 = 120;

/// Maximum displayed character count (including trailing `'…'`) for device descriptions.
pub(super) const DEVICE_DISPLAY_MAX_CHARS: usize = 128;

/// Resolve the active master output volume ceiling for the current over-amplification toggle state.
pub(super) const fn master_max_percent(overamp_enabled: bool) -> u16 {
    if overamp_enabled {
        MASTER_OVERAMP_MAX_PERCENT
    } else {
        MASTER_BASE_MAX_PERCENT
    }
}

/// Clamp a raw floating-point volume or microphone gain percentage to `0..=max_percent`.
///
/// Non-finite inputs (`NaN`, `+inf`, `-inf`) always fall back to `0` rather than jumping the
/// slider or blasting speakers to the ceiling.
pub(super) fn clamp_level_percent(raw: f64, max_percent: u16) -> u16 {
    if !raw.is_finite() {
        return 0;
    }
    raw.round().clamp(0.0, f64::from(max_percent)) as u16
}

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format controls that
/// bypass `char::is_control()` and can spoof visual text ordering inside GTK labels, tooltips, or
/// accessible names.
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

/// Sanitize untrusted PipeWire/BlueZ/USB display text for single-line GTK labels and tooltips.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs to a single ASCII space
///   **before** checking `is_control()`.
/// - Strips Unicode Bidi/invisible format controls (`U+061C`, `U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and remaining C0/C1 control
///   characters.
/// - Trims leading/trailing ASCII spaces and truncates to at most `max_chars` scalar values
///   ending with `'…'`, trimming any trailing space immediately before `'…'`.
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

/// Sanitize a raw sink/source description for display and delegate empty results to
/// [`localize_audio_device_name`] so control-only or Bidi-only descriptions produce a clean
/// single-language fallback label instead of a blank row.
pub(super) fn format_device_display_name(
    raw_desc: &str,
    is_input: bool,
    idx: usize,
    locale: UiLocale,
) -> String {
    let safe_desc = sanitize_display_text(raw_desc, DEVICE_DISPLAY_MAX_CHARS);
    localize_audio_device_name(&safe_desc, is_input, idx, locale)
}
