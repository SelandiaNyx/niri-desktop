//! Streamed [`DaemonEvent`] and [`MonkeySuiteReport`] human formatters for `niridesk-ctl`.
//!
//! - **Owns**: `format_event_human` and `format_monkey_report_human`.
//! - **Does NOT own**: `DaemonResponse` formatting (`response.rs`), status readouts (`status.rs`),
//!   or IPC event subscription loops (`dispatch.rs`).
//! - **Copy invariant**: All output lines strictly obey single-language `zh_CN` / `en_US` rules.
//! - **Dependency boundary**: Zero GTK and zero `niridesk-sys` dependencies.

use niridesk_ipc::{DaemonEvent, UiLocale};

use crate::cli::sanitize_terminal_text;
use crate::monkey::MonkeySuiteReport;

use super::labels::{localize_preset_name, localize_surface_name};

/// Format a streamed [`DaemonEvent`] strictly in `locale`.
pub fn format_event_human(ev: &DaemonEvent, locale: UiLocale) -> String {
    match ev {
        DaemonEvent::SurfaceVisibilityChanged { surface, visible } => {
            let name = localize_surface_name(surface, locale);
            match locale {
                UiLocale::ZhCn => format!(
                    "浮层变更：{name} -> {}",
                    if *visible { "已打开" } else { "已关闭" }
                ),
                UiLocale::EnUs => format!(
                    "[surface] {name} -> {}",
                    if *visible { "open" } else { "closed" }
                ),
            }
        }
        DaemonEvent::StateUpdated(snap) => match locale {
            UiLocale::ZhCn => format!(
                "状态更新：PID={} 侧栏={} 主题={} 性能={} 托盘={} 窗口={}",
                snap.daemon_pid,
                snap.rail_edge.label(UiLocale::ZhCn),
                localize_preset_name(&snap.active_theme_preset, UiLocale::ZhCn),
                snap.perf_mode.label(UiLocale::ZhCn),
                snap.tray_item_count,
                snap.running_window_count,
            ),
            UiLocale::EnUs => format!(
                "[state] PID={} edge={} theme={} perf={} tray={} windows={}",
                snap.daemon_pid,
                snap.rail_edge.label(UiLocale::EnUs),
                localize_preset_name(&snap.active_theme_preset, UiLocale::EnUs),
                snap.perf_mode.label(UiLocale::EnUs),
                snap.tray_item_count,
                snap.running_window_count,
            ),
        },
        DaemonEvent::ThemeReloaded { preset, dark } => match locale {
            UiLocale::ZhCn => format!(
                "主题重载：{}（{}）",
                localize_preset_name(preset, UiLocale::ZhCn),
                if *dark { "深色" } else { "浅色" }
            ),
            UiLocale::EnUs => format!(
                "[theme] preset={} mode={}",
                localize_preset_name(preset, UiLocale::EnUs),
                if *dark { "Dark" } else { "Light" }
            ),
        },
        DaemonEvent::PerfModeChanged { mode, auto_enabled } => match locale {
            UiLocale::ZhCn => format!(
                "性能变更：{}（自动调度：{}）",
                mode.label(UiLocale::ZhCn),
                if *auto_enabled { "开启" } else { "关闭" }
            ),
            UiLocale::EnUs => format!(
                "[perf] mode={} auto={auto_enabled}",
                mode.label(UiLocale::EnUs)
            ),
        },
        DaemonEvent::IdleInhibitChanged { inhibited } => match locale {
            UiLocale::ZhCn => format!(
                "唤醒抑制：{}",
                if *inhibited { "已开启" } else { "已关闭" }
            ),
            UiLocale::EnUs => format!("[idle] inhibited={inhibited}"),
        },
        DaemonEvent::NotificationAdded { id, urgency, .. } => match locale {
            UiLocale::ZhCn => format!("新增通知：编号={id} 紧急度={urgency}"),
            UiLocale::EnUs => format!("[notification #{id}] urgency={urgency}"),
        },
        DaemonEvent::ClipboardUpdated { entry_id, .. } => match locale {
            UiLocale::ZhCn => format!("剪贴板更新：记录={entry_id}"),
            UiLocale::EnUs => format!("[clipboard #{entry_id}] updated"),
        },
        DaemonEvent::OsdTriggered(_) => match locale {
            UiLocale::ZhCn => "已触发 OSD 状态提示".to_string(),
            UiLocale::EnUs => "[osd] triggered".to_string(),
        },
    }
}

pub(in crate::actions) fn format_monkey_report_human(
    report: &MonkeySuiteReport,
    locale: UiLocale,
) -> String {
    let mut lines = Vec::with_capacity(report.stages.len() + 2);
    match locale {
        UiLocale::ZhCn => {
            lines.push(format!(
                "压力测试结果：{}（轮次={}，总操作={}，95%分位={:.2}ms，99%分位={:.2}ms，内存增量={}KiB，FD={:+}）",
                if report.passed { "通过" } else { "失败" },
                report.rounds,
                report.total_operations,
                report.overall_latency.p95_us as f64 / 1000.0,
                report.overall_latency.p99_us as f64 / 1000.0,
                report.rss_delta_kib,
                report.fd_delta
            ));
            for stage in &report.stages {
                lines.push(format!(
                    "  阶段 {}：{} 次操作，99%分位={:.2}ms（{}）",
                    stage.stage_number,
                    stage.operations,
                    stage.latency.p99_us as f64 / 1000.0,
                    if stage.passed { "通过" } else { "失败" }
                ));
            }
        }
        UiLocale::EnUs => {
            lines.push(format!(
                "Monkey Suite {}: seed=0x{:016X} rounds={} total_ops={} p95={:.2}ms p99={:.2}ms rss_delta={}KiB fd_delta={:+}",
                if report.passed { "PASSED" } else { "FAILED" },
                report.seed,
                report.rounds,
                report.total_operations,
                report.overall_latency.p95_us as f64 / 1000.0,
                report.overall_latency.p99_us as f64 / 1000.0,
                report.rss_delta_kib,
                report.fd_delta
            ));
            for stage in &report.stages {
                lines.push(format!(
                    "  [Stage {}] {} — {} ops, p99={:.2}ms ({})",
                    stage.stage_number,
                    sanitize_terminal_text(&stage.name),
                    stage.operations,
                    stage.latency.p99_us as f64 / 1000.0,
                    if stage.passed { "ok" } else { "FAIL" }
                ));
            }
        }
    }
    lines.join("\n")
}
