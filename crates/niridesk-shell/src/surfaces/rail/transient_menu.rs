//! One owner per standalone rail menu. GTK close requests, menu actions,
//! replacements and owner teardown all retire the same window at most once.
//! Ordinary rail islands and anchored popovers have different lifetimes.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::OnceLock;

use gtk4::prelude::*;
use gtk4_layer_shell::LayerShell;

use crate::surfaces::retire_and_destroy_transient_window;

#[derive(Default)]
pub(super) struct TransientMenu {
    current: Rc<RefCell<Option<gtk4::Window>>>,
}

impl TransientMenu {
    pub(super) fn is_open(&self) -> bool {
        self.current.borrow().is_some()
    }

    pub(super) fn dismiss(&self) {
        // Focus and close signals can run inside unmap. Empty the slot and
        // release the RefMut before calling GTK, even during owner teardown.
        if let Some(window) = self.current.take() {
            retire_and_destroy_transient_window(window);
        }
    }

    pub(super) fn dismiss_after_dispatch(&self) {
        if let Some(window) = self.current.take() {
            retire_detached(window);
        }
    }

    /// Bind before making the window visible. A late signal from a previous
    /// menu must neither destroy the replacement nor retire the old menu twice.
    pub(super) fn attach(&self, window: &gtk4::Window) -> Rc<dyn Fn()> {
        self.dismiss();
        self.current.replace(Some(window.clone()));
        let owner = Rc::downgrade(&self.current);
        let weak = window.downgrade();
        let close: Rc<dyn Fn()> = Rc::new(move || {
            let (Some(slot), Some(sender)) = (owner.upgrade(), weak.upgrade()) else {
                return;
            };
            let retiring = slot.borrow_mut().take_if(|current| current == &sender);
            if let Some(window) = retiring {
                retire_detached(window);
            }
        });
        let on_request = Rc::clone(&close);
        window.connect_close_request(move |_| {
            on_request();
            // The common layer initializer sets hide-on-close for persistent
            // views. Transients must release their owner and wait for an idle
            // frame before destruction, including on a regular XDG toplevel.
            glib::Propagation::Stop
        });
        if crate::wayland_bridge::layer_shell_supported() && window.is_layer_window() {
            forward_layer_close(window);
            // A removed output can make the original surface disappear
            // before its 'closed' event arrives. A transient menu has no
            // valid anchor to restore on the replacement monitor.
            let lost = Rc::clone(&close);
            window.connect_unrealize(move |_| lost());
        } else {
            // The layer initializer only installs this GTK 4.24.0–2 fix on
            // real layer windows. An XDG close can also leave an event-only
            // frame PREPARING and defer retirement until the retry ceiling.
            crate::surfaces::frame_clock::complete_event_only_frames(window);
        }
        close
    }
}

impl Drop for TransientMenu {
    fn drop(&mut self) {
        self.dismiss();
    }
}

/// gtk4-layer-shell 1.0–1.2 always forwarded zwlr_layer_surface_v1.closed
/// to GtkWindow. From 1.3 this is opt-in, e.g. when a monitor disappears.
/// Resolve the toggle at runtime so older libraries still load the shell.
fn forward_layer_close(window: &gtk4::Window) {
    type SetRespectClose = unsafe extern "C" fn(*mut gtk4::ffi::GtkWindow, glib::ffi::gboolean);
    static SET: OnceLock<Option<SetRespectClose>> = OnceLock::new();
    let Some(set) = *SET.get_or_init(|| {
        // SAFETY: The NUL-terminated name is static. gtk4-layer-shell is
        // already linked and remains loaded for the lifetime of the process.
        let symbol =
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"gtk_layer_set_respect_close".as_ptr()) };
        if symbol.is_null() {
            return None;
        }
        // SAFETY: gtk4-layer-shell.h declares exactly
        // void gtk_layer_set_respect_close(GtkWindow *, gboolean).
        Some(unsafe { std::mem::transmute::<*mut libc::c_void, SetRespectClose>(symbol) })
    }) else {
        return;
    };
    // SAFETY: Called on the GTK thread, with a live layer window borrowed
    // for this call. The setter retains neither the pointer nor any closure.
    unsafe { set(window.as_ptr(), glib::ffi::GTRUE) };
}

// Monitor invalidation can synchronously unrealize and remap the same GtkWindow.
// Hiding it from a nested focus-loss signal would invalidate that final map.
// Block input now, retire only this detached window after dispatch, and never
// consult the slot in the idle, which could already refer to a successor.
fn retire_detached(window: gtk4::Window) {
    window.set_can_target(false);
    glib::idle_add_local_once(move || retire_and_destroy_transient_window(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_request_releases_only_its_owner_and_can_run_twice() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let menu = TransientMenu::default();
            let first = gtk4::Window::new();
            first.set_hide_on_close(true);
            let stale = menu.attach(&first);
            assert!(menu.is_open());
            assert!(first.emit_by_name::<bool>("close-request", &[]));
            assert!(!menu.is_open());
            assert!(!first.can_target());
            assert!(first.opacity() > 0.0);

            // Open again and deliver another close before GTK has dispatched
            // the previous idle. Its target must remain the first window.
            let next = gtk4::Window::new();
            let close = menu.attach(&next);
            stale();
            assert!(first.emit_by_name::<bool>("close-request", &[]));
            assert!(menu.is_open() && next.can_target());
            let context = glib::MainContext::default();
            for _ in 0..64 {
                if first.opacity() == 0.0 {
                    break;
                }
                context.iteration(false);
            }
            assert_eq!(first.opacity(), 0.0);
            assert!(menu.is_open() && next.can_target());
            drop(menu);
            assert!(!next.can_target());
            close();
        });
    }

    #[test]
    fn replacement_releases_borrow_before_synchronous_signals() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let owner = TransientMenu::default();
            let first = gtk4::Window::new();
            let close = owner.attach(&first);
            let invoked = Rc::new(std::cell::Cell::new(false));
            let called = invoked.clone();
            first.connect_can_target_notify(move |_| {
                called.set(true);
                close();
            });
            let next = gtk4::Window::new();
            let close_next = owner.attach(&next);
            assert!(invoked.get());
            assert!(owner.is_open() && next.can_target());
            close_next();
            close_next();
            assert!(!owner.is_open());
        });
    }
}
