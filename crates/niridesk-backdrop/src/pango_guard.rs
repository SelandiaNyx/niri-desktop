//! Re-entrant, drop-order-safe process mutex guard for PangoCairo / Cairo / FreeType calls.
//!
//! # Why This Exists
//! On Arch Linux (`pango 1.59`, `cairo 1.18`, `freetype2 2.14`), `pango_cairo_font_map_get_default`
//! installs a per-thread `PangoCairoFcFontMap` while Cairo and FreeType share process-global
//! scaled-font / `FT_Face` caches. Concurrent `create_layout` / `pixel_size` / `show_layout` /
//! `g_object_unref` calls across worker threads race inside `cairo_scaled_font_glyph_extents` and
//! crash with `SIGSEGV`.
//!
//! # Responsibilities
//! - Provides `!Send + !Sync` [`PangoCairoGuard`] with TLS re-entrancy counting so nested or
//!   non-LIFO overlapping layouts on the same thread never deadlock or release the mutex early.
//! - Provides [`ScopedPangoLayout`], storing `pango::Layout` **before** [`PangoCairoGuard`] so
//!   `g_object_unref` always executes while the process mutex is still held.
//!
//! # Non-Responsibilities
//! - Does NOT replace GTK main-thread affinity or manage Wayland / Cairo surface lifetimes.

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
pub struct PangoCairoGuard {
    _not_send_sync: PhantomData<*mut ()>,
}

impl PangoCairoGuard {
    /// Acquire the process-wide PangoCairo lock on the calling thread (re-entrant).
    ///
    /// Never holds the `RefCell` borrow across `Mutex::lock()` to keep panic unwinding clean.
    pub fn acquire() -> Self {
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
/// Field declaration order is load-bearing: `layout` MUST appear before `_guard` so Rust drops
/// (`g_object_unref`) the `PangoLayout` while the process mutex is still held.
pub struct ScopedPangoLayout {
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

#[cfg(test)]
mod tests {
    use super::PangoCairoGuard;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn reentrant_non_lifo_drop_holds_lock_until_last_guard_drops() {
        let guard_a = PangoCairoGuard::acquire();
        let guard_b = PangoCairoGuard::acquire();
        drop(guard_a);

        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _worker = PangoCairoGuard::acquire();
            let _ = tx.send(());
        });

        assert!(
            rx.recv_timeout(Duration::from_millis(80)).is_err(),
            "mutex must stay held while guard_b is still alive"
        );
        drop(guard_b);
        assert!(
            rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "worker thread must acquire mutex once last guard drops"
        );
        assert!(handle.join().is_ok());
    }

    #[test]
    fn panic_unwind_releases_guard_cleanly() {
        let res = std::panic::catch_unwind(|| {
            let _outer = PangoCairoGuard::acquire();
            let _inner = PangoCairoGuard::acquire();
            panic!("simulated unwind");
        });
        assert!(res.is_err());

        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _worker = PangoCairoGuard::acquire();
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
        assert!(handle.join().is_ok());
    }
}
