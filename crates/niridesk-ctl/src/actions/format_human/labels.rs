//! Localized label and acknowledgment mapping helpers for `niridesk-ctl` human output.
//!
//! - **Owns**: `localize_surface_name`, `localize_preset_name`, `localize_ack_message`,
//!   and `error_code` and `daemon_failure`.
//! - **Does NOT own**: Response/event framing (`response.rs`, `events.rs`) or status lines
//!   (`status.rs`).
//! - **Copy invariant**: Rejects residual CJK in `en_US` ack strings and falls back to a safe
//!   single-language message when `zh_CN` receives mixed-language or unrecognized text.
//! - **Dependency boundary**: Zero GTK and zero `niridesk-sys` dependencies.

use niridesk_design::find_preset;
use niridesk_ipc::{DockEdge, ErrorCode, RailStyle, UiLocale};

use crate::cli::sanitize_terminal_text;

pub(super) fn localize_surface_name(surface: &str, locale: UiLocale) -> &'static str {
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

pub(super) fn localize_preset_name(preset_id: &str, locale: UiLocale) -> String {
    if let Some(preset) = find_preset(preset_id) {
        return preset.label(locale).to_string();
    }
    match locale {
        UiLocale::ZhCn => "自定义主题".to_string(),
        UiLocale::EnUs => sanitize_terminal_text(preset_id),
    }
}

/// The daemon accepts hardware work before a device can confirm it.
/// Human output must not imply that a microphone has already been muted.
pub(super) fn device_result(raw: &str, locale: UiLocale) -> Option<&'static str> {
    use niridesk_design::tr;
    Some(match raw {
        "performance_reloaded" => tr(
            locale,
            "性能偏好已重新读取",
            "Performance preferences reloaded",
        ),
        "performance_preview" => tr(
            locale,
            "预览模式，未应用",
            "Preview only. No changes applied.",
        ),
        "wallpaper_display_accepted" => tr(
            locale,
            "已接收壁纸显示设置",
            "Wallpaper display settings accepted",
        ),
        "wallpaper_accepted" => tr(locale, "已接收壁纸选择", "Wallpaper selection accepted"),
        "brightness_change_queued" => tr(
            locale,
            "亮度请求已入队，实际结果待确认",
            "Brightness request queued. Result pending.",
        ),
        "audio_change_queued" => tr(
            locale,
            "音频请求已入队，实际结果待确认",
            "Audio request queued. Result pending.",
        ),
        _ => return device_failure(raw, locale),
    })
}

/// Only failures belong on the error path. Unknown text must never pass
/// through the success fallback in localize_ack_message.
fn device_failure(raw: &str, locale: UiLocale) -> Option<&'static str> {
    use niridesk_design::tr;
    Some(match raw {
        "recording_changed" => tr(
            locale,
            "录屏会话已变更，请检查当前状态",
            "The recording session changed. Check the current status.",
        ),
        "recording_settings" => tr(
            locale,
            "录屏设置已更改或无法读取",
            "Recording settings changed or could not be read.",
        ),
        "recording_busy" => tr(
            locale,
            "另一项录屏操作正在进行",
            "Another recording action is in progress.",
        ),
        "recording_cancelled" => tr(locale, "录屏已取消", "Recording cancelled."),
        "recording_start_failed" => tr(
            locale,
            "无法启动录屏，请检查来源和保存位置",
            "Recording could not start. Check the source and destination.",
        ),
        "recording_not_saved" => tr(
            locale,
            "无法确认录屏已保存，请检查目标目录",
            "Could not verify the saved recording. Check its destination.",
        ),
        "recording_unconfirmed" => tr(
            locale,
            "无法确认录屏状态",
            "Recording status could not be confirmed.",
        ),
        "performance_changed" => tr(
            locale,
            "性能或电源状态已改变，请重新检查",
            "Performance settings or power state changed. Check again.",
        ),
        "performance_unavailable" => tr(
            locale,
            "当前电源服务或目标档位不可用",
            "Power service or requested profile unavailable",
        ),
        "performance_unconfirmed" => tr(
            locale,
            "无法核实结果，请检查当前档位和偏好",
            "Result unconfirmed. Check profile and saved preferences.",
        ),
        "performance_preferences" => tr(
            locale,
            "无法安全读写性能偏好",
            "Performance preferences could not be accessed safely",
        ),
        "wallpaper_empty" => tr(
            locale,
            "暂无可轮换的壁纸",
            "No wallpapers available for rotation",
        ),
        "wallpaper_blocked" => tr(
            locale,
            "其他服务可能正在管理背景",
            "Another service may be managing the background",
        ),
        "wallpaper_preferences" => tr(
            locale,
            "无法安全读取壁纸偏好",
            "Could not read wallpaper preferences safely",
        ),
        "wallpaper_rejected" => tr(
            locale,
            "无法载入所选壁纸",
            "Could not load the selected wallpaper",
        ),
        "wallpaper_unconfirmed" => tr(
            locale,
            "无法确认壁纸是否切换",
            "Could not confirm the wallpaper change",
        ),
        "performance_busy" => tr(
            locale,
            "性能请求已过期或服务正忙",
            "Performance request expired or service busy",
        ),
        "performance_requires_reply" => tr(
            locale,
            "需要等待性能请求的结果",
            "This operation requires a performance result",
        ),
        "brightness_choose_target" => {
            tr(locale, "请在控制中心选择屏幕", "Choose a display in Studio")
        }
        "brightness_target_changed" => tr(
            locale,
            "屏幕已更改，请重新选择",
            "Display changed. Select it again.",
        ),
        "brightness_range" => tr(
            locale,
            "亮度范围为 1% 至 100%",
            "Choose a level from 1% to 100%",
        ),
        "brightness_busy" => tr(
            locale,
            "亮度调节忙，请稍后重试",
            "Display busy. Try again shortly.",
        ),
        "brightness_unavailable" => tr(locale, "亮度调节不可用", "Brightness control unavailable"),
        "audio_no_input" => tr(locale, "没有默认麦克风", "No default microphone"),
        "audio_no_output" => tr(locale, "没有默认音频输出", "No default audio output"),
        "audio_target_changed" => tr(locale, "设备或播放应用已改变", "Device or app changed"),
        "audio_read_only" => tr(locale, "此音量无法调整", "Volume control unavailable"),
        "audio_unavailable" => tr(locale, "音频服务不可用", "Audio service unavailable"),
        _ => return None,
    })
}

pub(super) fn localize_ack_message(raw: &str, locale: UiLocale) -> String {
    let sanitized = sanitize_terminal_text(raw.trim());
    let trimmed = sanitized.as_str();
    if trimmed == "screen_record_toggled" {
        return niridesk_design::tr(
            locale,
            "已切换屏幕录制状态",
            "Screen recording state changed.",
        )
        .to_owned();
    }
    if trimmed == "recording_cancel_requested" {
        return niridesk_design::tr(
            locale,
            "已请求取消录屏",
            "Recording cancellation requested.",
        )
        .to_owned();
    }
    if let Some(message) = device_result(trimmed, locale) {
        return message.to_owned();
    }
    if let Some(message) = cast_ack(trimmed, locale) {
        return message.to_owned();
    }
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
                let label = RailStyle::from_slug(slug)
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

/// A connector may contain user text. A verification receipt is sufficient
/// for human output. Stable wire values remain available to JSON clients.
fn cast_ack(raw: &str, loc: UiLocale) -> Option<&'static str> {
    use niridesk_design::tr;
    let (key, value) = raw.split_once('=')?;
    let number = value.parse::<u64>().ok();
    Some(match (key, value) {
        ("cast_target", "cleared") => tr(
            loc,
            "已清空动态画面，会话仍保留",
            "Dynamic streams blanked. Sessions remain open.",
        ),
        ("cast_window", _) if number.is_some() => tr(
            loc,
            "已核对所有动态流的窗口目标",
            "Window target verified for all dynamic streams",
        ),
        ("cast_monitor", output) if !output.is_empty() => tr(
            loc,
            "已核对所有动态流的显示器目标",
            "Display target verified for all dynamic streams",
        ),
        ("cast_stopped_session", _) if number.is_some() => tr(
            loc,
            "已核实共享会话停止",
            "Sharing session verified as stopped",
        ),
        ("cast_stopped_all", "0") => tr(loc, "没有可停止的共享会话", "No sharing sessions to stop"),
        ("cast_stopped_all", _) if number.is_some() => tr(
            loc,
            "已核实所有 Niri 共享会话停止",
            "All Niri sharing sessions verified as stopped",
        ),
        _ => return None,
    })
}

pub(super) fn error_code(code: ErrorCode, locale: UiLocale) -> &'static str {
    use niridesk_design::tr;
    match code {
        ErrorCode::InvalidArgument => tr(locale, "参数无效", "Invalid argument"),
        ErrorCode::UnsupportedOperation => tr(locale, "不支持该操作", "Unsupported operation"),
        ErrorCode::SubsystemUnavailable => tr(locale, "子系统不可用", "Service unavailable"),
        ErrorCode::InternalError => tr(locale, "内部错误", "Internal error"),
    }
}

/// The response type is authoritative. Do not treat an untranslated error
/// as an acknowledgement, even if it looks like a known success token.
pub(super) fn daemon_failure(code: ErrorCode, raw: &str, locale: UiLocale) -> String {
    use niridesk_design::{tr, validate_single_language_copy};
    if let Some(text) = device_failure(raw, locale) {
        return text.to_owned();
    }
    let summary = error_code(code, locale);
    let detail = sanitize_terminal_text(raw.trim());
    if detail.is_empty()
        || device_result(&detail, locale).is_some()
        || cast_ack(&detail, locale).is_some()
        || validate_single_language_copy(locale, &detail).is_err()
    {
        return summary.to_owned();
    }
    let separator = tr(locale, "。", ". ");
    format!("{summary}{separator}{detail}")
}
