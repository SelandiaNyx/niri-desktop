//! Shared constants, data types, and public API facade for the native
//! `org.freedesktop.Notifications` D-Bus server (`zbus` 6.6).
//!
//! - **Owns**: Module wiring, public re-exports preserving 100% `crate::notifications_dbus`
//!   compatibility, and shared wire/command/signal types.
//! - **Does NOT own**: Notification persistence, rule evaluation, or GTK UI rendering
//!   (`daemon::domain_pipelines::ingestion`, `surfaces::toast`, `surfaces::notifications`).
//! - **Safety**: Zero `unsafe`, zero production `.unwrap()`/`.expect()`, and all untrusted D-Bus
//!   strings, actions, hint maps, timeouts, and `image-data` structures are strictly bounded.

mod hints;
mod limits;
mod markup;
mod sanitize;
mod server;

#[cfg(test)]
mod tests;

pub use hints::{
    extract_category_hint, extract_desktop_entry_hint, extract_sync_tag, normalize_urgency_hint,
};
pub use limits::{
    MAX_BODY_CHARS, MAX_SUMMARY_CHARS, NOTIFICATIONS_BUS_NAME, NOTIFICATIONS_OBJECT_PATH,
};
pub use sanitize::{parse_dbus_actions, sanitize_notification_text};
pub use server::{NotificationsDbusObject, spawn_notifications_dbus_server};

use tokio::sync::oneshot;

/// A single incarnation of a notification, shared by the relay and GTK. A
/// replacement may reuse a numeric ID before an old toast's callback is dispatched.
/// Exactly one participant can end the live incarnation. Signal delivery still
/// goes through the regular D-Bus connection outside the UI thread.
#[derive(Clone, Debug, Default)]
pub struct NotificationLease(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl NotificationLease {
    pub(crate) fn active(&self) -> bool {
        !self.0.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn retire(&self) -> bool {
        !self.0.swap(true, std::sync::atomic::Ordering::AcqRel)
    }
}

/// Standard Freedesktop `NotificationClosed` reason codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum NotificationCloseReason {
    Expired = 1,
    DismissedByUser = 2,
    ClosedByCall = 3,
    Undefined = 4,
}

/// Sanitized incoming notification request forwarded from `zbus` onto the GTK main thread.
#[derive(Debug, Clone)]
pub struct IncomingDbusNotification {
    pub app_name: String,
    pub replaces_id: u32,
    pub sync_tag: Option<String>,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub category: String,
    pub desktop_entry: String,
    pub urgency: u8,
    pub actions: Vec<(String, String)>,
    pub expire_timeout_ms: i32,
}

/// Control messages sent from `org.freedesktop.Notifications` to the shell main loop.
pub enum DbusNotificationCommand {
    Notify {
        payload: Box<IncomingDbusNotification>,
        reply_tx: oneshot::Sender<u32>,
    },
    Close {
        id: u32,
        reply_tx: oneshot::Sender<bool>,
    },
}

/// Outbound D-Bus signals emitted from the shell UI back onto `org.freedesktop.Notifications`.
#[derive(Debug, Clone)]
pub enum OutboundNotificationSignal {
    Closed {
        id: u32,
        reason: NotificationCloseReason,
    },
    ActionInvoked {
        id: u32,
        action_key: String,
    },
}
