//! Unit tests for `niridesk_design::i18n` single-language localization and copy validation.
//!
//! Covers `tr` selection, forbidden bilingual/meta defect rejection, technical proper noun
//! allowlist acceptance, function keys / MAC / unit edge cases, and I/O / AUR / IME terms.

use super::*;

#[test]
fn tr_helper_selects_strict_active_locale() {
    assert_eq!(tr(UiLocale::ZhCn, "外观与主题", "Appearance & Themes"), "外观与主题");
    assert_eq!(
        tr(UiLocale::EnUs, "外观与主题", "Appearance & Themes"),
        "Appearance & Themes"
    );
    assert_eq!(tr("zh_CN", "左侧", "Left"), "左侧");
    assert_eq!(tr("en_US", "左侧", "Left"), "Left");
}

#[test]
fn validator_catches_all_forbidden_bilingual_and_meta_defects() {
    let forbidden_zh = [
        "视觉与主题 · Visual & Themes",
        "应用 Apps",
        "节能 Eco",
        "左侧 Left",
        "右侧 Right",
        "顶部 Top",
        "底部 Bottom",
        "系统设置 Settings",
        "壁纸 Wallpaper",
        "创意工坊 Workshop",
        "D-Bus 会话总线与 XDG Desktop Portal",
        "输入密码解锁 · Type to unlock",
        "12月07日 星期一 · MON 07 DEC",
        "建筑蓝图 · 01 Blueprint",
        "大写锁定已开启 · CAPS LOCK ON",
        "LOCKED SESSION · 已安全锁定",
        "取代25页旧面板",
        "非单纯换色",
        "零子进程",
        "旧版设置迁移",
        "DOMAIN 01 // 外观",
        "NIRIDESK // EXT-SESSION-LOCK-V1",
        "按下 Fn 键",
        "状态 FA 异常",
    ];

    for bad in forbidden_zh {
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, bad).is_err(),
            "expected ZhCn validator to reject: {bad:?}"
        );
    }

    let forbidden_en = [
        "Visual & Themes · 视觉与主题",
        "Session Locked · 已安全锁定",
        "初音青蓝图",
        "Enter password（输入密码）",
        "DOMAIN 01 // APPEARANCE",
        "NIRIDESK // EXT-SESSION-LOCK-V1",
    ];

    for bad in forbidden_en {
        assert!(
            validate_single_language_copy(UiLocale::EnUs, bad).is_err(),
            "expected EnUs validator to reject: {bad:?}"
        );
    }
}

#[test]
fn validator_accepts_pure_single_language_and_technical_proper_nouns() {
    let valid_zh = [
        "已安全锁定",
        "12月08日 星期二",
        "输入密码解锁",
        "Esc 清空 · Enter 解锁",
        "@archuser · Esc 清空 · Enter 解锁",
        "Wi-Fi 与远程访问",
        "PipeWire 低延迟音频与录屏",
        "Intel Arc B580 硬件编解码",
        "DDC/CI 外接显示器亮度与 VRR 自适应刷新率",
        "NVMe 温度监控与 DDR5 内存占用",
        "Niri 窗口合成器与 Fcitx5 输入法同步",
        "Mod+Space 启动器与剪贴板",
        "3840x2160 @ 160Hz (1.25x)",
        "未安装 linux-wallpaperengine，已自动回退至工坊静态预览图",
        "config.kdl 及所有子模块通过语法校验",
        "ZRAM：已激活，vm.swappiness=60，Btrfs 异步 TRIM：已启用",
        "Pacman 软件源配置",
        "D-Bus 会话总线与 XDG Portal",
        "Firewalld 与 niri/easyeffects 状态正常",
        "按下 F1 或 F24 查看帮助",
    ];

    for good in valid_zh {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, good),
            Ok(()),
            "expected ZhCn validator to accept: {good:?}"
        );
    }

    let valid_en = [
        "Session Locked",
        "Tue, Dec 08",
        "Enter password to unlock",
        "Esc Clear · Enter Unlock",
        "@archuser · Esc Clear · Enter Unlock",
        "Appearance & Themes",
        "Intel Arc B580 Hardware Encoder",
    ];

    for good in valid_en {
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, good),
            Ok(()),
            "expected EnUs validator to accept: {good:?}"
        );
    }
}

#[test]
fn validator_accepts_all_f1_to_f24_and_rejects_fn_or_fa() {
    for n in 1..=24 {
        let zh = format!("按下 F{n} 查看快捷键");
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh),
            Ok(()),
            "expected ZhCn validator to accept F{n}: {zh:?}"
        );
        let en = format!("Press F{n} for help");
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en),
            Ok(())
        );
    }

    for bad_zh in ["按下 Fn 键", "状态 FA 异常", "按下 F0 键", "按下 F25 键"] {
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, bad_zh).is_err(),
            "expected ZhCn validator to reject {bad_zh:?}"
        );
    }

    for hw_zh in [
        "桌面会话启动时自动开启 NumLock",
        "蓝牙适配器 6C:2F:80:90:A3:7A 已就绪",
    ] {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, hw_zh),
            Ok(()),
            "expected ZhCn validator to accept {hw_zh:?}"
        );
    }
    assert!(
        validate_single_language_copy(UiLocale::ZhCn, "无效地址 6C:2F:80").is_err(),
        "truncated MAC-like string must still be rejected"
    );

    for malformed_unit in ["参数 -ms 无效", "标志 +s 异常", "缩放 .x 未设置", "单位 -C 缺失数字"] {
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, malformed_unit).is_err(),
            "digitless sign/dot unit prefix must be rejected: {malformed_unit:?}"
        );
    }
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, "温度 -5°C · 缩放 1.25x · 偏移 +12V"),
        Ok(())
    );
}

#[test]
fn validator_accepts_wave2_studio_modern_technical_allowlist_terms() {
    let valid_zh = [
        "动态壁纸引擎 niridesk-wallpaperd 运行正常",
        "截图与录屏服务 niridesk-capture 已就绪",
        "登录界面 niridesk-greeter 与 greetd 配置同步",
        "灯效控制器 niridesk-rgb 已接管 ARGB 与 Razer 设备",
        "回报率调节 (Hz) 与鼠标 DPI 档位",
        "终端文件管理器 Yazi 与图形文件管理器 Nautilus",
        "编辑器 Zed 与 Neovim 主题实时同步至 niridesk_palette.lua",
        "图标主题 Papirus / Papirus-Dark / Papirus-Light 与 Fusion 控件样式",
        "显卡监控工具 nvtop 与网络诊断工具 doggo",
        "设备权限规则 65-niridesk-rgb.rules 已应用",
        "Arch Mirrorlist 测速与 RTT 延迟排序",
        "独立配置 environment.d 与便携迁移包 niridesk-bundle.tar.gz",
    ];

    for copy in valid_zh {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, copy),
            Ok(()),
            "expected ZhCn validator to accept Wave 2 technical copy: {copy:?}"
        );
    }

    let valid_en = [
        "niridesk-wallpaperd, niridesk-capture, niridesk-greeter, niridesk-rgb",
        "Yazi, Zed, Neovim, Nautilus, nvtop, doggo, greetd",
        "Fusion style with Papirus icons, Razer DPI / Hz and ARGB zones",
    ];
    for copy in valid_en {
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, copy),
            Ok(()),
            "expected EnUs validator to accept Wave 2 technical copy: {copy:?}"
        );
    }
}

#[test]
fn validator_accepts_resource_io_units_and_socket_nouns() {
    let valid_zh = [
        "网络吞吐与物理磁盘读写实时监控 (MB/s · KB/s · IOPS)",
        "文件描述符 FD 与活跃 TCP / TCP6 / UDP / UDP6 套接字",
        "实时速率 128.4 MB/s · 512.0 MiB/s · 4096 IOPS",
    ];
    for copy in valid_zh {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, copy),
            Ok(()),
            "expected ZhCn validator to accept resource_io copy: {copy:?}"
        );
    }
}

#[test]
fn validator_accepts_socks4_and_socks5_proxy_nouns() {
    for copy in [
        "SOCKS4 与 SOCKS5 代理配置",
        "支持 SOCKS4 协议转发",
        "支持 SOCKS5 协议转发",
    ] {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, copy),
            Ok(()),
            "expected ZhCn validator to accept proxy noun copy: {copy:?}"
        );
    }
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, "SOCKS4 and SOCKS5 proxy"),
        Ok(())
    );
}

#[test]
fn validator_accepts_all_in_one_aur_ime_and_terminal_proper_nouns() {
    let valid_zh = [
        "一键安装 paru-bin 或 yay-bin（自动检测 base-devel 与 git，免手动 makepkg）",
        "无法连接 aur.archlinux.org，当前仅展示本地外部包清单",
        "Fcitx5 输入法与 Rime / Mozc / Hangul 及 Electron text-input-v3 集成",
        "统一配置 Alacritty、Foot、Kitty、Ghostty、WezTerm 终端与 Starship 提示符",
        "开启 BottomUp、SudoLoop、CombinedUpgrade 与 CleanAfter 与 OSC52 剪贴板",
    ];
    for copy in valid_zh {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, copy),
            Ok(()),
            "expected ZhCn validator to accept All-in-One proper noun copy: {copy:?}"
        );
    }
}

const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const CONTROL_65: [char; 65] = [
    '\u{0000}', '\u{0001}', '\u{0002}', '\u{0003}', '\u{0004}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0008}', '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{0014}', '\u{0015}', '\u{0016}', '\u{0017}',
    '\u{0018}', '\u{0019}', '\u{001A}', '\u{001B}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
    '\u{007F}', '\u{0080}', '\u{0081}', '\u{0082}', '\u{0083}', '\u{0084}', '\u{0085}', '\u{0086}',
    '\u{0087}', '\u{0088}', '\u{0089}', '\u{008A}', '\u{008B}', '\u{008C}', '\u{008D}', '\u{008E}',
    '\u{008F}', '\u{0090}', '\u{0091}', '\u{0092}', '\u{0093}', '\u{0094}', '\u{0095}', '\u{0096}',
    '\u{0097}', '\u{0098}', '\u{0099}', '\u{009A}', '\u{009B}', '\u{009C}', '\u{009D}', '\u{009E}',
    '\u{009F}',
];

const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

#[test]
fn locale_parsing_helpers_and_serde_cover_boundaries_and_aliases() {
    assert_eq!(UiLocale::default(), UiLocale::ZhCn);
    assert_eq!(UiLocale::ALL, [UiLocale::ZhCn, UiLocale::EnUs]);
    assert!(UiLocale::ZhCn.is_zh() && !UiLocale::ZhCn.is_en());
    assert!(UiLocale::EnUs.is_en() && !UiLocale::EnUs.is_zh());
    assert_eq!(UiLocale::ZhCn.toggle(), UiLocale::EnUs);
    assert_eq!(UiLocale::EnUs.toggle(), UiLocale::ZhCn);
    assert_eq!(UiLocale::ZhCn.native_label(), "简体中文");
    assert_eq!(UiLocale::EnUs.native_label(), "English");
    assert_eq!(UiLocale::ZhCn.as_ref(), "zh_CN");
    assert_eq!(UiLocale::EnUs.as_ref(), "en_US");
    assert_eq!(UiLocale::ZhCn.to_string(), "zh_CN");
    assert_eq!(UiLocale::EnUs.to_string(), "en_US");

    assert_eq!(tr_const(UiLocale::ZhCn, "中", "En"), "中");
    assert_eq!(tr_const(UiLocale::EnUs, "中", "En"), "En");
    let owned_zh = String::from("中文");
    let owned_en = String::from("English");
    assert_eq!(tr_str("zh_CN", &owned_zh, &owned_en), "中文");
    assert_eq!(tr_str("en_US", &owned_zh, &owned_en), "English");

    for zh_code in [
        "zh",
        "ZH",
        "zh_CN",
        "zh-cn",
        "zh_CN.UTF-8",
        "zh_TW@hans",
        "zh_HK",
        "zh-SG",
        "zh_hans",
        "zh-hans",
        "chinese",
        "  \u{3000}zh_CN.UTF-8\u{00A0} ",
    ] {
        assert_eq!(
            UiLocale::try_from_code(zh_code),
            Some(UiLocale::ZhCn),
            "expected ZhCn for {zh_code:?}"
        );
    }

    for en_code in [
        "en",
        "EN",
        "en_US",
        "en-us",
        "en_GB.UTF-8@euro",
        "en-GB",
        "en_AU",
        "en-CA",
        "C",
        "C.UTF-8",
        "POSIX",
        "english",
    ] {
        assert_eq!(
            UiLocale::try_from_code(en_code),
            Some(UiLocale::EnUs),
            "expected EnUs for {en_code:?}"
        );
    }

    for invalid in ["", "   ", "\u{2003}", "fr_FR", "ja_JP", "de", "z", "zhx", "enx", "\0", "\x1b[31m"] {
        assert_eq!(
            UiLocale::try_from_code(invalid),
            None,
            "expected None for {invalid:?}"
        );
    }

    // Non-matching fallback in `from_code` defaults to `ZhCn` (without calling env::set_var).
    assert_eq!(UiLocale::from_code("fr_FR"), UiLocale::ZhCn);
    assert_eq!(UiLocale::from_code("en_US"), UiLocale::EnUs);

    // Serde aliases and rejection of unknown strings (via `toml`, a crate dev-dependency).
    #[derive(serde::Deserialize)]
    struct LocaleWrap {
        locale: UiLocale,
    }
    for (raw, expected) in [
        ("locale = \"zh_CN\"", UiLocale::ZhCn),
        ("locale = \"zh_cn\"", UiLocale::ZhCn),
        ("locale = \"zh\"", UiLocale::ZhCn),
        ("locale = \"ZhCn\"", UiLocale::ZhCn),
        ("locale = \"en_US\"", UiLocale::EnUs),
        ("locale = \"en_us\"", UiLocale::EnUs),
        ("locale = \"en\"", UiLocale::EnUs),
        ("locale = \"EnUs\"", UiLocale::EnUs),
    ] {
        let parsed: LocaleWrap = toml::from_str(raw).unwrap();
        assert_eq!(parsed.locale, expected, "alias {raw}");
    }
    assert!(toml::from_str::<LocaleWrap>("locale = \"fr_FR\"").is_err());
}

#[test]
fn is_cjk_char_and_contains_cjk_cover_exact_unicode_range_boundaries() {
    let cjk_true = [
        '\u{3000}', '\u{303F}', // CJK symbols & punctuation
        '\u{3040}', '\u{30FF}', // Kana
        '\u{3400}', '\u{4DBF}', // CJK Ext A
        '\u{4E00}', '\u{9FFF}', // CJK Unified
        '\u{AC00}', '\u{D7AF}', // Hangul
        '\u{F900}', '\u{FAFF}', // CJK Compatibility
        '\u{FE30}', '\u{FE4F}', // CJK Compatibility Forms
        '\u{FF01}', '\u{FF60}', // Fullwidth
        '\u{20000}', '\u{2CEAF}', // CJK Ext B-E
    ];
    for ch in cjk_true {
        assert!(is_cjk_char(ch), "expected CJK true for U+{:04X}", ch as u32);
        assert!(contains_cjk(&format!("abc{ch}xyz")));
    }

    let cjk_false = [
        '\u{2FFF}', '\u{3100}', '\u{33FF}', '\u{4DC0}', '\u{4DFF}', '\u{A000}', '\u{ABFF}',
        '\u{D7B0}', '\u{F8FF}', '\u{FB00}', '\u{FE2F}', '\u{FE50}', '\u{FF00}', '\u{FF61}',
        '\u{1FFFF}', '\u{2CEB0}', 'A', '0', ' ', '🦀', 'é', 'Ω', 'Д',
    ];
    for ch in cjk_false {
        assert!(!is_cjk_char(ch), "expected CJK false for U+{:04X}", ch as u32);
    }
    assert!(!contains_cjk("pure ASCII 123 !@#"));
    assert!(!contains_cjk(""));

    for ch in BIDI_17 {
        assert!(!is_cjk_char(ch));
    }
    for ch in CONTROL_65 {
        assert!(!is_cjk_char(ch));
    }
    for ch in UNICODE_WS_18 {
        if ch != '\u{3000}' {
            assert!(!is_cjk_char(ch), "unexpected CJK for ws U+{:04X}", ch as u32);
        }
    }
}

#[test]
fn validator_enforces_exact_copy_violation_variants_and_display_messages() {
    // 1. ForbiddenMetaPhrase (CJK & case-insensitive ASCII) in both locales.
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let err = validate_single_language_copy(loc, "取代旧面板").unwrap_err();
        assert!(matches!(
            err,
            CopyViolation::ForbiddenMetaPhrase { phrase: "取代", .. }
        ));
        assert!(err.to_string().contains("forbidden meta/report phrase"));

        let err_ascii = validate_single_language_copy(loc, "DOMAIN 09 settings").unwrap_err();
        assert!(matches!(
            err_ascii,
            CopyViolation::ForbiddenMetaPhrase {
                phrase: "domain 09",
                ..
            }
        ));
    }

    // 2. CjkInEnglishCopy (including Kana, Hangul, fullwidth punct, Ext B).
    for sample in ["Hello 中", "こんにちは", "안녕", "Status（OK）", "Test \u{20000}"] {
        let err = validate_single_language_copy(UiLocale::EnUs, sample).unwrap_err();
        assert!(
            matches!(err, CopyViolation::CjkInEnglishCopy { .. }),
            "expected CjkInEnglishCopy for {sample:?}, got {err:?}"
        );
        assert!(err.to_string().contains("en_US"));
    }

    // 3. BilingualConcatenation with both '·' and '|', while allowing proper-noun sides.
    for bad in ["视觉与主题 | Visual & Themes", "外观 · Settings Panel"] {
        let err = validate_single_language_copy(UiLocale::ZhCn, bad).unwrap_err();
        assert!(
            matches!(err, CopyViolation::BilingualConcatenation { .. }),
            "expected BilingualConcatenation for {bad:?}, got {err:?}"
        );
        assert!(err.to_string().contains("bilingual"));
    }
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, "视觉与主题 | 160Hz | @archuser"),
        Ok(())
    );

    // 4. DisallowedEnglishInChinese reports the exact offending token.
    let err = validate_single_language_copy(UiLocale::ZhCn, "打开 settings 面板").unwrap_err();
    assert_eq!(
        err,
        CopyViolation::DisallowedEnglishInChinese {
            token: "settings".into(),
            text: "打开 settings 面板".into(),
        }
    );
    assert!(err.to_string().contains("settings"));
}

#[test]
fn validator_handles_keychords_filenames_sysctls_timezones_colors_and_versions() {
    let valid_zh = [
        // Versions
        "版本 v1 / v0.2.0 / V2.1",
        // Resolutions & scales
        "分辨率 3840x2160 / 1080X1920 / 缩放 1.25x",
        // Device nodes & connectors
        "输出 DP-6 HDMI-A-1 eDP-1 DVI-1 USB-1 card0 renderD128 nvme0n1p1",
        // Keychords
        "快捷键 Mod+Space Ctrl+Shift+T Super+Left XF86+AudioMute Alt+F4 Mod+a",
        // Sysctls & config filenames
        "参数 vm.swappiness kernel.yama.ptrace_scope fs.inotify.max_user_watches net.core.rmem_max xe.enable_dc",
        "文件 config.kdl theme.css unit.service libpam.so libpam.so.0 bundle.tar.gz app.desktop",
        // Handles, hex colors, POSIX paths, slash-joined proper nouns
        "用户 @archuser 颜色 #39c5bb #39c5bbff 路径 /etc/fstab ~/.config/niri GTK3/GTK4",
        // IANA timezones
        "时区 UTC GMT IANA NTP UTC+8 GMT-05:30 Asia/Shanghai America/New_York",
        // Empty and punctuation/number only
        "",
        "   12345 — 67.8% ()[]{}!?:;   ",
    ];
    for ok in valid_zh {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, ok),
            Ok(()),
            "expected valid zh_CN token test: {ok:?}"
        );
    }

    let invalid_zh = [
        // Invalid versions / keychords / hex / handles / sysctls / filenames / timezones / macs
        "版本 v",
        "版本 v1.a",
        "快捷键 Super+hello",
        "快捷键 Mod+",
        "快捷键 +A",
        "快捷键 Foo+A",
        "颜色 #1234a",
        "颜色 #gggggg",
        "参数 vm.?",
        "文件 lib.so.abc",
        "时区 UTC+",
        "时区 Mars/Olympus",
        "时区 Asia/",
        "地址 6C:2F:80:90:A3:7A:FF",
        "地址 ZZ:2F:80:90:A3:7A",
        "地址 6:2F:80:90:A3:7A",
        "参数 123foo",
        "缩放 .x",
        "组合 GTK3/",
    ];
    for bad in invalid_zh {
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, bad).is_err(),
            "expected invalid zh_CN token test to fail: {bad:?}"
        );
    }

    // `v..` trims trailing dots to `"v"` before `is_numeric_unit_or_version`, so it is rejected.
    assert!(validate_single_language_copy(UiLocale::ZhCn, "版本 v..").is_err());
    // NOTE (prod edge case in validator.rs:34): `F01` parses to `1u8` and passes as `F1`.
    assert_eq!(validate_single_language_copy(UiLocale::ZhCn, "按下 F01"), Ok(()));
    assert!(validate_single_language_copy(UiLocale::ZhCn, "按下 F256").is_err());
}

#[test]
fn validator_bidi_control_and_unicode_whitespace_edge_cases() {
    // Unicode whitespace must not panic in either locale.
    // Note: `\u{3000}` (ideographic space) is inside `is_cjk_char` (`0x3000..=0x303F`),
    // so `EnUs` rejects it as `CjkInEnglishCopy` while the other 17 pass.
    let ws_block: String = UNICODE_WS_18.into_iter().collect();
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &format!("已安全锁定{ws_block}160Hz")),
        Ok(())
    );
    assert!(matches!(
        validate_single_language_copy(UiLocale::EnUs, &format!("Session{ws_block}Locked")),
        Err(CopyViolation::CjkInEnglishCopy { .. })
    ));
    let ws_non_cjk: String = UNICODE_WS_18
        .into_iter()
        .filter(|&c| c != '\u{3000}')
        .collect();
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &format!("Session{ws_non_cjk}Locked")),
        Ok(())
    );

    // All 17 Bidi and 65 control chars must not panic validator loops.
    for ch in BIDI_17.into_iter().chain(CONTROL_65) {
        let _ = validate_single_language_copy(UiLocale::ZhCn, &format!("状态{ch}正常"));
        let _ = validate_single_language_copy(UiLocale::EnUs, &format!("Status{ch}OK"));
    }

    // `validate_single_language_copy` strips canonical 17 Bidi/invisible format chars and control
    // chars before meta-phrase checks, so split phrases (e.g. "domain\0 01", "取\u{200B}代") are
    // rejected as `ForbiddenMetaPhrase`.
    for ch in BIDI_17.into_iter().chain(CONTROL_65) {
        let en_split = format!("domain{ch} 01");
        assert!(
            matches!(
                validate_single_language_copy(UiLocale::EnUs, &en_split),
                Err(CopyViolation::ForbiddenMetaPhrase { phrase: "domain 01", .. })
            ),
            "expected meta bypass blocked for U+{:04X}",
            ch as u32
        );
        let zh_split = format!("取{ch}代");
        assert!(
            matches!(
                validate_single_language_copy(UiLocale::ZhCn, &zh_split),
                Err(CopyViolation::ForbiddenMetaPhrase { phrase: "取代", .. })
            ),
            "expected CJK meta bypass blocked for U+{:04X}",
            ch as u32
        );
    }
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, "ok\u{202E}ok"),
        Ok(())
    );
}
