//! Single-language localizers for compact byte units, performance profiles, default app roles,
//! GPU launch modes, wallpapers, PipeWire audio devices/streams, and external wireless labels.

use niridesk_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use niridesk_ipc::{PerfMode, UiLocale};
use niridesk_sys::{
    AspectCategory, DefaultAppRole, DesktopAppEntry, GpuLaunchMode, WallpaperItem, WallpaperKind,
    WallpaperResolution, WallpaperSource,
};

/// Format a byte count with tightly attached technical units (`512MiB`, `11.93GiB`) so both
/// `ZhCn` and `EnUs` pass `validate_single_language_copy` cleanly.
///
/// Promotes to the next binary unit at exact ties-to-even rounding boundaries so values such as
/// `1024 * 1024 - 1` emit `1.0MiB` instead of `1024KiB`.
pub fn format_bytes_compact(bytes: u64) -> String {
    const KIB_U64: u64 = 1024;
    const MIB_U64: u64 = KIB_U64 * 1024;
    const GIB_U64: u64 = MIB_U64 * 1024;
    const TIB_U64: u64 = GIB_U64 * 1024;
    // Exact promotion thresholds where `format!` (round-half-to-even) would otherwise produce
    // `1024KiB`, `1024.0MiB`, or `1024.00GiB`:
    // - KiB ({:.0}): bytes >= 1023.5 * KiB (1023.5 rounds to even 1024)
    // - MiB ({:.1}): bytes >= ceil(1023.95 * MiB)
    // - GiB ({:.2}): bytes >= ceil(1023.995 * GiB)
    // Exact binary divisors mean `b / UNIT` is exact in `f64` for all `bytes < 2^53`.
    const PROMOTE_TO_MIB: u64 = 1023 * KIB_U64 + KIB_U64 / 2;
    const PROMOTE_TO_GIB: u64 = (20_479 * MIB_U64).div_ceil(20);
    const PROMOTE_TO_TIB: u64 = (204_799 * GIB_U64).div_ceil(200);

    let b = bytes as f64;
    if bytes >= PROMOTE_TO_TIB {
        format!("{:.2}TiB", b / TIB_U64 as f64)
    } else if bytes >= PROMOTE_TO_GIB {
        format!("{:.2}GiB", b / GIB_U64 as f64)
    } else if bytes >= PROMOTE_TO_MIB {
        format!("{:.1}MiB", b / MIB_U64 as f64)
    } else if bytes >= KIB_U64 {
        format!("{:.0}KiB", b / KIB_U64 as f64)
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
/// Labels displaying this user-provided media title should carry the `"nd-user-content"` CSS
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
        UiLocale::ZhCn => format!("本地壁纸 #{:02}", idx.saturating_add(1)),
        UiLocale::EnUs => format!("Local Wallpaper #{:02}", idx.saturating_add(1)),
    }
}

/// Format a `WallpaperItem` tag list guaranteed to pass single-language validation.
pub fn localize_wallpaper_tags(tags: &[String], locale: UiLocale) -> String {
    if tags.is_empty() {
        return tr(locale, "无标签", "No Tags").to_string();
    }
    let mut out = Vec::with_capacity(4);
    for raw in tags {
        if out.len() >= 4 {
            break;
        }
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

/// Return the real PipeWire sink/source description verbatim (falling back to a localized generic
/// label only when `raw_desc` is empty). Callers displaying this label must tag the widget with
/// `.nd-user-content` so strict single-language UI copy auditing preserves real hardware names.
pub fn localize_audio_device_name(
    raw_desc: &str,
    is_input: bool,
    idx: usize,
    locale: UiLocale,
) -> String {
    let trimmed = raw_desc.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    match locale {
        UiLocale::ZhCn => {
            if is_input {
                format!("音频输入 #{}", idx.saturating_add(1))
            } else {
                format!("音频输出 #{}", idx.saturating_add(1))
            }
        }
        UiLocale::EnUs => {
            if is_input {
                format!("Audio Input #{}", idx.saturating_add(1))
            } else {
                format!("Audio Output #{}", idx.saturating_add(1))
            }
        }
    }
}

/// Return the real PipeWire client stream title verbatim (falling back to a localized PID label
/// only when `app_name` is empty). Callers displaying this label must tag the widget with
/// `.nd-user-content` so strict single-language UI copy auditing preserves real application names.
pub fn localize_audio_stream_name(
    app_name: &str,
    media_name: Option<&str>,
    pid: Option<u32>,
    locale: UiLocale,
) -> String {
    let app = app_name.trim();
    if !app.is_empty() {
        if let Some(m) = media_name.map(str::trim).filter(|s| !s.is_empty()) {
            return format!("{app} — {m}");
        }
        return app.to_string();
    }
    match locale {
        UiLocale::ZhCn => format!("音频应用流 (PID {})", pid.unwrap_or(0)),
        UiLocale::EnUs => format!("Audio Stream (PID {})", pid.unwrap_or(0)),
    }
}

/// Return the real Wi-Fi SSID or Bluetooth peripheral display name verbatim (falling back to a
/// localized placeholder only when `raw` is empty). Callers displaying this label must tag the
/// widget with `.nd-user-content` so strict single-language UI copy auditing preserves real names.
pub fn sanitize_external_device_label(
    raw: &str,
    fallback_zh: &str,
    fallback_en: &str,
    idx: usize,
    locale: UiLocale,
) -> String {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    match locale {
        UiLocale::ZhCn => format!("{fallback_zh} #{}", idx.saturating_add(1)),
        UiLocale::EnUs => format!("{fallback_en} #{}", idx.saturating_add(1)),
    }
}
