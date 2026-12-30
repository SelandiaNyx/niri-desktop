//! Read-only, zero-sudo concurrent system & session diagnostic collector for `niridesk-ctl doctor`.
//!
//! - **Submodules**:
//!   - `mod.rs`: Public facade re-exports and concurrent [`run_doctor`] orchestration via `tokio::join!`.
//!   - `exec.rs`: Bounded subprocess runner (`run_bounded_cmd`, `MAX_DOCTOR_CMD_STREAM_BYTES`) and
//!     `PATH` executable lookup.
//!   - `ipc_probe.rs`: Non-PII `niridesk-shell` Unix socket snapshot probe.
//!   - `system_probes.rs`: `niri validate -c`, `systemctl --user show`, allowlisted env/binary
//!     audit, and bounded `journalctl --user` warning digest with inline redaction.
//! - **Does NOT own**: Serializable report models (`types.rs`), sysfs/procfs topology discovery
//!   (`topology.rs`), health check synthesis (`checks.rs`), PII redaction rules (`redact/`),
//!   `.tar.gz` archive writing (`archive.rs`), or CLI flag parsing (`crate::cli`).
//! - **Safety & hardware boundaries**: NEVER dumps full `env`, delegates D3cold-safe DRM GPU
//!   probing to `topology::probe_topology_in` on `spawn_blocking`, redacts every external error
//!   and output string, and caps every subprocess via `exec.rs`; zero GTK, zero `niridesk-sys`.

mod exec;
mod ipc_probe;
mod support;
mod system_probes;
pub(super) use support::bundle_report;
pub(super) use system_probes::TRACKED_USER_UNITS;

use std::path::Path;

use self::ipc_probe::probe_shell_ipc;
use self::system_probes::{
    collect_env_audit, probe_journal_warnings, probe_niri_validate, probe_user_units,
};
use super::checks::synthesize_checks;
use super::redact::{RedactionContext, redact_text};
use super::stage_probe::{DoctorStageProbe, probe_default_stage_socket, probe_stage_ipc};

#[cfg(test)]
pub(in crate::doctor) use self::exec::{MAX_DOCTOR_CMD_STREAM_BYTES, run_bounded_cmd};
pub use super::topology::probe_topology_in;
pub use super::types::{
    CheckSeverity, DoctorCheck, DoctorEnvAudit, DoctorGpuEntry, DoctorReport, DoctorShellProbe,
    DoctorTopology, DoctorUnitStatus, NiriValidateResult,
};

async fn topology() -> DoctorTopology {
    tokio::task::spawn_blocking(|| {
        probe_topology_in(
            Path::new("/sys"),
            Path::new("/proc"),
            Path::new("/etc/os-release"),
        )
    })
    .await
    .unwrap_or_else(|_| {
        probe_topology_in(
            Path::new("/sys"),
            Path::new("/proc"),
            Path::new("/etc/os-release"),
        )
    })
}

async fn stage_status() -> DoctorStageProbe {
    match probe_default_stage_socket() {
        Some(sock) => probe_stage_ipc(&sock).await,
        None => DoctorStageProbe::default(),
    }
}

/// Run the full read-only diagnostic sweep concurrently and return a redacted [`DoctorReport`].
pub async fn run_doctor(
    socket: &Path,
    include_journal: bool,
    journal_lines: usize,
    ctx: &RedactionContext,
) -> DoctorReport {
    let journal_fut = async {
        if include_journal {
            probe_journal_warnings(journal_lines, ctx).await
        } else {
            (0, String::new(), 0)
        }
    };

    let (
        topology,
        (niri_validate, niri_redactions),
        units,
        mut shell,
        mut stage,
        (journal_warning_lines, journal_digest, journal_redactions),
    ) = tokio::join!(
        topology(),
        probe_niri_validate(ctx),
        probe_user_units(exec::ProbeEnv::UserBus),
        probe_shell_ipc(socket),
        stage_status(),
        journal_fut,
    );

    let mut redactions = niri_redactions + journal_redactions;
    if let Some(err) = shell.error.take() {
        let (clean, c) = redact_text(&err, ctx);
        redactions += c;
        shell.error = Some(clean);
    }
    if let Some(err) = stage.error.take() {
        let (clean, c) = redact_text(&err, ctx);
        redactions += c;
        stage.error = Some(clean);
    }
    let (env_audit, env_redactions) = collect_env_audit(ctx);
    redactions += env_redactions;

    let checks = synthesize_checks(
        &topology,
        &niri_validate,
        &units,
        &shell,
        &stage,
        &env_audit,
        journal_warning_lines,
    );
    DoctorReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        redactions_applied: redactions,
        topology,
        niri_validate,
        units,
        shell,
        stage,
        env_audit,
        journal_included: include_journal,
        journal_warning_lines,
        journal_digest,
        checks,
    }
}
