//! Unit tests for `display_input::fcitx5_studio`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::Fcitx5Diagnostics;

use super::helpers::{fcitx5_status_badge_copy, promote_im_to_default};

    use niridesk_sys::Fcitx5ProfileSummary;
    use std::path::PathBuf;

    #[test]
    fn fcitx5_studio_copy_passes_strict_single_language_audit() {
        for loc in UiLocale::ALL {
            for s in [
                tr(loc, "Fcitx5 输入法控制中心", "Fcitx5 Input Method Studio"),
                tr(
                    loc,
                    "一键安装并配好中文拼音或中州韵方案，精细调节输入法顺序、切换快捷键、候选框外观与 Wayland 输入协议。",
                    "One-click setup for Chinese Pinyin or Rime bundles, plus active IM order, trigger hotkeys, candidate panel styling, and Wayland IME.",
                ),
                tr(loc, "刷新", "Refresh"),
                tr(loc, "重载/重启", "Reload / Restart"),
                tr(loc, "系统配置器", "Preferences"),
                tr(loc, "当前方案组与默认引擎", "Active Group & Default IM"),
                tr(loc, "核心组件：", "Core Runtime:"),
                tr(loc, "中文拼音标准方案", "Chinese Pinyin Bundle"),
                tr(loc, "中州韵定制方案", "Rime Engine Bundle"),
                tr(loc, "推荐", "Recommended"),
                tr(loc, "安装并一键配好", "Install & Configure"),
                tr(loc, "一键配好拼音", "Quick-Configure Pinyin"),
                tr(loc, "一键配好中州韵", "Quick-Configure Rime"),
                tr(
                    loc,
                    "完成上方一键安装后可微调以下参数。",
                    "Fine-grained settings below unlock after installing Fcitx5 above.",
                ),
                tr(loc, "已启用输入法顺序", "Active Input Methods"),
                tr(loc, "+ 添加", "+ Add"),
                tr(loc, "默认", "Default"),
                tr(loc, "设为默认", "Set Default"),
                tr(loc, "移除", "Remove"),
                tr(loc, "触发快捷键与输入行为", "Trigger Hotkey & Input Behavior"),
                tr(loc, "输入法切换快捷键", "Trigger Hotkey"),
                tr(loc, "跨窗口共享输入状态", "Share Input State"),
                tr(loc, "不共享", "No"),
                tr(loc, "按程序", "Program"),
                tr(loc, "全局", "All"),
                tr(loc, "应用内显示预编辑", "Preedit in Application"),
                tr(loc, "切换焦点显示输入法提示", "Show IM Info on Focus"),
                tr(loc, "默认激活中文输入", "Active by Default"),
                tr(loc, "保存核心行为", "Save Core Behavior"),
                tr(loc, "候选栏外观与高分屏", "Candidate Panel & Appearance"),
                tr(loc, "候选词排列方向", "Candidate Orientation"),
                tr(loc, "横排", "Horizontal"),
                tr(loc, "竖排", "Vertical"),
                tr(loc, "每页候选词数量", "Candidates Per Page"),
                tr(loc, "跟随 NiriDesk 配色主题", "Follow NiriDesk Theme"),
                tr(loc, "每显示器独立 DPI", "Per-Screen DPI"),
                tr(loc, "启用小数缩放支持", "Fractional Scale"),
                tr(loc, "托盘优先使用文字图标", "Prefer Text Tray Icon"),
                tr(loc, "保存候选栏样式", "Save Panel Style"),
                tr(loc, "拼音与云输入选项", "Pinyin & Cloud Options"),
                tr(
                    loc,
                    "未安装中文拼音扩展包时自动跳过",
                    "Skipped when fcitx5-chinese-addons is not installed",
                ),
                tr(loc, "启用云拼音候选", "Cloud Pinyin"),
                tr(loc, "云拼音服务商", "Cloud Backend"),
                tr(loc, "百度云", "Baidu"),
                tr(loc, "谷歌云", "Google"),
                tr(loc, "启用模糊音容错", "Fuzzy Pinyin"),
                tr(loc, "启用整句与上下文联想", "Next-Word Prediction"),
                tr(loc, "输入拼音时联想表情符号", "Emoji Suggestions"),
                tr(loc, "保存拼音选项", "Save Pinyin Options"),
                tr(
                    loc,
                    "Wayland 与跨框架应用输入协议诊断",
                    "Wayland & Electron IME Diagnostics",
                ),
                tr(loc, "Wayland 原生输入协议状态", "Wayland Native IME Protocol"),
                tr(loc, "当前会话环境变量", "Session IM Environment"),
                tr(
                    loc,
                    "为跨框架桌面应用启用 Wayland 输入法参数",
                    "Enable Electron & Chromium Wayland IME Flags",
                ),
                tr(loc, "已就绪", "Ready"),
                tr(loc, "待完善", "Needs Env"),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation ({loc:?}): {s:?}"
                );
            }

            for diag in [
                Fcitx5Diagnostics {
                    binary_installed: false,
                    configtool_installed: false,
                    running_pid: None,
                    profile_path: PathBuf::from("/tmp/profile"),
                    profile_exists: false,
                    profile: Fcitx5ProfileSummary::default(),
                    env_xmodifiers: None,
                    env_gtk_im_module: None,
                    env_qt_im_module: None,
                },
                Fcitx5Diagnostics {
                    binary_installed: true,
                    configtool_installed: true,
                    running_pid: Some(1788),
                    profile_path: PathBuf::from("/tmp/profile"),
                    profile_exists: true,
                    profile: Fcitx5ProfileSummary::default(),
                    env_xmodifiers: None,
                    env_gtk_im_module: None,
                    env_qt_im_module: None,
                },
                Fcitx5Diagnostics {
                    binary_installed: true,
                    configtool_installed: true,
                    running_pid: None,
                    profile_path: PathBuf::from("/tmp/profile"),
                    profile_exists: false,
                    profile: Fcitx5ProfileSummary::default(),
                    env_xmodifiers: None,
                    env_gtk_im_module: None,
                    env_qt_im_module: None,
                },
            ] {
                let (_k, txt) = fcitx5_status_badge_copy(&diag, loc);
                assert_eq!(validate_single_language_copy(loc, &txt), Ok(()));
            }
        }
    }

    #[test]
    fn promote_im_to_default_places_non_keyboard_im_before_other_engines() {
        let mut ims = vec![
            "keyboard-us".to_string(),
            "pinyin".to_string(),
            "rime".to_string(),
        ];
        promote_im_to_default(&mut ims, "rime");
        assert_eq!(ims, vec!["keyboard-us", "rime", "pinyin"]);
    }
