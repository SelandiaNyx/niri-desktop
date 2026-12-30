//! Create a fixed, versioned diagnostic tarball from the same projection
//! used by the CLI receipt. No arbitrary text, file names or timestamps
//! come from local diagnostics. Compression and audit finish before a
//! file is staged. The destination owns atomic publication and readback.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;

use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use tar::{Builder, Header};

use super::collect::{CheckSeverity, DoctorReport};
use super::destination::{Issue, LIMIT, Receipt, Target};
use super::redact::{RedactionContext, audit_no_pii_leaks};
use super::summary::{Journal, Summary};
use crate::actions::CtlError;

pub(super) const SCHEMA: &str = "niridesk.doctor.v2";
const FILES: [&str; 9] = [
    "niridesk-doctor/manifest.json",
    "niridesk-doctor/summary.md",
    "niridesk-doctor/topology.json",
    "niridesk-doctor/niri-validate.txt",
    "niridesk-doctor/systemd-units.json",
    "niridesk-doctor/shell-snapshot.json",
    "niridesk-doctor/stage-snapshot.json",
    "niridesk-doctor/env-audit.json",
    "niridesk-doctor/journal-counts.json",
];

/// Hard ceiling for any single uncompressed entry inside a doctor `.tar.gz` bundle (`2 MiB`).
const MAX_BUNDLE_ENTRY_BYTES: usize = 2 * 1024 * 1024;
/// Hard ceiling for combined uncompressed payload across all bundle entries (`4 MiB`).
const MAX_BUNDLE_UNCOMPRESSED_BYTES: usize = 4 * 1024 * 1024;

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
        let projected = self.written.checked_add(buf.len() as u64).ok_or_else(|| {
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

/// A report supplied by a library caller needs exactly the same projection.
pub fn render_summary_markdown(report: &DoctorReport) -> String {
    markdown(&Summary::from_local(report))
}

fn markdown(summary: &Summary) -> String {
    let mut text = format!("# NiriDesk diagnostics (v{})\n\n", summary.version);
    let hardware = &summary.topology;
    let _ = writeln!(
        text,
        "Kernel series {} · {} GPUs · {} suspended\n",
        hardware.kernel_series.as_deref().unwrap_or("unknown"),
        hardware.gpu_count,
        hardware.suspended_gpus
    );
    let _ = writeln!(text, "## Health checks");
    for item in &summary.checks {
        let tag = match item.severity {
            CheckSeverity::Ok => "OK",
            CheckSeverity::Warn => "WARN",
            CheckSeverity::Fail => "FAIL",
        };
        let _ = writeln!(text, "- [{tag}] {} · {}", item.id, item.detail);
    }
    let _ = writeln!(text, "\n## User services");
    if summary.units.is_empty() {
        let _ = writeln!(text, "No verified service data available.");
    }
    for unit in &summary.units {
        let _ = writeln!(
            text,
            "- {} · {} · {} restarts",
            unit.id, unit.active_state, unit.restarts
        );
    }
    let detail = match summary.journal {
        Journal::Skipped => "Journal counts were not requested.",
        Journal::Unavailable => "Journal counts were unavailable.",
        Journal::NoVisibleEntries => "No matching entries were visible.",
        Journal::Counted { .. } => "See journal-counts.json for event counts by severity.",
    };
    let _ = writeln!(
        text,
        "\n{detail}\n\nReview this system summary before sharing."
    );
    text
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
    header.set_mode(0o600);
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

fn json(value: &impl Serialize) -> Result<String, Issue> {
    serde_json::to_string_pretty(value).map_err(|_| Issue::Prepare)
}

fn encode(summary: &Summary) -> Result<Vec<u8>, Issue> {
    let manifest = serde_json::json!({
        "schema": SCHEMA,
        "version": summary.version,
        "redactions_applied": summary.redactions_applied,
        "journal_included": summary.journal.total().is_some(),
        "journal": summary.journal,
        "files": FILES,
    });
    let bodies = [
        json(&manifest)?,
        markdown(summary),
        json(&summary.topology)?,
        format!("status={}\n", summary.niri_validate),
        json(&summary.units)?,
        json(&summary.shell)?,
        json(&summary.stage)?,
        json(&summary.env_audit)?,
        json(&summary.journal)?,
    ];
    // All strings are now either fixed labels or derived from numbers.
    // A login named 'shell' must not corrupt the JSON keys or abort export.
    // Keep the independent generic token audit as a final invariant check.
    let labels = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let bounded = BoundedWriter::new(Vec::new(), LIMIT as u64);
    let encoder = GzEncoder::new(bounded, Compression::default());
    let mut tar = Builder::new(encoder);
    let mut total = 0;
    for (path, body) in FILES.into_iter().zip(bodies) {
        append_normalized_entry(&mut tar, path, &body, &labels, &mut total)
            .map_err(|_| Issue::Prepare)?;
    }
    let encoder = tar.into_inner().map_err(|_| Issue::Prepare)?;
    let (payload, written) = encoder.finish().map_err(|_| Issue::Prepare)?.into_inner();
    if payload.is_empty() || payload.len() as u64 != written {
        return Err(Issue::Prepare);
    }
    Ok(payload)
}

pub(super) fn save(
    target: Target,
    summary: &Summary,
) -> Result<(DoctorBundleOutcome, Receipt), Issue> {
    let data = encode(summary)?;
    let outcome = DoctorBundleOutcome {
        path: target.path.clone(),
        bytes: data.len() as u64,
        entries: FILES.len(),
        redactions_applied: summary.redactions_applied,
    };
    let receipt = target.publish(&data)?;
    Ok((outcome, receipt))
}

/// Legacy library entry point. The free-text report and redaction context
/// are never serialized. The caller must choose a new destination name.
pub fn write_doctor_bundle(
    path: &Path,
    report: &DoctorReport,
    _ctx: &RedactionContext,
) -> Result<DoctorBundleOutcome, CtlError> {
    Target::select(path, None)
        .and_then(|target| save(target, &Summary::from_local(report)))
        .map(|(outcome, _)| outcome)
        .map_err(|e| CtlError::Doctor(e.message(niridesk_ipc::UiLocale::EnUs).into()))
}
