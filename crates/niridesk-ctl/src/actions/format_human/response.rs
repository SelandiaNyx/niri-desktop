//! Human-readable formatting and terminal output routing for [`DaemonResponse`].
//!
//! - **Owns**: `format_response_human` and `print_response` (JSON vs. single-language human text,
//!   routing `DaemonResponse::Error` to stderr).
//! - **Does NOT own**: Label dictionaries (`labels.rs`), status helpers (`status.rs`), or event
//!   stream/monkey suite formatting (`events.rs`).
//! - **Copy invariant**: `StateSnapshot` honors `snap.locale`; other variants strictly follow the
//!   caller-supplied `locale`.
//! - **Dependency boundary**: Zero GTK and zero `niridesk-sys` dependencies.

use std::time::Duration;

use niridesk_ipc::{DaemonResponse, UiLocale};

use crate::cli::OutputFormat;

use super::labels::{
    daemon_failure, localize_ack_message, localize_preset_name, localize_surface_name,
};

/// Format a [`DaemonResponse`] for terminal display strictly in `locale`.
pub fn format_response_human(resp: &DaemonResponse, locale: UiLocale, rtt: Duration) -> String {
    match resp {
        DaemonResponse::ProbeSession {
            ephemeral: true, ..
        } => niridesk_design::tr(locale, "临时测试会话", "Temporary test session").into(),
        DaemonResponse::ProbeSession {
            ephemeral: false, ..
        } => niridesk_design::tr(locale, "日常桌面会话", "Regular desktop session").into(),
        DaemonResponse::Pong {
            pid,
            protocol_version,
            ..
        } => match locale {
            UiLocale::ZhCn => format!(
                "守护进程在线 PID={pid} 协议=v{protocol_version} 响应={:.3}ms",
                rtt.as_secs_f64() * 1000.0
            ),
            UiLocale::EnUs => format!(
                "Daemon online: PID={pid} protocol=v{protocol_version} rtt={:.3}ms",
                rtt.as_secs_f64() * 1000.0
            ),
        },
        DaemonResponse::Ack { message } if message == "scene_review_requested" => {
            niridesk_design::tr(
                locale,
                "已请求打开场景审阅。确认后才会修改设置。",
                "Requested a scene review in Studio. Confirm there to change settings.",
            )
            .to_string()
        }
        DaemonResponse::ScreenRecording { active, output_path, file_size_bytes, .. } => {
            use niridesk_design::tr;
            if *active {
                tr(locale, "正在录屏", "Recording")
            } else if *file_size_bytes > 0 && !output_path.is_empty() {
                tr(locale, "录屏已保存", "Recording saved")
            } else {
                tr(locale, "当前未录屏", "No recording in progress")
            }.into()
        }
        DaemonResponse::RailLayoutLoaded { .. } => niridesk_design::tr(
            locale,"桌面已载入侧栏布局。","The desktop has loaded the rail layout.",
        ).to_owned(),
        DaemonResponse::RailPlacement(status) => {
            use niridesk_ipc::protocol::RailPlacementStatus::*;
            use niridesk_design::tr;
            match status {
                Applied => tr(locale, "侧栏已应用到所选屏幕。", "The rail is on the selected displays."),
                Fallback => tr(locale, "目标屏幕不可用，侧栏暂时显示在其他屏幕上。", "The chosen display is unavailable. The rail is on another display for now."),
                Hidden => tr(locale, "侧栏已隐藏。", "The rail is hidden."),
                Inactive => tr(locale, "当前会话未启用多屏侧栏。", "Multi-display rail placement is inactive in this session."),
                NotLoaded => tr(locale, "侧栏尚未采用保存的设置。", "The saved rail settings are not active yet."),
                Changed => tr(locale, "侧栏设置已更改，请刷新。", "Rail settings changed. Refresh to review them."),
                Unconfirmed => tr(locale, "暂时无法确认侧栏的位置。", "Could not confirm the rail position."),
            }.to_owned()
        }
        DaemonResponse::SceneReview(_) => niridesk_design::tr(
            locale,
            "请在控制中心查看场景详情。",
            "Review the scene details in Studio.",
        )
        .to_string(),
        DaemonResponse::WallpaperApplied { presentation, .. } => {
            use niridesk_ipc::protocol::WallpaperPresentation::*;
            use niridesk_design::tr;
            match presentation {
                Global => tr(locale, "已应用全局壁纸。", "Desktop wallpaper applied."),
                Independent { .. } => tr(locale, "已应用分屏壁纸。", "Display wallpapers applied."),
                Display => tr(locale, "已应用壁纸显示设置。", "Wallpaper display settings applied."),
                Preferences => tr(locale, "已恢复默认背景。", "Default background restored."),
            }.to_owned()
        }
        DaemonResponse::Ack { message } => localize_ack_message(message, locale),
        DaemonResponse::SurfaceState { surface, visible } => {
            let name = localize_surface_name(surface, locale);
            match locale {
                UiLocale::ZhCn => {
                    format!("{name}：{}", if *visible { "已打开" } else { "已关闭" })
                }
                UiLocale::EnUs => {
                    format!("{name}: {}", if *visible { "open" } else { "closed" })
                }
            }
        }
        DaemonResponse::PerformanceReview(view) => {
            use niridesk_design::tr;
            use niridesk_ipc::PowerProfile;
            let power = match view.power.map(|p| p.active) {
                Some(PowerProfile::Saver) => tr(locale, "节能", "Power saver"),
                Some(PowerProfile::Balanced) => tr(locale, "均衡", "Balanced"),
                Some(PowerProfile::Performance) => tr(locale, "性能", "Performance"),
                None => tr(locale, "未核实", "unverified"),
            };
            let saved = view.saved.mode.label(locale);
            match locale {
                UiLocale::ZhCn => format!("保存的偏好为{saved}，系统电源档位为{power}"),
                UiLocale::EnUs => format!("Saved preference {saved}, system profile {power}"),
            }
        }
        DaemonResponse::PerfState { mode, auto_enabled } => match locale {
            UiLocale::ZhCn => format!(
                "性能模式：{}，自动调度：{}",
                mode.label(UiLocale::ZhCn),
                if *auto_enabled { "开启" } else { "关闭" },
            ),
            UiLocale::EnUs => format!(
                "Performance: {} (auto={}, requested profile={})",
                mode.label(UiLocale::EnUs),
                auto_enabled,
                mode.ppd_profile(),
            ),
        },
        DaemonResponse::IdleState { inhibited } => match locale {
            UiLocale::ZhCn => format!("保持唤醒：{}", if *inhibited { "已开启" } else { "已关闭" }),
            UiLocale::EnUs => format!(
                "Idle inhibitor: {}",
                if *inhibited { "enabled" } else { "disabled" }
            ),
        },
        DaemonResponse::BarState { visible } => match locale {
            UiLocale::ZhCn => format!(
                "空间侧栏：{}",
                if *visible {
                    "常驻显示"
                } else {
                    "自动隐藏"
                }
            ),
            UiLocale::EnUs => format!(
                "Spatial Rail: {}",
                if *visible { "visible" } else { "hidden" }
            ),
        },
        DaemonResponse::StateSnapshot(snap) => {
            let out_loc = snap.locale;
            let brightness = match snap.brightness_percent {
                v @ 0..=100 => format!("{v}%"),
                _ => niridesk_design::tr(out_loc, "未知", "unknown").to_owned(),
            };
            match out_loc {
                UiLocale::ZhCn => {
                    let open_labels: Vec<&str> = snap
                        .open_surfaces
                        .iter()
                        .map(|s| localize_surface_name(s, UiLocale::ZhCn))
                        .collect();
                    let open_desc = if open_labels.is_empty() {
                        "无".to_string()
                    } else {
                        open_labels.join("、")
                    };
                    format!(
                        "NiriDesk 守护进程 PID={} 运行={}ms 侧栏={}（{}） 主题={}（{}） 性能={} 音量={}%{} 亮度={} 勿扰={} 未读={} 录屏={} 托盘={} 窗口={} 活跃浮层={}",
                        snap.daemon_pid,
                        snap.uptime_ms,
                        snap.rail_edge.label(UiLocale::ZhCn),
                        if snap.rail_visible {
                            "显示"
                        } else {
                            "隐藏"
                        },
                        localize_preset_name(&snap.active_theme_preset, UiLocale::ZhCn),
                        if snap.dark_mode { "深色" } else { "浅色" },
                        snap.perf_mode.label(UiLocale::ZhCn),
                        snap.audio_volume_percent,
                        if snap.audio_muted { "（静音）" } else { "" },
                        brightness,
                        if snap.dnd_enabled { "开启" } else { "关闭" },
                        snap.unread_notifications,
                        if snap.recording_active {
                            "进行中"
                        } else {
                            "未开启"
                        },
                        snap.tray_item_count,
                        snap.running_window_count,
                        open_desc,
                    )
                }
                UiLocale::EnUs => format!(
                    "NiriDesk Shell PID={} uptime={}ms rail={}({}) locale={} theme={}({}) perf={}(auto={}) vol={}%{} bright={} dnd={} unread={} recording={} tray={} windows={} surfaces={:?}",
                    snap.daemon_pid,
                    snap.uptime_ms,
                    snap.rail_edge.label(UiLocale::EnUs),
                    if snap.rail_visible {
                        "visible"
                    } else {
                        "hidden"
                    },
                    snap.locale.as_code(),
                    localize_preset_name(&snap.active_theme_preset, UiLocale::EnUs),
                    if snap.dark_mode { "Dark" } else { "Light" },
                    snap.perf_mode.label(UiLocale::EnUs),
                    snap.perf_auto,
                    snap.audio_volume_percent,
                    if snap.audio_muted { " [muted]" } else { "" },
                    brightness,
                    snap.dnd_enabled,
                    snap.unread_notifications,
                    snap.recording_active,
                    snap.tray_item_count,
                    snap.running_window_count,
                    snap.open_surfaces,
                ),
            }
        }
        DaemonResponse::MonkeyReport(rep) => match locale {
            UiLocale::ZhCn => format!(
                "健康探测：状态={} 内存={}KiB FD={} 组件数={} 延迟={}us 丢帧={} 告警数={}",
                if rep.ok { "正常" } else { "异常" },
                rep.rss_kib,
                rep.open_fds,
                rep.widget_count,
                rep.last_dispatch_latency_us,
                rep.dropped_frames,
                rep.warnings.len()
            ),
            UiLocale::EnUs => format!(
                "Health probe: ok={} rss={}KiB fds={} widgets={} latency={}us dropped_frames={} warnings={}",
                rep.ok,
                rep.rss_kib,
                rep.open_fds,
                rep.widget_count,
                rep.last_dispatch_latency_us,
                rep.dropped_frames,
                rep.warnings.len()
            ),
        },
        DaemonResponse::KeyboardFocus { namespace } => {
            let name = namespace
                .as_deref()
                .map(|s| localize_surface_name(s, locale));
            match locale {
                UiLocale::ZhCn => format!("键盘焦点位于{}", name.unwrap_or("面板外")),
                UiLocale::EnUs => format!("Keyboard focus on {}", name.unwrap_or("no panel")),
            }
        }
        DaemonResponse::Subscribed => match locale {
            UiLocale::ZhCn => "已订阅 IPC 事件流".to_string(),
            UiLocale::EnUs => "Subscribed to IPC events".to_string(),
        },
        DaemonResponse::Error { code, message } => daemon_failure(*code, message, locale),
    }
}

pub(in crate::actions) fn print_response(
    resp: &DaemonResponse,
    format: OutputFormat,
    locale: UiLocale,
    rtt: Duration,
) {
    if format == OutputFormat::Json {
        if let Ok(json) = serde_json::to_string_pretty(resp) {
            println!("{json}");
        }
        return;
    }
    if matches!(resp, DaemonResponse::Error { .. }) {
        eprintln!("{}", format_response_human(resp, locale, rtt));
    } else {
        println!("{}", format_response_human(resp, locale, rtt));
    }
}
