//! Docker and Podman ps formats, shared between the diagnostics API and
//! local inventory. Status strings are display hints only. Never select an
//! object by a fallback name or abbreviated ID when binding a live action.

use super::super::common::{
    MAX_CONTAINER_LOG_BYTES, MAX_CONTAINER_LOG_TAIL_LINES, sanitize_single_line,
    sanitize_terminal_text, validate_container_id_or_name,
};
use super::{
    ContainerIssue, ContainerRuntime, ContainerState, LiveContainerInfo, MAX_CONTAINER_LIST_BYTES,
    MAX_CONTAINERS,
};
use crate::system_ops::SystemOpsError;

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
        if clean.is_empty() {
            id.chars().take(12).collect()
        } else {
            clean
        }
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
        let lower = status.to_ascii_lowercase();
        if lower.contains("paused") {
            ContainerState::Paused
        } else if lower == "up" || lower.starts_with("up ") {
            ContainerState::Running
        } else if lower == "created"
            || lower == "exited"
            || lower.starts_with("exited (")
            || lower == "stopped"
        {
            ContainerState::Exited
        } else {
            ContainerState::Other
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
            .filter_map(|v| value_to_live_container(ContainerRuntime::Podman, v))
            .take(MAX_CONTAINERS)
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

/// The public parsers continue to accept old diagnostic fixtures. Live use
/// requires an exhaustive response, not a silently truncated first page.
/// A container with an abbreviated ID remains visible but is never actionable.
pub(super) fn inventory(
    runtime: ContainerRuntime,
    raw: &str,
) -> Result<Vec<LiveContainerInfo>, ContainerIssue> {
    if raw.len() > MAX_CONTAINER_LIST_BYTES {
        return Err(ContainerIssue::TooLarge);
    }
    let mut rows = Vec::new();
    let mut append = |item: &serde_json::Value| {
        if rows.len() >= MAX_CONTAINERS {
            return Err(ContainerIssue::TooLarge);
        }
        let object = item.as_object().ok_or(ContainerIssue::Malformed)?;
        let row = value_to_live_container(runtime, item).ok_or(ContainerIssue::Malformed)?;
        let mut ids = ["ID", "Id", "id"]
            .into_iter()
            .filter_map(|field| object.get(field));
        if ids.next().and_then(|v| v.as_str()) != Some(row.id.as_str()) || ids.next().is_some() {
            return Err(ContainerIssue::Malformed);
        }
        rows.push(row);
        Ok(())
    };
    let text = raw.trim();
    if runtime == ContainerRuntime::Podman {
        if text == "null" {
            return Ok(rows);
        }
        let list: Vec<serde_json::Value> =
            serde_json::from_str(text).map_err(|_| ContainerIssue::Malformed)?;
        for item in &list {
            append(item)?;
        }
    } else {
        for line in text.lines().filter(|s| !s.trim().is_empty()) {
            append(&serde_json::from_str(line).map_err(|_| ContainerIssue::Malformed)?)?;
        }
    }
    Ok(rows)
}
