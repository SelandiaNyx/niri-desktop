//! Re-entrant, drop-order-safe process mutex guard for PangoCairo / Cairo / FreeType calls.
//!
//! Kept local to `niridesk-capture` so this crate adds no dependency on `niridesk-backdrop`
//! while serializing font-cache access identically across concurrent worker/test threads.
//!
//! # Invariants
//! - [`PangoCairoGuard`] is `!Send + !Sync` and re-entrant via TLS reference counting.
//! - [`ScopedPangoLayout`] declares `layout` **before** `_guard` so `g_object_unref` runs while
//!   the process mutex is still held.

use std::cell::RefCell;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::{Mutex, MutexGuard, PoisonError};

static PANGO_CAIRO_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static PANGO_TLS: RefCell<(usize, Option<MutexGuard<'static, ()>>)> =
        const { RefCell::new((0, None)) };
}

/// `!Send + !Sync` re-entrant guard serializing PangoCairo/Cairo/FreeType font-cache access.
pub(crate) struct PangoCairoGuard {
    _not_send_sync: PhantomData<*mut ()>,
}

impl PangoCairoGuard {
    /// Acquire the process-wide PangoCairo lock on the calling thread (re-entrant).
    pub(crate) fn acquire() -> Self {
        let already_held = PANGO_TLS.with(|slot| {
            let mut state = slot.borrow_mut();
            if state.0 > 0 {
                state.0 = state.0.saturating_add(1);
                true
            } else {
                false
            }
        });
        if !already_held {
            let guard = PANGO_CAIRO_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            PANGO_TLS.with(|slot| {
                let mut state = slot.borrow_mut();
                state.0 = 1;
                state.1 = Some(guard);
            });
        }
        Self {
            _not_send_sync: PhantomData,
        }
    }
}

impl Drop for PangoCairoGuard {
    fn drop(&mut self) {
        let released = PANGO_TLS.with(|slot| {
            let mut state = slot.borrow_mut();
            if state.0 > 1 {
                state.0 -= 1;
                None
            } else {
                state.0 = 0;
                state.1.take()
            }
        });
        drop(released);
    }
}

/// Owned `pango::Layout` paired with a [`PangoCairoGuard`].
///
/// `layout` MUST precede `_guard` so `g_object_unref` runs while the lock is held.
pub(crate) struct ScopedPangoLayout {
    layout: pango::Layout,
    _guard: PangoCairoGuard,
}

impl ScopedPangoLayout {
    pub(crate) fn new(layout: pango::Layout, guard: PangoCairoGuard) -> Self {
        Self {
            layout,
            _guard: guard,
        }
    }
}

impl Deref for ScopedPangoLayout {
    type Target = pango::Layout;

    fn deref(&self) -> &Self::Target {
        &self.layout
    }
}

impl AsRef<pango::Layout> for ScopedPangoLayout {
    fn as_ref(&self) -> &pango::Layout {
        &self.layout
    }
}
