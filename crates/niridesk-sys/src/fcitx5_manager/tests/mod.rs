//! Unit tests for `fcitx5_manager` (Bundles, IM Scan, Lossless Patchers & Isolated Presets).
//!
//! - **Owns**: Test module layout and shared bidi fixture constant for `fcitx5_manager`.
//! - **Does NOT own**: Live daemon mutations or host Fcitx5 config state.
//! - **Safety boundary**: Zero host mutations; tests operate on isolated temp directories.

mod hotkeys_and_theme;
mod profile_and_config;

const BIDI_ALL: &str = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
