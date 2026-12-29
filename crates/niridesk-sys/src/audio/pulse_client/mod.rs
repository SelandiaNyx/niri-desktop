//! Safe RAII `libpulse` threaded-mainloop session replacing all `pactl` subprocess spawns.
//!
//! Decomposed into cohesive submodules under `crates/niridesk-sys/src/audio/pulse_client/`:
//! - `session`: RAII [`PulseSession`] connect/Drop, lock-ordered `wait_op_locked` with instant
//!   daemon-disconnect fail-fast, `server_info`, and `run_success_op`.
//! - `inventory`: pairing public rows with the live identities required by the mixer.
//! - `queries`: card list callbacks with bounded `profiles2` traversal.
//! - `sanitize`: canonical 17-char Bidi/control sanitization and length bounds for display text.
//! - `tests`: pure-Rust unit tests covering `cstring_checked`, `sanitize_audio_text`, and `classify_card_bus`.

mod inventory;
mod queries;
mod sanitize;
mod session;

#[cfg(test)]
mod tests;

pub(in crate::audio) use sanitize::{MAX_AUDIO_META_CHARS, sanitize_audio_text};
pub(crate) use session::PulseSession;
pub(super) use session::cstring_checked;
