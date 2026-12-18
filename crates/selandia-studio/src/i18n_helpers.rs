//! Strict single-language (`UiLocale::ZhCn` vs `UiLocale::EnUs`) UI copy helpers,
//! dynamic system-data localizers, and recursive GTK4 widget-tree copy auditor.

use gtk4::prelude::*;
use libadwaita::prelude::*;
use selandia_design::{
    CopyViolation, UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use selandia_ipc::{PerfMode, UiLocale};
use selandia_sys::{
    AspectCategory, DefaultAppRole, DesktopAppEntry, GpuLaunchMode, NiriKeybind, WallpaperItem,
    WallpaperKind, WallpaperResolution, WallpaperSource,
};

/// Format a byte count with tightly attached technical units (`512MiB`, `11.93GiB`) so both
/// `ZhCn` and `EnUs` pass `validate_single_language_copy` cleanly.
pub fn format_bytes_compact(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TIB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2}TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.2}GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1}MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0}KiB", b / KIB)
    } else {
        format!("{bytes}B")
    }
}

/// Pure single-language performance profile title, subtitle, and CSS class slug.
pub fn perf_mode_copy(mode: PerfMode, locale: UiLocale) -> (&'static str, &'static str, &'static str) {
    match (mode, locale) {
        (PerfMode::Eco, UiLocale::ZhCn) => ("节能", "低温静音与长续航优先", "eco"),
        (PerfMode::Balanced, UiLocale::ZhCn) => ("均衡", "日常办公与能效动态平衡", "balanced"),
        (PerfMode::Performance, UiLocale::ZhCn) => ("性能", "高频响应与 512 采样帧低延迟", "performance"),
        (PerfMode::Gaming, UiLocale::ZhCn) => ("游戏", "满血释放、按需 VRR 与 512 采样帧", "gaming"),
        (PerfMode::Eco, UiLocale::EnUs) => ("Eco", "Cool acoustics and power efficiency", "eco"),
        (PerfMode::Balanced, UiLocale::EnUs) => ("Balanced", "Adaptive everyday responsiveness", "balanced"),
        (PerfMode::Performance, UiLocale::EnUs) => ("Performance", "Sustained boost and 512-frame audio", "performance"),
        (PerfMode::Gaming, UiLocale::EnUs) => ("Gaming", "Maximum clocks, VRR, and 512-frame audio", "gaming"),
    }
}

/// Localize `DefaultAppRole` display name and icon name.
pub fn default_app_role_copy(role: DefaultAppRole, locale: UiLocale) -> (&'static str, &'static str) {
    match role {
        DefaultAppRole::Browser => (
            tr(locale, "默认网页浏览器", "Web Browser"),
            "web-browser-symbolic",
        ),
        DefaultAppRole::FileManager => (
            tr(locale, "默认文件管理器", "File Manager"),
            "system-file-manager-symbolic",
        ),
        DefaultAppRole::Terminal => (
            tr(locale, "默认终端模拟器", "Terminal Emulator"),
            "utilities-terminal-symbolic",
        ),
        DefaultAppRole::Editor => (
            tr(locale, "默认文本编辑器", "Text Editor"),
            "accessories-text-editor-symbolic",
        ),
        DefaultAppRole::ImageViewer => (
            tr(locale, "默认图片查看器", "Image Viewer"),
            "image-x-generic-symbolic",
        ),
        DefaultAppRole::VideoPlayer => (
            tr(locale, "默认视频播放器", "Video Player"),
            "video-x-generic-symbolic",
        ),
    }
}

/// Format a `DesktopAppEntry` strictly in the active single language.
pub fn format_desktop_app_label(app: &DesktopAppEntry, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => {
            if let Some(ref zh) = app.name_zh
                && !zh.trim().is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, zh).is_ok()
            {
                return format!("{zh} ({})", app.desktop_id);
            }
            if validate_single_language_copy(DesignLocale::ZhCn, &app.name_en).is_ok() {
                return format!("{} ({})", app.name_en, app.desktop_id);
            }
            app.desktop_id.clone()
        }
        UiLocale::EnUs => {
            if !contains_cjk(&app.name_en) && !app.name_en.trim().is_empty() {
                format!("{} ({})", app.name_en, app.desktop_id)
            } else {
                app.desktop_id.clone()
            }
        }
    }
}

/// Pure single-language GPU routing mode label.
pub fn gpu_launch_mode_label(mode: GpuLaunchMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (GpuLaunchMode::Auto, UiLocale::ZhCn) => "自动分配",
        (GpuLaunchMode::Dgpu, UiLocale::ZhCn) => "独显 dGPU",
        (GpuLaunchMode::Igpu, UiLocale::ZhCn) => "核显 iGPU",
        (GpuLaunchMode::Auto, UiLocale::EnUs) => "Automatic",
        (GpuLaunchMode::Dgpu, UiLocale::EnUs) => "Discrete dGPU",
        (GpuLaunchMode::Igpu, UiLocale::EnUs) => "Integrated iGPU",
    }
}

/// Localize wallpaper kind, source, resolution, and aspect labels strictly per locale.
pub fn wallpaper_kind_label(kind: WallpaperKind, locale: UiLocale) -> &'static str {
    match (kind, locale) {
        (WallpaperKind::Image, UiLocale::ZhCn) => "静态图片",
        (WallpaperKind::Video, UiLocale::ZhCn) => "视频壁纸",
        (WallpaperKind::Scene, UiLocale::ZhCn) => "动态场景",
        (WallpaperKind::Web, UiLocale::ZhCn) => "交互网页",
        (WallpaperKind::Image, UiLocale::EnUs) => "Static Image",
        (WallpaperKind::Video, UiLocale::EnUs) => "Video Wallpaper",
        (WallpaperKind::Scene, UiLocale::EnUs) => "Dynamic Scene",
        (WallpaperKind::Web, UiLocale::EnUs) => "Interactive Web",
    }
}

pub fn wallpaper_source_label(src: WallpaperSource, locale: UiLocale) -> &'static str {
    match (src, locale) {
        (WallpaperSource::SteamWorkshop, UiLocale::ZhCn) => "Steam 创意工坊",
        (WallpaperSource::WallpaperEngineDefault, UiLocale::ZhCn) => "内置工程",
        (WallpaperSource::Local, UiLocale::ZhCn) => "本地壁纸库",
        (WallpaperSource::SteamWorkshop, UiLocale::EnUs) => "Steam Workshop",
        (WallpaperSource::WallpaperEngineDefault, UiLocale::EnUs) => "Built-in Project",
        (WallpaperSource::Local, UiLocale::EnUs) => "Local Library",
    }
}

pub fn wallpaper_resolution_label(
    res: WallpaperResolution,
    dims: Option<(u32, u32)>,
    locale: UiLocale,
) -> String {
    if let Some((w, h)) = dims
        && w > 0
        && h > 0
    {
        return format!("{w}x{h}");
    }
    match (res, locale) {
        (WallpaperResolution::Uhd4K, _) => "4K".to_string(),
        (WallpaperResolution::Qhd2K, _) => "2K".to_string(),
        (WallpaperResolution::Fhd1080p, _) => "1080p".to_string(),
        (WallpaperResolution::Ultrawide, UiLocale::ZhCn) => "超宽带鱼屏".to_string(),
        (WallpaperResolution::Ultrawide, UiLocale::EnUs) => "Ultrawide".to_string(),
        (WallpaperResolution::Portrait, UiLocale::ZhCn) => "竖屏构图".to_string(),
        (WallpaperResolution::Portrait, UiLocale::EnUs) => "Portrait".to_string(),
        (WallpaperResolution::Unknown, UiLocale::ZhCn) => "自适应分辨率".to_string(),
        (WallpaperResolution::Unknown, UiLocale::EnUs) => "Adaptive".to_string(),
    }
}

pub fn wallpaper_aspect_label(aspect: AspectCategory, locale: UiLocale) -> &'static str {
    match (aspect, locale) {
        (AspectCategory::Standard16x9, UiLocale::ZhCn) => "标准宽屏",
        (AspectCategory::Ultrawide21x9, UiLocale::ZhCn) => "超宽比例",
        (AspectCategory::Portrait, UiLocale::ZhCn) => "纵向比例",
        (AspectCategory::Other, UiLocale::ZhCn) => "原生比例",
        (AspectCategory::Standard16x9, UiLocale::EnUs) => "16:9 Widescreen",
        (AspectCategory::Ultrawide21x9, UiLocale::EnUs) => "21:9 Ultrawide",
        (AspectCategory::Portrait, UiLocale::EnUs) => "Portrait",
        (AspectCategory::Other, UiLocale::EnUs) => "Native Aspect",
    }
}

/// Format a `WallpaperItem` display title using its real filename stem or Workshop title.
///
/// Labels displaying this user-provided media title should carry the `"nyx-user-content"` CSS
/// class so strict UI-copy single-language auditing never mangles actual filenames or Workshop titles.
pub fn localize_wallpaper_title(item: &WallpaperItem, idx: usize, locale: UiLocale) -> String {
    let clean = item.title.trim();
    if !clean.is_empty() {
        return clean.to_string();
    }
    if let Some(stem) = item
        .media_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return stem.to_string();
    }
    if let Some(ref wid) = item.workshop_id {
        return match locale {
            UiLocale::ZhCn => format!("创意工坊 #{wid}"),
            UiLocale::EnUs => format!("Workshop #{wid}"),
        };
    }
    match locale {
        UiLocale::ZhCn => format!("本地壁纸 #{:02}", idx + 1),
        UiLocale::EnUs => format!("Local Wallpaper #{:02}", idx + 1),
    }
}

/// Format a `WallpaperItem` tag list guaranteed to pass single-language validation.
pub fn localize_wallpaper_tags(tags: &[String], locale: UiLocale) -> String {
    if tags.is_empty() {
        return tr(locale, "无标签", "No Tags").to_string();
    }
    let mut out = Vec::new();
    for raw in tags.iter().take(4) {
        let mapped = match locale {
            UiLocale::ZhCn => match raw.trim().to_ascii_lowercase().as_str() {
                "anime" => "动漫".to_string(),
                "sci-fi" | "scifi" => "科幻".to_string(),
                "cyberpunk" => "赛博朋克".to_string(),
                "nature" => "自然".to_string(),
                "landscape" => "风景".to_string(),
                "abstract" => "抽象".to_string(),
                "game" | "gaming" => "游戏".to_string(),
                "music" => "音乐".to_string(),
                "relaxing" => "舒缓".to_string(),
                "technology" | "tech" => "科技".to_string(),
                "fantasy" => "奇幻".to_string(),
                "pixel art" => "像素艺术".to_string(),
                "mmd" => "三维动画".to_string(),
                "girls" | "character" => "角色".to_string(),
                "unspecified" => "通用".to_string(),
                _ if validate_single_language_copy(DesignLocale::ZhCn, raw.trim()).is_ok() => {
                    raw.trim().to_string()
                }
                _ => continue,
            },
            UiLocale::EnUs => {
                if !contains_cjk(raw)
                    && validate_single_language_copy(DesignLocale::EnUs, raw.trim()).is_ok()
                {
                    raw.trim().to_string()
                } else {
                    continue
                }
            }
        };
        if !mapped.is_empty() && !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    if out.is_empty() {
        tr(locale, "无标签", "No Tags").to_string()
    } else {
        out.join(" / ")
    }
}

/// Localize a PipeWire sink/source/stream description strictly per active `UiLocale`.
pub fn localize_audio_device_name(raw_desc: &str, is_input: bool, idx: usize, locale: UiLocale) -> String {
    let trimmed = raw_desc.trim();
    match locale {
        UiLocale::ZhCn => {
            if !trimmed.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, trimmed).is_ok()
            {
                return trimmed.to_string();
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower.contains("hdmi") || lower.contains("displayport") {
                format!("HDMI/DP 数字音频 #{}", idx + 1)
            } else if lower.contains("usb") {
                if is_input {
                    format!("USB 麦克风 #{}", idx + 1)
                } else {
                    format!("USB 音频输出 #{}", idx + 1)
                }
            } else if lower.contains("bluez") || lower.contains("bluetooth") {
                if is_input {
                    format!("Bluetooth 无线麦克风 #{}", idx + 1)
                } else {
                    format!("Bluetooth 无线耳机 #{}", idx + 1)
                }
            } else if is_input {
                format!("内置高保真麦克风 #{}", idx + 1)
            } else {
                format!("内置高保真扬声器 #{}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !trimmed.is_empty()
                && !contains_cjk(trimmed)
                && validate_single_language_copy(DesignLocale::EnUs, trimmed).is_ok()
            {
                trimmed.to_string()
            } else if is_input {
                format!("Audio Input #{}", idx + 1)
            } else {
                format!("Audio Output #{}", idx + 1)
            }
        }
    }
}

/// Localize a PipeWire client stream title strictly per active `UiLocale`.
pub fn localize_audio_stream_name(app_name: &str, media_name: Option<&str>, pid: Option<u32>, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => {
            if !app_name.trim().is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, app_name.trim()).is_ok()
            {
                if let Some(m) = media_name
                    && !m.trim().is_empty()
                    && validate_single_language_copy(DesignLocale::ZhCn, m.trim()).is_ok()
                {
                    return format!("{} — {}", app_name.trim(), m.trim());
                }
                return app_name.trim().to_string();
            }
            format!("音频应用流 (PID {})", pid.unwrap_or(0))
        }
        UiLocale::EnUs => {
            if !app_name.trim().is_empty()
                && !contains_cjk(app_name)
                && validate_single_language_copy(DesignLocale::EnUs, app_name.trim()).is_ok()
            {
                if let Some(m) = media_name
                    && !m.trim().is_empty()
                    && !contains_cjk(m)
                    && validate_single_language_copy(DesignLocale::EnUs, m.trim()).is_ok()
                {
                    return format!("{} — {}", app_name.trim(), m.trim());
                }
                return app_name.trim().to_string();
            }
            format!("Audio Stream (PID {})", pid.unwrap_or(0))
        }
    }
}

/// Localize Wi-Fi SSID or Bluetooth peripheral display name strictly per active `UiLocale`.
pub fn sanitize_external_device_label(raw: &str, fallback_zh: &str, fallback_en: &str, idx: usize, locale: UiLocale) -> String {
    let trimmed = raw.trim();
    match locale {
        UiLocale::ZhCn => {
            if !trimmed.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, trimmed).is_ok()
            {
                trimmed.to_string()
            } else {
                format!("{fallback_zh} #{}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !trimmed.is_empty()
                && !contains_cjk(trimmed)
                && validate_single_language_copy(DesignLocale::EnUs, trimmed).is_ok()
            {
                trimmed.to_string()
            } else {
                format!("{fallback_en} #{}", idx + 1)
            }
        }
    }
}

/// Localize a Niri keybind category slug (`apps`, `windows`, `workspaces`, `media-system`, `layout`, `shell`).
pub fn localize_keybind_category(cat: &str, locale: UiLocale) -> String {
    let lower = cat.trim().to_ascii_lowercase();
    match locale {
        UiLocale::ZhCn => match lower.as_str() {
            "apps" | "app" | "applications" => "应用与面板".to_string(),
            "shell" | "desktop" => "桌面交互".to_string(),
            "windows" | "window" => "窗口控制".to_string(),
            "workspaces" | "workspace" => "工作区导航".to_string(),
            "layout" | "columns" | "tiling" => "平铺与列宽".to_string(),
            "media" | "media-system" | "system" => "媒体与系统".to_string(),
            "screenshots" | "capture" => "截图与录屏".to_string(),
            "binds" | "default" => "全局快捷键".to_string(),
            _ if validate_single_language_copy(DesignLocale::ZhCn, cat.trim()).is_ok() => {
                cat.trim().to_string()
            }
            _ => "快捷键组".to_string(),
        },
        UiLocale::EnUs => match lower.as_str() {
            "apps" | "app" | "applications" => "Apps & Panels".to_string(),
            "shell" | "desktop" => "Shell Surfaces".to_string(),
            "windows" | "window" => "Window Control".to_string(),
            "workspaces" | "workspace" => "Workspaces".to_string(),
            "layout" | "columns" | "tiling" => "Tiling & Columns".to_string(),
            "media" | "media-system" | "system" => "Media & System".to_string(),
            "screenshots" | "capture" => "Capture".to_string(),
            "binds" | "default" => "Global Binds".to_string(),
            _ if !contains_cjk(cat) => cat.trim().to_string(),
            _ => "Shortcuts".to_string(),
        },
    }
}

/// Format a Niri keychord into `<kbd>` badge text that passes single-language validation in both locales.
pub fn localize_keychord_badge(chord: &str, locale: UiLocale) -> String {
    let trimmed = chord.trim();
    match locale {
        UiLocale::EnUs => {
            if contains_cjk(trimmed) {
                "Mod+Key".to_string()
            } else {
                trimmed.to_string()
            }
        }
        UiLocale::ZhCn => {
            if validate_single_language_copy(DesignLocale::ZhCn, trimmed).is_ok() {
                return trimmed.to_string();
            }
            // Localize standalone XF86 multimedia or directional keys without inventing a `Mod+` prefix.
            match trimmed {
                "XF86AudioRaiseVolume" => "音量增加键".to_string(),
                "XF86AudioLowerVolume" => "音量减小键".to_string(),
                "XF86AudioMute" => "静音键".to_string(),
                "XF86AudioMicMute" => "麦克风静音键".to_string(),
                "XF86MonBrightnessUp" => "亮度增加键".to_string(),
                "XF86MonBrightnessDown" => "亮度减小键".to_string(),
                "XF86AudioPlay" | "XF86AudioPause" => "媒体播放键".to_string(),
                "XF86AudioNext" => "下一曲键".to_string(),
                "XF86AudioPrev" => "上一曲键".to_string(),
                "XF86AudioStop" => "停止播放键".to_string(),
                "XF86Calculator" => "计算器键".to_string(),
                "Print" => "截屏键".to_string(),
                "Escape" => "退出键".to_string(),
                "Return" => "回车键".to_string(),
                "Space" => "空格键".to_string(),
                "Tab" => "制表键".to_string(),
                _ if trimmed.starts_with("XF86") => "多媒体功能键".to_string(),
                _ if trimmed.contains('+') => "组合快捷键".to_string(),
                _ => "功能快捷键".to_string(),
            }
        }
    }
}

/// Produce a clean human-readable description for a `NiriKeybind` strictly in `locale`.
pub fn localize_keybind_title(kb: &NiriKeybind, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => {
            if let Some(ref t) = kb.title
                && !t.trim().is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, t.trim()).is_ok()
            {
                return t.trim().to_string();
            }
            humanize_niri_action_zh(&kb.action)
        }
        UiLocale::EnUs => {
            if let Some(ref t) = kb.title
                && !t.trim().is_empty()
                && !contains_cjk(t)
                && validate_single_language_copy(DesignLocale::EnUs, t.trim()).is_ok()
            {
                return t.trim().to_string();
            }
            humanize_niri_action_en(&kb.action)
        }
    }
}

fn humanize_niri_action_zh(action: &str) -> String {
    let a = action.trim();
    let lower = a.to_ascii_lowercase();
    if lower.contains("close-window") {
        "关闭当前聚焦窗口".to_string()
    } else if lower.contains("fullscreen-window") {
        "切换窗口全屏状态".to_string()
    } else if lower.contains("maximize-column") {
        "最大化当前平铺列".to_string()
    } else if lower.contains("center-column") {
        "居中对齐当前列".to_string()
    } else if lower.contains("toggle-window-floating") {
        "切换窗口悬浮与平铺模式".to_string()
    } else if lower.contains("toggle-overview") {
        "展开或收起全局工作区概览".to_string()
    } else if lower.contains("switch-preset-column-width") {
        "循环切换预设列宽比例".to_string()
    } else if lower.contains("focus-column-left") || lower.contains("focus-window-or-workspace-up") {
        "移动窗口或平铺列焦点".to_string()
    } else if lower.contains("focus-column-right") || lower.contains("focus-window") {
        "切换相邻平铺列或窗口焦点".to_string()
    } else if lower.contains("move-column") || lower.contains("move-window") {
        "移动当前窗口或平铺列位置".to_string()
    } else if lower.contains("focus-workspace") {
        "切换至目标工作区".to_string()
    } else if lower.contains("screenshot-window") {
        "截取当前聚焦窗口".to_string()
    } else if lower.contains("screenshot-screen") {
        "截取当前显示器全屏画面".to_string()
    } else if lower.contains("screenshot") {
        "启动交互式区域截图".to_string()
    } else if lower.contains("alacritty") {
        "启动 Alacritty 终端".to_string()
    } else if lower.contains("clipboard") {
        "呼出剪贴板历史面板".to_string()
    } else if lower.contains("launcher") || lower.contains("omniray") {
        "呼出 Omni-Ray 启动器".to_string()
    } else if lower.contains("studio") || lower.contains("settings") {
        "打开 Studio 系统设置中心".to_string()
    } else if lower.contains("notifications") {
        "打开通知与日历抽屉".to_string()
    } else if lower.contains(" ai") || lower.ends_with("\"ai\"") {
        "呼出 AI 智能助手侧栏".to_string()
    } else if lower.contains("ocr") {
        "执行离线屏幕区域识字 OCR".to_string()
    } else if lower.contains("record") {
        "开始或停止硬件加速录屏".to_string()
    } else if lower.contains("lock") {
        "立即锁定当前桌面会话".to_string()
    } else if lower.contains("power") || lower.contains("quit") {
        "会话电源与退出操作".to_string()
    } else if lower.contains("volume") || lower.contains("mute") {
        "调节 PipeWire 音频音量或静音".to_string()
    } else if lower.contains("brightness") {
        "调节显示器背光亮度".to_string()
    } else if lower.contains("set-column-width") || lower.contains("set-window-height") {
        "微调当前列宽或窗口高度".to_string()
    } else {
        "执行 Niri 合成器快捷动作".to_string()
    }
}

fn humanize_niri_action_en(action: &str) -> String {
    let a = action.trim();
    if !contains_cjk(a) && !a.is_empty() {
        let lower = a.to_ascii_lowercase();
        if lower.contains("alacritty") {
            return "Launch Alacritty Terminal".to_string();
        }
        if lower.contains("clipboard") {
            return "Toggle Clipboard History".to_string();
        }
        if lower.contains("launcher") || lower.contains("omniray") {
            return "Toggle Omni-Ray Launcher".to_string();
        }
        if lower.contains("studio") || lower.contains("settings") {
            return "Open Selandia Studio Settings".to_string();
        }
        if lower.contains("notifications") {
            return "Toggle Notifications & Calendar".to_string();
        }
        if lower.contains(" ai") || lower.ends_with("\"ai\"") {
            return "Toggle AI Assistant Drawer".to_string();
        }
        if lower.contains("ocr") {
            return "Capture Region Screen OCR".to_string();
        }
        if lower.contains("record") {
            return "Toggle Hardware Screen Recording".to_string();
        }
        if lower.contains("lock") {
            return "Lock Desktop Session".to_string();
        }
        return a.to_string();
    }
    "Trigger Compositor Shortcut Action".to_string()
}

/// Format a `/proc` process name strictly passing single-language checks in both locales.
pub fn localize_process_label(name: &str, cmdline: &str, pid: i32, locale: UiLocale) -> String {
    match locale {
        UiLocale::EnUs => {
            if !name.trim().is_empty() && !contains_cjk(name) {
                name.trim().to_string()
            } else {
                format!("/proc/{pid}")
            }
        }
        UiLocale::ZhCn => {
            if !name.trim().is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, name.trim()).is_ok()
            {
                return name.trim().to_string();
            }
            if let Some(first_arg) = cmdline.split_whitespace().next()
                && first_arg.starts_with('/')
                && validate_single_language_copy(DesignLocale::ZhCn, first_arg).is_ok()
            {
                return first_arg.to_string();
            }
            format!("/proc/{pid}")
        }
    }
}

/// Format a systemd unit name (`\x2d` unescaped, `:` normalized) so it displays cleanly and
/// passes `validate_single_language_copy` in both `ZhCn` and `EnUs`.
/// Note: callers must continue passing the original raw `svc.unit` to `systemctl` / D-Bus calls.
pub fn localize_systemd_unit_label(unit: &str, locale: UiLocale) -> String {
    let trimmed = unit.trim();
    let readable = trimmed.replace("\\x2d", "-");
    match locale {
        UiLocale::EnUs => {
            if !readable.is_empty() && !contains_cjk(&readable) {
                readable
            } else {
                "systemd.service".to_string()
            }
        }
        UiLocale::ZhCn => {
            if validate_single_language_copy(DesignLocale::ZhCn, &readable).is_ok() {
                return readable;
            }
            let normalized = readable.replace(':', "-").replace("--", "-");
            if validate_single_language_copy(DesignLocale::ZhCn, &normalized).is_ok() {
                normalized
            } else {
                "systemd 服务单元".to_string()
            }
        }
    }
}

/// Localize systemd service description cleanly for both `ZhCn` and `EnUs`.
pub fn localize_systemd_description(unit: &str, raw_desc: &str, locale: UiLocale) -> String {
    match locale {
        UiLocale::EnUs => {
            if !raw_desc.trim().is_empty() && !contains_cjk(raw_desc) {
                raw_desc.trim().to_string()
            } else {
                unit.to_string()
            }
        }
        UiLocale::ZhCn => {
            let u = unit.to_ascii_lowercase();
            if u.contains("pipewire-pulse") {
                "PipeWire 兼容音频桥接服务".to_string()
            } else if u.contains("pipewire") {
                "PipeWire 多媒体音频核心服务".to_string()
            } else if u.contains("wireplumber") {
                "WirePlumber 音频拓扑会话服务".to_string()
            } else if u.contains("xdg-desktop-portal") {
                "XDG Portal 桌面门户交互服务".to_string()
            } else if u.contains("dbus") {
                "D-Bus 消息总线守护服务".to_string()
            } else if u.contains("fcitx5") {
                "Fcitx5 输入法引擎服务".to_string()
            } else if u.contains("bluetooth") {
                "Bluetooth 无线外设守护服务".to_string()
            } else if u.contains("networkmanager") {
                "系统网络连接守护服务".to_string()
            } else if u.contains("tailscale") {
                "Tailscale 组网隧道服务".to_string()
            } else if u.contains("sshd") || u.contains("ssh-agent") {
                "SSH 安全远程连接服务".to_string()
            } else if u.contains("docker") {
                "Docker 容器引擎守护服务".to_string()
            } else if u.contains("libvirt") {
                "Libvirt 虚拟化管理服务".to_string()
            } else if u.contains("polkit") {
                "Polkit 权限认证守护服务".to_string()
            } else if u.contains("ufw") || u.contains("firewalld") {
                "主机防火墙安全保护服务".to_string()
            } else if !raw_desc.trim().is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, raw_desc.trim()).is_ok()
            {
                raw_desc.trim().to_string()
            } else {
                "systemd 系统与会话单元".to_string()
            }
        }
    }
}

/// Synchronize GTK4's internal stock `gettext("gtk40")` child widgets (`GtkSearchEntry` clear
/// icon tooltip, `GtkDropDown` popover search placeholder & empty `(None)` label, `GtkWindowControls`
/// tooltips) with Studio's active `UiLocale` without calling thread-unsafe `setlocale`/`setenv`.
pub fn localize_gtk_stock_chrome(root: &gtk4::Widget, locale: UiLocale) {
    localize_gtk_stock_chrome_recursive(root, locale);
}

fn translate_gtk_stock_str(text: &str, locale: UiLocale) -> Option<&'static str> {
    match text.trim() {
        "Clear Entry" | "清除条目" => Some(tr(locale, "清除条目", "Clear Entry")),
        "(None)" | "（无）" => Some(tr(locale, "（无）", "(None)")),
        "Search…" | "Search..." | "搜索…" => Some(tr(locale, "搜索…", "Search…")),
        "Show Text" | "显示文本" => Some(tr(locale, "显示文本", "Show Text")),
        "Hide Text" | "隐藏文本" => Some(tr(locale, "隐藏文本", "Hide Text")),
        "Close" | "关闭" => Some(tr(locale, "关闭", "Close")),
        "Dismiss" | "拒绝" | "忽略" => Some(tr(locale, "忽略", "Dismiss")),
        "Minimize" | "最小化" => Some(tr(locale, "最小化", "Minimize")),
        "Maximize" | "最大化" => Some(tr(locale, "最大化", "Maximize")),
        "Restore" | "还原" => Some(tr(locale, "还原", "Restore")),
        "Caps Lock is on" | "大写锁定已开启" => {
            Some(tr(locale, "大写锁定已开启", "Caps Lock is on"))
        }
        _ => None,
    }
}

fn localize_gtk_stock_chrome_recursive(widget: &gtk4::Widget, locale: UiLocale) {
    if let Some(tip) = widget.tooltip_text()
        && let Some(mapped) = translate_gtk_stock_str(&tip, locale)
        && tip.as_str() != mapped
    {
        widget.set_tooltip_text(Some(mapped));
    }
    if let Some(search) = widget.downcast_ref::<gtk4::SearchEntry>()
        && let Some(ph) = search.placeholder_text()
        && let Some(mapped) = translate_gtk_stock_str(&ph, locale)
        && ph.as_str() != mapped
    {
        search.set_placeholder_text(Some(mapped));
    }
    if let Some(entry) = widget.downcast_ref::<gtk4::Entry>()
        && let Some(ph) = entry.placeholder_text()
        && let Some(mapped) = translate_gtk_stock_str(&ph, locale)
        && ph.as_str() != mapped
    {
        entry.set_placeholder_text(Some(mapped));
    }
    if let Some(lbl) = widget.downcast_ref::<gtk4::Label>() {
        let txt = lbl.text();
        if let Some(mapped) = translate_gtk_stock_str(&txt, locale)
            && txt.as_str() != mapped
        {
            lbl.set_text(mapped);
        }
    }

    let mut child_opt = widget.first_child();
    while let Some(child) = child_opt {
        localize_gtk_stock_chrome_recursive(&child, locale);
        child_opt = child.next_sibling();
    }
}

/// Violation record emitted by [`audit_widget_tree_single_language`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetCopyViolation {
    pub widget_type: String,
    pub field: &'static str,
    pub text: String,
    pub violation: CopyViolation,
}

/// Recursively walk EVERY widget under `root` (`gtk4::Label`, `gtk4::Button`, `gtk4::ToggleButton`,
/// `gtk4::CheckButton`, `gtk4::Entry`, `gtk4::SearchEntry`, `gtk4::PasswordEntry`, `gtk4::DropDown`,
/// `libadwaita::PreferencesGroup`, `libadwaita::PreferencesRow`, `libadwaita::ActionRow`,
/// `libadwaita::ExpanderRow`, `gtk4::Window` title, and `tooltip_text`) and validate every
/// non-empty string against `selandia_design::validate_single_language_copy(locale, text)`.
///
/// Returns `(checked_strings_count, violations)`.
pub fn audit_widget_tree_single_language(
    root: &gtk4::Widget,
    locale: UiLocale,
) -> (usize, Vec<WidgetCopyViolation>) {
    let mut checked = 0_usize;
    let mut violations = Vec::new();
    walk_widget_copy_recursive(root, locale, &mut checked, &mut violations);
    (checked, violations)
}

fn check_str_field(
    widget: &gtk4::Widget,
    locale: UiLocale,
    field: &'static str,
    opt_text: Option<glib::GString>,
    checked: &mut usize,
    violations: &mut Vec<WidgetCopyViolation>,
) {
    let Some(gstr) = opt_text else {
        return;
    };
    let text = gstr.trim();
    if text.is_empty() {
        return;
    }
    *checked += 1;
    if let Err(violation) = validate_single_language_copy(locale, text) {
        violations.push(WidgetCopyViolation {
            widget_type: widget.type_().name().to_string(),
            field,
            text: text.to_string(),
            violation,
        });
    }
}

fn walk_widget_copy_recursive(
    widget: &gtk4::Widget,
    locale: UiLocale,
    checked: &mut usize,
    violations: &mut Vec<WidgetCopyViolation>,
) {
    // Skip dynamic user-owned media filenames / Workshop titles / directory paths
    // so genuine user filenames display verbatim without being overwritten by generic placeholders.
    if widget.has_css_class("nyx-user-content") {
        return;
    }

    check_str_field(
        widget,
        locale,
        "tooltip_text",
        widget.tooltip_text(),
        checked,
        violations,
    );

    if let Some(win) = widget.downcast_ref::<gtk4::Window>() {
        check_str_field(widget, locale, "window.title", win.title(), checked, violations);
    }
    if let Some(lbl) = widget.downcast_ref::<gtk4::Label>() {
        check_str_field(
            widget,
            locale,
            "label.text",
            Some(lbl.text()),
            checked,
            violations,
        );
    }
    if let Some(btn) = widget.downcast_ref::<gtk4::Button>() {
        check_str_field(widget, locale, "button.label", btn.label(), checked, violations);
    }
    if let Some(chk) = widget.downcast_ref::<gtk4::CheckButton>() {
        check_str_field(
            widget,
            locale,
            "check_button.label",
            chk.label(),
            checked,
            violations,
        );
    }
    if let Some(entry) = widget.downcast_ref::<gtk4::Entry>() {
        check_str_field(
            widget,
            locale,
            "entry.placeholder_text",
            entry.placeholder_text(),
            checked,
            violations,
        );
    }
    if let Some(search) = widget.downcast_ref::<gtk4::SearchEntry>() {
        check_str_field(
            widget,
            locale,
            "search_entry.placeholder_text",
            search.placeholder_text(),
            checked,
            violations,
        );
    }
    if let Some(pwd) = widget.downcast_ref::<gtk4::PasswordEntry>() {
        check_str_field(
            widget,
            locale,
            "password_entry.placeholder_text",
            pwd.placeholder_text(),
            checked,
            violations,
        );
    }
    if let Some(dd) = widget.downcast_ref::<gtk4::DropDown>()
        && let Some(model) = dd.model()
        && let Ok(str_list) = model.downcast::<gtk4::StringList>()
    {
        for i in 0..str_list.n_items() {
            check_str_field(
                widget,
                locale,
                "dropdown.item",
                str_list.string(i),
                checked,
                violations,
            );
        }
    }
    if let Some(group) = widget.downcast_ref::<libadwaita::PreferencesGroup>() {
        check_str_field(
            widget,
            locale,
            "preferences_group.title",
            Some(group.title()),
            checked,
            violations,
        );
        check_str_field(
            widget,
            locale,
            "preferences_group.description",
            group.description(),
            checked,
            violations,
        );
    }
    if let Some(pref_row) = widget.downcast_ref::<libadwaita::PreferencesRow>() {
        check_str_field(
            widget,
            locale,
            "preferences_row.title",
            Some(pref_row.title()),
            checked,
            violations,
        );
    }
    if let Some(act_row) = widget.downcast_ref::<libadwaita::ActionRow>() {
        check_str_field(
            widget,
            locale,
            "action_row.subtitle",
            act_row.subtitle(),
            checked,
            violations,
        );
    }
    if let Some(exp_row) = widget.downcast_ref::<libadwaita::ExpanderRow>() {
        check_str_field(
            widget,
            locale,
            "expander_row.subtitle",
            Some(exp_row.subtitle()),
            checked,
            violations,
        );
    }

    let mut child_opt = widget.first_child();
    while let Some(child) = child_opt {
        walk_widget_copy_recursive(&child, locale, checked, violations);
        child_opt = child.next_sibling();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_and_perf_mode_copy_stay_strictly_single_language() {
        assert_eq!(format_bytes_compact(512), "512B");
        assert_eq!(format_bytes_compact(2048), "2KiB");
        assert_eq!(format_bytes_compact(512 * 1024 * 1024), "512.0MiB");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => DesignLocale::ZhCn,
                UiLocale::EnUs => DesignLocale::EnUs,
            };
            for mode in [
                PerfMode::Eco,
                PerfMode::Balanced,
                PerfMode::Performance,
                PerfMode::Gaming,
            ] {
                let (title, sub, _slug) = perf_mode_copy(mode, loc);
                assert_eq!(validate_single_language_copy(d_loc, title), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, sub), Ok(()));
            }
        }
    }

    #[test]
    fn dynamic_localizers_sanitize_foreign_prose_and_pass_copy_audit() {
        let tags = vec![
            "Cyberpunk".into(),
            "Anime".into(),
            "UnknownEnglishPhrase".into(),
            "像素".into(),
        ];
        let zh_tags = localize_wallpaper_tags(&tags, UiLocale::ZhCn);
        assert_eq!(zh_tags, "赛博朋克 / 动漫 / 像素");
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh_tags), Ok(()));

        let en_tags = localize_wallpaper_tags(&tags, UiLocale::EnUs);
        assert_eq!(en_tags, "Cyberpunk / Anime / UnknownEnglishPhrase");
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &en_tags), Ok(()));

        let zh_dev = localize_audio_device_name("USB Audio Device Sink", false, 0, UiLocale::ZhCn);
        assert_eq!(zh_dev, "USB 音频输出 #1");
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh_dev), Ok(()));

        let en_dev = localize_audio_device_name("未知中文设备", true, 1, UiLocale::EnUs);
        assert_eq!(en_dev, "Audio Input #2");
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &en_dev), Ok(()));

        let zh_stream = localize_audio_stream_name("Some Random Player", Some("Track"), Some(42), UiLocale::ZhCn);
        assert_eq!(zh_stream, "音频应用流 (PID 42)");
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh_stream), Ok(()));

        let en_stream = localize_audio_stream_name("本地音乐", None, Some(7), UiLocale::EnUs);
        assert_eq!(en_stream, "Audio Stream (PID 7)");
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &en_stream), Ok(()));

        let zh_ssid = sanitize_external_device_label("MyHomeNetwork", "无线网络", "Wi-Fi", 2, UiLocale::ZhCn);
        assert_eq!(zh_ssid, "无线网络 #3");
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh_ssid), Ok(()));

        assert_eq!(localize_keychord_badge("XF86AudioMute", UiLocale::ZhCn), "静音键");
        assert_eq!(localize_keybind_category("workspaces", UiLocale::ZhCn), "工作区导航");
        assert_eq!(localize_keybind_category("workspaces", UiLocale::EnUs), "Workspaces");
    }
}
