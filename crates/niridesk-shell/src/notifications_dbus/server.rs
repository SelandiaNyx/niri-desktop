//! `org.freedesktop.Notifications` `zbus` interface object and session-bus server task.
//!
//! - **Owns**: `NotificationsDbusObject` and `spawn_notifications_dbus_server`.
//! - **Does NOT own**: SQLite archival, notification rules, or GTK toast lifecycle.
//! - **Safety**: Enforces bounded in-flight command backpressure via a `Semaphore` (preserving the
//!   `mpsc::UnboundedSender` public contract), bounded reply waits (`COMMAND_REPLY_TIMEOUT`),
//!   hint map limits, safe `image-data` dimension checks, and clamped `expire_timeout` values.

use std::collections::HashMap;
use std::env;
use std::sync::Arc;

use tokio::sync::{Semaphore, mpsc, oneshot};
use zbus::Connection;
use zbus::OwnedVariant;
use zbus::object_server::SignalEmitter;

use super::hints::{
    check_hints_limits, extract_category_hint, extract_desktop_entry_hint, extract_sync_tag,
    has_image_data_hint, normalize_urgency_hint, validate_image_data_hint,
};
use super::limits::{
    COMMAND_REPLY_TIMEOUT, MAX_APP_ICON_CHARS, MAX_APP_NAME_CHARS, MAX_BODY_CHARS,
    MAX_IN_FLIGHT_COMMANDS, MAX_RAW_APP_ICON_BYTES, MAX_RAW_APP_NAME_BYTES,
    MAX_RAW_BODY_BYTES, MAX_RAW_SUMMARY_BYTES, MAX_SUMMARY_CHARS, NOTIFICATIONS_BUS_NAME,
    NOTIFICATIONS_OBJECT_PATH, SESSION_BUS_CONNECT_TIMEOUT, clamp_expire_timeout_ms,
    truncate_str_to_bytes,
};
use super::sanitize::{
    parse_dbus_actions, sanitize_notification_single_line, sanitize_notification_text,
    sanitize_raw_wire_id,
};
use super::{
    DbusNotificationCommand, IncomingDbusNotification, NotificationCloseReason,
    OutboundNotificationSignal,
};

/// D-Bus object served at `/org/freedesktop/Notifications`.
pub struct NotificationsDbusObject {
    cmd_tx: mpsc::UnboundedSender<DbusNotificationCommand>,
    in_flight: Arc<Semaphore>,
}

impl NotificationsDbusObject {
    pub fn new(cmd_tx: mpsc::UnboundedSender<DbusNotificationCommand>) -> Self {
        Self {
            cmd_tx,
            in_flight: Arc::new(Semaphore::new(MAX_IN_FLIGHT_COMMANDS)),
        }
    }
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationsDbusObject {
    async fn get_capabilities(&self) -> Vec<String> {
        vec![
            "actions".to_string(),
            "action-icons".to_string(),
            "body".to_string(),
            "body-hyperlinks".to_string(),
            "body-markup".to_string(),
            "icon-static".to_string(),
            "persistence".to_string(),
        ]
    }

    async fn get_server_information(&self) -> (String, String, String, String) {
        (
            "niridesk-shell".to_string(),
            "NiriDesk".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
            "1.2".to_string(),
        )
    }

    // Required by the org.freedesktop.Notifications.Notify D-Bus signature (8 wire args + &self).
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
    ) -> zbus::fdo::Result<u32> {
        check_hints_limits(&hints)?;

        let _permit = self
            .in_flight
            .clone()
            .try_acquire_owned()
            .map_err(|_| zbus::fdo::Error::LimitsExceeded("notification queue full".into()))?;

        if has_image_data_hint(&hints) && validate_image_data_hint(&hints).is_none() {
            tracing::debug!("ignoring malformed or oversized notification image-data hint");
        }

        let urgency = normalize_urgency_hint(&hints);
        let sync_tag = extract_sync_tag(&hints);
        let category = extract_category_hint(&hints);
        let desktop_entry = extract_desktop_entry_hint(&hints);
        let clean_app =
            sanitize_notification_single_line(app_name, MAX_RAW_APP_NAME_BYTES, MAX_APP_NAME_CHARS);
        let clean_icon =
            sanitize_raw_wire_id(app_icon, MAX_RAW_APP_ICON_BYTES, MAX_APP_ICON_CHARS);
        let clean_summary =
            sanitize_notification_single_line(summary, MAX_RAW_SUMMARY_BYTES, MAX_SUMMARY_CHARS);
        let clean_body =
            sanitize_notification_text(truncate_str_to_bytes(body, MAX_RAW_BODY_BYTES), MAX_BODY_CHARS);
        let action_pairs = parse_dbus_actions(&actions);
        let clamped_timeout = clamp_expire_timeout_ms(expire_timeout);

        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(DbusNotificationCommand::Notify {
                payload: Box::new(IncomingDbusNotification {
                    app_name: clean_app,
                    replaces_id,
                    sync_tag,
                    app_icon: clean_icon,
                    summary: clean_summary,
                    body: clean_body,
                    category,
                    desktop_entry,
                    urgency,
                    actions: action_pairs,
                    expire_timeout_ms: clamped_timeout,
                }),
                reply_tx,
            })
            .map_err(|_| zbus::fdo::Error::Failed("notification shell loop closed".into()))?;

        match tokio::time::timeout(COMMAND_REPLY_TIMEOUT, reply_rx).await {
            Ok(Ok(id)) => Ok(id),
            Ok(Err(_)) => Err(zbus::fdo::Error::Failed("notification ID reply dropped".into())),
            Err(_) => Err(zbus::fdo::Error::Failed("notification ID reply timed out".into())),
        }
    }

    async fn close_notification(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: u32,
    ) -> zbus::fdo::Result<()> {
        let _permit = self
            .in_flight
            .clone()
            .try_acquire_owned()
            .map_err(|_| zbus::fdo::Error::LimitsExceeded("notification queue full".into()))?;

        let (reply_tx, reply_rx) = oneshot::channel();
        let _ = self.cmd_tx.send(DbusNotificationCommand::Close { id, reply_tx });
        if let Ok(Ok(true)) = tokio::time::timeout(COMMAND_REPLY_TIMEOUT, reply_rx).await {
            let _ = Self::notification_closed(
                &emitter,
                id,
                NotificationCloseReason::ClosedByCall as u32,
            )
            .await;
        }
        Ok(())
    }

    #[zbus(signal)]
    pub async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// Spawn the `org.freedesktop.Notifications` D-Bus service on the active session bus
/// (gracefully degrading if D-Bus session bus is absent or owned by another service in non-replace mode).
pub async fn spawn_notifications_dbus_server(
    cmd_tx: mpsc::UnboundedSender<DbusNotificationCommand>,
    mut signal_rx: mpsc::UnboundedReceiver<OutboundNotificationSignal>,
) -> Option<Connection> {
    if env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        tracing::info!(
            "DBUS_SESSION_BUS_ADDRESS unset; skipping org.freedesktop.Notifications registration"
        );
        return None;
    }

    let iface = NotificationsDbusObject::new(cmd_tx);
    let conn = match tokio::time::timeout(
        SESSION_BUS_CONNECT_TIMEOUT,
        zbus::connection::Builder::session()
            .name(NOTIFICATIONS_BUS_NAME)
            .serve_at(NOTIFICATIONS_OBJECT_PATH, iface)
            .build(),
    )
    .await
    {
        Ok(Ok(c)) => c,
        Ok(Err(err)) => {
            tracing::warn!(
                ?err,
                "org.freedesktop.Notifications unavailable or already owned on session bus"
            );
            return None;
        }
        Err(_) => {
            tracing::warn!(
                "org.freedesktop.Notifications session bus registration timed out"
            );
            return None;
        }
    };

    let sig_conn = conn.clone();
    tokio::spawn(async move {
        while let Some(sig) = signal_rx.recv().await {
            let Ok(iface_ref) = sig_conn
                .object_server()
                .interface::<_, NotificationsDbusObject>(NOTIFICATIONS_OBJECT_PATH)
                .await
            else {
                continue;
            };
            let emitter = iface_ref.signal_emitter();
            match sig {
                OutboundNotificationSignal::Closed { id, reason } => {
                    let _ =
                        NotificationsDbusObject::notification_closed(emitter, id, reason as u32)
                            .await;
                }
                OutboundNotificationSignal::ActionInvoked { id, action_key } => {
                    let _ =
                        NotificationsDbusObject::action_invoked(emitter, id, &action_key).await;
                }
            }
        }
    });

    Some(conn)
}
