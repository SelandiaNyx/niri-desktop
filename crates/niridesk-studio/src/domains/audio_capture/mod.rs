//! Domain 4 — Modular 4-Sub-Tab Audio, Codec, Anti-Crackle & Media Capture Workspace
//! (`StudioTab::AudioCapture`):
//!
//! Thin facade assembling Domain 4 as a 4-sub-tab segmented workspace (`build_subtab_workspace`)
//! while preserving `build_audio_capture_domain` signature 100% compatible with `window.rs` and
//! re-exporting shared `pub(super)` helpers so sibling sub-tab modules stay decoupled:
//! 1. Sub-tab `"devices"` (`设备与配置文件` / `Devices & Profiles`, `devices_profiles/`):
//!    - `"audio-master"`, `"audio-card-profiles"`, `"audio-echo-cancel"`.
//! 2. Sub-tab `"mixer"` (`混音与防爆音护盾` / `Mixer & Anti-Crackle`, `mixer_guard/`):
//!    - `"audio-input-quantum"`, `"audio-mixer"`.
//! 3. Sub-tab `"capture"` (`截图与硬件录屏` / `Capture & Recording`, `capture_record/`,
//!    `screencast_control.rs`, `media_privacy_ui.rs`):
//!    - `"capture-center"`, `"capture-dynamic-cast"`, `"audio-privacy-shield"`.
//! 4. Sub-tab `"ocr-colors"` (`识字与取色历史` / `OCR & Color Swatches`, `ocr_colors/`):
//!    - `"capture-ocr-swatches"`.
//!
//! Internal facade submodules extracted from this file:
//! - `shared_state.rs`: `AudioDomainShared`, level/over-amp visuals, clamping & context badge.
//! - `row_helpers.rs`: compact mute toggles, icon pills, ellipsizing dropdowns & note rows.
//! - `workspace.rs`: sub-tab metadata, card registration & `runtime.audio.subscribe()` wiring.
//! - `tests.rs`: pure offline unit tests.
//!
//! - **Does NOT own**: `domains/mod.rs`, `window.rs`, `search_jump.rs`, or `niridesk-sys` backends.
//! - **Fault-isolation & lifecycle**: Each sub-tab owns an isolated `ScrolledWindow` registered via
//!   `coord.register_card_in_subtab`; `workspace.rs` clears listener hooks and aborts the snapshot
//!   subscription on `outer_scroller.connect_destroy`.

mod capture_record;
mod devices_profiles;
mod guard_review;
pub(super) use guard_review::review_home_usb;
mod media_privacy_ui;
mod mixer_guard;
mod ocr_colors;
mod routing_action;
mod row_helpers;
mod screencast_control;
mod shared_state;
mod workspace;

#[cfg(test)]
mod tests;

pub(super) use super::widgets_kit::build_compact_dropdown;
pub(super) use row_helpers::{
    MuteKind, append_row_caption, build_icon_pill, build_list_note_row,
    build_mute_button, build_mute_toggle, clear_list_after, set_switch_pointer, sync_mute_button,
};
pub(super) use shared_state::{
    AudioDomainShared, apply_mute_and_overamp_visuals, clamp_volume_percent,
};
pub use workspace::build_audio_capture_domain;
