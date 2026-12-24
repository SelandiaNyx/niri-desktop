//! PipeWire / PulseAudio Audio Card Profile Switcher, Bluetooth Codec Engine &
//! Built-in WebRTC Echo-Cancel / Noise Suppression Drop-in Guard.
//!
//! - **Submodule layout**:
//!   - `cards.rs` — Bus/codec classification, identifier validation, JSON parser, and `libpulse`
//!     card enumeration / profile switching.
//!   - `echo_cancel.rs` — Isolated `52-niridesk-echo-cancel.conf` WebRTC drop-in renderer/parser/
//!     writer, PipeWire plugin & EasyEffects read-only detectors, and `try-restart` applier.
//!   - `tests.rs` — Unit tests for cards JSON, Bluetooth codecs, validation, and drop-in roundtrips.
//! - **Does NOT own**: Sink/source/stream volume mixing or quantum control (`audio/`), nor
//!   WirePlumber USB high-sample-rate & Wine buffer floor guards (`audio_guard.rs`).

mod cards;
mod echo_cancel;

#[cfg(test)]
mod tests;

pub use self::cards::*;
pub use self::echo_cancel::*;

/// Relative path under `$XDG_CONFIG_HOME` for the isolated PipeWire echo-cancel drop-in.
pub const PIPEWIRE_ECHO_CANCEL_REL: &str = "pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf";

/// Deterministic PipeWire virtual node names exposed by `52-niridesk-echo-cancel.conf`.
pub const NIRIDESK_ECHO_CANCEL_SOURCE_NAME: &str = "niridesk_echo_cancel_source";
pub const NIRIDESK_ECHO_CANCEL_SINK_NAME: &str = "niridesk_echo_cancel_sink";
