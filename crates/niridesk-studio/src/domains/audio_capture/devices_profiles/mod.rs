//! Domain 4 Submodule (Sub-tab 1 `"devices"`) — Output/Input Device Routing, 150% Over-Amp,
//! Audio Card Profile Switcher (`LDAC`, `AAC`, `SBC-XQ`, Pro Audio, HDMI/DP), and PipeWire
//! Built-in WebRTC Echo-Cancel / Noise Suppression Guard.
//!
//! - **Owns**: Thin module facade exporting `devices_profiles/{routing_card,card_profiles,echo_cancel}`
//!   and `tests`.
//! - **Does NOT own**: PipeWire clock quantum / USB anti-XRUN guard or per-app stream mixing
//!   (`mixer_guard.rs`), or screenshots/recording/OCR (`capture_record.rs`, `ocr_colors.rs`).

mod card_profiles;
mod echo_cancel;
mod routing_card;

#[cfg(test)]
mod tests;

pub(super) use card_profiles::build_card_profiles_card;
pub(super) use echo_cancel::build_echo_cancel_card;
pub(super) use routing_card::build_devices_routing_card;
