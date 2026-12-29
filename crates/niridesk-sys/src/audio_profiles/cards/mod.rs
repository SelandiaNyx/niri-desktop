//! Audio card bus/codec classification, identifier validation, and native `libpulse` card
//! enumeration / profile switching.
//!
//! - **Submodule layout**:
//!   - `types.rs` — Card, profile, and Bluetooth codec models with localized display labels.
//!   - `validate.rs` — Safe identifier validation and `set-card-profile` argument construction.
//!   - `parse.rs` — `pactl -f json list cards` parser, bus classifier, and deterministic sorting.
//!   - `probe.rs` — Asynchronous profiles and isolated PATH lookup for optional effects.
//!   - `review.rs` / `transaction.rs` — Server-bound review, confirmation, readback and undo.
//!   - `tests.rs` — Focused unit tests for card types, validators, JSON helpers, and `PATH` lookup.
//! - **Does NOT own**: PipeWire echo-cancel drop-in management ([`super::echo_cancel`]) or raw
//!   `libpulse` FFI calls (`crate::audio::pulse_ops`).

mod parse;
mod probe;
mod review;
mod transaction;
mod types;
mod validate;

#[cfg(test)]
mod tests;

pub use self::parse::parse_pactl_cards_json;
pub(super) use self::probe::command_exists_in_path;
pub use self::probe::{CardProfiles, probe_audio_cards, probe_audio_cards_status};
pub use self::review::{ProfileChange, ProfileEffect, ProfileIssue, ProfileReview};
pub(crate) use self::review::{CardIdentity, Catalog};
pub(crate) use self::transaction::ProfileBackend;
pub use self::types::{
    AudioCardBus, AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, BluetoothCodecKind,
};
pub use self::validate::{build_set_card_profile_args, validate_card_name, validate_profile_name};
