//! Stage 2D: Strict non-focus-stealing Micro-OSD & Toast invariant checks.
//!
//! Covers:
//! - Rotating `osd_focus_checks` (`50 * rounds`) Volume, Brightness, MicMute, Custom, and
//!   NotificationFlood requests while asserting `focused_app_id` and nested Niri focused
//!   window ID remain unchanged every 10th trigger.
//! - Querying focus on the same connection that proved the Niri outputs virtual.
//!
//! Does NOT handle interactive input fuzzing (`geometry_fuzz.rs`) or virtual keyboard injection
//! (`wayland_gate.rs`).

#[cfg(test)]
use std::path::Path;
use std::time::Duration;

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, OsdPayload, UiLocale};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const NIRI_SOCKET_TIMEOUT: Duration = Duration::from_secs(2);

use super::super::helpers::{
    close_all_interactive_surfaces, fetch_snapshot, fetch_snapshot_timed, timed_call,
};
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError};

/// Builds the rotating Micro-OSD or toast notification request for trigger index `idx`.
pub(super) fn build_osd_request(idx: usize, locale: UiLocale) -> DaemonRequest {
    match idx % 5 {
        0 => DaemonRequest::Osd(OsdPayload::Volume {
            // Reduce modulo 101 before multiplying so arbitrary `usize` indices (including >= 21_846) never overflow.
            percent: (((idx % 101) * 3) % 101) as u16,
            muted: false,
            device_label: Some("PipeWire".to_string()),
        }),
        1 => DaemonRequest::Osd(OsdPayload::Brightness {
            // Reduce modulo 20 (since `gcd(5, 100) == 5`) to prevent `idx * 5` overflow near `usize::MAX`.
            percent: (((idx % 20) * 5) + 1) as u8,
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
    let focused_lower = focused_app.to_ascii_lowercase();
    if focused_lower.contains("niridesk-osd") || focused_lower.contains("niridesk-toast") {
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

    let external = client.peer_pid() != Some(std::process::id());
    if external && baseline_niri_focus.is_none() {
        return Err(MonkeyHarnessError::Isolation);
    }
    for idx in 0..osd_focus_checks {
        let osd_req = build_osd_request(idx, baseline_focus_snap.locale);
        let resp = timed_call(client, &config.socket_path, osd_req, latency).await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!("OSD focus trigger #{idx} failed {code:?}: {message}"));
        }

        if idx % 10 == 9 {
            let after_snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
            let after_niri_focus = query_nested_niri_focused_window_id().await;
            if external && after_niri_focus.is_none() {
                return Err(MonkeyHarnessError::Isolation);
            }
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
        let obj = win.as_object()?;
        Some(obj.get("id").and_then(serde_json::Value::as_u64))
    }
}

/// Only queries `$NIRI_SOCKET` when inside an isolated nested-compositor probe so the host session stays untouched.
async fn query_nested_niri_focused_window_id() -> Option<Option<u64>> {
    let pair = niridesk_ipc::nested::verified_display()?;
    pair.niri.set_nonblocking(true).ok()?;
    // Niri serves newline-delimited requests on this same stream. Never
    // resolve the path again between Outputs and FocusedWindow.
    query_focus(UnixStream::from_std(pair.niri).ok()?, NIRI_SOCKET_TIMEOUT).await
}

#[cfg(test)]
pub(super) async fn query_niri_focused_window_at(
    sock: &Path,
    timeout: Duration,
) -> Option<Option<u64>> {
    let stream = tokio::time::timeout(timeout, UnixStream::connect(sock))
        .await
        .ok()?
        .ok()?;
    query_focus(stream, timeout).await
}

async fn query_focus(mut stream: UnixStream, timeout: Duration) -> Option<Option<u64>> {
    tokio::time::timeout(timeout, stream.write_all(b"\"FocusedWindow\"\n"))
        .await
        .ok()?
        .ok()?;
    tokio::time::timeout(timeout, stream.flush())
        .await
        .ok()?
        .ok()?;
    let mut reader = BufReader::new(stream.take(65537));
    let mut line = String::new();
    let bytes = tokio::time::timeout(timeout, reader.read_line(&mut line))
        .await
        .ok()?
        .ok()?;
    if bytes == 0 || bytes > 65536 || !line.ends_with('\n') {
        return None;
    }
    parse_focused_window_id(&line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn query_niri_focused_window_at_parses_response_and_times_out_on_hang() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-ctl-niri-focus-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        if std::fs::create_dir_all(&dir).is_err() {
            panic!("create temp dir");
        }

        let ok_sock = dir.join("ok.sock");
        let Ok(ok_listener) = UnixListener::bind(&ok_sock) else {
            panic!("bind ok listener");
        };
        let ok_srv = tokio::spawn(async move {
            if let Ok((mut s, _)) = ok_listener.accept().await {
                let mut reader = BufReader::new(&mut s);
                let mut req = String::new();
                let _ = reader.read_line(&mut req).await;
                let _ = s
                    .write_all(b"{\"Ok\":{\"FocusedWindow\":{\"id\":42}}}\n")
                    .await;
                let _ = s.flush().await;
            }
        });
        assert_eq!(
            query_niri_focused_window_at(&ok_sock, Duration::from_secs(1)).await,
            Some(Some(42))
        );
        ok_srv.abort();

        let hang_sock = dir.join("hang.sock");
        let Ok(hang_listener) = UnixListener::bind(&hang_sock) else {
            panic!("bind hang listener");
        };
        let hang_srv = tokio::spawn(async move {
            if let Ok((_s, _)) = hang_listener.accept().await {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        assert_eq!(
            query_niri_focused_window_at(&hang_sock, Duration::from_millis(50)).await,
            None
        );
        hang_srv.abort();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
