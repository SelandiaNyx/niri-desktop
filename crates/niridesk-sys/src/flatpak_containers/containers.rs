//! Local-only Docker/Podman runtime control. The displayed list is diagnostic.
//! A separate, opaque selection binds a full ID, verified engine and observed
//! instance. Every command and log request rechecks that exact selection.
//! Only the dedicated run-only CPU panel can request one authenticated
//! change on a verified system scope. It never reconnects to the engine.

mod lifecycle;
mod logs;
mod parse;
pub mod scheduling;
mod timestamp;
mod transport;
mod verify;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

pub use lifecycle::{
    control_container, probe_container_inventory, probe_live_containers, read_container_logs,
};
pub use parse::{parse_docker_ps_json_lines, parse_podman_ps_json, sanitize_container_logs};

const MAX_CONTAINER_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONTAINERS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ContainerRuntime {
    Docker,
    Podman,
}

impl ContainerRuntime {
    pub fn binary(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ContainerState {
    Running,
    Paused,
    Exited,
    Other,
}

impl ContainerState {
    pub fn from_raw(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "exited" | "stopped" | "created" | "configured" => Self::Exited,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
}

impl ContainerAction {
    pub fn subcommand(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveContainerInfo {
    pub runtime: ContainerRuntime,
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub state: ContainerState,
    pub state_raw: String,
    pub ports: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveContainersReport {
    pub docker_installed: bool,
    pub docker_daemon_reachable: bool,
    pub docker_error: Option<String>,
    pub podman_installed: bool,
    pub podman_reachable: bool,
    pub podman_error: Option<String>,
    pub containers: Vec<LiveContainerInfo>,
}

/// These categories are translated by Studio. Never present raw container,
/// socket or authentication errors supplied by a daemon to the user.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum ContainerIssue {
    #[error("container CLI not installed")]
    Missing,
    #[error("no local socket")]
    Offline,
    #[error("permission denied")]
    PermissionDenied,
    #[error("unsupported connection or remote context")]
    Remote,
    #[error("untrusted or mismatched runtime")]
    WrongRuntime,
    #[error("container runtime did not respond")]
    Failed,
    #[error("container runtime query timed out")]
    TimedOut,
    #[error("container response too large")]
    TooLarge,
    #[error("malformed container response")]
    Malformed,
    #[error("abbreviated or ambiguous container identity")]
    Ambiguous,
    #[error("container instance changed")]
    Changed,
    #[error("state does not allow the operation")]
    NotAllowed,
    #[error("state change not confirmed")]
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalRuntime {
    DockerSystem,
    DockerUser,
    PodmanUser,
}

#[derive(Clone, Debug)]
pub struct ContainerTarget {
    source: transport::Source,
    instance: verify::Instance,
    origin: Option<niridesk_config::container_cpu::Birth>,
}

impl ContainerTarget {
    pub fn scope(&self) -> LocalRuntime {
        self.source.scope()
    }
    pub fn permits(&self, action: ContainerAction) -> bool {
        self.instance.permits(action)
    }
}

#[derive(Clone, Debug, Default)]
pub struct ContainerInventory {
    report: LiveContainersReport,
    issues: BTreeMap<ContainerRuntime, ContainerIssue>,
    targets: BTreeMap<(ContainerRuntime, String), ContainerTarget>,
}

impl ContainerInventory {
    pub fn report(&self) -> &LiveContainersReport {
        &self.report
    }
    pub fn issue(&self, runtime: ContainerRuntime) -> Option<ContainerIssue> {
        self.issues.get(&runtime).copied()
    }
    pub fn target(&self, row: &LiveContainerInfo) -> Option<&ContainerTarget> {
        let target = self.targets.get(&(row.runtime, row.id.clone()))?;
        target.instance.matches(row).then_some(target)
    }
}

#[cfg(test)]
mod tests;
