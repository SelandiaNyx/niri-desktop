//! Spatial GTK4 4.24 + `gtk4-layer-shell` 1.3 surfaces for `niridesk-shell`:
//! - [`rail`]: Docked `Spatial Rail` (`niridesk-rail`, 4-way `DockEdge`, Niri workspaces + running apps dock, clock, SNI tray, recording pill)
//! - [`quick_deck`]: Edge-anchored `Quick Control Deck` (`niridesk-deck`, `KeyboardMode::Exclusive`, sliders, 2×3 bento, MPRIS, telemetry)
//! - [`dynamic_island`]: Center-anchored expandable `Dynamic Island` (`niridesk-island`, hover-expand + click-toggle MPRIS media controls, interactive scrubber, state-adaptive ±15s seek / prev-next)
//! - [`omniray`]: Floating `Omni-Ray` (`niridesk-omniray`, `KeyboardMode::Exclusive`, `760×480` Apps / Clipboard / Windows / Calc + live preview)
//! - [`notifications`]: `Notification & Calendar Drawer` (`niridesk-notifications`, `KeyboardMode::Exclusive`, full keyboard nav + calendar + history)
//! - [`ai_drawer`]: Native `AI Assistant Drawer` (`niridesk-ai`, `KeyboardMode::Exclusive`, multi-turn SQLite sessions + SSE/NDJSON streaming)
//! - [`toast`]: Screencast-blocked hover-pausable `Toast Overlay` (`niridesk-toast`, `KeyboardMode::None`)
//! - [`osd`]: Click-through non-focus-stealing `Micro-OSD` (`niridesk-osd`, `KeyboardMode::None` + `0×0` Cairo input region)
//! - [`wallpaper`]: Native GPU crossfade `Wallpaper Layer` (`niridesk-wallpaper`, `420ms` `GtkStack` crossfade)
//! - [`power`]: Tactile 5-card `Power Overlay` (`niridesk-power`, `KeyboardMode::Exclusive`)
//! - [`polkit`]: Native `Polkit Authentication Dialog` (`niridesk-polkit`, `KeyboardMode::Exclusive`)
//! - [`passkey`]: Screencast-blocked Passkey / SSH-SK User Verification Prompt (`niridesk-passkey`, `KeyboardMode::Exclusive`)
//!
//! Shared Layer-Shell lifecycle helpers live in sibling submodules:
//! - `frame_clock`: incomplete/`GDK_FRAME_PREPARING` detection, tooltip disarm, idle unmap & popup retirement.
//! - `anchoring_and_focus`: monitor binding, 4-edge anchoring, weak-ref focus grabs & revealer transitions.
//! - `tree_and_icons`: widget tree inspection, copy auditing, container clearing & icon theme fallbacks.
//! - `pixbuf_rgba`: shared checked 1/2/3/4-channel `Pixbuf` -> RGBA8 decoder with bounded file guard.

pub mod ai_drawer;
mod anchoring_and_focus;
pub mod dynamic_island;
mod frame_clock;
pub(crate) mod live_text;
pub(crate) mod mpris_shared;
pub mod notifications;
pub mod omniray;
pub mod osd;
pub mod passkey;
mod pixbuf_rgba;
pub mod polkit;
pub mod power;
pub mod quick_deck;
pub mod rail;
pub mod toast;
mod tree_and_icons;
pub mod wallpaper;

#[cfg(test)]
mod tests;

pub use anchoring_and_focus::{
    FlyoutKind, anchor_dynamic_island, anchor_flyout_beside_rail, anchor_flyout_for_kind,
    anchor_flyout_for_kind_with_metrics, animate_revealer_close, animate_revealer_open,
    init_layer_window, install_reliable_focus_grab, resolve_monitor_height_px,
    resolve_primary_gdk_monitor, sync_window_monitor, trigger_reliable_focus_grab,
};
pub(crate) use anchoring_and_focus::compute_rail_exclusive_zone_px;
#[cfg(test)]
pub(crate) use anchoring_and_focus::select_preferred_monitor_index;
pub use frame_clock::{
    disarm_window_tooltip_query, retire_and_destroy_transient_window,
    surface_has_incomplete_frame, surface_is_frame_preparing, unmap_window_when_frame_idle,
};
#[cfg(test)]
pub(crate) use pixbuf_rgba::pixbuf_rows_to_rgba_checked;
pub(crate) use pixbuf_rgba::{
    MAX_WALLPAPER_COLOR_FILE_BYTES, decode_file_to_rgba_bounded, pixbuf_to_rgba_checked,
};
pub use tree_and_icons::{
    clear_box_children, clear_listbox_rows, collect_widget_copy_strings, count_real_widgets,
    notification_bell_icon_name, perf_mode_icon_name, resolve_first_available_icon,
    wallpaper_icon_name,
};
