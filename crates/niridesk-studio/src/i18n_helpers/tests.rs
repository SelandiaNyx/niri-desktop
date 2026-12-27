//! Headless unit tests for `i18n_helpers` strict single-language formatting and localization.
//!
//! - **What this file owns**: Coverage for compact byte-unit promotion boundaries, enum label
//!   matrices, desktop/wallpaper/audio/device/keybind/process/systemd localizers, Bidi/control/
//!   Unicode-whitespace handling, UTF-8/cap boundaries, and `validate_single_language_copy`.
//! - **Safety boundaries**: Pure headless tests; zero GTK display initialization, zero
//!   `env::set_var`, zero hardcoded host paths, and zero filesystem writes.

use std::path::PathBuf;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::{PerfMode, UiLocale};
use niridesk_sys::{
    AspectCategory, DefaultAppRole, DesktopAppEntry, GpuLaunchMode, NiriKeybind, WallpaperItem,
    WallpaperKind, WallpaperResolution, WallpaperSource,
};

use super::*;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format characters.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const KIB: u64 = 1024;
const MIB: u64 = KIB * 1024;
const GIB: u64 = MIB * 1024;
const TIB: u64 = GIB * 1024;

const _: () = {
    assert!(ALL_17_BIDI.len() == 17);
    assert!(UiLocale::ALL.len() == 2);
    assert!(KIB == 1024);
    assert!(MIB == 1_048_576);
    assert!(GIB == 1_073_741_824);
    assert!(TIB == 1_099_511_627_776);
};

type StrPair = (&'static str, &'static str);
type LocaleCase = (&'static str, &'static str, &'static str);

fn design_loc(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn make_desktop_app(desktop_id: &str, name_en: &str, name_zh: Option<&str>) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: desktop_id.to_string(),
        desktop_path: PathBuf::from(desktop_id),
        name_en: name_en.to_string(),
        name_zh: name_zh.map(str::to_string),
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: "app".to_string(),
        exec_argv: vec!["app".to_string()],
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

fn make_wallpaper_item(title: &str, media_path: &str, workshop_id: Option<&str>) -> WallpaperItem {
    WallpaperItem {
        id: "wp-1".to_string(),
        workshop_id: workshop_id.map(str::to_string),
        title: title.to_string(),
        kind: WallpaperKind::Image,
        source: WallpaperSource::Local,
        canonical_key: "key".to_string(),
        project_dir: None,
        media_path: PathBuf::from(media_path),
        preview_path: None,
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: None,
        aspect: AspectCategory::Standard16x9,
        content_rating: "everyone".to_string(),
        favorite: false,
        file_size_bytes: 0,
        modified_unix_secs: 0,
    }
}

fn make_keybind(title: Option<&str>, action: &str) -> NiriKeybind {
    NiriKeybind {
        chord: "Mod+Q".to_string(),
        title: title.map(str::to_string),
        action: action.to_string(),
        category: "windows".to_string(),
        allow_when_locked: false,
        repeat: None,
        cooldown_ms: None,
        source_file: PathBuf::from("binds.kdl"),
        line: 1,
    }
}

#[test]
fn format_bytes_compact_promotes_cleanly_at_rounding_boundaries() {
    let cases: [(u64, &str); 21] = [
        (0, "0B"),
        (512, "512B"),
        (KIB - 1, "1023B"),
        (KIB, "1KiB"),
        (2048, "2KiB"),
        (1_048_063, "1023KiB"),
        (1_048_064, "1.0MiB"),
        (MIB - 1, "1.0MiB"),
        (MIB, "1.0MiB"),
        (MIB + MIB / 2, "1.5MiB"),
        (512 * MIB, "512.0MiB"),
        (1_073_689_395, "1023.9MiB"),
        (1_073_689_396, "1.00GiB"),
        (GIB - 1, "1.00GiB"),
        (GIB, "1.00GiB"),
        (2 * GIB, "2.00GiB"),
        (1_099_506_259_066, "1023.99GiB"),
        (1_099_506_259_067, "1.00TiB"),
        (TIB - 1, "1.00TiB"),
        (TIB + TIB / 4, "1.25TiB"),
        (u64::MAX, "16777216.00TiB"),
    ];
    for (bytes, expected) in cases {
        let formatted = format_bytes_compact(bytes);
        assert_eq!(formatted, expected, "bytes={bytes}");
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(design_loc(loc), &formatted), Ok(()));
        }
    }
}

#[test]
fn enum_copy_helpers_pass_single_language_audit_in_both_locales() {
    let modes = [
        PerfMode::Eco,
        PerfMode::Balanced,
        PerfMode::Performance,
        PerfMode::Gaming,
    ];
    let roles = [
        DefaultAppRole::Browser,
        DefaultAppRole::FileManager,
        DefaultAppRole::Terminal,
        DefaultAppRole::Editor,
        DefaultAppRole::ImageViewer,
        DefaultAppRole::VideoPlayer,
    ];
    let gpu_modes = [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu];
    let wp_kinds = [
        WallpaperKind::Image,
        WallpaperKind::Video,
        WallpaperKind::Scene,
        WallpaperKind::Web,
    ];
    let wp_sources = [
        WallpaperSource::SteamWorkshop,
        WallpaperSource::WallpaperEngineDefault,
        WallpaperSource::Local,
    ];
    let wp_res = [
        WallpaperResolution::Uhd4K,
        WallpaperResolution::Qhd2K,
        WallpaperResolution::Fhd1080p,
        WallpaperResolution::Ultrawide,
        WallpaperResolution::Portrait,
        WallpaperResolution::Unknown,
    ];
    let aspects = [
        AspectCategory::Standard16x9,
        AspectCategory::Ultrawide21x9,
        AspectCategory::Portrait,
        AspectCategory::Other,
    ];

    for loc in UiLocale::ALL {
        let d_loc = design_loc(loc);
        for mode in modes {
            let (title, sub, slug) = perf_mode_copy(mode, loc);
            assert!(!slug.is_empty());
            assert_eq!(validate_single_language_copy(d_loc, title), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, sub), Ok(()));
        }
        for role in roles {
            let (label, icon) = default_app_role_copy(role, loc);
            assert!(icon.ends_with("-symbolic"), "icon={icon}");
            assert_eq!(validate_single_language_copy(d_loc, label), Ok(()));
        }
        for gpu in gpu_modes {
            assert_eq!(validate_single_language_copy(d_loc, gpu_launch_mode_label(gpu, loc)), Ok(()));
        }
        for kind in wp_kinds {
            assert_eq!(validate_single_language_copy(d_loc, wallpaper_kind_label(kind, loc)), Ok(()));
        }
        for src in wp_sources {
            assert_eq!(validate_single_language_copy(d_loc, wallpaper_source_label(src, loc)), Ok(()));
        }
        for res in wp_res {
            let none_lbl = wallpaper_resolution_label(res, None, loc);
            assert_eq!(validate_single_language_copy(d_loc, &none_lbl), Ok(()));
            assert_eq!(
                wallpaper_resolution_label(res, Some((0, 1080)), loc),
                none_lbl
            );
            assert_eq!(
                wallpaper_resolution_label(res, Some((1920, 0)), loc),
                none_lbl
            );
            assert_eq!(
                wallpaper_resolution_label(res, Some((0, 0)), loc),
                none_lbl
            );
            assert_eq!(
                wallpaper_resolution_label(res, Some((3840, 2160)), loc),
                "3840x2160"
            );
        }
        for aspect in aspects {
            assert_eq!(validate_single_language_copy(d_loc, wallpaper_aspect_label(aspect, loc)), Ok(()));
        }
    }

    assert_eq!(perf_mode_copy(PerfMode::Gaming, UiLocale::ZhCn).2, perf_mode_copy(PerfMode::Gaming, UiLocale::EnUs).2);
}

#[test]
fn format_desktop_app_label_handles_locale_fallbacks_and_invalid_copy() {
    let both_valid = make_desktop_app("app.desktop", "Files", Some("文件管理器"));
    assert_eq!(format_desktop_app_label(&both_valid, UiLocale::ZhCn), "文件管理器 (app.desktop)");
    assert_eq!(format_desktop_app_label(&both_valid, UiLocale::EnUs), "Files (app.desktop)");

    let bad_zh = make_desktop_app("foo.desktop", "Alacritty", Some("  "));
    assert_eq!(format_desktop_app_label(&bad_zh, UiLocale::ZhCn), "Alacritty (foo.desktop)");

    let disallowed_en_zh = make_desktop_app("term.desktop", "Terminal", Some("  "));
    assert_eq!(format_desktop_app_label(&disallowed_en_zh, UiLocale::ZhCn), "term.desktop");

    let prose_zh = make_desktop_app("bar.desktop", "open many files now", Some("   "));
    assert_eq!(format_desktop_app_label(&prose_zh, UiLocale::ZhCn), "bar.desktop");

    let cjk_en = make_desktop_app("baz.desktop", "中文应用", None);
    assert_eq!(format_desktop_app_label(&cjk_en, UiLocale::EnUs), "baz.desktop");
    assert_eq!(format_desktop_app_label(&cjk_en, UiLocale::ZhCn), "中文应用 (baz.desktop)");

    let blank_en = make_desktop_app("empty.desktop", " \u{3000} ", Some(""));
    assert_eq!(format_desktop_app_label(&blank_en, UiLocale::EnUs), "empty.desktop");
}

#[test]
fn wallpaper_title_and_tags_cover_fallbacks_dedup_and_cap() {
    let titled = make_wallpaper_item("  Neon City  ", "wall/ignored.png", Some("999"));
    assert_eq!(localize_wallpaper_title(&titled, 0, UiLocale::ZhCn), "Neon City");

    let stemmed = make_wallpaper_item("  \u{00A0}  ", "wall/夜雨.v2.png", Some("999"));
    assert_eq!(localize_wallpaper_title(&stemmed, 0, UiLocale::EnUs), "夜雨.v2");

    let hidden = make_wallpaper_item("", ".hidden", None);
    assert_eq!(localize_wallpaper_title(&hidden, 0, UiLocale::EnUs), ".hidden");

    let workshop = make_wallpaper_item("", "/", Some("123456"));
    assert_eq!(localize_wallpaper_title(&workshop, 0, UiLocale::ZhCn), "创意工坊 #123456");
    assert_eq!(localize_wallpaper_title(&workshop, 0, UiLocale::EnUs), "Workshop #123456");

    let fallback = make_wallpaper_item(" ", "/", None);
    assert_eq!(localize_wallpaper_title(&fallback, 0, UiLocale::ZhCn), "本地壁纸 #01");
    assert_eq!(localize_wallpaper_title(&fallback, 99, UiLocale::EnUs), "Local Wallpaper #100");
    let sat = usize::MAX.to_string();
    assert_eq!(localize_wallpaper_title(&fallback, usize::MAX, UiLocale::ZhCn), format!("本地壁纸 #{sat}"));
    assert_eq!(localize_wallpaper_title(&fallback, usize::MAX, UiLocale::EnUs), format!("Local Wallpaper #{sat}"));

    assert_eq!(localize_wallpaper_tags(&[], UiLocale::ZhCn), "无标签");
    assert_eq!(localize_wallpaper_tags(&[], UiLocale::EnUs), "No Tags");

    let known_pairs: [StrPair; 19] = [
        ("Anime", "动漫"),
        ("sci-fi", "科幻"),
        ("SCIFI", "科幻"),
        ("cyberpunk", "赛博朋克"),
        ("nature", "自然"),
        ("landscape", "风景"),
        ("abstract", "抽象"),
        ("game", "游戏"),
        ("gaming", "游戏"),
        ("music", "音乐"),
        ("relaxing", "舒缓"),
        ("technology", "科技"),
        ("tech", "科技"),
        ("fantasy", "奇幻"),
        ("pixel art", "像素艺术"),
        ("mmd", "三维动画"),
        ("girls", "角色"),
        ("character", "角色"),
        ("unspecified", "通用"),
    ];
    for (raw, expected) in known_pairs {
        let out = localize_wallpaper_tags(&[format!("  {raw}  ")], UiLocale::ZhCn);
        assert_eq!(out, expected, "tag={raw}");
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &out), Ok(()));
    }

    let dedup = vec!["anime".into(), "Anime".into(), "ANIME".into(), "像素".into()];
    assert_eq!(localize_wallpaper_tags(&dedup, UiLocale::ZhCn), "动漫 / 像素");

    let en_tags = vec!["Cyberpunk".into(), "像素".into(), "  ".into(), "Nature".into()];
    assert_eq!(localize_wallpaper_tags(&en_tags, UiLocale::EnUs), "Cyberpunk / Nature");

    // Invalid/foreign tags and duplicates are filtered before the 4-tag cap,
    // so a valid 5th tag is kept while 6 distinct valid tags still cap at 4.
    let kept_5th = vec![
        "unknown english phrase one".into(),
        "unknown english phrase two".into(),
        "unknown english phrase three".into(),
        "unknown english phrase four".into(),
        "anime".into(),
    ];
    assert_eq!(localize_wallpaper_tags(&kept_5th, UiLocale::ZhCn), "动漫");
    let capped_6 = vec![
        "anime".into(),
        "sci-fi".into(),
        "nature".into(),
        "music".into(),
        "fantasy".into(),
        "game".into(),
    ];
    assert_eq!(
        localize_wallpaper_tags(&capped_6, UiLocale::ZhCn),
        "动漫 / 科幻 / 自然 / 音乐"
    );
    let en_kept_5th = vec![
        "像素".into(),
        "  ".into(),
        "中文".into(),
        "自然".into(),
        "Cyberpunk".into(),
    ];
    assert_eq!(localize_wallpaper_tags(&en_kept_5th, UiLocale::EnUs), "Cyberpunk");
}

#[test]
fn audio_and_external_device_fallbacks_cover_unicode_whitespace_and_saturate() {
    let max_s = usize::MAX.to_string();
    for blank in ["", "  ", "\t\r\n\u{00A0}\u{2003}\u{3000}"] {
        assert_eq!(localize_audio_device_name(blank, true, 0, UiLocale::ZhCn), "音频输入 #1");
        assert_eq!(localize_audio_device_name(blank, false, 0, UiLocale::ZhCn), "音频输出 #1");
        assert_eq!(localize_audio_device_name(blank, true, usize::MAX, UiLocale::EnUs), format!("Audio Input #{max_s}"));
        assert_eq!(localize_audio_device_name(blank, false, usize::MAX, UiLocale::EnUs), format!("Audio Output #{max_s}"));
        assert_eq!(localize_audio_stream_name(blank, Some("Track"), None, UiLocale::ZhCn), "音频应用流 (PID 0)");
        assert_eq!(localize_audio_stream_name(blank, Some("Track"), Some(42), UiLocale::EnUs), "Audio Stream (PID 42)");
        assert_eq!(sanitize_external_device_label(blank, "无线网络", "Wi-Fi", usize::MAX, UiLocale::ZhCn), format!("无线网络 #{max_s}"));
        assert_eq!(sanitize_external_device_label(blank, "无线网络", "Wi-Fi", usize::MAX, UiLocale::EnUs), format!("Wi-Fi #{max_s}"));
    }

    assert_eq!(localize_audio_device_name("  USB DAC  ", false, 0, UiLocale::ZhCn), "USB DAC");
    assert_eq!(localize_audio_stream_name("Player", Some("  \u{3000} "), Some(7), UiLocale::ZhCn), "Player");
    assert_eq!(localize_audio_stream_name("Player", Some(" Song "), Some(7), UiLocale::ZhCn), "Player — Song");
    assert_eq!(sanitize_external_device_label("  MyWiFi  ", "无线网络", "Wi-Fi", 2, UiLocale::EnUs), "MyWiFi");

    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &localize_audio_device_name("", false, 0, UiLocale::ZhCn)), Ok(()));
    assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &localize_audio_stream_name("", None, Some(7), UiLocale::EnUs)), Ok(()));
    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &sanitize_external_device_label("", "无线网络", "Wi-Fi", 0, UiLocale::ZhCn)), Ok(()));
}

#[test]
fn keybind_category_and_keychord_cover_mappings_and_edge_cases() {
    let cats: [LocaleCase; 8] = [
        ("apps", "应用与面板", "Apps & Panels"),
        ("shell", "桌面交互", "Shell Surfaces"),
        ("windows", "窗口控制", "Window Control"),
        ("workspaces", "工作区导航", "Workspaces"),
        ("layout", "平铺与列宽", "Tiling & Columns"),
        ("media-system", "媒体与系统", "Media & System"),
        ("capture", "截图与录屏", "Capture"),
        ("default", "全局快捷键", "Global Binds"),
    ];
    for (slug, zh, en) in cats {
        let got_zh = localize_keybind_category(&format!("  {}  ", slug.to_ascii_uppercase()), UiLocale::ZhCn);
        let got_en = localize_keybind_category(slug, UiLocale::EnUs);
        assert_eq!(got_zh, zh);
        assert_eq!(got_en, en);
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &got_zh), Ok(()));
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &got_en), Ok(()));
    }
    assert_eq!(localize_keybind_category("unknown english prose", UiLocale::ZhCn), "快捷键组");
    assert_eq!(localize_keybind_category("自定义分类", UiLocale::EnUs), "Shortcuts");
    assert_eq!(localize_keybind_category("自定义分类", UiLocale::ZhCn), "自定义分类");

    let chords: [StrPair; 19] = [
        ("XF86AudioRaiseVolume", "音量增加键"),
        ("XF86AudioLowerVolume", "音量减小键"),
        ("XF86AudioMute", "静音键"),
        ("XF86AudioMicMute", "麦克风静音键"),
        ("XF86MonBrightnessUp", "亮度增加键"),
        ("XF86MonBrightnessDown", "亮度减小键"),
        ("XF86AudioPlay", "媒体播放键"),
        ("XF86AudioPause", "媒体播放键"),
        ("XF86AudioNext", "下一曲键"),
        ("XF86AudioPrev", "上一曲键"),
        ("XF86AudioStop", "停止播放键"),
        ("XF86Calculator", "计算器键"),
        ("Print", "截屏键"),
        ("Escape", "退出键"),
        ("Return", "回车键"),
        ("Space", "空格键"),
        ("Tab", "制表键"),
        ("XF86CustomVendorKey", "多媒体功能键"),
        ("Super+Shift+CustomLongName", "组合快捷键"),
    ];
    for (chord, expected_zh) in chords {
        let got = localize_keychord_badge(chord, UiLocale::ZhCn);
        assert_eq!(got, expected_zh, "chord={chord}");
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &got), Ok(()));
    }
    assert_eq!(localize_keychord_badge("Mod+中文", UiLocale::EnUs), "Mod+Key");
    assert_eq!(localize_keychord_badge("Mod+Q", UiLocale::EnUs), "Mod+Q");
    assert_eq!(localize_keychord_badge("  \u{202E}Mod+Q\r\n\x07 ", UiLocale::EnUs), "Mod+Q");
}

#[test]
fn keybind_title_covers_custom_titles_and_action_branches() {
    let custom_zh = make_keybind(Some("  关闭窗口  "), "close-window");
    assert_eq!(localize_keybind_title(&custom_zh, UiLocale::ZhCn), "关闭窗口");
    assert_eq!(localize_keybind_title(&custom_zh, UiLocale::EnUs), "close-window");

    let custom_en = make_keybind(Some("Close Focused"), "关闭窗口");
    assert_eq!(localize_keybind_title(&custom_en, UiLocale::EnUs), "Close Focused");
    assert_eq!(localize_keybind_title(&custom_en, UiLocale::ZhCn), "执行 Niri 合成器快捷动作");

    let actions_zh: [StrPair; 24] = [
        ("close-window", "关闭当前聚焦窗口"),
        ("fullscreen-window", "切换窗口全屏状态"),
        ("maximize-column", "最大化当前平铺列"),
        ("center-column", "居中对齐当前列"),
        ("toggle-window-floating", "切换窗口悬浮与平铺模式"),
        ("toggle-overview", "展开或收起全局工作区概览"),
        ("switch-preset-column-width", "循环切换预设列宽比例"),
        ("focus-column-left", "移动窗口或平铺列焦点"),
        ("focus-column-right", "切换相邻平铺列或窗口焦点"),
        ("move-column-left", "移动当前窗口或平铺列位置"),
        ("focus-workspace 2", "切换至目标工作区"),
        ("screenshot-window", "截取当前聚焦窗口"),
        ("screenshot-screen", "截取当前显示器全屏画面"),
        ("screenshot", "启动交互式区域截图"),
        ("spawn \"alacritty\"", "启动 Alacritty 终端"),
        ("spawn \"clipboard\"", "呼出剪贴板历史面板"),
        ("spawn \"omniray\"", "呼出 Omni-Ray 启动器"),
        ("spawn \"studio\"", "打开 Studio 系统设置中心"),
        ("spawn \"notifications\"", "打开通知与日历抽屉"),
        ("spawn \"ai\"", "呼出 AI 智能助手侧栏"),
        ("spawn \"ocr\"", "执行离线屏幕区域识字 OCR"),
        ("spawn \"record\"", "开始或停止硬件加速录屏"),
        ("spawn \"lock\"", "立即锁定当前桌面会话"),
        ("adjust volume", "调节 PipeWire 音频音量或静音"),
    ];
    for (act, expected) in actions_zh {
        let got = localize_keybind_title(&make_keybind(None, act), UiLocale::ZhCn);
        assert_eq!(got, expected, "action={act}");
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &got), Ok(()));
    }

    assert_eq!(localize_keybind_title(&make_keybind(None, "adjust brightness"), UiLocale::ZhCn), "调节显示器背光亮度");
    assert_eq!(localize_keybind_title(&make_keybind(None, "set-column-width +10%"), UiLocale::ZhCn), "微调当前列宽或窗口高度");
    assert_eq!(localize_keybind_title(&make_keybind(None, "quit"), UiLocale::ZhCn), "会话电源与退出操作");
    assert_eq!(localize_keybind_title(&make_keybind(None, "未知动作"), UiLocale::EnUs), "Trigger Compositor Shortcut Action");
    assert_eq!(localize_keybind_title(&make_keybind(None, "spawn \"omniray\""), UiLocale::EnUs), "Toggle Omni-Ray Launcher");

    // Standalone `"ai"` matches on word boundaries without false-positiving on `"air"`.
    assert_eq!(localize_keybind_title(&make_keybind(None, "open air"), UiLocale::EnUs), "open air");
    assert_eq!(localize_keybind_title(&make_keybind(None, "open air"), UiLocale::ZhCn), "执行 Niri 合成器快捷动作");
    assert_eq!(localize_keybind_title(&make_keybind(None, "ai"), UiLocale::ZhCn), "呼出 AI 智能助手侧栏");
    assert_eq!(localize_keybind_title(&make_keybind(None, "ai"), UiLocale::EnUs), "Toggle AI Assistant Drawer");
}

#[test]
fn process_and_systemd_localizers_cover_17_bidi_65_controls_and_utf8() {
    assert_eq!(localize_process_label("  niri  ", "/usr/bin/niri", 10, UiLocale::EnUs), "niri");
    assert_eq!(localize_process_label("中文进程", "", 10, UiLocale::EnUs), "/proc/10");
    assert_eq!(localize_process_label("some random prose", "/usr/bin/app --flag", 12, UiLocale::ZhCn), "/usr/bin/app");
    assert_eq!(localize_process_label("", "relative/cmd", -1, UiLocale::ZhCn), "/proc/-1");
    assert_eq!(localize_process_label("", "", i32::MIN, UiLocale::ZhCn), format!("/proc/{}", i32::MIN));
    assert_eq!(localize_process_label("", "", i32::MAX, UiLocale::EnUs), format!("/proc/{}", i32::MAX));

    // All 17 Bidi/invisible and all 65 C0/DEL/C1 controls alone produce empty unit label in both locales.
    let bidi_only: String = ALL_17_BIDI.into_iter().collect();
    let ctrl_only: String = all_65_controls().into_iter().collect();
    for loc in UiLocale::ALL {
        for empty in ["", "  \u{00A0}\u{2003}\u{3000}", &bidi_only, &ctrl_only] {
            assert_eq!(localize_systemd_unit_label(empty, loc), "", "{loc:?}");
        }
        for ch in ALL_17_BIDI {
            assert_eq!(localize_systemd_unit_label(&ch.to_string(), loc), "", "{loc:?} {ch:?}");
        }
        for ch in all_65_controls() {
            assert_eq!(localize_systemd_unit_label(&ch.to_string(), loc), "", "{loc:?} {ch:?}");
        }
    }

    assert_eq!(localize_systemd_unit_label("foo\\x2dbar.service", UiLocale::EnUs), "foo-bar.service");
    assert_eq!(localize_systemd_unit_label("foo\\x2dbar.service", UiLocale::ZhCn), "foo-bar.service");
    assert_eq!(localize_systemd_unit_label("中文单元.service", UiLocale::EnUs), "systemd.service");
    // Disallowed non-proper-noun token after `:`/`--` normalization falls back safely.
    assert_eq!(localize_systemd_unit_label("a:::b", UiLocale::ZhCn), "systemd 服务单元");

    let descs: [StrPair; 14] = [
        ("pipewire-pulse.service", "PipeWire 兼容音频桥接服务"),
        ("pipewire.service", "PipeWire 多媒体音频核心服务"),
        ("wireplumber.service", "WirePlumber 音频拓扑会话服务"),
        ("xdg-desktop-portal.service", "XDG Portal 桌面门户交互服务"),
        ("dbus.service", "D-Bus 消息总线守护服务"),
        ("fcitx5.service", "Fcitx5 输入法引擎服务"),
        ("bluetooth.service", "Bluetooth 无线外设守护服务"),
        ("NetworkManager.service", "系统网络连接守护服务"),
        ("tailscaled.service", "Tailscale 组网隧道服务"),
        ("sshd.service", "SSH 安全远程连接服务"),
        ("docker.service", "Docker 容器引擎守护服务"),
        ("libvirtd.service", "Libvirt 虚拟化管理服务"),
        ("polkit.service", "Polkit 权限认证守护服务"),
        ("firewalld.service", "主机防火墙安全保护服务"),
    ];
    for (unit, expected) in descs {
        let got = localize_systemd_description(unit, "", UiLocale::ZhCn);
        assert_eq!(got, expected, "unit={unit}");
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &got), Ok(()));
    }
    assert_eq!(localize_systemd_description("custom.service", "  自定义说明  ", UiLocale::ZhCn), "自定义说明");
    assert_eq!(localize_systemd_description("custom.service", "unknown prose desc", UiLocale::ZhCn), "systemd 系统与会话单元");
    assert_eq!(localize_systemd_description("custom.service", "  Custom Daemon  ", UiLocale::EnUs), "Custom Daemon");
    assert_eq!(localize_systemd_description("custom.service", "中文描述", UiLocale::EnUs), "custom.service");
    assert_eq!(localize_systemd_description("custom.service", "  Custom\u{202E}\r\nDaemon\x07 ", UiLocale::EnUs), "Custom Daemon");
    assert_eq!(localize_systemd_description(" \u{202E}custom.service\n ", "中文描述", UiLocale::EnUs), "custom.service");
    assert_eq!(localize_systemd_description(" 中文.service ", "", UiLocale::EnUs), "systemd.service");
}
