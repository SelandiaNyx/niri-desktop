//! Layer-Shell surface presentation/retirement, monitor hotplug reflow, compositor blur
//! synchronization, locale/dirty-surface refresh, and QuickDeck telemetry timer management.
//!
//! - **Submodule layout**:
//!   - `retire_unmap.rs` — Monitor hotplug rebind, `KeyboardMode` coalescing, frame-clock-aware
//!     deferred offscreen unmap + next-idle `wl_region` click-through masks, sibling exclusion, blur.
//!   - `studio_visibility.rs` — Locale/dirty-surface refresh, Omni-Ray visibility, Niri-aware
//!     Studio `Mod+I` / `open_studio_card` lifecycle, and `set_surface_visibility`.
//!   - `timers_and_flush.rs` — QuickDeck telemetry timer, Stage rail progress timer, and coalesced
//!     UI refresh flush.
//! - **Concurrency invariants**: Runs exclusively on the GTK4 main thread via
//!   `Rc<RefCell<ShellCoordinator>>`. Every `RefCell` mutable borrow MUST be dropped before
//!   scheduling idle/timeout flushes.

mod retire_unmap;
mod studio_visibility;
mod timers_and_flush;

pub(super) use self::timers_and_flush::schedule_coalesced_ui_flush;
