//! Strictly single-language (`zh_CN` / `en_US`) human-readable formatting for `niridesk-ctl`
//! daemon responses, status readouts, streamed events, and Chaos Monkey suite reports.
//!
//! - **Owns**: `format_perf_status_human`, `format_cast_status_human`, `format_record_status_human`,
//!   `format_response_human`, `print_response`, `format_event_human`, and `format_monkey_report_human`.
//! - **Does NOT own**: IPC transport (`dispatch.rs`), app launching (`launcher.rs`), or color picking.
//! - **Copy invariant**: Guards against mixed-language leakage (`zh_CN` validates via
//!   `niridesk_design::validate_single_language_copy`; `en_US` rejects residual CJK).

use std::time::Duration;

use niridesk_design::find_preset;
use niridesk_ipc::{DaemonEvent, DaemonResponse, DockEdge, ShellStateSnapshot, UiLocale};

use crate::cli::OutputFormat;
use crate::monkey::MonkeySuiteReport;

fn localize_surface_name(surface: &str, locale: UiLocale) -> &'static str {
    match (surface, locale) {
        ("niridesk-omniray", UiLocale::ZhCn) => "Omni-Ray",
        ("niridesk-ai", UiLocale::ZhCn) => "AI 侧栏",
        ("niridesk-studio", UiLocale::ZhCn) => "Studio",
        ("niridesk-notifications", UiLocale::ZhCn) => "通知中心",
        ("niridesk-deck", UiLocale::ZhCn) => "快捷控制面板",
        ("niridesk-island", UiLocale::ZhCn) => "灵动岛",
        ("niridesk-power", UiLocale::ZhCn) => "电源菜单",
        ("niridesk-osd", UiLocale::ZhCn) => "OSD",
        ("niridesk-toast", UiLocale::ZhCn) => "通知横幅",
        ("niridesk-rail", UiLocale::ZhCn) => "空间侧栏",
        ("niridesk-rail-apps", UiLocale::ZhCn) => "应用坞悬浮岛",
        ("niridesk-rail-center", UiLocale::ZhCn) => "时钟灵动岛",
        ("niridesk-rail-telemetry", UiLocale::ZhCn) => "遥测与托盘岛",
        ("niridesk-rail-end", UiLocale::ZhCn) => "快捷操作岛",
        ("niridesk-polkit", UiLocale::ZhCn) => "Polkit 鉴权窗口",
        ("niridesk-passkey", UiLocale::ZhCn) => "通行密钥验证窗口",
        ("niridesk-wallpaper", UiLocale::ZhCn) => "桌面壁纸层",
        (_, UiLocale::ZhCn) => "桌面浮层",
        ("niridesk-omniray", UiLocale::EnUs) => "Omni-Ray",
        ("niridesk-ai", UiLocale::EnUs) => "AI Drawer",
        ("niridesk-studio", UiLocale::EnUs) => "Studio",
        ("niridesk-notifications", UiLocale::EnUs) => "Notifications",
        ("niridesk-deck", UiLocale::EnUs) => "Quick Deck",
        ("niridesk-island", UiLocale::EnUs) => "Dynamic Island",
        ("niridesk-power", UiLocale::EnUs) => "Power Menu",
        ("niridesk-osd", UiLocale::EnUs) => "OSD",
        ("niridesk-toast", UiLocale::EnUs) => "Notification Toast",
        ("niridesk-rail", UiLocale::EnUs) => "Spatial Rail",
        ("niridesk-rail-apps", UiLocale::EnUs) => "Rail Apps Island",
        ("niridesk-rail-center", UiLocale::EnUs) => "Rail Center Island",
        ("niridesk-rail-telemetry", UiLocale::EnUs) => "Rail Telemetry Island",
        ("niridesk-rail-end", UiLocale::EnUs) => "Rail Actions Island",
        ("niridesk-polkit", UiLocale::EnUs) => "Polkit Prompt",
        ("niridesk-passkey", UiLocale::EnUs) => "Passkey Prompt",
        ("niridesk-wallpaper", UiLocale::EnUs) => "Wallpaper Layer",
        (_, UiLocale::EnUs) => "Shell Surface",
    }
}

fn localize_preset_name(preset_id: &str, locale: UiLocale) -> String {
    if let Some(preset) = find_preset(preset_id) {
        return preset.label(locale).to_string();
    }
    match locale {
        UiLocale::ZhCn => "自定义主题".to_string(),
        UiLocale::EnUs => preset_id.to_string(),
    }
}

fn localize_ack_message(raw: &str, locale: UiLocale) -> String {
    let trimmed = raw.trim();
    match locale {
        UiLocale::EnUs => {
            if niridesk_design::contains_cjk(trimmed) {
                "Operation completed".to_string()
            } else {
                trimmed.to_string()
            }
        }
        UiLocale::ZhCn => {
            match trimmed {
                "clipboard cleared" => return "已清空剪贴板历史".to_string(),
                "notifications cleared" => return "已清空全部通知".to_string(),
                "wallpaper cycled" => return "已切换下一张壁纸".to_string(),
                "wallpaper updated" => return "已应用新壁纸".to_string(),
                "wallpaper display updated" => return "已重载壁纸显示参数".to_string(),
                "session locked" | "session lock dispatched" => return "会话已锁定".to_string(),
                "ocr captured" | "ocr_dispatched" => {
                    return "已启动选区屏幕识字".to_string();
                }
                "screen_record_toggled" => return "已切换硬件屏幕录制状态".to_string(),
                "notification rules reloaded" => return "已重载通知过滤规则".to_string(),
                "power timers reloaded" => return "已重载空闲电源计时器".to_string(),
                "performance policy reloaded" => return "已重载性能与游戏策略".to_string(),
                _ => {}
            }
            if let Some(val) = trimmed.strip_prefix("dnd=") {
                let on = val == "true";
                return format!("勿扰模式：{}", if on { "已开启" } else { "已关闭" });
            }
            if let Some(val) = trimmed.strip_prefix("rail_edge=") {
                let label = DockEdge::from_slug(val)
                    .map(|e| e.label(UiLocale::ZhCn))
                    .unwrap_or("左侧");
                return format!("侧栏停靠位置：{label}");
            }
            if let Some(rest) = trimmed.strip_prefix("rail_style=") {
                let mut parts = rest.split_whitespace();
                let slug = parts.next().unwrap_or("");
                let label = niridesk_ipc::RailStyle::from_slug(slug)
                    .map(|s| s.label(UiLocale::ZhCn))
                    .unwrap_or("多段悬浮岛");
                if let Some(telem) = parts.find_map(|tok| tok.strip_prefix("telemetry=")) {
                    let state = if telem == "true" { "开启" } else { "关闭" };
                    return format!("侧栏形态：{label}（遥测：{state}）");
                }
                return format!("侧栏形态：{label}");
            }
            if let Some(val) = trimmed.strip_prefix("locale=") {
                return match UiLocale::from_code(val) {
                    UiLocale::ZhCn => "界面语言：简体中文".to_string(),
                    UiLocale::EnUs => "已切换为英文界面".to_string(),
                };
            }
            if let Some(val) = trimmed.strip_prefix("audio_overamp=") {
                let on = val == "true";
                return format!("音量超幅上限：{}", if on { "150%" } else { "100%" });
            }
            if let Some(rest) = trimmed.strip_prefix("night_light=") {
                let on = rest.starts_with("true");
                return format!("护眼夜览：{}", if on { "已开启" } else { "已关闭" });
            }
            if let Some(val) = trimmed.strip_prefix("dark=") {
                let is_dark = val == "true";
                return format!("主题明暗：{}", if is_dark { "深色" } else { "浅色" });
            }
            if let Some(rest) = trimmed.strip_prefix("mode=") {
                let slug = rest.split_whitespace().next().unwrap_or("");
                return match slug {
                    "focus" => "已切换至专注模式".to_string(),
                    "gaming" => "已切换至游戏模式".to_string(),
                    "presentation" => "已切换至演示模式".to_string(),
                    "eco" => "已切换至省电模式".to_string(),
                    "undo" => "已恢复先前桌面状态".to_string(),
                    "none" => "当前没有可恢复的场景快照".to_string(),
                    _ => "桌面场景模式已更新".to_string(),
                };
            }
            if let Some(val) = trimmed.strip_prefix("recording_active=") {
                let on = val == "true";
                return format!("屏幕录制：{}", if on { "进行中" } else { "已停止" });
            }
            if let Some(val) = trimmed.strip_prefix("volume=") {
                return format!("当前音量：{val}");
            }
            if let Some(val) = trimmed.strip_prefix("brightness=") {
                return format!("屏幕亮度：{val}");
            }
            if let Some(val) = trimmed.strip_prefix("muted=") {
                let on = val == "true";
                return format!("音频静音：{}", if on { "已开启" } else { "已取消" });
            }
            if let Some(val) = trimmed.strip_prefix("mic_muted=") {
                let on = val == "true";
                return format!("麦克风静音：{}", if on { "已开启" } else { "已取消" });
            }
            if trimmed.starts_with("theme=") {
                return "主题与外观配置已更新".to_string();
            }
            if trimmed.starts_with("media=") {
                return "已发送媒体播放指令".to_string();
            }
            if niridesk_design::validate_single_language_copy(UiLocale::ZhCn, trimmed).is_ok() {
                trimmed.to_string()
            } else {
                "操作已完成".to_string()
            }
        }
    }
}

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

/// Format a [`DaemonResponse`] for terminal display strictly in `locale`.
pub fn format_response_human(resp: &DaemonResponse, locale: UiLocale, rtt: Duration) -> String {
    match resp {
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
        DaemonResponse::PerfState { mode, auto_enabled } => match locale {
            UiLocale::ZhCn => format!(
                "性能模式：{}，自动调度：{}，PipeWire 周期：{}",
                mode.label(UiLocale::ZhCn),
                if *auto_enabled { "开启" } else { "关闭" },
                mode.pipewire_quantum()
            ),
            UiLocale::EnUs => format!(
                "Performance: {} (auto={}, ppd={}, quantum={})",
                mode.label(UiLocale::EnUs),
                auto_enabled,
                mode.ppd_profile(),
                mode.pipewire_quantum()
            ),
        },
        DaemonResponse::IdleState { inhibited } => match locale {
            UiLocale::ZhCn => format!(
                "保持唤醒：{}",
                if *inhibited { "已开启" } else { "已关闭" }
            ),
            UiLocale::EnUs => format!(
                "Idle inhibitor: {}",
                if *inhibited { "enabled" } else { "disabled" }
            ),
        },
        DaemonResponse::BarState { visible } => match locale {
            UiLocale::ZhCn => format!(
                "空间侧栏：{}",
                if *visible { "常驻显示" } else { "自动隐藏" }
            ),
            UiLocale::EnUs => format!(
                "Spatial Rail: {}",
                if *visible { "visible" } else { "hidden" }
            ),
        },
        DaemonResponse::StateSnapshot(snap) => {
            let out_loc = snap.locale;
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
                        "NiriDesk 守护进程 PID={} 运行={}ms 侧栏={}（{}） 主题={}（{}） 性能={} 音量={}%{} 亮度={}% 勿扰={} 未读={} 录屏={} 托盘={} 窗口={} 活跃浮层={}",
                        snap.daemon_pid,
                        snap.uptime_ms,
                        snap.rail_edge.label(UiLocale::ZhCn),
                        if snap.rail_visible { "显示" } else { "隐藏" },
                        localize_preset_name(&snap.active_theme_preset, UiLocale::ZhCn),
                        if snap.dark_mode { "深色" } else { "浅色" },
                        snap.perf_mode.label(UiLocale::ZhCn),
                        snap.audio_volume_percent,
                        if snap.audio_muted { "（静音）" } else { "" },
                        snap.brightness_percent,
                        if snap.dnd_enabled { "开启" } else { "关闭" },
                        snap.unread_notifications,
                        if snap.recording_active { "进行中" } else { "未开启" },
                        snap.tray_item_count,
                        snap.running_window_count,
                        open_desc,
                    )
                }
                UiLocale::EnUs => format!(
                    "NiriDesk Shell PID={} uptime={}ms rail={}({}) locale={} theme={}({}) perf={}(auto={}) vol={}%{} bright={}% dnd={} unread={} recording={} tray={} windows={} surfaces={:?}",
                    snap.daemon_pid,
                    snap.uptime_ms,
                    snap.rail_edge.label(UiLocale::EnUs),
                    if snap.rail_visible { "visible" } else { "hidden" },
                    snap.locale.as_code(),
                    localize_preset_name(&snap.active_theme_preset, UiLocale::EnUs),
                    if snap.dark_mode { "Dark" } else { "Light" },
                    snap.perf_mode.label(UiLocale::EnUs),
                    snap.perf_auto,
                    snap.audio_volume_percent,
                    if snap.audio_muted { " [muted]" } else { "" },
                    snap.brightness_percent,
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
        DaemonResponse::Subscribed => match locale {
            UiLocale::ZhCn => "已订阅 IPC 事件流".to_string(),
            UiLocale::EnUs => "Subscribed to IPC events".to_string(),
        },
        DaemonResponse::Error { code, message } => match locale {
            UiLocale::ZhCn => format!(
                "守护进程返回错误（代码={}): {}",
                error_code_zh(*code),
                localize_ack_message(message, UiLocale::ZhCn)
            ),
            UiLocale::EnUs => format!("Daemon error [{code:?}]: {message}"),
        },
    }
}

const fn error_code_zh(code: niridesk_ipc::ErrorCode) -> &'static str {
    match code {
        niridesk_ipc::ErrorCode::InvalidArgument => "参数无效",
        niridesk_ipc::ErrorCode::UnsupportedOperation => "不支持该操作",
        niridesk_ipc::ErrorCode::SubsystemUnavailable => "子系统不可用",
        niridesk_ipc::ErrorCode::InternalError => "内部错误",
    }
}

pub(super) fn print_response(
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

pub(super) fn format_monkey_report_human(report: &MonkeySuiteReport, locale: UiLocale) -> String {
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
                    stage.name,
                    stage.operations,
                    stage.latency.p99_us as f64 / 1000.0,
                    if stage.passed { "ok" } else { "FAIL" }
                ));
            }
        }
    }
    lines.join("\n")
}
