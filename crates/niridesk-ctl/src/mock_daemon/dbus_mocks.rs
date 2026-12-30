//! Activation-free private `dbus-daemon` hosting mock `org.freedesktop.Notifications` and
//! `org.kde.StatusNotifierWatcher` (with `NameOwnerChanged` auto-pruning) plus `MockShellHarness`.
//!
//! Does NOT own daemon state transitions ([`super::state`]) or IPC routing
//! ([`super::request_handler`]).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use zbus::address::transport::{Unix, UnixSocket};

use niridesk_ipc::{DaemonEvent, bind_unix_listener, spawn_ipc_server};
use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, OwnedVariant};

use super::request_handler::handle_mock_request;
use super::state::{FaultInjection, MockDaemonState, RegisteredMockSniItem, next_stream_item};

/// Real `zbus` `org.freedesktop.Notifications` service hosted on the isolated test `dbus-daemon`.
struct MockNotificationsDbus {
    state: Arc<Mutex<MockDaemonState>>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl MockNotificationsDbus {
    async fn get_capabilities(&self) -> Vec<String> {
        vec![
            "actions".to_string(),
            "body".to_string(),
            "body-markup".to_string(),
            "persistence".to_string(),
        ]
    }

    async fn get_server_information(&self) -> (String, String, String, String) {
        (
            "niridesk-shell-mock".to_string(),
            "niridesk-mock".to_string(),
            "0.2.0".to_string(),
            "1.2".to_string(),
        )
    }

    // Retained: matches the fixed `org.freedesktop.Notifications.Notify` D-Bus interface signature.
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        body: &str,
        _actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        _expire_timeout: i32,
    ) -> u32 {
        let urgency = match hints.get("urgency").map(|v| &**v) {
            Some(zbus::Variant::U8(u)) => (*u).min(2),
            Some(zbus::Variant::I32(i)) => (*i).clamp(0, 2) as u8,
            Some(zbus::Variant::Bool(b)) => u8::from(*b),
            Some(zbus::Variant::Str(s)) => match s.as_str() {
                "critical" => 2,
                "low" => 0,
                _ => 1,
            },
            _ => 1,
        };
        let safe_summary = escape_pango_markup(summary);
        let _safe_body_len = escape_pango_markup(body).len();

        let mut guard = self.state.lock().await;
        guard.dbus_notify_calls += 1;
        let id = if replaces_id != 0 && guard.notifications.contains_key(&replaces_id) {
            replaces_id
        } else {
            let next = guard.next_notification_id;
            guard.next_notification_id = guard.next_notification_id.wrapping_add(1).max(1);
            next
        };

        if guard.notifications.len() >= 200
            && !guard.notifications.contains_key(&id)
            && let Some(&oldest_key) = guard.notifications.keys().next()
        {
            guard.notifications.remove(&oldest_key);
        }
        guard
            .notifications
            .insert(id, (app_name.to_string(), safe_summary, urgency));
        guard.snapshot.unread_notifications = guard.notifications.len() as u32;
        if !guard.snapshot.dnd_enabled {
            guard.transient_toast_active = true;
        }
        id
    }

    async fn close_notification(&self, id: u32) {
        let mut guard = self.state.lock().await;
        guard.dbus_close_calls += 1;
        guard.notifications.remove(&id);
        guard.snapshot.unread_notifications = guard.notifications.len() as u32;
        if guard.notifications.is_empty() {
            guard.transient_toast_active = false;
        }
    }
}

/// Real `org.kde.StatusNotifierWatcher` hosted on the isolated private `dbus-daemon`
/// so Stage 3 SNI tray registration & disconnect auto-pruning is verified offline too.
struct MockStatusNotifierWatcher {
    state: Arc<Mutex<MockDaemonState>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl MockStatusNotifierWatcher {
    async fn register_status_notifier_item(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        service: &str,
    ) -> zbus::fdo::Result<()> {
        let sender = header
            .sender()
            .map(|s| s.as_str().to_string())
            .unwrap_or_default();
        let trimmed = service.trim();
        if trimmed.is_empty() {
            return Err(zbus::fdo::Error::InvalidArgs("empty SNI service".into()));
        }

        let (owner, registered_id) = if trimmed.starts_with('/') {
            (sender.clone(), format!("{sender}{trimmed}"))
        } else if trimmed.contains('/') {
            let bus = trimmed.split('/').next().unwrap_or(&sender);
            let resolved_owner = if !sender.is_empty() {
                sender.clone()
            } else {
                bus.to_string()
            };
            (resolved_owner, trimmed.to_string())
        } else {
            let resolved_owner = if !sender.is_empty() {
                sender.clone()
            } else {
                trimmed.to_string()
            };
            (resolved_owner, format!("{trimmed}/StatusNotifierItem"))
        };

        let inserted = {
            let mut guard = self.state.lock().await;
            if guard
                .sni_items
                .iter()
                .any(|item| item.registered_id == registered_id)
            {
                false
            } else {
                guard.sni_items.push(RegisteredMockSniItem {
                    registered_id: registered_id.clone(),
                    owner,
                });
                guard.snapshot.tray_item_count = guard.sni_items.len() as u32;
                true
            }
        };

        if inserted {
            let _ = Self::status_notifier_item_registered(&emitter, &registered_id).await;
        }
        Ok(())
    }

    async fn register_status_notifier_host(&self, _service: &str) -> zbus::fdo::Result<()> {
        Ok(())
    }

    #[zbus(property)]
    async fn registered_status_notifier_items(&self) -> Vec<String> {
        let guard = self.state.lock().await;
        guard
            .sni_items
            .iter()
            .map(|i| i.registered_id.clone())
            .collect()
    }

    #[zbus(property)]
    async fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    async fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;
}

fn escape_pango_markup(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(512));
    for ch in raw.chars().take(512) {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\0' => {}
            other => out.push(other),
        }
    }
    out
}

/// Running isolated Mock Shell + Private Session D-Bus fixture.
pub struct MockShellHarness {
    pub temp_dir: PathBuf,
    pub socket_path: PathBuf,
    pub dbus_address: Option<String>,
    pub state: Arc<Mutex<MockDaemonState>>,
    pub event_tx: broadcast::Sender<DaemonEvent>,
    ipc_task: JoinHandle<()>,
    sni_monitor_task: Option<JoinHandle<()>>,
    pub(crate) dbus_conn: Option<Connection>,
    dbus_child: Option<JoinHandle<()>>,
}

impl MockShellHarness {
    pub async fn spawn(with_private_dbus: bool, faults: FaultInjection) -> Self {
        let temp_dir = niridesk_fs::sockets::SocketWorkspace::new()
            .unwrap()
            .into_path();
        let socket_path = temp_dir.join("niridesk-shell.sock");
        let listener = bind_unix_listener(&socket_path)
            .await
            .expect("bind mock IPC socket");

        let state = Arc::new(Mutex::new(MockDaemonState::new(faults)));
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(512);

        let handler_state = Arc::clone(&state);
        let handler_events = event_tx.clone();
        let ipc_task = spawn_ipc_server(listener, event_tx.clone(), move |req| {
            let state = Arc::clone(&handler_state);
            let events = handler_events.clone();
            async move { handle_mock_request(&state, &events, req).await }
        });

        let (dbus_address, dbus_child, dbus_conn, sni_monitor_task) = if with_private_dbus {
            spawn_private_dbus_services(&temp_dir, Arc::clone(&state)).await
        } else {
            (None, None, None, None)
        };

        Self {
            temp_dir,
            socket_path,
            dbus_address,
            state,
            event_tx,
            ipc_task,
            sni_monitor_task,
            dbus_conn,
            dbus_child,
        }
    }
}

impl Drop for MockShellHarness {
    fn drop(&mut self) {
        self.ipc_task.abort();
        if let Some(task) = self.sni_monitor_task.take() {
            task.abort();
        }
        if let Some(task) = self.dbus_child.take() {
            task.abort();
        }
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

async fn spawn_private_dbus_services(
    temp_dir: &Path,
    state: Arc<Mutex<MockDaemonState>>,
) -> (
    Option<String>,
    Option<JoinHandle<()>>,
    Option<Connection>,
    Option<JoinHandle<()>>,
) {
    let bus_sock = temp_dir.join("private-dbus.sock");
    let addr = Unix::new(UnixSocket::File(bus_sock.clone())).to_string();
    // Use a fresh broker without the session's activation directories or
    // services. Percent-encode the pathname before embedding it in XML.
    let cfg = temp_dir.join("bus.conf");
    fs::write(
        &cfg,
        format!(
            r#"<busconfig><type>session</type>
        <listen>{addr}</listen><auth>EXTERNAL</auth>
        <policy context="default"><allow user="*"/><allow own="*"/>
        <allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>"#
        ),
    )
    .unwrap();
    let Ok(mut child) = Command::new("dbus-daemon")
        .args(["--nofork", "--nopidfile", "--nosyslog", "--config-file"])
        .arg(&cfg)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return (None, None, None, None);
    };

    for _ in 0..150 {
        if bus_sock.exists() {
            break;
        }
        if let Ok(Some(_)) = child.try_wait() {
            return (None, None, None, None);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let notif_iface = MockNotificationsDbus {
        state: Arc::clone(&state),
    };
    let sni_iface = MockStatusNotifierWatcher {
        state: Arc::clone(&state),
    };

    let conn = zbus::connection::Builder::address(addr.as_str())
        .name("org.freedesktop.Notifications")
        .name("org.kde.StatusNotifierWatcher")
        .name("org.freedesktop.StatusNotifierWatcher")
        .serve_at("/org/freedesktop/Notifications", notif_iface)
        .serve_at("/StatusNotifierWatcher", sni_iface)
        .build()
        .await
        .expect("register mock Notifications & StatusNotifierWatcher on private dbus-daemon");

    let monitor_conn = conn.clone();
    let monitor_state = Arc::clone(&state);
    let monitor_task = tokio::spawn(async move {
        let Ok(dbus) = zbus::fdo::DBusProxy::new(&monitor_conn).await else {
            return;
        };
        let Ok(mut stream) = dbus.receive_name_owner_changed().await else {
            return;
        };
        while let Some(signal) = next_stream_item(&mut stream).await {
            let Ok(args) = signal.args() else {
                continue;
            };
            let new_owner_empty = args
                .new_owner()
                .as_ref()
                .is_none_or(|owner| owner.as_str().is_empty());
            if new_owner_empty {
                let exited = args.name().as_str();
                if exited.is_empty() {
                    continue;
                }
                let mut guard = monitor_state.lock().await;
                let before = guard.sni_items.len();
                guard
                    .sni_items
                    .retain(|item| item.owner != exited && !item.registered_id.starts_with(exited));
                if guard.sni_items.len() != before {
                    guard.snapshot.tray_item_count = guard.sni_items.len() as u32;
                }
            }
        }
    });

    // The child is killed on a cancelled test, panic or expired deadline.
    let broker = tokio::spawn(async move {
        if tokio::time::timeout(Duration::from_secs(60), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    });
    (Some(addr), Some(broker), Some(conn), Some(monitor_task))
}
