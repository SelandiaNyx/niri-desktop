//! Single-language status readout formatters for `niridesk-ctl` snapshot subcommands.
//!
//! - **Owns**: `format_perf_status_human`, `format_cast_status_human`, and
//!   `format_record_status_human`.
//! - **Does NOT own**: General `DaemonResponse` formatting (`response.rs`), event streaming
//!   (`events.rs`), or IPC transport (`dispatch.rs`).
//! - **Copy invariant**: Every formatted branch emits pure `zh_CN` or `en_US` text.
//! - **Dependency boundary**: Zero GTK and zero `niridesk-sys` dependencies.

use niridesk_ipc::{ShellStateSnapshot, UiLocale};

/// Format `perf-status` output strictly in `locale`.
pub fn format_perf_status_human(snap: &ShellStateSnapshot, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "性能模式：{}，自动游戏识别：{}，PipeWire 周期：{}",
            snap.perf_mode.label(UiLocale::ZhCn),
            if snap.perf_auto { "开启" } else { "关闭" },
            snap.perf_mode.pipewire_quantum()
        ),
        UiLocale::EnUs => format!(
            "Performance mode: {} (auto={}, ppd={}, quantum={})",
            snap.perf_mode.label(UiLocale::EnUs),
            snap.perf_auto,
            snap.perf_mode.ppd_profile(),
            snap.perf_mode.pipewire_quantum()
        ),
    }
}

/// Format `cast status` output strictly in `locale`.
pub fn format_cast_status_human(snap: &ShellStateSnapshot, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => {
            if snap.active_cast_count == 0 {
                "屏幕共享：当前无活跃投屏流".to_string()
            } else {
                format!(
                    "屏幕共享：{} 路活跃（{}）",
                    snap.active_cast_count,
                    if snap.active_cast_dynamic {
                        "含动态目标会话"
                    } else {
                        "固定目标"
                    }
                )
            }
        }
        UiLocale::EnUs => {
            if snap.active_cast_count == 0 {
                "Screencast: no active streams".to_string()
            } else {
                format!(
                    "Screencast: {} active stream(s) (dynamic={})",
                    snap.active_cast_count, snap.active_cast_dynamic
                )
            }
        }
    }
}

/// Format `record status` output strictly in `locale`.
pub fn format_record_status_human(snap: &ShellStateSnapshot, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "屏幕录制：{}",
            if snap.recording_active {
                "进行中"
            } else {
                "未开启"
            }
        ),
        UiLocale::EnUs => format!(
            "Screen recording: {}",
            if snap.recording_active {
                "active"
            } else {
                "inactive"
            }
        ),
    }
}
