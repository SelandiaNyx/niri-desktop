//! Bounded background NDJSON event subscriber task for [`WallpaperdSession`].
//!
//! - **What this file owns**: `WallpaperdSession::ensure_subscriber`, spawning a single tokio
//!   task that forwards `VideoEof` and `ColorFieldUpdated` notifications and stores recent events
//!   in a bounded ring buffer (`MAX_WALLPAPERD_RECENT_EVENTS`).
//! - **Explicitly does NOT own**: Daemon spawning, `Load`, or shutdown (`lifecycle.rs`).
//! - **Fault-isolation & invariants**:
//!   - Skips connect if socket path fails `validate_runtime_socket_path`.
//!   - Stops cleanly on `ShuttingDown` or EOF/error from `WallpaperdSubscriber::next_event`.

use std::sync::Arc;

use niridesk_ipc::wallpaper::WallpaperEvent as WallpaperdEvent;

use super::sanitize::{
    MAX_WALLPAPERD_RECENT_EVENTS, WALLPAPERD_SUBSCRIBE_TIMEOUT, validate_runtime_socket_path,
};
use super::session::WallpaperdSession;

impl WallpaperdSession {
    pub(crate) async fn ensure_subscriber(&mut self) -> bool {
        if self.instance.is_none() {
            return false;
        }
        if validate_runtime_socket_path(&self.socket).is_err() {
            return false;
        }
        let client = self.client().with_timeout(WALLPAPERD_SUBSCRIBE_TIMEOUT);
        let Ok(mut subscriber) = client.subscribe().await else {
            return false;
        };

        // Subscribe while the new candidate is paused, then replace the
        // event slots. If connection, authentication or the handshake times
        // out, the committed video's subscriber remains untouched.
        self.reset_events();
        let pending_eof = Arc::clone(&self.pending_eof);
        let eof_notify = Arc::clone(&self.eof_notify);
        let latest_color_field = Arc::clone(&self.latest_color_field);
        let color_field_notify = Arc::clone(&self.color_field_notify);
        let recent_events = Arc::clone(&self.recent_events);

        self.sub_task = Some(tokio::spawn(async move {
            while let Ok(Some(event)) = subscriber.next_event().await {
                let is_shutdown = matches!(event, WallpaperdEvent::ShuttingDown);
                if let WallpaperdEvent::VideoEof { ref path, .. } = event {
                    if let Ok(mut slot) = pending_eof.lock() {
                        *slot = Some(path.clone());
                    }
                    eof_notify.notify_one();
                } else if matches!(event, WallpaperdEvent::ColorFieldUpdated { .. }) {
                    if let Ok(mut slot) = latest_color_field.lock() {
                        *slot = Some(event.clone());
                    }
                    color_field_notify.notify_one();
                }
                if let Ok(mut q) = recent_events.lock() {
                    while q.len() >= MAX_WALLPAPERD_RECENT_EVENTS {
                        q.pop_front();
                    }
                    q.push_back(event);
                }
                if is_shutdown {
                    break;
                }
            }
        }));
        true
    }
}
