//! Internal, bounded performance operations. An IPC reply token belongs
//! to exactly one queued request. Never carry general daemon commands,
//! paths, or user text into the performance worker.

use niridesk_ipc::{DaemonRequest, DaemonResponse, ErrorCode, PerfMode, PerformanceAction};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PerformanceOp {
    Review(PerformanceAction),
    SceneInspect,
    SceneUndo {
        revision: [u8; 32],
    },
    Scene {
        revision: [u8; 32],
        mode: PerfMode,
        auto_enabled: bool,
    },
    Set(PerfMode, Option<bool>),
    Cycle,
    Auto(Option<bool>),
    Reload,
}

impl PerformanceOp {
    pub fn from_ipc(request: &DaemonRequest) -> Option<Self> {
        match *request {
            DaemonRequest::Performance(action) => Some(Self::Review(action)),
            DaemonRequest::PerfSet { mode, auto_enabled } => Some(Self::Set(mode, auto_enabled)),
            DaemonRequest::PerfCycle => Some(Self::Cycle),
            DaemonRequest::PerfSetAuto { enabled } => Some(Self::Auto(Some(enabled))),
            DaemonRequest::PerfToggleAuto => Some(Self::Auto(None)),
            DaemonRequest::ReloadPerformancePolicy => Some(Self::Reload),
            _ => None,
        }
    }

    pub fn announce(self) -> bool {
        !matches!(
            self,
            Self::Reload | Self::SceneInspect | Self::Review(PerformanceAction::Inspect)
        )
    }
}

#[derive(Debug)]
pub struct PerformanceRequest {
    pub operation: PerformanceOp,
    pub reply: Option<oneshot::Sender<DaemonResponse>>,
    pub announce: bool,
    created: Instant,
}

impl PerformanceRequest {
    pub fn new(
        operation: PerformanceOp,
        reply: Option<oneshot::Sender<DaemonResponse>>,
        announce: bool,
    ) -> Self {
        Self {
            operation,
            reply,
            announce: announce && operation.announce(),
            created: Instant::now(),
        }
    }

    pub fn expired(&self) -> bool {
        self.created.elapsed() >= Duration::from_secs(2)
            || self.reply.as_ref().is_some_and(|tx| tx.is_closed())
    }

    pub fn reject(self) {
        if let Some(tx) = self.reply {
            let _ = tx.send(Self::error("performance_busy"));
        }
    }

    pub fn error(message: &'static str) -> DaemonResponse {
        DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: message.into(),
        }
    }
}
