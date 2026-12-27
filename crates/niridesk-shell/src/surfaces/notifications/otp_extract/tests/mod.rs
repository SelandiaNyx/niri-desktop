//! Focused unit tests for `otp_extract` submodules, split into:
//! - `patterns_and_locales`: bilingual cue tables, word boundaries, Unicode whitespace/control
//!   characters, token normalization, and false-positive trap guards.
//! - `security_and_bounds`: bounded `O(1)` head/tail scan windows, UTF-8 char-boundary safety,
//!   all 17 canonical Bidi/invisible code points, distance cutoffs, and Wave 42 security fixes.
//!
//! Pure Rust, zero GTK display requirement, zero hardcoded host paths, zero `env::set_var`.
//! Complements the broader bilingual integration tests in `notifications::tests`.

use super::cues::{CURRENCY_SUFFIXES, EN_STRONG_CUES, NON_OTP_ID_MARKERS, ZH_STRONG_CUES};
use super::scoring::{MAX_OTP_SCAN_BYTES, OTP_HEAD_WINDOW_BYTES, OTP_TAIL_WINDOW_BYTES};

mod patterns_and_locales;
mod security_and_bounds;

pub(super) type OtpCase = (&'static str, &'static str, Option<&'static str>);

/// Exact canonical 17 Unicode Bidi / invisible format code points.
pub(super) const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', // ARABIC LETTER MARK
    '\u{200B}', // ZERO WIDTH SPACE
    '\u{200C}', // ZERO WIDTH NON-JOINER
    '\u{200D}', // ZERO WIDTH JOINER
    '\u{200E}', // LEFT-TO-RIGHT MARK
    '\u{200F}', // RIGHT-TO-LEFT MARK
    '\u{202A}', // LEFT-TO-RIGHT EMBEDDING
    '\u{202B}', // RIGHT-TO-LEFT EMBEDDING
    '\u{202C}', // POP DIRECTIONAL FORMATTING
    '\u{202D}', // LEFT-TO-RIGHT OVERRIDE
    '\u{202E}', // RIGHT-TO-LEFT OVERRIDE
    '\u{2060}', // WORD JOINER
    '\u{2066}', // LEFT-TO-RIGHT ISOLATE
    '\u{2067}', // RIGHT-TO-LEFT ISOLATE
    '\u{2068}', // FIRST STRONG ISOLATE
    '\u{2069}', // POP DIRECTIONAL ISOLATE
    '\u{FEFF}', // ZERO WIDTH NO-BREAK SPACE / BOM
];

pub(super) const UNICODE_WHITESPACE_SAMPLES: [char; 13] = [
    '\r', '\n', '\t', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{202F}', '\u{205F}', '\u{3000}',
];

pub(super) const CONTROL_CHARS: [char; 6] = ['\x00', '\x07', '\x08', '\x1B', '\x1F', '\x7F'];

const _: () = {
    assert!(OTP_HEAD_WINDOW_BYTES > 0);
    assert!(OTP_TAIL_WINDOW_BYTES > 0);
    assert!(OTP_HEAD_WINDOW_BYTES + OTP_TAIL_WINDOW_BYTES == MAX_OTP_SCAN_BYTES);
    assert!(MAX_OTP_SCAN_BYTES == 2048);
    assert!(OTP_HEAD_WINDOW_BYTES == 1536);
    assert!(OTP_TAIL_WINDOW_BYTES == 512);
    assert!(!ZH_STRONG_CUES.is_empty());
    assert!(!EN_STRONG_CUES.is_empty());
    assert!(!NON_OTP_ID_MARKERS.is_empty());
    assert!(!CURRENCY_SUFFIXES.is_empty());
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(UNICODE_WHITESPACE_SAMPLES.len() == 13);
};
