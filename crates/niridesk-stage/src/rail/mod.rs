//! Modular optical rail subsystem for `niridesk-stage --role full`.
//!
//! Splits Milestone 3's rail architecture into focused, unit-testable submodules so `wayland_host.rs`
//! and `gpu_pipeline.rs` stay lean and maintainable (`AGENTS.md` Rule 3):
//! - [`icon_cache`]: Hash-incremental HiDPI RGBA8 tray/app icon cache (LRU 16 slots, scale-aware).
//! - [`layout`]: 5-island (`FloatingIslands`) & `UnifiedSpine` 4-edge layout + hit-boxes + UI draw lists.
//! - [`telemetry_cells`]: Instrument Strip (v3) 4-cell hardware/network telemetry layout emitter.
//! - [`input`]: Pointer hover, click/right-click, and `110ms`-throttled wheel -> `StageRailAction`.
//! - [`state`]: Live `StageRailController`, workspace slide spring, and strict Idle 0 FPS predicate.

pub mod gl_overlay;
pub mod icon_cache;
pub mod input;
pub mod layout;
pub mod state;
mod telemetry_cells;

pub use gl_overlay::RailUiOverlayPass;
pub use icon_cache::{
    CachedIconEntry, MAX_ICON_CACHE_SLOTS, PendingIconRequest, TrayIconCache, target_icon_phys_px,
};
pub use input::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, RailInputState};
pub use layout::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterAxis, RailMeterBar,
    RailSceneLayout, RailTextAlign, RailTextDraw, build_rail_scene_layout, rail_cross_thickness_px,
    rail_edge_margin_px,
};
pub use state::StageRailController;
