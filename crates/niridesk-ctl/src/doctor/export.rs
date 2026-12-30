//! Versioned handoff between Studio and the controller. Reject stale
//! destinations before probing. Human and JSON output use the same
//! export-only data as the archive. Only the local receipt names the path.

use std::fmt::Write as _;
use std::path::Path;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use serde_json::json;

use super::archive::{self, SCHEMA};
use super::collect::bundle_report;
use super::destination::{Issue, Target};
use super::summary::{Journal, Summary};
use super::{CheckSeverity, DoctorBundleOutcome, localize_check_detail, localize_check_label};
use crate::actions::CtlError;
use crate::cli::OutputFormat;

fn human(summary: &Summary, outcome: &DoctorBundleOutcome, loc: UiLocale) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "{} · {}",
        tr(loc, "诊断摘要", "Diagnostic summary"),
        summary.version
    );
    for item in &summary.checks {
        let status = match item.severity {
            CheckSeverity::Ok => tr(loc, "正常", "OK"),
            CheckSeverity::Warn => tr(loc, "警告", "WARN"),
            CheckSeverity::Fail => tr(loc, "失败", "FAIL"),
        };
        let _ = writeln!(
            text,
            "[{status}] {} · {}",
            localize_check_label(&item.id, loc),
            localize_check_detail(&item.id, &item.detail, loc)
        );
    }
    let journal = match summary.journal {
        Journal::Skipped => tr(loc, "未读取日志。", "Journal skipped."),
        Journal::Unavailable => tr(loc, "无法获取日志统计。", "Journal counts unavailable."),
        Journal::NoVisibleEntries => tr(
            loc,
            "未见可读取的警告记录。",
            "No matching events were visible.",
        ),
        Journal::Counted { .. } => tr(
            loc,
            "仅包含分级统计。",
            "Only counts by severity are included.",
        ),
    };
    let _ = writeln!(text, "{journal}");
    let _ = writeln!(
        text,
        "{} · {} ({} B)",
        tr(loc, "已新建诊断包", "Created support bundle"),
        outcome.path,
        outcome.bytes
    );
    let _ = write!(
        text,
        "{}",
        tr(
            loc,
            "诊断包未加密。分享前请检查内容。",
            "This archive is unencrypted. Review it before sharing."
        )
    );
    text
}

pub(super) async fn execute(
    socket: &Path,
    path: &Path,
    parent: Option<(u64, u64)>,
    limit: Option<usize>,
    format: OutputFormat,
    locale: UiLocale,
) -> Result<(), CtlError> {
    let fail = |issue: Issue| {
        if format == OutputFormat::Json {
            println!("{}", json!({"schema": SCHEMA, "error": issue}));
        }
        CtlError::Doctor(issue.message(locale).into())
    };
    let target = Target::select(path, parent).map_err(fail)?;
    let summary = bundle_report(socket, limit).await;
    let (outcome, receipt) = archive::save(target, &summary).map_err(fail)?;
    if format == OutputFormat::Json {
        let mut reply = json!({"schema": SCHEMA, "bundle": outcome, "report": summary});
        // Studio compares the exact installed inode and metadata. This
        // information is intentionally absent from ordinary CLI output.
        if parent.is_some() {
            reply["receipt"] = json!(receipt);
        }
        println!("{reply}");
    } else {
        println!("{}", human(&summary, &outcome, locale));
    }
    Ok(())
}
