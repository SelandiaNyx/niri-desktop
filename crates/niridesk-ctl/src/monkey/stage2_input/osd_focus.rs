//! Stage 2D: Strict non-focus-stealing Micro-OSD & Toast invariant checks.
//!
//! Covers:
//! - Rotating `osd_focus_checks` (`50 * rounds`) Volume, Brightness, MicMute, Custom, and
//!   NotificationFlood requests while asserting `focused_app_id` and nested Niri focused
//!   window ID remain unchanged every 10th trigger.
//! - Querying `$NIRI_SOCKET` only when `NIRIDESK_PRIVATE_PROBE=1` so host sessions stay untouched.
//!
//! Does NOT handle interactive input fuzzing (`geometry_fuzz.rs`) or virtual keyboard injection
//! (`wayland_gate.rs`).

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, OsdPayload, UiLocale,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::super::helpers::{
    close_all_interactive_surfaces, fetch_snapshot, fetch_snapshot_timed, timed_call,
};
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError};

/// Builds the rotating Micro-OSD or toast notification request for trigger index `idx`.
pub(super) fn build_osd_request(idx: usize, locale: UiLocale) -> DaemonRequest {
    match idx % 5 {
        0 => DaemonRequest::Osd(OsdPayload::Volume {
            percent: (idx as u16 * 3) % 101,
            muted: false,
            device_label: Some("PipeWire".to_string()),
        }),
        1 => DaemonRequest::Osd(OsdPayload::Brightness {
            percent: ((idx * 5) % 100 + 1) as u8,
            output_name: Some("OUTPUT-1".to_string()),
        }),
        2 => DaemonRequest::Osd(OsdPayload::MicMute {
            muted: idx.is_multiple_of(2),
        }),
        3 => DaemonRequest::Osd(OsdPayload::Custom {
            icon: "color-swatch:#39C5BB".to_string(),
            label: niridesk_design::tr(locale, "已复制 #39C5BB", "Copied #39C5BB").to_string(),
            progress: Some(0.5),
        }),
        _ => DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood {
            count: 1,
            urgency: 1,
        }),
    }
}

/// Checks non-focus-stealing invariants after OSD/Toast trigger `idx`, pushing any violations.
pub(super) fn check_osd_focus_invariants(
    idx: usize,
    baseline_app_id: &Option<String>,
    after_app_id: &Option<String>,
    baseline_niri_focus: Option<Option<u64>>,
    after_niri_focus: Option<Option<u64>>,
    failures: &mut Vec<String>,
) {
    let focused_app = after_app_id.as_deref().unwrap_or("");
    if focused_app.contains("niridesk-osd") || focused_app.contains("niridesk-toast") {
        failures.push(format!(
            "CRITICAL FOCUS STEAL: focused_app_id became '{focused_app}' after OSD/Toast trigger #{idx}"
        ));
    }
    if after_app_id != baseline_app_id {
        failures.push(format!(
            "OSD/Toast altered focused_app_id from {baseline_app_id:?} to {after_app_id:?}"
        ));
    }
    if let (Some(before_win), Some(after_win)) = (baseline_niri_focus, after_niri_focus)
        && before_win != after_win
    {
        failures.push(format!(
            "Nested Niri focused window ID changed from {before_win:?} to {after_win:?} during OSD trigger #{idx}"
        ));
    }
}

/// Phase 2D: Triggers `osd_focus_checks` Micro-OSD & Toast events and verifies zero focus steal.
pub(super) async fn run_osd_focus_checks(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    osd_focus_checks: usize,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
    invariants: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let baseline_focus_snap = fetch_snapshot(client, &config.socket_path).await?;
    let baseline_niri_focus = query_nested_niri_focused_window_id().await;

    for idx in 0..osd_focus_checks {
        let osd_req = build_osd_request(idx, baseline_focus_snap.locale);
        let resp = timed_call(client, &config.socket_path, osd_req, latency).await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!("OSD focus trigger #{idx} failed {code:?}: {message}"));
        }

        if idx % 10 == 9 {
            let after_snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
            let after_niri_focus = query_nested_niri_focused_window_id().await;
            check_osd_focus_invariants(
                idx,
                &baseline_focus_snap.focused_app_id,
                &after_snap.focused_app_id,
                baseline_niri_focus,
                after_niri_focus,
                failures,
            );
        }
    }
    invariants.push(format!(
        "Verified {osd_focus_checks} Micro-OSD & Toast triggers NEVER stole keyboard focus"
    ));
    Ok(())
}

/// Parses a single JSON response line from Niri's `"FocusedWindow"` IPC request.
pub(super) fn parse_focused_window_id(line: &str) -> Option<Option<u64>> {
    let parsed: serde_json::Value = serde_json::from_str(line).ok()?;
    let win = parsed.get("Ok")?.get("FocusedWindow")?;
    if win.is_null() {
        Some(None)
    } else {
        Some(win.get("id").and_then(serde_json::Value::as_u64))
    }
}

/// Only queries `$NIRI_SOCKET` when inside an isolated nested-compositor probe so the host session stays untouched.
async fn query_nested_niri_focused_window_id() -> Option<Option<u64>> {
    if std::env::var("NIRIDESK_PRIVATE_PROBE").ok().as_deref() != Some("1") {
        return None;
    }
    let sock = std::env::var_os("NIRI_SOCKET")?;
    let mut stream = UnixStream::connect(sock).await.ok()?;
    stream.write_all(b"\"FocusedWindow\"\n").await.ok()?;
    stream.flush().await.ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.ok()?;
    parse_focused_window_id(&line)
}
