//! Shared IPC client helpers and atomic JSON report writer for `niridesk_ctl::monkey`.
//!
//! Owns `connect_client`, `timed_call`, snapshot/health/tree fetchers, `close_all_interactive_surfaces`,
//! `ensure_rail_visible`, and symlink-safe atomic report persistence (`write_report_atomic`).
//! Does NOT own stage orchestration (`mod.rs`) or individual fuzz corpora.
//! Safety invariant: `write_report_atomic` creates temp files with `O_CREAT | O_EXCL` (`create_new`),
//! mode `0o600`, `sync_all()`, and cleans up the temp file on write/sync/rename failure.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, MonkeyProbeReport, ShellStateSnapshot,
    ShellSurface, SurfaceAction, WireCodec,
};

use super::types::{LatencyTracker, MonkeyHarnessError, MonkeySuiteReport};

static REPORT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) async fn connect_client(
    sock: &Path,
    codec: WireCodec,
) -> Result<IpcClient, MonkeyHarnessError> {
    let mut client = IpcClient::connect_with_codec(sock, codec)
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })?;
    // All workers, including the mixed-codec burst, authenticate the
    // connection they keep. Do not fall back to ping or an inferred path.
    let ready = client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::ProbeSession))
        .await
        .map_err(|_| MonkeyHarnessError::Isolation)?;
    match ready {
        DaemonResponse::ProbeSession {
            pid,
            ephemeral: true,
        } if client.peer_pid() == Some(pid) => Ok(client),
        _ => Err(MonkeyHarnessError::Isolation),
    }
}

pub(super) async fn timed_call(
    client: &mut IpcClient,
    sock: &Path,
    req: DaemonRequest,
    tracker: &mut LatencyTracker,
) -> Result<DaemonResponse, MonkeyHarnessError> {
    let operation = super::diagnostics::operation(&req);
    let t0 = Instant::now();
    let resp = client
        .call(req)
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })?;
    tracker.record_named(operation, t0.elapsed());
    Ok(resp)
}

pub(super) async fn fetch_snapshot(
    client: &mut IpcClient,
    sock: &Path,
) -> Result<ShellStateSnapshot, MonkeyHarnessError> {
    match client
        .call(DaemonRequest::GetStateSnapshot)
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })? {
        DaemonResponse::StateSnapshot(snap) => Ok(*snap),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: niridesk_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected StateSnapshot, got {other:?}"
            ))),
        }),
    }
}

pub(super) async fn fetch_snapshot_timed(
    client: &mut IpcClient,
    sock: &Path,
    tracker: &mut LatencyTracker,
) -> Result<ShellStateSnapshot, MonkeyHarnessError> {
    match timed_call(client, sock, DaemonRequest::GetStateSnapshot, tracker).await? {
        DaemonResponse::StateSnapshot(snap) => Ok(*snap),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: niridesk_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected StateSnapshot, got {other:?}"
            ))),
        }),
    }
}

pub(super) async fn fetch_health(
    client: &mut IpcClient,
    sock: &Path,
) -> Result<MonkeyProbeReport, MonkeyHarnessError> {
    match client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics))
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })? {
        DaemonResponse::MonkeyReport(rep) => Ok(rep),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: niridesk_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected MonkeyReport(HealthMetrics), got {other:?}"
            ))),
        }),
    }
}

pub(super) async fn fetch_tree(
    client: &mut IpcClient,
    sock: &Path,
    tracker: &mut LatencyTracker,
) -> Result<MonkeyProbeReport, MonkeyHarnessError> {
    match timed_call(
        client,
        sock,
        DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree),
        tracker,
    )
    .await?
    {
        DaemonResponse::MonkeyReport(rep) => Ok(rep),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: niridesk_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected MonkeyReport(InspectTree), got {other:?}"
            ))),
        }),
    }
}

const INTERACTIVE_OVERLAY_NAMESPACES: [&str; 8] = [
    "niridesk-omniray",
    "niridesk-deck",
    "niridesk-island",
    "niridesk-notifications",
    "niridesk-ai",
    "niridesk-power",
    "niridesk-polkit",
    "niridesk-passkey",
];

pub(super) async fn fetch_tree_untimed(
    client: &mut IpcClient,
    sock: &Path,
) -> Result<MonkeyProbeReport, MonkeyHarnessError> {
    match client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree))
        .await
        .map_err(|source| MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })? {
        DaemonResponse::MonkeyReport(rep) => Ok(rep),
        other => Err(MonkeyHarnessError::Ipc {
            socket: sock.to_path_buf(),
            source: niridesk_ipc::IpcError::Io(std::io::Error::other(format!(
                "expected MonkeyReport(InspectTree), got {other:?}"
            ))),
        }),
    }
}

/// Wait for retired interactive overlays to finish their frame-clock-safe deferred unmap and
/// `350ms` post-unmap `WidgetExt::unrealize` + `malloc_trim(0)` reclamation before returning
/// settled `/proc/self` RSS and open-FD metrics.
///
/// Does NOT record latency samples into stage trackers. When `settle_ms == 0` (mock unit tests),
/// returns `fetch_health` immediately once `InspectTree` reports no open overlays.
pub(super) async fn wait_for_reclaim_settled(
    client: &mut IpcClient,
    sock: &Path,
    settle_ms: u64,
) -> Result<MonkeyProbeReport, MonkeyHarnessError> {
    for _ in 0..20 {
        let tree = fetch_tree_untimed(client, sock).await?;
        let any_open = tree
            .mapped_surfaces
            .iter()
            .any(|ns| INTERACTIVE_OVERLAY_NAMESPACES.contains(&ns.as_str()));
        if !any_open {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    if settle_ms == 0 {
        return fetch_health(client, sock).await;
    }

    tokio::time::sleep(Duration::from_millis(settle_ms)).await;
    let mut prev = fetch_health(client, sock).await?;
    // Allow up to 3 extra 150ms stabilization probes ONLY while FDs or RSS are actively dropping
    // (e.g., if `GDK_FRAME_PREPARING` slightly delayed unmap on a loaded nested compositor).
    // A genuine leak stays flat/high and exits immediately so the gate fails closed.
    let probe_step = Duration::from_millis(settle_ms.clamp(15, 150));
    for _ in 0..3 {
        tokio::time::sleep(probe_step).await;
        let next = fetch_health(client, sock).await?;
        let still_reclaiming =
            next.open_fds < prev.open_fds || next.rss_kib.saturating_add(512) < prev.rss_kib;
        prev = next;
        if !still_reclaiming {
            break;
        }
    }
    Ok(prev)
}

pub(super) async fn close_all_interactive_surfaces(
    client: &mut IpcClient,
    sock: &Path,
) -> Result<(), MonkeyHarnessError> {
    for surface in [
        ShellSurface::Launcher,
        ShellSurface::Clipboard,
        ShellSurface::QuickDeck,
        ShellSurface::DynamicIsland,
        ShellSurface::AiDrawer,
        ShellSurface::Studio(None),
        ShellSurface::Notifications,
        ShellSurface::PowerMenu,
    ] {
        let _ = client
            .call(DaemonRequest::Surface {
                surface,
                action: SurfaceAction::Close,
            })
            .await
            .map_err(|source| MonkeyHarnessError::Ipc {
                socket: sock.to_path_buf(),
                source,
            })?;
    }
    Ok(())
}

/// Ensure `snapshot.rail_visible` matches `desired` using `BarToggle` (idempotent when already set).
pub(super) async fn ensure_rail_visible(
    client: &mut IpcClient,
    sock: &Path,
    desired: bool,
    tracker: &mut LatencyTracker,
) -> Result<(), MonkeyHarnessError> {
    let snap = fetch_snapshot_timed(client, sock, tracker).await?;
    if snap.rail_visible != desired {
        let _ = timed_call(client, sock, DaemonRequest::BarToggle, tracker).await?;
    }
    Ok(())
}

/// Persist a [`MonkeySuiteReport`] atomically using `create_new(true)` (`O_EXCL`), `0o600`, and `sync_all()`.
pub(crate) fn write_report_atomic(
    path: &Path,
    report: &MonkeySuiteReport,
) -> Result<(), MonkeyHarnessError> {
    let Some(file_name) = path.file_name().filter(|n| !n.is_empty()) else {
        return Err(MonkeyHarnessError::ReportIo {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "report path must end with a valid file name",
            ),
        });
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| MonkeyHarnessError::ReportIo {
        path: path.to_path_buf(),
        source,
    })?;

    // Reject symlink targets explicitly before renaming over them so a stale link cannot redirect writes.
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(MonkeyHarnessError::ReportIo {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to write monkey report over a symlink",
            ),
        });
    }

    let bytes = serde_json::to_vec_pretty(report).map_err(|e| MonkeyHarnessError::ReportIo {
        path: path.to_path_buf(),
        source: std::io::Error::other(e),
    })?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut created = None;
    let mut tmp_path = parent.to_path_buf();
    for _ in 0..8 {
        let seq = REPORT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".{}.tmp.{}.{}.{}",
            file_name.to_string_lossy(),
            std::process::id(),
            nonce,
            seq
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(file) => {
                tmp_path = candidate;
                created = Some(file);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(MonkeyHarnessError::ReportIo {
                    path: candidate,
                    source,
                });
            }
        }
    }
    let Some(mut file) = created else {
        return Err(MonkeyHarnessError::ReportIo {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "could not allocate unique temp file for monkey report",
            ),
        });
    };

    if let Err(source) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(MonkeyHarnessError::ReportIo {
            path: tmp_path,
            source,
        });
    }
    drop(file);

    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(MonkeyHarnessError::ReportIo {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}
