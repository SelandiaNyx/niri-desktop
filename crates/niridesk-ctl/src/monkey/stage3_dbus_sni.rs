//! Stage 3 of the Chaos Monkey suite: D-Bus `org.freedesktop.Notifications` burst flood
//! and 4-item synthetic SNI (`org.kde.StatusNotifierItem` + `com.canonical.dbusmenu`) tray churn.
//!
//! Safety invariant: refuses to spam the user's live desktop session bus unless `--dbus-address`,
//! `NIRIDESK_PRIVATE_PROBE=1`, or an isolated `/tmp/` / `niridesk-` session bus address is active.
//! Always restores initial DND state and verifies `NotificationsClear` resets unread counts to `0`.
//! Does NOT own IPC framing fuzz (`malformed_ipc.rs`) or clipboard fuzz (`stage4_clipboard.rs`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, ShellSurface};
use zbus::{Array, Dict, OwnedVariant, Proxy, Signature, Str, Structure, Variant};

use super::helpers::{close_all_interactive_surfaces, fetch_snapshot_timed, timed_call};
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, StageReport};

struct SyntheticSniItem {
    id: String,
    title: String,
    icon_name: String,
    status: String,
    argb_24: Vec<u8>,
    argb_16: Vec<u8>,
    activations: Arc<AtomicUsize>,
}

impl SyntheticSniItem {
    fn new(index: usize, title: &str, icon_name: &str, color: [u8; 4]) -> Self {
        let make_pixmap = |dim: usize| -> Vec<u8> {
            let mut buf = Vec::with_capacity(dim * dim * 4);
            for y in 0..dim {
                for x in 0..dim {
                    let edge = x == 0 || y == 0 || x + 1 == dim || y + 1 == dim;
                    if edge {
                        buf.extend_from_slice(&[255, 255, 255, 255]);
                    } else {
                        buf.extend_from_slice(&color);
                    }
                }
            }
            buf
        };

        Self {
            id: format!("niridesk-monkey-sni-{index}"),
            title: title.to_string(),
            icon_name: icon_name.to_string(),
            status: if index == 2 {
                "NeedsAttention".to_string()
            } else {
                "Active".to_string()
            },
            argb_24: make_pixmap(24),
            argb_16: make_pixmap(16),
            activations: Arc::new(AtomicUsize::new(0)),
        }
    }
}

type SniToolTipTuple = (String, Vec<(i32, i32, Vec<u8>)>, String, String);

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl SyntheticSniItem {
    #[zbus(property)]
    fn id(&self) -> &str {
        &self.id
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        &self.title
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        &self.status
    }

    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        &self.icon_name
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        vec![
            (24, 24, self.argb_24.clone()),
            (16, 16, self.argb_16.clone()),
        ]
    }

    #[zbus(property)]
    fn tool_tip(&self) -> SniToolTipTuple {
        (
            self.icon_name.clone(),
            Vec::new(),
            self.title.clone(),
            String::new(),
        )
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> zbus::ObjectPath<'static> {
        zbus::ObjectPath::try_from("/MenuBar").expect("static /MenuBar object path")
    }

    fn activate(&self, _x: i32, _y: i32) {
        self.activations.fetch_add(1, Ordering::SeqCst);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        self.activations.fetch_add(1, Ordering::SeqCst);
    }

    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

struct SyntheticDbusMenu {
    title: String,
    clicks: Arc<AtomicUsize>,
}

type SyntheticMenuLayoutReply = (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>));

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl SyntheticDbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> SyntheticMenuLayoutReply {
        let build_leaf = |id: i32, entries: &[(&str, Variant<'static>)]| -> OwnedVariant {
            let mut props = Dict::new(&Signature::Str, &Signature::Variant);
            for (k, v) in entries {
                let _ = props.append(
                    Variant::from((*k).to_string()),
                    Variant::Variant(Box::new(v.clone())),
                );
            }
            let st = Structure::builder()
                .add_field(id)
                .append_field(Variant::Dict(props))
                .append_field(Variant::Array(Array::new(&Signature::Variant)))
                .build()
                .expect("build DBusMenu leaf structure");
            OwnedVariant::try_from(Variant::Structure(st)).expect("convert DBusMenu OwnedVariant")
        };

        let item_open = build_leaf(
            10,
            &[
                ("label", Variant::from(self.title.clone())),
                ("enabled", Variant::Bool(true)),
                ("visible", Variant::Bool(true)),
            ],
        );
        let item_sep = build_leaf(
            11,
            &[
                ("type", Variant::from("separator".to_string())),
                ("visible", Variant::Bool(true)),
            ],
        );
        let item_quit = build_leaf(
            12,
            &[
                ("label", Variant::from("Fcitx5".to_string())),
                ("enabled", Variant::Bool(true)),
                ("visible", Variant::Bool(true)),
            ],
        );

        (
            1_u32,
            (
                parent_id,
                HashMap::new(),
                vec![item_open, item_sep, item_quit],
            ),
        )
    }

    fn event(&self, _id: i32, event_id: &str, _data: OwnedVariant, _timestamp: u32) {
        if event_id == "clicked" {
            self.clicks.fetch_add(1, Ordering::SeqCst);
        }
    }
}

pub(super) async fn run_stage_3_dbus_notification_and_sni_tray(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    initial_dnd: bool,
) -> Result<(StageReport, LatencyTracker, usize, usize, usize), MonkeyHarnessError> {
    let started = Instant::now();
    let notify_total = 120usize * (config.rounds as usize);
    let mut latency = LatencyTracker::with_capacity(notify_total + 96);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();
    let mut dbus_sent = 0usize;
    let mut dbus_closed = 0usize;
    let mut sni_tested = 0usize;

    // Resolve isolated D-Bus address safely (never spam host notification daemon unless explicit).
    let resolved_dbus = resolve_safe_monkey_dbus_address(config.dbus_address.as_deref());

    // Pre-build a >10 KiB CJK + Emoji + broken Pango markup payload.
    let toxic_chunk =
        "<b>unclosed<&<span foreground='bad'>空间猫娘通知洪泛测试🧪👨‍👩‍👧‍👦\u{202e}<script>x</script></i> ";
    let mut big_10kb_body = String::with_capacity(11_000);
    while big_10kb_body.len() < 10_400 {
        big_10kb_body.push_str(toxic_chunk);
    }

    if let Some(dbus_addr) = resolved_dbus {
        let conn = zbus::connection::Builder::address(dbus_addr.as_str())
            .build()
            .await
            .map_err(|e| MonkeyHarnessError::Dbus {
                address: dbus_addr.clone(),
                reason: e.to_string(),
            })?;

        let mut active_ids: Vec<u32> = Vec::with_capacity(notify_total);

        for idx in 0..notify_total {
            let (app_name, summary, body, actions): (&str, String, &str, Vec<&str>) = match idx % 6
            {
                0 => ("", String::new(), "", Vec::new()),
                1 => (
                    "niridesk-monkey-cjk",
                    format!("<b>未闭合标签<& #{idx} 空间空间架构"),
                    big_10kb_body.as_str(),
                    vec!["default", "打开 & <View>", "dismiss", "忽略"],
                ),
                2 => (
                    "niridesk-monkey-emoji",
                    format!("🧪🔥🐱 Emoji ZWJ Flood #{idx} 👩‍🔬🏳️‍🌈"),
                    "<markup attr=\"unterminated>broken &amp; &unknown; entity</bad>",
                    vec!["reply", "回复"],
                ),
                3 => (
                    "niridesk-monkey-replace",
                    format!("Rapid Replace Churn #{idx}"),
                    "Replacing prior notification ID under burst load",
                    vec!["default", "Open"],
                ),
                4 => (
                    "niridesk-monkey-odd-actions",
                    format!("Odd Action Tuple #{idx}"),
                    "Action array with orphan trailing key",
                    vec!["orphan_action_without_label"],
                ),
                _ => (
                    "niridesk-monkey",
                    format!("Standard Burst Notification #{idx}"),
                    "Sub-16ms main-loop responsiveness verification",
                    Vec::new(),
                ),
            };

            let replaces_id = if idx % 4 == 3 && !active_ids.is_empty() {
                *rng.choose(&active_ids)
            } else {
                0
            };

            let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
            match idx % 7 {
                0 => {
                    hints.insert("urgency", Variant::U8(0));
                }
                1 => {
                    hints.insert("urgency", Variant::U8(1));
                }
                2 => {
                    hints.insert("urgency", Variant::U8(2));
                }
                3 => {
                    hints.insert("urgency", Variant::U8(255));
                }
                4 => {
                    hints.insert("urgency", Variant::Bool(true));
                }
                5 => {
                    hints.insert("urgency", Variant::I32(2));
                }
                _ => {
                    hints.insert("urgency", Variant::Str(Str::from_static("critical")));
                }
            }
            if idx % 5 == 0 {
                hints.insert(
                    "x-canonical-private-synchronous",
                    Variant::Str(Str::from_static("monkey-sync")),
                );
            }

            let call_started = Instant::now();
            let reply = conn
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "Notify",
                    &(
                        app_name,
                        replaces_id,
                        "dialog-information-symbolic",
                        summary.as_str(),
                        body,
                        actions,
                        hints,
                        2500i32,
                    ),
                )
                .await
                .map_err(|e| MonkeyHarnessError::Dbus {
                    address: dbus_addr.clone(),
                    reason: format!("Notify call #{idx} failed: {e}"),
                })?;
            latency.record(call_started.elapsed());
            dbus_sent += 1;

            let assigned_id: u32 =
                reply
                    .body()
                    .deserialize()
                    .map_err(|e| MonkeyHarnessError::Dbus {
                        address: dbus_addr.clone(),
                        reason: format!("Notify #{idx} invalid u32 reply: {e}"),
                    })?;
            active_ids.push(assigned_id);

            if idx % 3 == 2 {
                let close_id = if idx % 9 == 8 { 999_999 } else { assigned_id };
                let close_started = Instant::now();
                let close_res = conn
                    .call_method(
                        Some("org.freedesktop.Notifications"),
                        "/org/freedesktop/Notifications",
                        Some("org.freedesktop.Notifications"),
                        "CloseNotification",
                        &(close_id,),
                    )
                    .await;
                latency.record(close_started.elapsed());
                if close_res.is_ok() {
                    dbus_closed += 1;
                }
            }

            if idx % 20 == 10 {
                let _ = timed_call(
                    client,
                    &config.socket_path,
                    DaemonRequest::DoNotDisturbToggle,
                    &mut latency,
                )
                .await?;
            }
            if idx == notify_total / 2 {
                let _ = timed_call(
                    client,
                    &config.socket_path,
                    DaemonRequest::Notifications,
                    &mut latency,
                )
                .await?;
                let _ = timed_call(
                    client,
                    &config.socket_path,
                    DaemonRequest::MonkeyProbe(MonkeyAction::SyntheticPointer {
                        surface: ShellSurface::Notifications,
                        x: 180.0,
                        y: 260.0,
                        button: None,
                        scroll_dy: Some(-120.0),
                    }),
                    &mut latency,
                )
                .await?;
            }
        }
        invariants.push(format!(
            "Dispatched {dbus_sent} real zbus org.freedesktop.Notifications.Notify calls (empty, 10KB CJK/Emoji/broken Pango markup, urgency 0/1/2/255 + wrong Variant types) and {dbus_closed} CloseNotification calls"
        ));

        // ---------------------------------------------------------------------
        // SNI System Tray Registration & Disconnect Chaos (4 synthetic items)
        // ---------------------------------------------------------------------
        let baseline_tray = fetch_snapshot_timed(client, &config.socket_path, &mut latency)
            .await?
            .tray_item_count;

        let specs: [(&str, &str, [u8; 4]); 4] = [
            ("Fcitx5", "", [255, 0x39, 0xC5, 0xBB]),
            ("Tailscale", "", [255, 0x38, 0xBD, 0xF8]),
            ("Steam", "applications-games-symbolic", [255, 0xFF, 0x4D, 0x97]),
            ("PipeWire", "audio-speakers-symbolic", [255, 0x34, 0xD3, 0x99]),
        ];

        let mut sni_conns: Vec<zbus::Connection> = Vec::with_capacity(4);
        let mut sni_reg_ok = true;

        for (idx, (title, icon_name, argb_color)) in specs.into_iter().enumerate() {
            let item = SyntheticSniItem::new(idx, title, icon_name, argb_color);
            let menu = SyntheticDbusMenu {
                title: title.to_string(),
                clicks: Arc::new(AtomicUsize::new(0)),
            };
            let item_conn = zbus::connection::Builder::address(dbus_addr.as_str())
                .serve_at("/StatusNotifierItem", item)
                .serve_at("/MenuBar", menu)
                .build()
                .await
                .map_err(|e| MonkeyHarnessError::Dbus {
                    address: dbus_addr.clone(),
                    reason: format!("spawn synthetic SNI connection #{idx} failed: {e}"),
                })?;

            let reg_started = Instant::now();
            let watcher_proxy = Proxy::new(
                &item_conn,
                "org.kde.StatusNotifierWatcher",
                "/StatusNotifierWatcher",
                "org.kde.StatusNotifierWatcher",
            )
            .await;

            match watcher_proxy {
                Ok(proxy) => {
                    if let Err(err) = proxy
                        .call::<_, _, ()>("RegisterStatusNotifierItem", &("/StatusNotifierItem",))
                        .await
                    {
                        sni_reg_ok = false;
                        failures.push(format!(
                            "SNI Tray Chaos: RegisterStatusNotifierItem #{idx} ({title}) failed: {err}"
                        ));
                    } else {
                        latency.record(reg_started.elapsed());
                        sni_tested += 1;
                    }
                }
                Err(err) => {
                    sni_reg_ok = false;
                    failures.push(format!(
                        "SNI Tray Chaos: failed building StatusNotifierWatcher proxy #{idx}: {err}"
                    ));
                }
            }

            // Exercise `com.canonical.dbusmenu.GetLayout` over the bus on `/MenuBar`.
            if let Some(unique) = item_conn.unique_name().map(|n| n.as_str().to_string()) {
                let _ = conn
                    .call_method(
                        Some(unique.as_str()),
                        "/MenuBar",
                        Some("com.canonical.dbusmenu"),
                        "GetLayout",
                        &(0_i32, -1_i32, Vec::<String>::new()),
                    )
                    .await;
            }

            sni_conns.push(item_conn);
        }

        if sni_reg_ok {
            let expected_min = baseline_tray.saturating_add(4);
            let mut observed_tray = baseline_tray;
            for _ in 0..40 {
                let snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
                observed_tray = snap.tray_item_count;
                if observed_tray >= expected_min {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if observed_tray < 4 || observed_tray < expected_min {
                failures.push(format!(
                    "SNI Tray Chaos: expected snapshot.tray_item_count >= {expected_min} after registering 4 StatusNotifierItem + DBusMenu objects, got {observed_tray}"
                ));
            }
        }

        // Drop all 4 synthetic SNI bus connections and assert `NameOwnerChanged` prunes back to baseline.
        for item_conn in sni_conns {
            let _ = item_conn.close().await;
        }

        if sni_reg_ok {
            let mut settled_tray = u32::MAX;
            for _ in 0..40 {
                let snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
                settled_tray = snap.tray_item_count;
                if settled_tray == baseline_tray {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if settled_tray != baseline_tray {
                failures.push(format!(
                    "SNI Tray Chaos: after dropping 4 SNI bus connections, snapshot.tray_item_count settled at {settled_tray} instead of baseline {baseline_tray}"
                ));
            } else {
                invariants.push(format!(
                    "Registered 4 synthetic org.kde.StatusNotifierItem + com.canonical.dbusmenu objects with ARGB32 IconPixmap bytes (tray_item_count >= {}), dropped connections, and verified NameOwnerChanged pruned tray_item_count cleanly back to {baseline_tray}",
                    baseline_tray + 4
                ));
            }
        }
    }

    // Also exercise `MonkeyAction::NotificationFlood` across urgencies 0, 1, 2, 255 + rapid DND flips.
    for (batch_idx, urgency) in [0u8, 1, 2, 255].into_iter().enumerate() {
        let count = 30 * config.rounds;
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood { count, urgency }),
            &mut latency,
        )
        .await?;
        match resp {
            DaemonResponse::MonkeyReport(rep) => {
                if !rep.ok {
                    failures.push(format!(
                        "NotificationFlood batch #{batch_idx} (urgency={urgency}) returned ok=false"
                    ));
                }
                if !rep.warnings.is_empty() {
                    failures.push(format!(
                        "NotificationFlood batch #{batch_idx} emitted markup/GTK warnings: {:?}",
                        rep.warnings
                    ));
                }
            }
            DaemonResponse::Error { code, message } => {
                failures.push(format!(
                    "NotificationFlood urgency={urgency} failed {code:?}: {message}"
                ));
            }
            _ => {}
        }
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DoNotDisturbToggle,
            &mut latency,
        )
        .await?;
    }

    // Clear all notifications and restore initial DND state.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::NotificationsClear,
        &mut latency,
    )
    .await?;

    let snap_after = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
    if snap_after.dnd_enabled != initial_dnd {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DoNotDisturbToggle,
            &mut latency,
        )
        .await?;
    }
    if snap_after.unread_notifications != 0 {
        failures.push(format!(
            "NotificationsClear left unread_notifications={} (expected 0)",
            snap_after.unread_notifications
        ));
    } else {
        invariants.push(
            "NotificationsClear reset unread badge to 0 with zero Pango markup parse errors"
                .to_string(),
        );
    }

    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 3,
        name: "D-Bus Notifications 120-Call Flood & 4-Item SNI Tray Chaos".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency, dbus_sent, dbus_closed, sni_tested))
}

fn resolve_safe_monkey_dbus_address(explicit: Option<&str>) -> Option<String> {
    if let Some(addr) = explicit.filter(|s| !s.trim().is_empty()) {
        return Some(addr.to_string());
    }
    if std::env::var("NIRIDESK_PRIVATE_PROBE").ok().as_deref() == Some("1") {
        return std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    }
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && (addr.contains("/tmp/") || addr.contains("niridesk-"))
    {
        return Some(addr);
    }
    None
}
