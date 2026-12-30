//! Unit tests for `timers_smart` using synthetic JSON/text fixtures and isolated temp directories.
//!
//! - **Owns**: Module facade and shared fixture (`ALL_17_BIDI_CHARS`) for
//!   `timers` and `smart_and_fstab` test submodules.
//! - **Does NOT own**: Production runtime probes or host-mutating actions.
//! - **Safety boundary**: Zero host mutations; all temporary directories are cleaned up at exit.

mod smart_and_fstab;
mod timers;

pub(super) const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];
