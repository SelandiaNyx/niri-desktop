//! Pure-Rust atomic `.tar.gz` diagnostic bundle exporter (`flate2` + `tar`) for `doctor --bundle`.
//!
//! - **Owns**: Issue-ready Markdown summary rendering ([`render_summary_markdown`]), fail-closed
//!   per-entry PII leak auditing, normalized tar headers (`uid=0`, `gid=0`, `mtime=0`, empty
//!   uname/gname), and atomic `O_CREAT | O_EXCL | O_NOFOLLOW` `0o600` `.tar.gz` writing.
//! - **Does NOT own**: Live probing (`collect.rs`, `topology.rs`) or redaction primitives (`redact/`).
//! - **Safety & privacy boundaries**: Rejects symlink/directory/special-file destinations,
//!   trailing-slash paths, empty filenames, unsafe tar entry paths (`..`, absolute, `\`, NUL),
//!   and any entry that fails `audit_no_pii_leaks`; enforces bounded entry/total/archive sizes and
//!   cleans up temp files via RAII drop guard on error or unwind.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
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

/// Hard ceiling for any single uncompressed entry inside a doctor `.tar.gz` bundle (`2 MiB`).
const MAX_BUNDLE_ENTRY_BYTES: usize = 2 * 1024 * 1024;
/// Hard ceiling for combined uncompressed payload across all bundle entries (`4 MiB`).
const MAX_BUNDLE_UNCOMPRESSED_BYTES: usize = 4 * 1024 * 1024;
/// Hard ceiling for the final compressed `.tar.gz` archive written to disk (`4 MiB`).
const MAX_BUNDLE_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024;

/// RAII guard that unlinks the temporary archive file unless explicitly disarmed after rename.
struct TempBundleGuard {
    path: PathBuf,
    active: bool,
}

impl TempBundleGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempBundleGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Write adapter that enforces a strict cumulative byte ceiling during streaming compression.
struct BoundedWriter<W> {
    inner: W,
    written: u64,
    limit: u64,
}

impl<W> BoundedWriter<W> {
    fn new(inner: W, limit: u64) -> Self {
        Self {
            inner,
            written: 0,
            limit,
        }
    }

    fn into_inner(self) -> (W, u64) {
        (self.inner, self.written)
    }
}

impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let projected = self
            .written
            .checked_add(buf.len() as u64)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "diagnostic bundle exceeded maximum archive size",
                )
            })?;
        if projected > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!(
                    "diagnostic bundle exceeded maximum archive size ({} bytes)",
                    self.limit
                ),
            ));
        }
        let n = self.inner.write(buf)?;
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(super) fn validate_archive_entry_path(archive_path: &str) -> Result<(), CtlError> {
    if archive_path.is_empty()
        || archive_path.contains('\0')
        || archive_path.contains('\\')
        || archive_path.starts_with('/')
        || archive_path.ends_with('/')
    {
        return Err(CtlError::Doctor(format!(
            "refusing unsafe bundle entry path '{archive_path}'"
        )));
    }
    for comp in archive_path.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(CtlError::Doctor(format!(
                "refusing unsafe bundle entry path '{archive_path}'"
            )));
        }
    }
    Ok(())
}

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
    total_uncompressed: &mut usize,
) -> Result<(), CtlError> {
    validate_archive_entry_path(archive_path)?;
    if let Err(leaks) = audit_no_pii_leaks(content, ctx) {
        return Err(CtlError::Doctor(format!(
            "refusing to write bundle entry '{archive_path}': PII audit failed ({})",
            leaks.join(", ")
        )));
    }
    let bytes = content.as_bytes();
    if bytes.len() > MAX_BUNDLE_ENTRY_BYTES {
        return Err(CtlError::Doctor(format!(
            "refusing oversized bundle entry '{archive_path}' ({} bytes > {MAX_BUNDLE_ENTRY_BYTES})",
            bytes.len()
        )));
    }
    let next_total = total_uncompressed
        .checked_add(bytes.len())
        .ok_or_else(|| CtlError::Doctor("bundle uncompressed size overflow".into()))?;
    if next_total > MAX_BUNDLE_UNCOMPRESSED_BYTES {
        return Err(CtlError::Doctor(format!(
            "bundle uncompressed payload exceeded {MAX_BUNDLE_UNCOMPRESSED_BYTES} bytes"
        )));
    }
    *total_uncompressed = next_total;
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
    if raw_str.is_empty() || raw_str.contains('\0') || raw_str.ends_with('/') {
        return Err(CtlError::Doctor(
            "bundle path must be non-empty without NUL bytes or trailing slash".into(),
        ));
    }
    if path.file_name().is_none_or(|n| n.is_empty()) {
        return Err(CtlError::Doctor(
            "bundle path must end with a valid file name".into(),
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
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
            if !meta.file_type().is_file() {
                return Err(CtlError::Doctor(
                    "bundle destination path is not a regular file".into(),
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(CtlError::Doctor(format!(
                "failed to inspect bundle destination path: {err}"
            )));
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
    let total_redactions = report
        .redactions_applied
        .saturating_add(c1)
        .saturating_add(c2)
        .saturating_add(c3)
        .saturating_add(c4)
        .saturating_add(c5)
        .saturating_add(c_stage)
        .saturating_add(c6)
        .saturating_add(c7);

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
        // Fixed prefix keeps temp names well under NAME_MAX (255) regardless of destination name.
        let candidate = parent.join(format!(
            ".niridesk-doctor.tmp.{}.{}.{}",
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
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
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
    let mut tmp_guard = TempBundleGuard::new(tmp_path);

    let bytes = (|| -> Result<u64, CtlError> {
        let bounded = BoundedWriter::new(file, MAX_BUNDLE_ARCHIVE_BYTES);
        let enc = GzEncoder::new(bounded, Compression::default());
        let mut tar = Builder::new(enc);
        let mut total_uncompressed = 0_usize;
        for (entry_path, body) in entries {
            append_normalized_entry(&mut tar, entry_path, body, ctx, &mut total_uncompressed)?;
        }
        let enc = tar
            .into_inner()
            .map_err(|e| CtlError::Doctor(format!("failed to finalize tar archive: {e}")))?;
        let bounded = enc
            .finish()
            .map_err(|e| CtlError::Doctor(format!("failed to finalize gzip stream: {e}")))?;
        let (mut file, written_bytes) = bounded.into_inner();
        file.flush()
            .map_err(|e| CtlError::Doctor(format!("failed to flush bundle file: {e}")))?;
        file.sync_all()
            .map_err(|e| CtlError::Doctor(format!("failed to sync bundle file: {e}")))?;
        Ok(written_bytes)
    })()?;

    fs::rename(tmp_guard.path(), path)
        .map_err(|e| CtlError::Doctor(format!("failed to move bundle into place: {e}")))?;
    tmp_guard.disarm();

    Ok(DoctorBundleOutcome {
        path: path.display().to_string(),
        bytes,
        entries: entries.len(),
        redactions_applied: total_redactions,
    })
}
