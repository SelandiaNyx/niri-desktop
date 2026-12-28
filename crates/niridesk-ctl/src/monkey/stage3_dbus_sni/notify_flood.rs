//! Stage 3 notification flood engine for `niridesk-ctl monkey`.
//!
//! Owns the >10 KiB toxic CJK/Emoji/broken-Pango payload generator, the real zbus
//! `org.freedesktop.Notifications.Notify` / `CloseNotification` burst loop (with mid-burst
//! DND toggles and synthetic scroll probe), and the IPC `MonkeyAction::NotificationFlood`
//! sweep across urgency levels `[0, 1, 2, 255]`.
//!
//! Does NOT own SNI tray registration/pruning (`sni_churn.rs`) or synthetic D-Bus objects (`sni_fakes.rs`).

use std::collections::HashMap;
use std::time::Instant;

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, ShellSurface};
use zbus::{Connection, Str, Variant};

use super::super::helpers::timed_call;
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng};

/// Resolve an isolated D-Bus session bus address without spamming a live desktop daemon.
pub(super) fn resolve_safe_monkey_dbus_address(explicit: Option<&str>) -> Option<String> {
    let private_probe = std::env::var("NIRIDESK_PRIVATE_PROBE").ok();
    let session_addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    resolve_dbus_address_from(explicit, private_probe.as_deref(), session_addr.as_deref())
}

/// Return `true` only when `addr` is a single, clean `unix:path=/...` D-Bus address whose parsed
/// filesystem path lies under `/tmp/` or contains a path component prefixed with `niridesk-`.
fn is_isolated_unix_dbus_address(addr: &str) -> bool {
    let trimmed = addr.trim();
    if trimmed.is_empty()
        || trimmed != addr
        || addr.contains(';')
        || addr.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{061C}'
                        | '\u{200B}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2060}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{FEFF}'
                )
        })
    {
        return false;
    }
    let Some(params) = addr.strip_prefix("unix:") else {
        return false;
    };
    let mut path_val: Option<&str> = None;
    for pair in params.split(',') {
        let Some((key, val)) = pair.split_once('=') else {
            return false;
        };
        if key.is_empty() || val.is_empty() {
            return false;
        }
        if matches!(key, "abstract" | "tmpdir" | "dir") {
            return false;
        }
        if key == "path" {
            if path_val.is_some() {
                return false;
            }
            path_val = Some(val);
        }
    }
    let Some(path) = path_val else {
        return false;
    };
    if !path.starts_with('/') || path.ends_with('/') || path.ends_with("/.") || path.contains('%') {
        return false;
    }
    let fs_path = std::path::Path::new(path);
    if fs_path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
        || fs_path.file_name().is_none()
    {
        return false;
    }
    if path.starts_with("/tmp/") && path.len() > "/tmp/".len() {
        return true;
    }
    fs_path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.starts_with("niridesk-"))
    })
}

/// Pure isolation gate used by [`resolve_safe_monkey_dbus_address`] so unit tests can verify
/// every allow/refuse branch without mutating process environment variables.
pub(super) fn resolve_dbus_address_from(
    explicit: Option<&str>,
    private_probe: Option<&str>,
    session_addr: Option<&str>,
) -> Option<String> {
    if let Some(addr) = explicit.filter(|s| !s.trim().is_empty()) {
        return Some(addr.to_string());
    }
    if private_probe == Some("1") {
        return session_addr
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
    }
    if let Some(addr) = session_addr.filter(|s| is_isolated_unix_dbus_address(s)) {
        return Some(addr.to_string());
    }
    None
}

/// Pre-build a >10 KiB CJK + Emoji ZWJ + bidi-override + broken Pango markup payload.
pub(super) fn build_toxic_notification_body() -> String {
    let toxic_chunk =
        "<b>unclosed<&<span foreground='bad'>空间猫娘通知洪泛测试🧪👨‍👩‍👧‍👦\u{202e}<script>x</script></i> ";
    let mut big_10kb_body = String::with_capacity(11_000);
    while big_10kb_body.len() < 10_400 {
        big_10kb_body.push_str(toxic_chunk);
    }
    big_10kb_body
}

/// Dispatch `notify_total` real `org.freedesktop.Notifications.Notify` calls (with mixed valid,
/// empty, >10 KiB broken markup, odd action arrays, replace-ID churn, and wrong `urgency` variant
/// types) interleaved with `CloseNotification`, DND toggles, and a mid-burst scroll probe.
///
/// Returns `(dbus_sent, dbus_closed)`.
// Retained: internal Stage 3 helper threading live D-Bus, IPC, RNG, latency, and report state.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_dbus_notification_flood(
    conn: &Connection,
    dbus_addr: &str,
    notify_total: usize,
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    latency: &mut LatencyTracker,
    invariants: &mut Vec<String>,
) -> Result<(usize, usize), MonkeyHarnessError> {
    let big_10kb_body = build_toxic_notification_body();
    let mut active_ids: Vec<u32> = Vec::with_capacity(notify_total);
    let mut dbus_sent = 0usize;
    let mut dbus_closed = 0usize;

    for idx in 0..notify_total {
        let (app_name, summary, body, actions): (&str, String, &str, Vec<&str>) = match idx % 6 {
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
                address: dbus_addr.to_string(),
                reason: format!("Notify call #{idx} failed: {e}"),
            })?;
        latency.record_named("D-Bus.Notify", call_started.elapsed());
        dbus_sent += 1;

        let assigned_id: u32 =
            reply
                .body()
                .deserialize()
                .map_err(|e| MonkeyHarnessError::Dbus {
                    address: dbus_addr.to_string(),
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
            latency.record_named("D-Bus.CloseNotification", close_started.elapsed());
            if close_res.is_ok() {
                dbus_closed += 1;
            }
        }

        if idx % 20 == 10 {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::DoNotDisturbToggle,
                latency,
            )
            .await?;
        }
        if idx == notify_total / 2 {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::Notifications,
                latency,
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
                latency,
            )
            .await?;
        }
    }

    invariants.push(format!(
        "Dispatched {dbus_sent} real zbus org.freedesktop.Notifications.Notify calls (empty, 10KB CJK/Emoji/broken Pango markup, urgency 0/1/2/255 + wrong Variant types) and {dbus_closed} CloseNotification calls"
    ));

    Ok((dbus_sent, dbus_closed))
}

/// Compute the per-batch notification flood count with saturating multiplication.
pub(super) fn flood_batch_count(rounds: u32) -> u32 {
    30u32.saturating_mul(rounds)
}

/// Exercise `MonkeyAction::NotificationFlood` across urgencies 0, 1, 2, 255 with rapid DND flips.
pub(super) async fn run_ipc_notification_flood_batches(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    for (batch_idx, urgency) in [0u8, 1, 2, 255].into_iter().enumerate() {
        let count = flood_batch_count(config.rounds);
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood { count, urgency }),
            latency,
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
            latency,
        )
        .await?;
    }
    Ok(())
}
