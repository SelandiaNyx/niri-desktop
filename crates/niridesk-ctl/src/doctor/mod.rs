//! Read-only diagnostic sweep and `.tar.gz` support bundle exporter (`niridesk-ctl doctor`).
//!
//! - **Owns**: Module facade re-exporting `types`, `topology`, `checks`, `collect`, `redact`,
//!   `stage_probe`, and `archive` primitives, [`format_doctor_human`] (strict single-language
//!   `zh_CN`/`en_US`), and [`execute_doctor`].
//! - **Does NOT own**: CLI parsing (`crate::cli`), Chaos Monkey stress testing (`crate::monkey`),
//!   or privileged/mutating OS changes (strictly read-only).
//! - **Safety boundaries**: Zero `sudo`, zero `niridesk-sys` bloat (keeps CLI lean and zero-GTK),
//!   D3cold-safe GPU probing, separate summary probes and no-replace 0600 archives.

mod archive;
mod checks;
mod collect;
mod destination;
mod export;
mod redact;
mod stage_probe;
mod summary;
mod topology;
mod types;

#[cfg(test)]
mod tests;

use std::fmt::Write as _;
use std::path::Path;

use niridesk_design::{tr, tr_str};
use niridesk_ipc::UiLocale;

use crate::actions::CtlError;
use crate::cli::{DoctorCliArgs, OutputFormat};

pub use archive::{DoctorBundleOutcome, render_summary_markdown, write_doctor_bundle};
pub use collect::{
    CheckSeverity, DoctorCheck, DoctorEnvAudit, DoctorGpuEntry, DoctorReport, DoctorShellProbe,
    DoctorTopology, DoctorUnitStatus, NiriValidateResult, probe_topology_in, run_doctor,
};
pub use redact::{RedactionContext, audit_no_pii_leaks, redact_text};
pub use stage_probe::{DoctorStageProbe, probe_stage_ipc};

fn localize_check_label(id: &str, locale: UiLocale) -> &'static str {
    match id {
        "niri-config" => tr(locale, "Niri 配置校验", "Niri config"),
        "shell-ipc" => tr(locale, "桌面服务通信", "Shell IPC"),
        "stage-engine" => tr(locale, "光学舞台引擎", "Stage engine"),
        "systemd-shell" => tr(locale, "systemd 桌面服务", "systemd shell unit"),
        "screencast-portal" => tr(locale, "投屏门户服务", "Screencast portal"),
        "gpu-discovery" => tr(locale, "显卡硬件探测", "GPU discovery"),
        "wayland-session" => tr(locale, "Wayland 会话环境", "Wayland session"),
        "journal-warnings" => tr(locale, "近期警告日志", "Recent journal warnings"),
        _ => tr(locale, "诊断项目", "Check"),
    }
}

fn localize_check_detail(id: &str, detail: &str, locale: UiLocale) -> String {
    if locale.is_en() {
        return detail.to_string();
    }
    match (id, detail) {
        ("niri-config", "ok") => "有效".into(),
        ("niri-config", "invalid") => "存在语法或结构错误".into(),
        ("niri-config", "tool_missing") => "未安装 Niri 可执行文件".into(),
        ("niri-config", "config_missing") => "未找到配置文件".into(),
        ("shell-ipc", "offline") => "未运行".into(),
        ("shell-ipc", raw) if raw.ends_with("us") => {
            format!("响应延迟 {raw}")
        }
        ("stage-engine", "offline") => "未运行".into(),
        ("stage-engine", "gpu_mismatch") => "主渲染显卡不匹配".into(),
        ("stage-engine", "swap_interval_nonzero") => "交换间隔非零".into(),
        ("stage-engine", raw) if raw.ends_with("us") => {
            format!("响应延迟 {raw}")
        }
        ("niri-config", "error") => "校验未完成".into(),
        (_, "unknown") => "未能确认".into(),
        (_, "failed") => "运行失败".into(),
        (_, "activating") => "正在启动".into(),
        (_, "deactivating") => "正在停止".into(),
        (_, "reloading") => "正在重新加载".into(),
        (_, "maintenance") => "正在维护".into(),
        (_, "refreshing") => "正在刷新".into(),
        (_, "active") => "运行中".into(),
        (_, "inactive") => "未启用".into(),
        (_, "online") => "在线".into(),
        (_, "headless_or_external") => "无头或外部环境".into(),
        ("gpu-discovery", count) => format!("发现 {count} 张显卡"),
        ("journal-warnings", count) => format!("{count} 条"),
        _ => tr_str(locale, "详见报告", detail).to_string(),
    }
}

/// Format a [`DoctorReport`] (and optional bundle metadata) in strict single-language copy.
pub fn format_doctor_human(
    report: &DoctorReport,
    bundle: Option<&DoctorBundleOutcome>,
    locale: UiLocale,
) -> String {
    let mut out = String::with_capacity(768);
    let _ = writeln!(
        out,
        "{}",
        tr(locale, "系统健康诊断报告", "NiriDesk Doctor Report")
    );
    let _ = writeln!(
        out,
        "  {}: {} | {}",
        tr(locale, "内核与架构", "Kernel & Arch"),
        report.topology.kernel_release,
        report.topology.arch
    );
    let _ = writeln!(
        out,
        "  {}: {}MiB / {}MiB",
        tr(locale, "可用与总内存", "Memory"),
        report.topology.mem_available_mib,
        report.topology.mem_total_mib
    );
    let _ = writeln!(
        out,
        "  {}: {} | {}: {}",
        tr(locale, "显卡数量", "GPUs"),
        report.topology.gpus.len(),
        tr(locale, "脱敏项数", "Redactions"),
        bundle.map_or(report.redactions_applied, |b| b.redactions_applied)
    );

    for chk in &report.checks {
        let badge = match chk.severity {
            CheckSeverity::Ok => tr(locale, "正常", "OK"),
            CheckSeverity::Warn => tr(locale, "警告", "WARN"),
            CheckSeverity::Fail => tr(locale, "失败", "FAIL"),
        };
        let _ = writeln!(
            out,
            "  [{badge}] {}{}{}",
            localize_check_label(&chk.id, locale),
            tr(locale, "：", ": "),
            localize_check_detail(&chk.id, &chk.detail, locale)
        );
    }

    if let Some(b) = bundle {
        let _ = writeln!(
            out,
            "{}: {} ({} {}, {}B)",
            tr(locale, "已导出脱敏诊断包", "Exported support bundle"),
            b.path,
            b.entries,
            tr(locale, "项", "files"),
            b.bytes
        );
    }
    out.trim_end().to_string()
}

/// Keep local details out of every export, including the JSON receipt.
pub async fn execute_doctor(
    socket: &Path,
    args: DoctorCliArgs,
    format: OutputFormat,
    locale: UiLocale,
) -> Result<(), CtlError> {
    if let Some(path) = args.bundle_path.as_deref() {
        return export::execute(
            socket,
            path,
            args.bundle_parent,
            args.include_journal.then_some(args.journal_lines),
            format,
            locale,
        )
        .await;
    }
    let ctx = RedactionContext::from_host();
    let report = run_doctor(socket, args.include_journal, args.journal_lines, &ctx).await;
    let bundle: Option<DoctorBundleOutcome> = None;
    if format == OutputFormat::Json {
        let payload = serde_json::json!({
            "report": report,
            "bundle": bundle,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    } else {
        println!("{}", format_doctor_human(&report, bundle.as_ref(), locale));
    }
    Ok(())
}
