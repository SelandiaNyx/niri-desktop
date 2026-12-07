//! In-process stateful Mock Selandia Shell Daemon + isolated private `dbus-daemon --session`
//! `org.freedesktop.Notifications` service for deterministic offline verification of `selandia-ctl`
//! and all 5 stages of the Chaos Monkey Test Suite.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use selandia_design::{ColorMode, EyeCareMode, find_preset, generate_shell_gtk4_css};
use selandia_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, MonkeyAction, MonkeyProbeReport,
    PROTOCOL_VERSION, ShellStateSnapshot, ShellSurface, SurfaceAction, bind_unix_listener,
    spawn_ipc_server,
};
use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;
use zbus::OwnedVariant;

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
    pub warnings: Vec<String>,
    pub faults: FaultInjection,
}

impl MockDaemonState {
    fn new(faults: FaultInjection) -> Self {
        let snapshot = ShellStateSnapshot {
            focused_app_id: Some("Alacritty".to_string()),
            focused_title: Some("SelandiaNyx@arch:~".to_string()),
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
            warnings: Vec::new(),
            faults,
        }
    }

    fn sync_snapshot_surfaces(&mut self) {
        self.snapshot.uptime_ms =
            u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.snapshot.open_surfaces = self.open_interactive.iter().cloned().collect();
    }

    fn mapped_surfaces(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.open_interactive.len() + 3);
        if self.snapshot.rail_visible {
            out.push("selandia-rail".to_string());
        }
        out.extend(self.open_interactive.iter().cloned());
        if self.transient_osd_active {
            out.push("selandia-osd".to_string());
        }
        if self.transient_toast_active {
            out.push("selandia-toast".to_string());
        }
        out
    }

    fn widget_count(&self) -> u32 {
        let base = if self.snapshot.rail_visible { 38 } else { 0 };
        let interactive = (self.open_interactive.len() as u32) * 42;
        let osd = u32::from(self.transient_osd_active) * 6;
        let toast = u32::from(self.transient_toast_active) * 8;
        base + interactive + osd + toast
    }

    fn set_surface_visibility(&mut self, surface: &ShellSurface, action: SurfaceAction) -> bool {
        if let ShellSurface::Osd(_) = surface {
            self.transient_osd_active = !matches!(action, SurfaceAction::Close);
            if self.faults.steal_focus_on_osd && self.transient_osd_active {
                self.snapshot.focused_app_id = Some("selandia-osd".to_string());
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

    fn ingest_clipboard(&mut self, mime_type: String, payload: Vec<u8>) -> Option<StoredClipboardItem> {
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
            let sanitized: String = lossy
                .chars()
                .filter(|&c| c != '\0')
                .take(48)
                .collect();
            sanitized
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

    fn apply_theme(&mut self, preset_opt: Option<&str>, dark_opt: Option<bool>) -> Result<(), String> {
        let target_id = preset_opt.unwrap_or(&self.snapshot.active_theme_preset);
        let Some(preset) = find_preset(target_id) else {
            return Err(format!("unknown theme preset '{target_id}'"));
        };
        let dark = dark_opt.unwrap_or(self.snapshot.dark_mode);
        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };

        // Exercise real `selandia-design` WCAG AAA resolution + GTK 4.24 CSS generation on every cycle!
        let resolved = preset.resolve(mode, EyeCareMode::Comfort, false);
        let css = generate_shell_gtk4_css(&resolved);
        if !css.contains(".nyx-rail") || css.contains("backdrop-filter") {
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
            "selandia-shell-mock".to_string(),
            "SelandiaNyx".to_string(),
            "0.1.0".to_string(),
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
        // Safely extract urgency regardless of Variant type (U8, Bool, I32, Str) without ever panicking,
        // and sanitize markup safely via Pango-safe XML escaping rather than raw broken markup parsing.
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

        // Bound stored notifications to 200 entries so burst floods cannot grow unboundedly.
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
    _dbus_conn: Option<zbus::Connection>,
    dbus_child: Option<Child>,
}

impl MockShellHarness {
    pub async fn spawn(with_private_dbus: bool, faults: FaultInjection) -> Self {
        let temp_dir = std::env::temp_dir().join(format!(
            "selandia-ctl-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        fs::create_dir_all(&temp_dir).expect("create test temp_dir");
        let socket_path = temp_dir.join("selandia-shell.sock");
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

        let (dbus_address, dbus_child, dbus_conn) = if with_private_dbus {
            spawn_private_dbus_notifications(&temp_dir, Arc::clone(&state)).await
        } else {
            (None, None, None)
        };

        Self {
            temp_dir,
            socket_path,
            dbus_address,
            state,
            event_tx,
            ipc_task,
            _dbus_conn: dbus_conn,
            dbus_child,
        }
    }
}

impl Drop for MockShellHarness {
    fn drop(&mut self) {
        self.ipc_task.abort();
        if let Some(mut child) = self.dbus_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

async fn spawn_private_dbus_notifications(
    temp_dir: &Path,
    state: Arc<Mutex<MockDaemonState>>,
) -> (Option<String>, Option<Child>, Option<zbus::Connection>) {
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
        return (None, None, None);
    };

    // Wait up to 1.5s for `private-dbus.sock` to appear.
    for _ in 0..150 {
        if bus_sock.exists() {
            break;
        }
        if let Ok(Some(_)) = child.try_wait() {
            return (None, None, None);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let iface = MockNotificationsDbus { state };
    let conn = zbus::connection::Builder::address(addr.as_str())
        .name("org.freedesktop.Notifications")
        .serve_at("/org/freedesktop/Notifications", iface)
        .build()
        .await
        .expect("register mock org.freedesktop.Notifications on private dbus-daemon");

    (Some(addr), Some(child), Some(conn))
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
            let visible = guard.set_surface_visibility(&ShellSurface::Launcher, SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "selandia-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::Clipboard => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::Clipboard, SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "selandia-omniray".to_string(),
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
                surface: "selandia-deck".to_string(),
                visible,
            }
        }
        DaemonRequest::Studio(tab) => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::Studio(tab), SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "selandia-studio".to_string(),
                visible,
            }
        }
        DaemonRequest::Notifications => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::Notifications, SurfaceAction::Toggle);
            DaemonResponse::SurfaceState {
                surface: "selandia-notifications".to_string(),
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
                surface: "selandia-power".to_string(),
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
                surface: "selandia-osd".to_string(),
                visible: true,
            }
        }
        DaemonRequest::BarToggle => {
            guard.snapshot.rail_visible = !guard.snapshot.rail_visible;
            DaemonResponse::BarState {
                visible: guard.snapshot.rail_visible,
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
        DaemonRequest::PerfCycle => {
            guard.snapshot.perf_mode = guard.snapshot.perf_mode.next();
            let mode = guard.snapshot.perf_mode;
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::PerfSet { mode } => {
            guard.snapshot.perf_mode = mode;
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
        DaemonRequest::IdleToggle => {
            guard.snapshot.idle_inhibited = !guard.snapshot.idle_inhibited;
            let inhibited = guard.snapshot.idle_inhibited;
            let _ = events.send(DaemonEvent::IdleInhibitChanged { inhibited });
            DaemonResponse::IdleState { inhibited }
        }
        DaemonRequest::ReloadTheme { preset, dark } => {
            match guard.apply_theme(preset.as_deref(), dark) {
                Ok(()) => {
                    let _ = events.send(DaemonEvent::ThemeReloaded {
                        preset: guard.snapshot.active_theme_preset.clone(),
                        dark: guard.snapshot.dark_mode,
                    });
                    DaemonResponse::Ack {
                        message: format!(
                            "theme={} dark={}",
                            guard.snapshot.active_theme_preset, guard.snapshot.dark_mode
                        ),
                    }
                }
                Err(message) => DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message,
                },
            }
        }
        DaemonRequest::VolumeStep { delta } => {
            let next = (i32::from(guard.snapshot.audio_volume_percent) + i32::from(delta))
                .clamp(0, 150) as u16;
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
        DaemonRequest::BrightnessStep { delta } => {
            let next = (i32::from(guard.snapshot.brightness_percent) + i32::from(delta))
                .clamp(1, 100) as u8;
            guard.snapshot.brightness_percent = next;
            DaemonResponse::Ack {
                message: format!("brightness={next}%"),
            }
        }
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
                            guard.snapshot.focused_app_id = Some("selandia-toast".to_string());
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
                    if let Err(message) = guard.apply_theme(Some(&preset_id), Some(dark)) {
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
    }
}
