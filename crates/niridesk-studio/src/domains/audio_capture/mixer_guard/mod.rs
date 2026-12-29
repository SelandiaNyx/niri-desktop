//! Domain 4 Submodule (Sub-tab 2 `"mixer"`) — PipeWire Low-Latency Clock Quantum,
//! Universal High-Rate USB & Wine Anti-Crackle Guard, and Per-Application Stream Mixer.
//!
//! ## Submodules
//! - [`quantum_card`]: `"audio-input-quantum"` clock quantum segmented control & anti-crackle guard.
//! - [`stream_mixer`]: `"audio-mixer"` live per-application playback stream mixer (`spawn_scoped`
//!   refresh + weak-guarded 150 ms volume debounce).
//! - [`formatters`]: localized badge/caption/tooltip formatting helpers.
//! - [`tests`]: pure formatting and single-language copy audits.
//!
//! ## Does NOT Own
//! - Output/input device routing, card profiles, or echo-cancel (`devices_profiles/`), nor
//!   screenshots/recording/OCR (`capture_record/`, `ocr_colors/`).

mod formatters;
mod clock_view;
mod quantum_card;
mod stream_mixer;
#[cfg(test)]
mod tests;

pub(super) use quantum_card::build_quantum_guard_card;
pub(super) use stream_mixer::build_stream_mixer_card;
