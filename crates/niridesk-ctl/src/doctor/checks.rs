//! Pure health check synthesis from collected `niridesk-ctl doctor` probes.
//!
//! - **Owns**: [`synthesize_checks`].
//! - **Does NOT own**: Live probing (`collect.rs`, `topology.rs`, `stage_probe.rs`), redaction
//!   (`redact/`), or archive serialization (`archive.rs`).
//! - **Safety boundaries**: Pure deterministic logic; zero I/O, zero `unsafe`.

use super::stage_probe::{DoctorStageProbe, synthesize_stage_check};
use super::types::{
    CheckSeverity, DoctorCheck, DoctorEnvAudit, DoctorShellProbe, DoctorTopology, DoctorUnitStatus,
    NiriValidateResult,
};

pub(super) fn normalize_niri_status(raw: &str) -> &'static str {
    match raw {
        "ok" => "ok",
        "invalid" => "invalid",
        "tool_missing" => "tool_missing",
        "config_missing" => "config_missing",
        "error" => "error",
        _ => "error",
    }
}

pub(super) fn normalize_active_state(raw: &str) -> &'static str {
    match raw {
        "active" => "active",
        "reloading" => "reloading",
        "inactive" => "inactive",
        "failed" => "failed",
        "activating" => "activating",
        "deactivating" => "deactivating",
        "maintenance" => "maintenance",
        "refreshing" => "refreshing",
        _ => "unknown",
    }
}

pub(super) fn synthesize_checks(
    topo: &DoctorTopology,
    niri: &NiriValidateResult,
    units: &[DoctorUnitStatus],
    shell: &DoctorShellProbe,
    stage: &DoctorStageProbe,
    env_audit: &DoctorEnvAudit,
    journal_warn_lines: usize,
) -> Vec<DoctorCheck> {
    let mut checks = Vec::new();
    let niri_status = normalize_niri_status(&niri.status);
    checks.push(DoctorCheck {
        id: "niri-config".into(),
        severity: if niri.ok && niri_status == "ok" {
            CheckSeverity::Ok
        } else if niri_status == "tool_missing" {
            CheckSeverity::Warn
        } else {
            CheckSeverity::Fail
        },
        detail: niri_status.into(),
    });
    checks.push(DoctorCheck {
        id: "shell-ipc".into(),
        severity: if shell.reachable {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if shell.reachable {
            format!("{}us", shell.ipc_rtt_us.unwrap_or(0))
        } else {
            "offline".into()
        },
    });
    checks.push(synthesize_stage_check(stage));
    let shell_unit = units.iter().find(|u| u.id == "niridesk-shell.service");
    let shell_state = shell_unit.map_or("unknown", |u| normalize_active_state(&u.active_state));
    let unit_ok = shell_state == "active";
    checks.push(DoctorCheck {
        id: "systemd-shell".into(),
        severity: if unit_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: shell_state.into(),
    });
    let portal_ok = units.iter().any(|u| {
        (u.id == "xdg-desktop-portal-gnome.service" || u.id == "xdg-desktop-portal-wlr.service")
            && u.active_state == "active"
    });
    checks.push(DoctorCheck {
        id: "screencast-portal".into(),
        severity: if portal_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if portal_ok { "active" } else { "inactive" }.into(),
    });
    checks.push(DoctorCheck {
        id: "gpu-discovery".into(),
        severity: if topo.gpus.is_empty() {
            CheckSeverity::Warn
        } else {
            CheckSeverity::Ok
        },
        detail: topo.gpus.len().to_string(),
    });
    let wayland_display_ok = env_audit
        .vars
        .get("WAYLAND_DISPLAY")
        .is_some_and(|v| !v.trim().is_empty());
    checks.push(DoctorCheck {
        id: "wayland-session".into(),
        severity: if wayland_display_ok && env_audit.niri_socket_set {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if env_audit.niri_socket_set {
            "online"
        } else {
            "headless_or_external"
        }
        .into(),
    });
    checks.push(DoctorCheck {
        id: "journal-warnings".into(),
        severity: if journal_warn_lines == 0 {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: journal_warn_lines.to_string(),
    });
    checks
}
