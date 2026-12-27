//! Single-language localizers for Niri keybind categories/chords/actions, `/proc` process
//! labels, and systemd unit names/descriptions.

use niridesk_design::{UiLocale as DesignLocale, contains_cjk, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::NiriKeybind;
use niridesk_sys::text_sanitize::{is_bidi_or_invisible_format, sanitize_single_line};

/// Match standalone ASCII word `"ai"` (on pre-lowercased input) without matching substrings
/// such as `"air"`, `"main"`, or `"wait"`.
fn has_ai_word(lower: &str) -> bool {
    lower
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .any(|tok| tok == "ai")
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
    let clean = sanitize_single_line(chord, usize::MAX);
    match locale {
        UiLocale::EnUs => {
            if contains_cjk(&clean) {
                "Mod+Key".to_string()
            } else {
                clean
            }
        }
        UiLocale::ZhCn => {
            // Localize known standalone keys BEFORE `validate_single_language_copy` so
            // allowlisted single-word English tokens (`Print`, `Escape`, `Return`, `Space`, `Tab`)
            // emit their Chinese labels instead of returning verbatim.
            match clean.as_str() {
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
                _ if validate_single_language_copy(DesignLocale::ZhCn, &clean).is_ok() => clean,
                _ if clean.starts_with("XF86") => "多媒体功能键".to_string(),
                _ if clean.contains('+') => "组合快捷键".to_string(),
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
    } else if lower.contains("focus-column-left") || lower.contains("focus-window-or-workspace-up")
    {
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
    } else if has_ai_word(&lower) {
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
            return "Open NiriDesk Studio Settings".to_string();
        }
        if lower.contains("notifications") {
            return "Toggle Notifications & Calendar".to_string();
        }
        if has_ai_word(&lower) {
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
    // Return empty for empty or invisible-only unit names in both locales so callers'
    // localized fallbacks (`"Service unit"` / `"服务单元"`, `"Timer"` / `"定时任务"`) stay reachable.
    if readable
        .chars()
        .all(|ch| ch.is_whitespace() || ch.is_control() || is_bidi_or_invisible_format(ch))
    {
        return String::new();
    }
    match locale {
        UiLocale::EnUs => {
            if !contains_cjk(&readable) {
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
    let desc_clean = sanitize_single_line(raw_desc, usize::MAX);
    match locale {
        UiLocale::EnUs => {
            if !desc_clean.is_empty() && !contains_cjk(&desc_clean) {
                desc_clean
            } else {
                let unit_clean = sanitize_single_line(unit, usize::MAX);
                if !unit_clean.is_empty() && !contains_cjk(&unit_clean) {
                    unit_clean
                } else {
                    "systemd.service".to_string()
                }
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
            } else if !desc_clean.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, &desc_clean).is_ok()
            {
                desc_clean
            } else {
                "systemd 系统与会话单元".to_string()
            }
        }
    }
}
