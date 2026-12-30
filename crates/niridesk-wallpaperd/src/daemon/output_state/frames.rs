//! Own one Wayland frame callback per wallpaper surface. An occluded
//! surface may never receive done. Keep its callback across prepare and
//! abort as pacing only. A new receipt requires its own later swap.
//! Retiring an output must also destroy the local Wayland proxy.

use wayland_client::Proxy;
use wayland_client::protocol::wl_callback::WlCallback;

struct Pending {
    callback: WlCallback,
    receipt: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        // wl_callback has no destroy request. Destroying its local proxy
        // releases queue data when the surface disappears before done.
        // The backend checks the generation, so an already completed
        // callback or a reused numeric ID is harmless.
        if let Some(backend) = self.callback.backend().upgrade() {
            let _ = backend.destroy_object(&self.callback.id());
        }
    }
}

#[derive(Default)]
pub(in crate::daemon) struct Frames {
    pending: Option<Pending>,
    restore_once: bool,
}

impl Frames {
    pub(in crate::daemon) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(in crate::daemon) fn can_draw(&self) -> bool {
        !self.pending() || self.restore_once
    }

    /// A restoration may replace a speculative buffer immediately. It
    /// must not request a second callback while the first is outstanding.
    pub(in crate::daemon) fn pace(&mut self, animate: bool, request: impl FnOnce() -> WlCallback) {
        self.restore_once = false;
        if animate && !self.pending() {
            self.pending = Some(Pending {
                callback: request(),
                receipt: false,
            });
        }
    }

    pub(in crate::daemon) fn request_receipt(
        &mut self,
        request: impl FnOnce() -> WlCallback,
    ) -> bool {
        if self.pending() {
            return false;
        }
        self.restore_once = false;
        self.pending = Some(Pending {
            callback: request(),
            receipt: true,
        });
        true
    }

    pub(in crate::daemon) fn rollback(&mut self, mapped: bool) {
        if !mapped {
            // An unmapped layer cannot wait for an old frame to remap.
            self.retire();
        } else if let Some(frame) = self.pending.as_mut() {
            frame.receipt = false;
            self.restore_once = true;
        }
    }

    /// A matching ordinary callback only opens the gate for another draw.
    /// Unknown or retired callbacks must not consume a newer request.
    pub(super) fn finish(&mut self, proxy: &WlCallback) -> bool {
        if !self
            .pending
            .as_ref()
            .is_some_and(|frame| &frame.callback == proxy)
        {
            return false;
        }
        self.restore_once = false;
        self.pending.take().is_some_and(|frame| frame.receipt)
    }

    pub(in crate::daemon) fn retire(&mut self) {
        self.pending = None;
        self.restore_once = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::DaemonApp;
    use std::os::unix::net::UnixStream;
    use wayland_client::Connection;

    #[test]
    fn hidden_rollback_reuses_pacing_without_confirming_a_later_candidate() {
        let (socket, _server) = UnixStream::pair().unwrap();
        let connection = Connection::from_socket(socket).unwrap();
        let queue = connection.new_event_queue::<DaemonApp>();
        let callback = || connection.display().sync(&queue.handle(), 1);
        let mut frames = Frames::default();
        let old = callback();
        assert!(frames.request_receipt(|| old.clone()));
        for _ in 0..128 {
            frames.rollback(true);
            assert!(frames.can_draw());
            frames.pace(true, || panic!("duplicated frame callback"));
            assert!(!frames.can_draw());
            assert!(!frames.request_receipt(|| panic!("old frame still pending")));
        }
        assert!(old.is_alive());
        assert!(!frames.finish(&old));
        assert!(!old.is_alive() && frames.can_draw());
        let new = callback();
        assert!(frames.request_receipt(|| new.clone()));
        assert!(!frames.finish(&old));
        assert!(new.is_alive() && !frames.can_draw());
        connection.backend().destroy_object(&new.id()).unwrap();
        assert!(frames.finish(&new));
        assert!(!frames.finish(&new));
        assert!(frames.can_draw());
    }

    #[test]
    fn removed_and_withdrawn_surfaces_release_only_their_own_proxy() {
        let (socket, _server) = UnixStream::pair().unwrap();
        let connection = Connection::from_socket(socket).unwrap();
        let queue = connection.new_event_queue::<DaemonApp>();
        let mut frames = Frames::default();
        let peer = connection.display().sync(&queue.handle(), 2);
        for _ in 0..128 {
            let frame = connection.display().sync(&queue.handle(), 1);
            frames.pace(true, || frame.clone());
            assert!(!frames.finish(&peer));
            assert!(frame.is_alive());
            frames.rollback(false);
            assert!(frames.can_draw() && !frame.is_alive() && peer.is_alive());
        }
        frames.pace(true, || peer.clone());
        drop(frames);
        assert!(!peer.is_alive());
    }
}
