//! Layer-Shell hotplug binding, double-buffered `KeyboardMode` coalescing, frame-clock-aware
//! deferred offscreen unmap, sibling overlay exclusion, and compositor blur synchronization.
//!
//! - **Submodule layout**:
//!   - `policy.rs` — Pure timing constants and GTK-display-independent decision helpers for
//!     sequence guards, burst deferral, frame-clock wait ceilings, unrealize gating, and
//!     `KeyboardMode` release-before-grab ordering.
//!   - `presentation.rs` — Transition recording, `present_layer_surface`, coalesced
//!     `KeyboardMode` flushing, `prepare_retire_layer_surface*`, and `close_sibling_overlays`.
//!   - `deferred_unmap.rs` — `pending_unmaps` tracking, next-idle empty `wl_region` click-through
//!     masking, `WeakRef`-guarded deferred unmap retries, deferred `WidgetExt::unrealize`, GL
//!     DMA-BUF reclamation, and coalesced `malloc_trim(0)`.
//!   - `hotplug_blur.rs` — GDK monitor hotplug/DPMS rebinding, island hover timer cancellation,
//!     and compositor blur synchronization across rail and overlay windows.
//!   - `tests.rs` — Focused unit tests for the pure state-machine and ordering helpers.
//! - **Scope boundary**: Does NOT own `set_surface_visibility` / Studio `Mod+I`
//!   ([`super::studio_visibility`]) or polling timers ([`super::timers_and_flush`]).
//! - **Concurrency invariant**: Runs exclusively on the GTK4 main thread via
//!   `Rc<RefCell<ShellCoordinator>>`. Every `RefCell` borrow MUST be dropped before scheduling
//!   idle/timeout callbacks or calling `WidgetExt::unrealize`.

mod deferred_unmap;
mod hotplug_blur;
mod policy;
mod presentation;

#[cfg(test)]
mod tests;
