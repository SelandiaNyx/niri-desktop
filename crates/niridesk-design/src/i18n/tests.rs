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
