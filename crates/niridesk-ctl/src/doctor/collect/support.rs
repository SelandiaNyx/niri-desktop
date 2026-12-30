//! Only collect the facts needed by the export. The local doctor command
//! has separate, richer probes. No journal messages, validation excerpts,
//! display names or Shell state snapshots are requested here.

use std::collections::BTreeMap;
use std::env;
use std::path::Path;
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, PROTOCOL_VERSION};

use super::exec::{ProbeEnv, has_sanitized_bin, run_bounded_cmd_with_env};
use super::system_probes::{probe_user_units, resolve_niri_config_path};
use super::{
    DoctorEnvAudit, DoctorReport, DoctorShellProbe, NiriValidateResult, stage_status, topology,
};
use crate::doctor::summary::{Journal, Summary};

async fn shell_status(socket: &Path) -> DoctorShellProbe {
    let start = Instant::now();
    let pong = tokio::time::timeout(
        Duration::from_secs(1),
        IpcClient::send_oneshot(socket, DaemonRequest::Ping),
    )
    .await;
    let reachable = matches!(
        pong,
        Ok(Ok(DaemonResponse::Pong {
            protocol_version: PROTOCOL_VERSION,
            ..
        }))
    );
    DoctorShellProbe {
        reachable,
        ipc_rtt_us: reachable
            .then(|| u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)),
        ..Default::default()
    }
}

async fn validation_status() -> &'static str {
    let Some(path) = resolve_niri_config_path().filter(|path| path.is_file()) else {
        return "config_missing";
    };
    let Some(cfg) = path.to_str() else {
        return "error";
    };
    if !has_sanitized_bin("niri") {
        return "tool_missing";
    }
    match run_bounded_cmd_with_env("niri", &["validate", "-c", cfg], ProbeEnv::ConfigStatus).await {
        Ok((true, _)) => "ok",
        Ok((false, _)) => "invalid",
        Err(_) => "error",
    }
}

// cat with --output-fields is documented in systemd 251. On unknown builds
// fall back to no counts. Never retry with a different output format.
fn has_priority_output(version: &str) -> bool {
    let mut words = version.split_ascii_whitespace();
    words.next() == Some("systemd")
        && words
            .next()
            .and_then(|word| word.parse::<u32>().ok())
            .is_some_and(|n| n >= 251)
}

async fn priority_counts(limit: Option<usize>) -> Journal {
    let Some(limit @ 1..=500) = limit else {
        return Journal::Skipped;
    };
    let probe = ProbeEnv::Priorities;
    let Ok((true, version)) = run_bounded_cmd_with_env("journalctl", &["--version"], probe).await
    else {
        return Journal::Unavailable;
    };
    if !has_priority_output(&version) {
        return Journal::Unavailable;
    }
    let count = limit.to_string();
    let args = [
        "--user",
        "-u",
        "niridesk-shell.service",
        "-u",
        "niri.service",
        "-p",
        "warning",
        "-n",
        &count,
        "--no-pager",
        "--output=cat",
        "--output-fields=PRIORITY",
    ];
    match run_bounded_cmd_with_env("journalctl", &args, probe).await {
        Ok((true, output)) => Journal::parse(&output, limit),
        _ => Journal::Unavailable,
    }
}

fn present(key: &str) -> bool {
    env::var_os(key).is_some_and(|v| !v.is_empty())
}

pub(in crate::doctor) async fn bundle_report(socket: &Path, limit: Option<usize>) -> Summary {
    let (topology, status, units, shell, stage, journal) = tokio::join!(
        topology(),
        validation_status(),
        probe_user_units(ProbeEnv::UnitSummary),
        shell_status(socket),
        stage_status(),
        priority_counts(limit),
    );
    // Retain only a presence marker for the existing health check. Neither
    // the environment values nor a list of installed software are needed.
    let mut vars = BTreeMap::new();
    if present("WAYLAND_DISPLAY") {
        vars.insert("WAYLAND_DISPLAY".into(), "set".into());
    }
    let local = DoctorReport {
        version: env!("CARGO_PKG_VERSION").into(),
        redactions_applied: 0,
        topology,
        niri_validate: NiriValidateResult {
            status: status.to_string(),
            config_path: String::new(),
            output: String::new(),
            ok: status == "ok",
        },
        units,
        shell,
        stage,
        env_audit: DoctorEnvAudit {
            vars,
            niri_socket_set: present("NIRI_SOCKET"),
            dbus_session_set: present("DBUS_SESSION_BUS_ADDRESS"),
            binaries: BTreeMap::new(),
        },
        journal_included: false,
        journal_warning_lines: 0,
        journal_digest: String::new(),
        checks: Vec::new(),
    };
    Summary::project(&local, journal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_output_needs_a_recognized_version() {
        for sample in [
            "",
            "251",
            "systemd ??",
            "systemd 250",
            "other 263",
            "systemd 251beta",
        ] {
            assert!(!has_priority_output(sample));
        }
        assert!(has_priority_output("systemd 251 (251-1-arch)"));
        assert!(has_priority_output("systemd 263 (263-1-arch)\n+PAM"));
    }
}
