//! Pure-Rust atomic `.tar.gz` diagnostic bundle exporter (`flate2` + `tar`) for `doctor --bundle`.
//!
//! - **Owns**: Issue-ready Markdown summary rendering ([`render_summary_markdown`]), fail-closed
//!   per-entry PII leak auditing, normalized tar headers (`uid=0`, `gid=0`, `mtime=0`, empty
//!   uname/gname), and atomic `O_CREAT | O_EXCL | O_NOFOLLOW` `0o600` `.tar.gz` writing.
//! - **Does NOT own**: Live probing (`collect.rs`, `topology.rs`) or redaction primitives (`redact.rs`).
//! - **Safety & privacy boundaries**: Rejects symlink destinations, directories, empty filenames,
//!   and any entry that fails `audit_no_pii_leaks`; cleans up temp files on error.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use tar::{Builder, Header};

use crate::actions::CtlError;

use super::collect::{CheckSeverity, DoctorReport};
use super::redact::{RedactionContext, audit_no_pii_leaks, redact_text};

static BUNDLE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Summary metadata returned after exporting a diagnostic `.tar.gz` bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorBundleOutcome {
    pub path: String,
    pub bytes: u64,
    pub entries: usize,
    pub redactions_applied: usize,
}

/// Render an issue-tracker-ready English Markdown summary of `report`.
pub fn render_summary_markdown(report: &DoctorReport) -> String {
    let mut md = String::with_capacity(2048);
    let _ = writeln!(md, "# NiriDesk Doctor Report (v{})\n", report.version);
    let _ = writeln!(md, "- **OS**: {}", report.topology.os_pretty_name);
    let _ = writeln!(md, "- **Kernel**: {}", report.topology.kernel_release);
    let _ = writeln!(md, "- **Architecture**: {}", report.topology.arch);
    let _ = writeln!(
        md,
        "- **Memory**: {} MiB total / {} MiB available (ZRAM: {})",
        report.topology.mem_total_mib,
        report.topology.mem_available_mib,
        if report.topology.zram_active {
            "active"
        } else {
            "inactive"
        }
    );
    let _ = writeln!(
        md,
        "- **CPU**: {} (online: {}, gov: {}, sched_ext: {})",
        report.topology.cpu_model,
        report.topology.cpu_online,
        report.topology.scaling_governor.as_deref().unwrap_or("—"),
        report
            .topology
            .sched_ext_ops
            .as_deref()
            .unwrap_or(&report.topology.sched_ext_state)
    );
    let _ = writeln!(md, "- **Redactions Applied**: {}\n", report.redactions_applied);

    let _ = writeln!(md, "## Health Checks");
    for chk in &report.checks {
        let tag = match chk.severity {
            CheckSeverity::Ok => "OK",
            CheckSeverity::Warn => "WARN",
            CheckSeverity::Fail => "FAIL",
        };
        let _ = writeln!(md, "- [{tag}] `{}`: {}", chk.id, chk.detail);
    }

    let _ = writeln!(md, "\n## GPUs ({})", report.topology.gpus.len());
    for g in &report.topology.gpus {
        let conns = g
            .connected_connectors
            .map_or_else(|| "skipped (suspended)".into(), |c| c.to_string());
        let _ = writeln!(
            md,
            "- `{}` ({}:{}) · driver `{}` · power `{}` · connected: {}",
            g.card, g.vendor_id, g.device_id, g.driver, g.runtime_status, conns
        );
    }

    let _ = writeln!(md, "\n## User Units ({})", report.units.len());
    for u in &report.units {
        let _ = writeln!(
            md,
            "- `{}`: {} ({}) restarts={}",
            u.id, u.active_state, u.sub_state, u.n_restarts
        );
    }

    let _ = writeln!(md, "\n## Optical Stage Engine");
    if report.stage.reachable {
        let _ = writeln!(
            md,
            "- **Status**: online (`{} us`) · role `{}` · render `{}` · main_device_matches `{}` · swap_interval `{}` · policy `{}`",
            report.stage.ipc_rtt_us.unwrap_or(0),
            report.stage.role.as_deref().unwrap_or("—"),
            report.stage.bound_render_node.as_deref().unwrap_or("—"),
            report
                .stage
                .main_device_matches
                .map_or("—".into(), |v| v.to_string()),
            report
                .stage
                .swap_interval
                .map_or("—".into(), |v| v.to_string()),
            report.stage.output_policy.as_deref().unwrap_or("—"),
        );
        for out in &report.stage.outputs {
            let scale = f64::from(out.scale_120) / 120.0;
            let hz = f64::from(out.refresh_mhz) / 1000.0;
            let _ = writeln!(
                md,
                "  - `{}`: {}×{} @ {:.2}× ({:.1} Hz)",
                out.connector.as_deref().unwrap_or("unknown"),
                out.logical_w,
                out.logical_h,
                scale,
                hz
            );
        }
    } else {
        let _ = writeln!(md, "- **Status**: offline");
    }
    md
}

fn append_normalized_entry<W: Write>(
    tar: &mut Builder<W>,
    archive_path: &str,
    content: &str,
    ctx: &RedactionContext,
) -> Result<(), CtlError> {
    if let Err(leaks) = audit_no_pii_leaks(content, ctx) {
        return Err(CtlError::Doctor(format!(
            "refusing to write bundle entry '{archive_path}': PII audit failed ({})",
            leaks.join(", ")
        )));
    }
    let bytes = content.as_bytes();
    let mut header = Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    // Normalize ownership & timestamps so host UID/GID/username never leak via tar metadata.
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    let _ = header.set_username("");
    let _ = header.set_groupname("");
    header.set_cksum();
    tar.append_data(&mut header, archive_path, bytes)
        .map_err(|e| CtlError::Doctor(format!("failed to append '{archive_path}': {e}")))
}

/// Write a zero-PII `.tar.gz` diagnostic archive atomically to `path` with `0o600` permissions.
pub fn write_doctor_bundle(
    path: &Path,
    report: &DoctorReport,
    ctx: &RedactionContext,
) -> Result<DoctorBundleOutcome, CtlError> {
    let raw_str = path.to_string_lossy();
    if raw_str.is_empty() || raw_str.contains('\0') {
        return Err(CtlError::Doctor(
            "bundle path must be non-empty without NUL bytes".into(),
        ));
    }
    let Some(file_name) = path.file_name().filter(|n| !n.is_empty()) else {
        return Err(CtlError::Doctor(
            "bundle path must end with a valid file name".into(),
        ));
    };
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(CtlError::Doctor(
                "refusing to overwrite a symlink bundle target".into(),
            ));
        }
        if meta.is_dir() {
            return Err(CtlError::Doctor(
                "bundle destination path is an existing directory".into(),
            ));
        }
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| CtlError::Doctor(format!("failed to create bundle directory: {e}")))?;

    let (summary_md, c1) = redact_text(&render_summary_markdown(report), ctx);
    let (topology_json, c2) = redact_text(
        &serde_json::to_string_pretty(&report.topology)
            .map_err(|e| CtlError::Doctor(e.to_string()))?,
        ctx,
    );
    let (niri_txt, c3) = redact_text(
        &format!(
            "status={}\nconfig_path={}\n---\n{}\n",
            report.niri_validate.status, report.niri_validate.config_path, report.niri_validate.output
        ),
        ctx,
    );
    let (units_json, c4) = redact_text(
        &serde_json::to_string_pretty(&report.units)
            .map_err(|e| CtlError::Doctor(e.to_string()))?,
        ctx,
    );
    let (shell_json, c5) = redact_text(
        &serde_json::to_string_pretty(&report.shell)
            .map_err(|e| CtlError::Doctor(e.to_string()))?,
        ctx,
    );
    let (stage_json, c_stage) = redact_text(
        &serde_json::to_string_pretty(&report.stage)
            .map_err(|e| CtlError::Doctor(e.to_string()))?,
        ctx,
    );
    let (env_json, c6) = redact_text(
        &serde_json::to_string_pretty(&report.env_audit)
            .map_err(|e| CtlError::Doctor(e.to_string()))?,
        ctx,
    );
    let (journal_txt, c7) = redact_text(&report.journal_digest, ctx);
    let total_redactions = report.redactions_applied + c1 + c2 + c3 + c4 + c5 + c_stage + c6 + c7;

    let manifest = serde_json::json!({
        "schema": "niridesk.doctor.v1",
        "version": report.version,
        "redactions_applied": total_redactions,
        "journal_included": report.journal_included,
        "journal_warning_lines": report.journal_warning_lines,
        "files": [
            "niridesk-doctor/manifest.json",
            "niridesk-doctor/summary.md",
            "niridesk-doctor/topology.json",
            "niridesk-doctor/niri-validate.txt",
            "niridesk-doctor/systemd-units.json",
            "niridesk-doctor/shell-snapshot.json",
            "niridesk-doctor/stage-snapshot.json",
            "niridesk-doctor/env-audit.json",
            "niridesk-doctor/journal-errors.txt",
        ]
    });
    let manifest_json =
        serde_json::to_string_pretty(&manifest).map_err(|e| CtlError::Doctor(e.to_string()))?;

    let entries: [(&str, &str); 9] = [
        ("niridesk-doctor/manifest.json", &manifest_json),
        ("niridesk-doctor/summary.md", &summary_md),
        ("niridesk-doctor/topology.json", &topology_json),
        ("niridesk-doctor/niri-validate.txt", &niri_txt),
        ("niridesk-doctor/systemd-units.json", &units_json),
        ("niridesk-doctor/shell-snapshot.json", &shell_json),
        ("niridesk-doctor/stage-snapshot.json", &stage_json),
        ("niridesk-doctor/env-audit.json", &env_json),
        ("niridesk-doctor/journal-errors.txt", &journal_txt),
    ];

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut created: Option<(PathBuf, fs::File)> = None;
    for _ in 0..8 {
        let seq = BUNDLE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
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
            .custom_flags(libc::O_NOFOLLOW)
            .open(&candidate)
        {
            Ok(f) => {
                created = Some((candidate, f));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(CtlError::Doctor(format!(
                    "failed to open temporary bundle file: {err}"
                )));
            }
        }
    }
    let Some((tmp_path, file)) = created else {
        return Err(CtlError::Doctor(
            "failed to allocate unique temporary bundle path".into(),
        ));
    };

    let write_res = (|| -> Result<(), CtlError> {
        let enc = GzEncoder::new(file, Compression::default());
        let mut tar = Builder::new(enc);
        for (entry_path, body) in entries {
            append_normalized_entry(&mut tar, entry_path, body, ctx)?;
        }
        let enc = tar
            .into_inner()
            .map_err(|e| CtlError::Doctor(format!("failed to finalize tar archive: {e}")))?;
        let mut file = enc
            .finish()
            .map_err(|e| CtlError::Doctor(format!("failed to finalize gzip stream: {e}")))?;
        file.flush()
            .map_err(|e| CtlError::Doctor(format!("failed to flush bundle file: {e}")))?;
        file.sync_all()
            .map_err(|e| CtlError::Doctor(format!("failed to sync bundle file: {e}")))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        CtlError::Doctor(format!("failed to move bundle into place: {e}"))
    })?;

    let bytes = fs::metadata(path).map_or(0, |m| m.len());
    Ok(DoctorBundleOutcome {
        path: path.display().to_string(),
        bytes,
        entries: entries.len(),
        redactions_applied: total_redactions,
    })
}
