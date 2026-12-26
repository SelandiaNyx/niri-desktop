//! Live Docker and Podman container runtime probing, lifecycle control, and bounded log reading.
//!
//! - **Owns**: `ContainerRuntime`, `ContainerState`, `ContainerAction`, `LiveContainerInfo`,
//!   `LiveContainersReport`, Docker/Podman JSON parsers, log truncation/sanitization, and async
//!   `probe_live_containers` / `control_container` / `read_container_logs`.
//! - **Does NOT own**: Flatpak sandbox overrides (`flatpak.rs`), Waydroid (`waydroid.rs`), or
//!   shared validators/subprocess helpers (`common.rs`).
//! - **Safety & degradation boundaries**: Validates container IDs/names before spawning; missing
//!   runtimes and stopped daemons degrade cleanly; logs are bounded to `64 KiB` / `500` lines.

use serde::{Deserialize, Serialize};

use crate::system_ops::{SystemOpsError, command_in_path};

use super::common::{
    CONTAINER_CTRL_TIMEOUT, LOGS_TIMEOUT, MAX_CONTAINER_LOG_BYTES, MAX_CONTAINER_LOG_TAIL_LINES,
    PROBE_TIMEOUT, run_cmd_captured, sanitize_single_line, sanitize_terminal_text,
    validate_container_id_or_name,
};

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
            "exited" | "stopped" | "created" => Self::Exited,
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

fn json_str_field(obj: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(val) = obj.get(*key) {
            if let Some(s) = val.as_str() {
                return s.trim().to_string();
            }
            if let Some(arr) = val.as_array() {
                let parts: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                if !parts.is_empty() {
                    return parts.join(", ");
                }
            }
        }
    }
    String::new()
}

fn format_podman_ports_value(val: Option<&serde_json::Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_string();
    }
    let Some(arr) = v.as_array() else {
        return String::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            if !s.trim().is_empty() {
                out.push(s.trim().to_string());
            }
            continue;
        }
        let Some(map) = item.as_object() else {
            continue;
        };
        let host_ip = map
            .get("host_ip")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .unwrap_or("");
        let host_port = map.get("host_port").and_then(|x| x.as_u64());
        let cont_port = map.get("container_port").and_then(|x| x.as_u64());
        let proto = map
            .get("protocol")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("tcp");
        match (host_port, cont_port) {
            (Some(hp), Some(cp)) if hp > 0 && cp > 0 => {
                if host_ip.is_empty() {
                    out.push(format!("{hp}->{cp}/{proto}"));
                } else {
                    out.push(format!("{host_ip}:{hp}->{cp}/{proto}"));
                }
            }
            (None, Some(cp)) if cp > 0 => out.push(format!("{cp}/{proto}")),
            _ => {}
        }
    }
    out.join(", ")
}

fn value_to_live_container(
    runtime: ContainerRuntime,
    val: &serde_json::Value,
) -> Option<LiveContainerInfo> {
    let obj = val.as_object()?;
    let id = json_str_field(obj, &["ID", "Id", "id"]);
    if validate_container_id_or_name(&id).is_err() {
        return None;
    }
    let raw_name = json_str_field(obj, &["Names", "Name", "names", "name"]);
    let name = if raw_name.is_empty() || validate_container_id_or_name(&raw_name).is_err() {
        let clean = sanitize_single_line(&raw_name, 128);
        if clean.is_empty() { id.chars().take(12).collect() } else { clean }
    } else {
        raw_name
    };

    let image = sanitize_single_line(&json_str_field(obj, &["Image", "image"]), 256);
    let state_raw = sanitize_single_line(&json_str_field(obj, &["State", "state"]), 64);
    let mut status = sanitize_single_line(&json_str_field(obj, &["Status", "status"]), 128);
    if status.is_empty() {
        status = state_raw.clone();
    }
    let state = if state_raw.is_empty() {
        if status.to_ascii_lowercase().starts_with("up") {
            ContainerState::Running
        } else if status.to_ascii_lowercase().contains("paused") {
            ContainerState::Paused
        } else {
            ContainerState::Exited
        }
    } else {
        ContainerState::from_raw(&state_raw)
    };
    let ports_raw = match runtime {
        ContainerRuntime::Docker => json_str_field(obj, &["Ports", "ports"]),
        ContainerRuntime::Podman => {
            format_podman_ports_value(obj.get("Ports").or_else(|| obj.get("ports")))
        }
    };
    let ports = sanitize_single_line(&ports_raw, 256);

    Some(LiveContainerInfo {
        runtime,
        id,
        name,
        image,
        status,
        state,
        state_raw,
        ports,
    })
}

/// Parse NDJSON lines produced by `docker ps -a --format '{{json .}}'`.
pub fn parse_docker_ps_json_lines(raw: &str) -> Result<Vec<LiveContainerInfo>, SystemOpsError> {
    if raw.len() > MAX_CONTAINER_LIST_BYTES {
        return Err(SystemOpsError::Validation(
            "docker ps output exceeds maximum allowed size".into(),
        ));
    }
    let mut out = Vec::new();
    for line in raw.lines() {
        if out.len() >= MAX_CONTAINERS {
            break;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(t)?;
        if let Some(info) = value_to_live_container(ContainerRuntime::Docker, &val) {
            out.push(info);
        }
    }
    Ok(out)
}

/// Parse JSON array (or fallback NDJSON) produced by `podman ps -a --format json`.
pub fn parse_podman_ps_json(raw: &str) -> Result<Vec<LiveContainerInfo>, SystemOpsError> {
    if raw.len() > MAX_CONTAINER_LIST_BYTES {
        return Err(SystemOpsError::Validation(
            "podman ps output exceeds maximum allowed size".into(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "[]" {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('[') {
        let arr: Vec<serde_json::Value> = serde_json::from_str(trimmed)?;
        return Ok(arr
            .iter()
            .take(MAX_CONTAINERS)
            .filter_map(|v| value_to_live_container(ContainerRuntime::Podman, v))
            .collect());
    }
    let mut out = Vec::new();
    for line in trimmed.lines() {
        if out.len() >= MAX_CONTAINERS {
            break;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(t)?;
        if let Some(info) = value_to_live_container(ContainerRuntime::Podman, &val) {
            out.push(info);
        }
    }
    Ok(out)
}

/// Sanitize and bound container logs to the last `tail_lines` lines and `MAX_CONTAINER_LOG_BYTES`.
pub fn sanitize_container_logs(raw: &str, tail_lines: usize) -> String {
    let max_lines = tail_lines.clamp(1, MAX_CONTAINER_LOG_TAIL_LINES);
    let clean = sanitize_terminal_text(raw);
    let lines: Vec<&str> = clean.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let mut joined = lines[start..].join("\n");
    if joined.len() > MAX_CONTAINER_LOG_BYTES {
        let mut cut = joined.len() - MAX_CONTAINER_LOG_BYTES;
        while cut < joined.len() && !joined.is_char_boundary(cut) {
            cut += 1;
        }
        joined = joined[cut..].to_string();
    }
    joined
}

/// Query running & stopped Docker and Podman containers concurrently.
/// Stopped daemons or missing runtimes degrade cleanly without failing the probe.
pub async fn probe_live_containers() -> LiveContainersReport {
    let docker_installed = command_in_path("docker");
    let podman_installed = command_in_path("podman");

    let docker_fut = async {
        if !docker_installed {
            return (false, None, Vec::new());
        }
        let args = vec![
            "ps".to_string(),
            "-a".to_string(),
            "--format".to_string(),
            "{{json .}}".to_string(),
        ];
        match run_cmd_captured("docker", &args, PROBE_TIMEOUT, "docker ps").await {
            Ok(out) if out.success => match parse_docker_ps_json_lines(&out.stdout) {
                Ok(list) => (true, None, list),
                Err(err) => (true, Some(err.to_string()), Vec::new()),
            },
            Ok(out) => {
                let msg = sanitize_terminal_text(&out.stderr).trim().to_string();
                (
                    false,
                    Some(if msg.is_empty() {
                        format!("docker ps exited with status {}", out.code)
                    } else {
                        msg
                    }),
                    Vec::new(),
                )
            }
            Err(err) => (false, Some(err.to_string()), Vec::new()),
        }
    };

    let podman_fut = async {
        if !podman_installed {
            return (false, None, Vec::new());
        }
        let args = vec![
            "ps".to_string(),
            "-a".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ];
        match run_cmd_captured("podman", &args, PROBE_TIMEOUT, "podman ps").await {
            Ok(out) if out.success => match parse_podman_ps_json(&out.stdout) {
                Ok(list) => (true, None, list),
                Err(err) => (true, Some(err.to_string()), Vec::new()),
            },
            Ok(out) => {
                let msg = sanitize_terminal_text(&out.stderr).trim().to_string();
                (
                    false,
                    Some(if msg.is_empty() {
                        format!("podman ps exited with status {}", out.code)
                    } else {
                        msg
                    }),
                    Vec::new(),
                )
            }
            Err(err) => (false, Some(err.to_string()), Vec::new()),
        }
    };

    let ((docker_daemon_reachable, docker_error, docker_list), (podman_reachable, podman_error, podman_list)) =
        tokio::join!(docker_fut, podman_fut);

    let mut containers = Vec::with_capacity(docker_list.len() + podman_list.len());
    containers.extend(docker_list);
    containers.extend(podman_list);
    containers.sort_by(|a, b| {
        a.state
            .cmp(&b.state)
            .then_with(|| a.runtime.cmp(&b.runtime))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });

    LiveContainersReport {
        docker_installed,
        docker_daemon_reachable,
        docker_error,
        podman_installed,
        podman_reachable,
        podman_error,
        containers,
    }
}

/// Start, stop, or restart a validated Docker/Podman container.
pub async fn control_container(
    runtime: ContainerRuntime,
    id_or_name: &str,
    action: ContainerAction,
) -> Result<(), SystemOpsError> {
    let clean = validate_container_id_or_name(id_or_name)?;
    let bin = runtime.binary();
    if !command_in_path(bin) {
        return Err(SystemOpsError::CommandFailed(format!(
            "{bin} binary is not installed"
        )));
    }
    let args = vec![action.subcommand().to_string(), clean.to_string()];
    let out = run_cmd_captured(
        bin,
        &args,
        CONTAINER_CTRL_TIMEOUT,
        &format!("{bin} {}", action.subcommand()),
    )
    .await?;
    if !out.success {
        let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("{bin} {} exited with status {}", action.subcommand(), out.code)
        } else {
            detail
        }));
    }
    Ok(())
}

/// Read the bounded last `tail_lines` of logs from a Docker/Podman container (sanitized UTF-8).
pub async fn read_container_logs(
    runtime: ContainerRuntime,
    id_or_name: &str,
    tail_lines: usize,
) -> Result<String, SystemOpsError> {
    let clean = validate_container_id_or_name(id_or_name)?;
    let bin = runtime.binary();
    if !command_in_path(bin) {
        return Err(SystemOpsError::CommandFailed(format!(
            "{bin} binary is not installed"
        )));
    }
    let bounded_tail = tail_lines.clamp(1, MAX_CONTAINER_LOG_TAIL_LINES);
    let args = vec![
        "logs".to_string(),
        "--tail".to_string(),
        bounded_tail.to_string(),
        clean.to_string(),
    ];
    let out = run_cmd_captured(bin, &args, LOGS_TIMEOUT, &format!("{bin} logs")).await?;
    if !out.success {
        let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if detail.is_empty() {
            format!("{bin} logs exited with status {}", out.code)
        } else {
            detail
        }));
    }
    let combined = match (out.stdout.trim().is_empty(), out.stderr.trim().is_empty()) {
        (false, false) => format!("{}\n{}", out.stdout.trim_end(), out.stderr.trim_end()),
        (false, true) => out.stdout,
        (true, false) => out.stderr,
        (true, true) => String::new(),
    };
    Ok(sanitize_container_logs(&combined, bounded_tail))
}
