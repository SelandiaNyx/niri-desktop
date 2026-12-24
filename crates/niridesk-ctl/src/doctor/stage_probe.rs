//! Read-only, zero-PII live probe for `niridesk-stage`'s NDJSON Unix-domain IPC socket.
//!
//! - **Owns**: [`DoctorStageProbe`], [`probe_stage_ipc`], [`probe_default_stage_socket`], and
//!   [`synthesize_stage_check`].
//! - **Does NOT own**: `niridesk-shell` RPC probing (`collect.rs`), topology probing (`topology.rs`), redaction rules (`redact.rs`),
//!   or `.tar.gz` writing (`archive.rs`).
//! - **Safety & privacy boundaries**:
//!   - Strictly omits `active_wallpaper` file path and `pid` from [`DoctorStageProbe`] so user
//!     media paths can never leak into diagnostic archives.
//!   - Hard 1-second timeout and `MAX_STAGE_IPC_LINE_BYTES` (`64 KiB`) single-line read cap.
//!   - Zero GTK, zero `niridesk-sys`, zero subprocess spawning.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use niridesk_ipc::stage::{
    MAX_STAGE_IPC_LINE_BYTES, StageOutputInfo, StageRailOutputPolicy, StageRequest, StageResponse,
    StageRole, resolve_default_stage_socket_path,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::collect::{CheckSeverity, DoctorCheck};

const STAGE_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// Strictly non-PII subset of `niridesk-stage`'s live `Pong` telemetry.
///
/// Deliberately omits `active_wallpaper` and `pid`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorStageProbe {
    pub reachable: bool,
    pub error: Option<String>,
    pub ipc_rtt_us: Option<u64>,
    pub role: Option<String>,
    pub bound_render_node: Option<String>,
    pub main_device_matches: Option<bool>,
    pub swap_interval: Option<i32>,
    pub wallpaper_visible: Option<bool>,
    pub rail_visible: Option<bool>,
    pub rail_style: Option<String>,
    pub dock_edge: Option<String>,
    pub output_scale_120: Option<u32>,
    pub output_policy: Option<String>,
    pub outputs: Vec<StageOutputInfo>,
}

/// Resolve the default per-user `niridesk-stage` socket path without falling back to `/tmp`.
pub(super) fn probe_default_stage_socket() -> Option<PathBuf> {
    resolve_default_stage_socket_path().ok()
}

fn format_stage_role(role: StageRole) -> &'static str {
    match role {
        StageRole::Wallpaper => "wallpaper",
        StageRole::Full => "full",
    }
}

fn format_output_policy(policy: StageRailOutputPolicy) -> &'static str {
    match policy {
        StageRailOutputPolicy::Primary => "primary",
        StageRailOutputPolicy::Focused => "focused",
        StageRailOutputPolicy::All => "all",
    }
}

/// Send one `StageRequest::Ping` over NDJSON Unix IPC with a 1s timeout and bounded 64 KiB read.
pub async fn probe_stage_ipc(socket: &Path) -> DoctorStageProbe {
    if !socket.exists() {
        return DoctorStageProbe::default();
    }
    let t0 = Instant::now();
    let res = tokio::time::timeout(STAGE_PROBE_TIMEOUT, async {
        let stream = UnixStream::connect(socket)
            .await
            .map_err(|e| format!("connect failed: {e}"))?;
        let (read_half, mut write_half) = stream.into_split();

        let mut req_line = serde_json::to_string(&StageRequest::Ping)
            .map_err(|e| format!("encode ping failed: {e}"))?;
        req_line.push('\n');
        write_half
            .write_all(req_line.as_bytes())
            .await
            .map_err(|e| format!("write ping failed: {e}"))?;
        write_half
            .flush()
            .await
            .map_err(|e| format!("flush ping failed: {e}"))?;

        let limit = (MAX_STAGE_IPC_LINE_BYTES + 1) as u64;
        let mut reader = BufReader::new(read_half.take(limit));
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("read pong failed: {e}"))?;
        if n == 0 {
            return Err("unexpected EOF reading stage response".to_string());
        }
        if line.len() > MAX_STAGE_IPC_LINE_BYTES {
            return Err("stage response exceeded 64 KiB line limit".to_string());
        }
        serde_json::from_str::<StageResponse>(line.trim())
            .map_err(|e| format!("invalid stage response JSON: {e}"))
    })
    .await;
    let rtt_us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);

    match res {
        Ok(Ok(StageResponse::Pong {
            role,
            bound_render_node,
            main_device_matches,
            swap_interval,
            wallpaper_visible,
            rail_visible,
            rail_style,
            dock_edge,
            output_scale_120,
            output_policy,
            outputs,
            ..
        })) => DoctorStageProbe {
            reachable: true,
            error: None,
            ipc_rtt_us: Some(rtt_us),
            role: Some(format_stage_role(role).to_string()),
            bound_render_node,
            main_device_matches: Some(main_device_matches),
            swap_interval: Some(swap_interval),
            wallpaper_visible: Some(wallpaper_visible),
            rail_visible: Some(rail_visible),
            rail_style: Some(rail_style),
            dock_edge: Some(dock_edge),
            output_scale_120: Some(output_scale_120),
            output_policy: Some(format_output_policy(output_policy).to_string()),
            outputs,
        },
        Ok(Ok(other)) => DoctorStageProbe {
            error: Some(format!("unexpected stage response: {other:?}")),
            ..DoctorStageProbe::default()
        },
        Ok(Err(err)) => DoctorStageProbe {
            error: Some(err),
            ..DoctorStageProbe::default()
        },
        Err(_) => DoctorStageProbe {
            error: Some("stage IPC probe timed out".to_string()),
            ..DoctorStageProbe::default()
        },
    }
}

/// Synthesize the `stage-engine` health check entry from a [`DoctorStageProbe`].
pub(super) fn synthesize_stage_check(stage: &DoctorStageProbe) -> DoctorCheck {
    if !stage.reachable {
        return DoctorCheck {
            id: "stage-engine".into(),
            severity: CheckSeverity::Warn,
            detail: "offline".into(),
        };
    }
    if stage.main_device_matches == Some(false) {
        return DoctorCheck {
            id: "stage-engine".into(),
            severity: CheckSeverity::Warn,
            detail: "gpu_mismatch".into(),
        };
    }
    if stage.swap_interval.is_some_and(|v| v != 0) {
        return DoctorCheck {
            id: "stage-engine".into(),
            severity: CheckSeverity::Warn,
            detail: "swap_interval_nonzero".into(),
        };
    }
    DoctorCheck {
        id: "stage-engine".into(),
        severity: CheckSeverity::Ok,
        detail: format!("{}us", stage.ipc_rtt_us.unwrap_or(0)),
    }
}
