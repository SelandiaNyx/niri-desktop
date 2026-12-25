//! Audio card bus/codec classification, identifier validation, and native `libpulse` card
//! enumeration / profile switching.
//!
//! - **Submodule layout**:
//!   - `types.rs` — Card, profile, and Bluetooth codec models with localized display labels.
//!   - `validate.rs` — Safe identifier validation and `set-card-profile` argument construction.
//!   - `parse.rs` — `pactl -f json list cards` parser, bus classifier, and deterministic sorting.
//!   - `probe.rs` — Native `libpulse` async card probe/switch wrappers and `PATH` binary lookup.
//!   - `tests.rs` — Focused unit tests for card types, validators, JSON helpers, and `PATH` lookup.
//! - **Does NOT own**: PipeWire echo-cancel drop-in management ([`super::echo_cancel`]) or raw
//!   `libpulse` FFI calls (`crate::audio::pulse_ops`).

mod parse;
mod probe;
mod types;
mod validate;

#[cfg(test)]
mod tests;

pub use self::parse::parse_pactl_cards_json;
pub(super) use self::probe::command_exists_in_path;
pub use self::probe::{probe_audio_cards, probe_audio_cards_status, set_card_profile};
pub use self::types::{
    AudioCardBus, AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, BluetoothCodecKind,
};
pub use self::validate::{build_set_card_profile_args, validate_card_name, validate_profile_name};
