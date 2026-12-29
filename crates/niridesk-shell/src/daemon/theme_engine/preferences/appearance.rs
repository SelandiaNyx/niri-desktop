//! Revision-bound appearance reload for Studio. A correlated reply follows
//! the worker read and GTK projection. Never grant a general desktop reload,
//! write preferences again, or acknowledge a stale/preview request.

use super::{Desktop, Reply, document::LIMIT};
use crate::daemon::{ShellCoordinator, theme_engine::schedule_deferred_theme_housekeeping};
use niridesk_ipc::{DaemonResponse, ErrorCode};

impl ShellCoordinator {
    pub(in crate::daemon) fn queue_appearance(&mut self, revision: [u8; 32], reply: Reply) {
        if self.model.ephemeral || reply.0.is_none() {
            reply.rejected();
            return;
        }
        // Seal earlier edits before enqueueing a read on the same FIFO.
        // Subsequent edits advance the generation even when idempotent.
        let ticket = self.preferences.barrier();
        let accepted = self.model.store.port.submit(
            LIMIT * 2,
            move |_| Desktop::appearance(&niridesk_sys::state_root_dir(), Some(revision)),
            move |coord, snapshot| {
                let mut guard = coord.borrow_mut();
                if guard.model.ephemeral || !guard.preferences.reload.current(ticket) {
                    reply.rejected();
                    return;
                }
                let applied = snapshot.is_ok_and(|appearance| {
                    guard
                        .apply_prepared_theme(Default::default(), Some(appearance))
                        .is_ok()
                });
                drop(guard);
                if applied {
                    schedule_deferred_theme_housekeeping(coord);
                    reply.finish(DaemonResponse::Ack {
                        message: "appearance_loaded".into(),
                    });
                } else {
                    reply.finish(DaemonResponse::Error {
                        code: ErrorCode::InvalidArgument,
                        message: "appearance_reload_rejected".into(),
                    });
                }
            },
        );
        if !accepted {
            self.storage_busy();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Desktop;
    use niridesk_sys::AppearanceDocument;
    use std::fs;

    #[test]
    fn exact_read_ignores_other_domains_and_is_never_a_full_reload() {
        let root = niridesk_sys::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let path = root.join("appearance.json");
        fs::write(&path, r#"{"color_mode":"light","custom":1e999}"#).unwrap();
        for name in ["language.json", "night-light.json", "wallpaper.json"] {
            fs::write(root.join(name), "{}").unwrap();
        }
        let revision = AppearanceDocument::open_in(&root).unwrap().revision();
        let state = Desktop::appearance(&root, Some(revision)).unwrap();
        assert_eq!(state.app.color_mode, "light");
        assert!(!state.full_reload);
        assert!(state.night.is_none() && state.wallpaper.is_none() && state.language.is_none());
        assert!(!root.join("preference-history").exists());
        let next = root.join("replaced");
        fs::copy(&path, &next).unwrap();
        fs::rename(&next, &path).unwrap();
        assert!(Desktop::appearance(&root, Some(revision)).is_err());
    }
}
