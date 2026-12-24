//! In-process stateful Mock NiriDesk Shell Daemon + isolated private `dbus-daemon --session`
//! hosting both `org.freedesktop.Notifications` and `org.kde.StatusNotifierWatcher`
//! (with `NameOwnerChanged` auto-pruning) for deterministic offline verification of `niridesk-ctl`
//! and all 5 stages of the Chaos Monkey Test Suite.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, find_preset, generate_shell_gtk4_css,
};
use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode, MonkeyAction,
    MonkeyProbeReport, PROTOCOL_VERSION, RailStyle, ShellStateSnapshot, ShellSurface,
    SurfaceAction, UiLocale, bind_unix_listener, spawn_ipc_server,
};
use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;
use zbus::export::futures_core::Stream;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, OwnedVariant};

async fn next_stream_item<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

/// Optional fault-injection toggles verifying that `run_monkey_suite` catches regressions.
#[derive(Debug, Clone, Default)]
pub struct FaultInjection {
    pub steal_focus_on_osd: bool,
    pub emit_css_warning: bool,
    pub synthetic_rss_leak_kib: u64,
    pub synthetic_fd_leak: u32,
}

#[derive(Debug, Clone)]
pub struct StoredClipboardItem {
    pub mime_type: String,
    pub byte_len: usize,
    pub is_valid_png: bool,
    pub preview: String,
}

#[derive(Debug, Clone)]
pub struct RegisteredMockSniItem {
    pub registered_id: String,
    pub owner: String,
}

#[derive(Debug)]
pub struct MockDaemonState {
    pub started_at: Instant,
    pub base_rss_kib: u64,
    pub base_open_fds: u32,
    pub snapshot: ShellStateSnapshot,
    pub open_interactive: BTreeSet<String>,
    pub transient_osd_active: bool,
    pub transient_toast_active: bool,
    pub clipboard_ring: VecDeque<StoredClipboardItem>,
    pub notifications: HashMap<u32, (String, String, u8)>,
    pub next_notification_id: u32,
    pub dbus_notify_calls: usize,
    pub dbus_close_calls: usize,
    pub sni_items: Vec<RegisteredMockSniItem>,
    pub warnings: Vec<String>,
    pub faults: FaultInjection,
    pub night_light_enabled: bool,
    pub night_light_kelvin: u16,
}

impl MockDaemonState {
    fn new(faults: FaultInjection) -> Self {
        let snapshot = ShellStateSnapshot {
            focused_app_id: Some("Alacritty".to_string()),
            focused_title: Some("user@arch:~".to_string()),
            ..ShellStateSnapshot::default()
        };
        Self {
            started_at: Instant::now(),
            base_rss_kib: read_self_rss_kib(),
            base_open_fds: read_self_open_fds(),
            snapshot,
            open_interactive: BTreeSet::new(),
            transient_osd_active: false,
            transient_toast_active: false,
            clipboard_ring: VecDeque::with_capacity(64),
            notifications: HashMap::new(),
            next_notification_id: 1,
            dbus_notify_calls: 0,
            dbus_close_calls: 0,
            sni_items: Vec::new(),
            warnings: Vec::new(),
            faults,
            night_light_enabled: false,
            night_light_kelvin: 4200,
        }
    }

    fn sync_snapshot_surfaces(&mut self) {
        self.snapshot.uptime_ms =
            u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.snapshot.open_surfaces = self.open_interactive.iter().cloned().collect();
        self.snapshot.tray_item_count = self.sni_items.len() as u32;
    }

    fn mapped_surfaces(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.open_interactive.len() + 7);
        if self.snapshot.rail_visible {
            // Mirror `niridesk-shell`'s Spatial Glass v2 island visibility contract so offline
            // Stage 5 assertions verify real `FloatingIslands` vs `UnifiedSpine` topology.
            out.push("niridesk-rail".to_string());
            if self.snapshot.rail_style == RailStyle::FloatingIslands {
                if self.snapshot.running_window_count > 0 {
                    out.push("niridesk-rail-apps".to_string());
                }
                out.push("niridesk-rail-center".to_string());
                if self.snapshot.rail_show_telemetry || self.snapshot.tray_item_count > 0 {
                    out.push("niridesk-rail-telemetry".to_string());
                }
                out.push("niridesk-rail-end".to_string());
            }
        }
        out.extend(self.open_interactive.iter().cloned());
        if self.transient_osd_active {
            out.push("niridesk-osd".to_string());
        }
        if self.transient_toast_active {
            out.push("niridesk-toast".to_string());
        }
        out
    }

    fn widget_count(&self) -> u32 {
        let base = if self.snapshot.rail_visible {
            let style_bonus = match self.snapshot.rail_style {
                RailStyle::FloatingIslands => 8,
                RailStyle::UnifiedSpine => 0,
            };
            38 + style_bonus + self.snapshot.tray_item_count * 2
        } else {
            0
        };
        let interactive = (self.open_interactive.len() as u32) * 42;
        let osd = u32::from(self.transient_osd_active) * 6;
        let toast = u32::from(self.transient_toast_active) * 8;
        base + interactive + osd + toast
    }

    fn set_surface_visibility(&mut self, surface: &ShellSurface, action: SurfaceAction) -> bool {
        if let ShellSurface::Osd(_) = surface {
            self.transient_osd_active = !matches!(action, SurfaceAction::Close);
            if self.faults.steal_focus_on_osd && self.transient_osd_active {
                self.snapshot.focused_app_id = Some("niridesk-osd".to_string());
            }
            return self.transient_osd_active;
        }

        let ns = surface.namespace().to_string();
        let now_open = match action {
            SurfaceAction::Open => {
                self.open_interactive.insert(ns);
                true
            }
            SurfaceAction::Close => {
                self.open_interactive.remove(&ns);
                false
            }
            SurfaceAction::Toggle => {
                if self.open_interactive.contains(&ns) {
                    self.open_interactive.remove(&ns);
                    false
                } else {
                    self.open_interactive.insert(ns);
                    true
                }
            }
        };
        self.sync_snapshot_surfaces();
        now_open
    }

    fn ingest_clipboard(
        &mut self,
        mime_type: String,
        payload: Vec<u8>,
    ) -> Option<StoredClipboardItem> {
        if mime_type == "x-kde-passwordManagerHint" {
            return None;
        }
        let is_valid_png = mime_type == "image/png"
            && payload.len() >= 57
            && payload.starts_with(b"\x89PNG\r\n\x1a\n")
            && payload.ends_with(b"\x00\x00\x00\x00IEND\xaeB`\x82");

        let preview = if mime_type.starts_with("image/") {
            if is_valid_png {
                let w = u32::from_be_bytes([payload[16], payload[17], payload[18], payload[19]]);
                let h = u32::from_be_bytes([payload[20], payload[21], payload[22], payload[23]]);
                format!("[PNG {w}x{h} · {}B]", payload.len())
            } else {
                format!("[corrupt/raw {} · {}B]", mime_type, payload.len())
            }
        } else {
            let lossy = String::from_utf8_lossy(&payload);
            lossy.chars().filter(|&c| c != '\0').take(48).collect()
        };

        // Bounded 64-entry ring so 2 MiB blobs never accumulate unboundedly in RAM.
        if self.clipboard_ring.len() >= 64 {
            self.clipboard_ring.pop_front();
        }
        let item = StoredClipboardItem {
            mime_type,
            byte_len: payload.len(),
            is_valid_png,
            preview,
        };
        self.clipboard_ring.push_back(item.clone());
        Some(item)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_theme_v2(
        &mut self,
        preset_opt: Option<&str>,
        dark_opt: Option<bool>,
        eye_care_opt: Option<&str>,
        corner_opt: Option<&str>,
        rail_edge_opt: Option<DockEdge>,
        locale_opt: Option<UiLocale>,
        opacity_override: Option<f32>,
        font_scale: Option<f32>,
    ) -> Result<(), String> {
        let target_id = preset_opt.unwrap_or(&self.snapshot.active_theme_preset);
        let Some(preset) = find_preset(target_id) else {
            return Err(format!("unknown theme preset '{target_id}'"));
        };
        let eye_mode = match eye_care_opt {
            Some(raw) => EyeCareMode::from_slug(raw)
                .ok_or_else(|| format!("unknown eye_care mode '{raw}'"))?,
            None => EyeCareMode::Comfort,
        };
        let corner_override = match corner_opt {
            Some(raw) => Some(
                CornerProfile::from_slug(raw)
                    .ok_or_else(|| format!("unknown corner_profile '{raw}'"))?,
            ),
            None => None,
        };

        let dark = dark_opt.unwrap_or(self.snapshot.dark_mode);
        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };

        // Exercise real `niridesk-design` WCAG AAA resolution + GTK 4.12 flattened CSS generation on every cycle!
        let mut resolved =
            preset.resolve_with_overrides(mode, eye_mode, false, opacity_override, font_scale);
        if let Some(cp) = corner_override {
            resolved = resolved.with_corner_profile(cp);
        }
        let css = generate_shell_gtk4_css(&resolved);
        if !css.contains(".nd-rail")
            || !css.contains(".nd-rail.edge-top")
            || !css.contains(".nd-tray-pod")
            || !css.contains(".nd-ai-drawer")
            || css.contains("backdrop-filter")
            || !niridesk_design::find_gtk416_css_tokens(&css).is_empty()
        {
            self.warnings
                .push(format!("invalid generated GTK4 CSS for preset {}", preset.id));
        }
        if self.faults.emit_css_warning {
            self.warnings.push(
                "Gtk-WARNING: Theme parsing error: injected synthetic CSS fault".to_string(),
            );
        }

        self.snapshot.active_theme_preset = preset.id.to_string();
        self.snapshot.dark_mode = dark;
        if let Some(edge) = rail_edge_opt {
            self.snapshot.rail_edge = edge;
        }
        if let Some(loc) = locale_opt {
            self.snapshot.locale = loc;
        }
        Ok(())
    }

    fn build_report(&self, latency_us: u64) -> MonkeyProbeReport {
        let active_ring_kib: u64 = self
            .clipboard_ring
            .iter()
            .map(|item| (item.byte_len as u64) / 1024)
            .sum();
        let active_surface_fds = self.open_interactive.len() as u32;
        MonkeyProbeReport {
            ok: self.warnings.is_empty(),
            rss_kib: self
                .base_rss_kib
                .saturating_add(active_ring_kib)
                .saturating_add(self.faults.synthetic_rss_leak_kib),
            open_fds: self
                .base_open_fds
                .saturating_add(active_surface_fds)
                .saturating_add(self.faults.synthetic_fd_leak),
            mapped_surfaces: self.mapped_surfaces(),
            widget_count: self.widget_count(),
            last_dispatch_latency_us: latency_us,
            dropped_frames: 0,
            warnings: self.warnings.clone(),
        }
    }
}

fn read_self_rss_kib() -> u64 {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return 16_384;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let digits = rest.split_whitespace().next().unwrap_or("0");
            if let Ok(kib) = digits.parse::<u64>() {
                return kib;
            }
        }
    }
    16_384
}

fn read_self_open_fds() -> u32 {
    fs::read_dir("/proc/self/fd")
        .map(|entries| entries.count() as u32)
        .unwrap_or(24)
}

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
    _dbus_conn: Option<Connection>,
    dbus_child: Option<Child>,
}

impl MockShellHarness {
    pub async fn spawn(with_private_dbus: bool, faults: FaultInjection) -> Self {
        let temp_dir = std::env::temp_dir().join(format!(
            "niridesk-ctl-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        fs::create_dir_all(&temp_dir).expect("create test temp_dir");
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
            _dbus_conn: dbus_conn,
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
        if let Some(mut child) = self.dbus_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

async fn spawn_private_dbus_services(
    temp_dir: &Path,
    state: Arc<Mutex<MockDaemonState>>,
) -> (
    Option<String>,
    Option<Child>,
    Option<Connection>,
    Option<JoinHandle<()>>,
) {
    let bus_sock = temp_dir.join("private-dbus.sock");
    let addr = format!("unix:path={}", bus_sock.display());

    let Ok(mut child) = Command::new("dbus-daemon")
        .args([
            "--session",
            "--nofork",
            "--nopidfile",
            "--nosyslog",
            &format!("--address={addr}"),
        ])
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
                guard.sni_items.retain(|item| {
                    item.owner != exited && !item.registered_id.starts_with(exited)
                });
                if guard.sni_items.len() != before {
                    guard.snapshot.tray_item_count = guard.sni_items.len() as u32;
                }
            }
        }
    });

    (Some(addr), Some(child), Some(conn), Some(monitor_task))
}

async fn handle_mock_request(
    state: &Arc<Mutex<MockDaemonState>>,
    events: &broadcast::Sender<DaemonEvent>,
    req: DaemonRequest,
) -> DaemonResponse {
    let t0 = Instant::now();
    let mut guard = state.lock().await;

    match req {
        DaemonRequest::Ping => DaemonResponse::Pong {
            pid: guard.snapshot.daemon_pid,
            protocol_version: PROTOCOL_VERSION,
            timestamp_ns: u64::try_from(guard.started_at.elapsed().as_nanos()).unwrap_or(0),
        },
        DaemonRequest::Surface { surface, action } => {
            let visible = guard.set_surface_visibility(&surface, action);
            let ns = surface.namespace().to_string();
            let _ = events.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: ns.clone(),
                visible,
            });
            DaemonResponse::SurfaceState {
                surface: ns,
                visible,
            }
        }
        DaemonRequest::Launcher => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::Launcher, SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "niridesk-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::Clipboard => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::Clipboard, SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "niridesk-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::ClipboardClear => {
            guard.clipboard_ring.clear();
            DaemonResponse::Ack {
                message: "clipboard cleared".to_string(),
            }
        }
        DaemonRequest::QuickDeck => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::QuickDeck, SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "niridesk-deck".to_string(),
                visible,
            }
        }
        DaemonRequest::AiDrawer => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::AiDrawer, SurfaceAction::Toggle);
            let _ = events.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: "niridesk-ai".to_string(),
                visible,
            });
            DaemonResponse::SurfaceState {
                surface: "niridesk-ai".to_string(),
                visible,
            }
        }
        DaemonRequest::Studio(tab) => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::Studio(tab), SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "niridesk-studio".to_string(),
                visible,
            }
        }
        DaemonRequest::Notifications => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::Notifications, SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "niridesk-notifications".to_string(),
                visible,
            }
        }
        DaemonRequest::NotificationsClear => {
            guard.notifications.clear();
            guard.snapshot.unread_notifications = 0;
            guard.transient_toast_active = false;
            DaemonResponse::Ack {
                message: "notifications cleared".to_string(),
            }
        }
        DaemonRequest::DoNotDisturbToggle => {
            guard.snapshot.dnd_enabled = !guard.snapshot.dnd_enabled;
            if guard.snapshot.dnd_enabled {
                guard.transient_toast_active = false;
            }
            DaemonResponse::Ack {
                message: format!("dnd={}", guard.snapshot.dnd_enabled),
            }
        }
        DaemonRequest::PowerMenu => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::PowerMenu, SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "niridesk-power".to_string(),
                visible,
            }
        }
        DaemonRequest::Osd(payload) => {
            let _ = guard.set_surface_visibility(
                &ShellSurface::Osd(payload.clone()),
                SurfaceAction::Open,
            );
            let _ = events.send(DaemonEvent::OsdTriggered(payload));
            DaemonResponse::SurfaceState {
                surface: "niridesk-osd".to_string(),
                visible: true,
            }
        }
        DaemonRequest::BarToggle => {
            guard.snapshot.rail_visible = !guard.snapshot.rail_visible;
            DaemonResponse::BarState {
                visible: guard.snapshot.rail_visible,
            }
        }
        DaemonRequest::SetDockEdge { edge } => {
            guard.snapshot.rail_edge = edge;
            guard.sync_snapshot_surfaces();
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!("rail_edge={}", edge.as_slug()),
            }
        }
        DaemonRequest::SetRailStyle {
            style,
            show_telemetry,
        } => {
            guard.snapshot.rail_style = style;
            if let Some(show) = show_telemetry {
                guard.snapshot.rail_show_telemetry = show;
            }
            guard.sync_snapshot_surfaces();
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!(
                    "rail_style={} telemetry={}",
                    style.as_slug(),
                    guard.snapshot.rail_show_telemetry
                ),
            }
        }
        DaemonRequest::SetLocale { locale } => {
            guard.snapshot.locale = locale;
            guard.sync_snapshot_surfaces();
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!("locale={}", locale.as_code()),
            }
        }
        DaemonRequest::ScreenRecordToggle => {
            guard.snapshot.recording_active = !guard.snapshot.recording_active;
            guard.sync_snapshot_surfaces();
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!("recording_active={}", guard.snapshot.recording_active),
            }
        }
        DaemonRequest::OcrCapture => {
            if let Some(item) = guard.ingest_clipboard(
                "text/plain;charset=utf-8".to_string(),
                b"NiriDesk OCR".to_vec(),
            ) {
                let _ = events.send(DaemonEvent::ClipboardUpdated {
                    entry_id: guard.clipboard_ring.len() as i64,
                    mime_type: item.mime_type,
                    preview: item.preview,
                });
            }
            DaemonResponse::Ack {
                message: "ocr captured".to_string(),
            }
        }
        DaemonRequest::WallpaperCycle => DaemonResponse::Ack {
            message: "wallpaper cycled".to_string(),
        },
        DaemonRequest::WallpaperSet { path } => {
            guard.snapshot.wallpaper_path = Some(path);
            DaemonResponse::Ack {
                message: "wallpaper updated".to_string(),
            }
        }
        DaemonRequest::WallpaperReloadDisplay => DaemonResponse::Ack {
            message: "wallpaper display updated".to_string(),
        },
        DaemonRequest::PerfCycle => {
            guard.snapshot.perf_mode = guard.snapshot.perf_mode.next();
            let mode = guard.snapshot.perf_mode;
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::PerfSet { mode, auto_enabled } => {
            guard.snapshot.perf_mode = mode;
            if let Some(a) = auto_enabled {
                guard.snapshot.perf_auto = a;
            }
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::PerfToggleAuto => {
            guard.snapshot.perf_auto = !guard.snapshot.perf_auto;
            let mode = guard.snapshot.perf_mode;
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::PerfSetAuto { enabled } => {
            guard.snapshot.perf_auto = enabled;
            let mode = guard.snapshot.perf_mode;
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::IdleToggle => {
            guard.snapshot.idle_inhibited = !guard.snapshot.idle_inhibited;
            let inhibited = guard.snapshot.idle_inhibited;
            let _ = events.send(DaemonEvent::IdleInhibitChanged { inhibited });
            DaemonResponse::IdleState { inhibited }
        }
        DaemonRequest::ReloadTheme {
            preset,
            dark,
            eye_care,
            corner_profile,
            rail_edge,
            locale,
            opacity_override,
            font_scale,
            reduced_motion: _,
            clear_opacity_override: _,
            dynamic_palette: _,
            wallpaper_seed: _,
            dynamic_variant: _,
            optical_frost_ring: _,
            hue_nudge_deg: _,
            chroma_scale: _,
        } => match guard.apply_theme_v2(
            preset.as_deref(),
            dark,
            eye_care.as_deref(),
            corner_profile.as_deref(),
            rail_edge,
            locale,
            opacity_override,
            font_scale,
        ) {
            Ok(()) => {
                let _ = events.send(DaemonEvent::ThemeReloaded {
                    preset: guard.snapshot.active_theme_preset.clone(),
                    dark: guard.snapshot.dark_mode,
                });
                DaemonResponse::Ack {
                    message: format!(
                        "theme={} dark={} edge={} locale={}",
                        guard.snapshot.active_theme_preset,
                        guard.snapshot.dark_mode,
                        guard.snapshot.rail_edge.as_slug(),
                        guard.snapshot.locale.as_code()
                    ),
                }
            }
            Err(message) => DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message,
            },
        },
        DaemonRequest::VolumeStep { delta } => {
            let next = (i32::from(guard.snapshot.audio_volume_percent) + i32::from(delta))
                .clamp(0, 150) as u16;
            guard.snapshot.audio_volume_percent = next;
            DaemonResponse::Ack {
                message: format!("volume={next}%"),
            }
        }
        DaemonRequest::VolumeSet { percent } => {
            let next = percent.min(150);
            guard.snapshot.audio_volume_percent = next;
            DaemonResponse::Ack {
                message: format!("volume={next}%"),
            }
        }
        DaemonRequest::VolumeMuteToggle => {
            guard.snapshot.audio_muted = !guard.snapshot.audio_muted;
            DaemonResponse::Ack {
                message: format!("muted={}", guard.snapshot.audio_muted),
            }
        }
        DaemonRequest::MicMuteToggle => {
            guard.snapshot.mic_muted = !guard.snapshot.mic_muted;
            DaemonResponse::Ack {
                message: format!("mic_muted={}", guard.snapshot.mic_muted),
            }
        }
        DaemonRequest::SetAudioOveramp { enabled } => DaemonResponse::Ack {
            message: format!("audio_overamp={enabled}"),
        },
        DaemonRequest::BrightnessStep { delta } => {
            let next = (i32::from(guard.snapshot.brightness_percent) + i32::from(delta))
                .clamp(1, 100) as u8;
            guard.snapshot.brightness_percent = next;
            DaemonResponse::Ack {
                message: format!("brightness={next}%"),
            }
        }
        DaemonRequest::BrightnessSet { percent } => {
            let next = percent.min(100);
            guard.snapshot.brightness_percent = next;
            DaemonResponse::Ack {
                message: format!("brightness={next}%"),
            }
        }
        DaemonRequest::SetNightLight { enabled, kelvin } => {
            guard.night_light_enabled = enabled;
            if let Some(k) = kelvin {
                guard.night_light_kelvin = k.clamp(2500, 6500) as u16;
            }
            DaemonResponse::Ack {
                message: format!(
                    "night_light={} kelvin={}",
                    guard.night_light_enabled, guard.night_light_kelvin
                ),
            }
        }
        DaemonRequest::ReloadNotificationRules => DaemonResponse::Ack {
            message: "notification rules reloaded".to_string(),
        },
        DaemonRequest::ReloadPowerTimers => DaemonResponse::Ack {
            message: "power timers reloaded".to_string(),
        },
        DaemonRequest::ReloadPerformancePolicy => DaemonResponse::Ack {
            message: "performance policy reloaded".to_string(),
        },
        DaemonRequest::ReloadRailLayout => DaemonResponse::Ack {
            message: "rail layout reloaded".to_string(),
        },
        DaemonRequest::RecordColorSwatch { r, g, b } => DaemonResponse::Ack {
            message: format!("color_swatch=#{r:02X}{g:02X}{b:02X}"),
        },
        DaemonRequest::MediaControl { command } => DaemonResponse::Ack {
            message: format!("media={command:?}"),
        },
        DaemonRequest::LockSession => DaemonResponse::Ack {
            message: "session locked".to_string(),
        },
        DaemonRequest::SubscribeEvents => DaemonResponse::Subscribed,
        DaemonRequest::GetStateSnapshot => {
            guard.sync_snapshot_surfaces();
            DaemonResponse::StateSnapshot(Box::new(guard.snapshot.clone()))
        }
        DaemonRequest::MonkeyProbe(action) => {
            match action {
                MonkeyAction::InspectTree | MonkeyAction::HealthMetrics => {}
                MonkeyAction::RapidSurfaceToggle {
                    surface,
                    iterations,
                } => {
                    for _ in 0..iterations {
                        guard.set_surface_visibility(&surface, SurfaceAction::Toggle);
                    }
                }
                MonkeyAction::SyntheticKey {
                    surface, keyval, ..
                } => {
                    // Escape (`0xff1b`) closes transient interactive surfaces cleanly.
                    if keyval == 0xff1b {
                        guard.set_surface_visibility(&surface, SurfaceAction::Close);
                    } else if matches!(surface, ShellSurface::Notifications)
                        && matches!(keyval, 0x0064 | 0x0044)
                    {
                        // `d` / `D` inside Notifications drawer toggles DND.
                        guard.snapshot.dnd_enabled = !guard.snapshot.dnd_enabled;
                    }
                }
                MonkeyAction::SyntheticPointer { .. } => {}
                MonkeyAction::NotificationFlood { count, urgency } => {
                    let clamped_urgency = urgency.min(2);
                    for i in 0..count {
                        let id = guard.next_notification_id;
                        guard.next_notification_id =
                            guard.next_notification_id.wrapping_add(1).max(1);
                        if guard.notifications.len() >= 200
                            && let Some(&oldest) = guard.notifications.keys().next()
                        {
                            guard.notifications.remove(&oldest);
                        }
                        guard.notifications.insert(
                            id,
                            (
                                "monkey-flood".to_string(),
                                format!("Synthetic Flood #{i}"),
                                clamped_urgency,
                            ),
                        );
                    }
                    guard.snapshot.unread_notifications = guard.notifications.len() as u32;
                    if !guard.snapshot.dnd_enabled {
                        guard.transient_toast_active = true;
                        if guard.faults.steal_focus_on_osd {
                            guard.snapshot.focused_app_id = Some("niridesk-toast".to_string());
                        }
                    }
                }
                MonkeyAction::ClipboardInject { mime_type, payload } => {
                    if let Some(item) = guard.ingest_clipboard(mime_type, payload) {
                        let _ = events.send(DaemonEvent::ClipboardUpdated {
                            entry_id: guard.clipboard_ring.len() as i64,
                            mime_type: item.mime_type,
                            preview: item.preview,
                        });
                    }
                }
                MonkeyAction::ThemeCycleStep { preset_id, dark } => {
                    if let Err(message) = guard.apply_theme_v2(
                        Some(&preset_id),
                        Some(dark),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ) {
                        return DaemonResponse::Error {
                            code: ErrorCode::InvalidArgument,
                            message,
                        };
                    }
                }
            }
            let elapsed_us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(0);
            DaemonResponse::MonkeyReport(guard.build_report(elapsed_us))
        }
        DaemonRequest::SetClockTimezone {
            sync_with_system,
            timezone,
        } => {
            guard.snapshot.clock_sync_system_tz = sync_with_system;
            guard.snapshot.clock_timezone = if sync_with_system { None } else { timezone };
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!("clock_sync_system_tz={sync_with_system}"),
            }
        }
        DaemonRequest::OpenStudioCard { tab, card_id } => {
            if !niridesk_ipc::is_valid_studio_card_id(&card_id) {
                return DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message: format!("invalid Studio card_id '{card_id}'"),
                };
            }
            let visible = guard
                .set_surface_visibility(&ShellSurface::Studio(Some(tab)), SurfaceAction::Open);
            DaemonResponse::SurfaceState {
                surface: "niridesk-studio".to_string(),
                visible,
            }
        }
        DaemonRequest::LauncherWindows | DaemonRequest::LauncherCommands => {
            let visible = guard.set_surface_visibility(&ShellSurface::Launcher, SurfaceAction::Open);
            DaemonResponse::SurfaceState {
                surface: "niridesk-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::ThemeToggle => {
            guard.snapshot.dark_mode = !guard.snapshot.dark_mode;
            DaemonResponse::Ack {
                message: format!("dark={}", guard.snapshot.dark_mode),
            }
        }
        DaemonRequest::NightLightToggle => {
            guard.night_light_enabled = !guard.night_light_enabled;
            DaemonResponse::Ack {
                message: format!(
                    "night_light={} kelvin={}",
                    guard.night_light_enabled, guard.night_light_kelvin
                ),
            }
        }
        DaemonRequest::DesktopMode { action } => match action.as_str() {
            "focus" | "gaming" | "presentation" | "eco" | "undo" => DaemonResponse::Ack {
                message: format!("mode={action} applied=0"),
            },
            _ => DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message: format!("unknown desktop mode '{action}'"),
            },
        },
        DaemonRequest::CastSetWindow { id } => DaemonResponse::Ack {
            message: format!("cast_window={}", id.map_or("focused".into(), |v| v.to_string())),
        },
        DaemonRequest::CastSetMonitor { output } => DaemonResponse::Ack {
            message: format!("cast_monitor={}", output.unwrap_or_else(|| "focused".into())),
        },
        DaemonRequest::CastClearTarget => DaemonResponse::Ack {
            message: "cast_target=cleared".to_string(),
        },
        DaemonRequest::CastStop { session_id } => DaemonResponse::Ack {
            message: format!("cast_stopped_session={session_id}"),
        },
        DaemonRequest::CastStopAll => DaemonResponse::Ack {
            message: "cast_stopped_all=0".to_string(),
        },
        DaemonRequest::WorkspaceRename { name, .. } => DaemonResponse::Ack {
            message: format!("workspace_renamed={name}"),
        },
        DaemonRequest::WorkspaceClearName { .. } => DaemonResponse::Ack {
            message: "workspace_name_cleared".to_string(),
        },
        DaemonRequest::ToggleOverview => {
            guard.snapshot.overview_open = !guard.snapshot.overview_open;
            DaemonResponse::Ack {
                message: format!("overview_open={}", guard.snapshot.overview_open),
            }
        }
    }
}
