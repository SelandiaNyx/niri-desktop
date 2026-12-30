//! Single-language localizers for Niri keybind categories/chords/actions, `/proc` process
//! labels, and systemd unit names/descriptions.

use niridesk_design::{UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::NiriKeybind;
use niridesk_sys::text_sanitize::{is_bidi_or_invisible_format, sanitize_single_line};

/// Localize a Niri keybind category slug (`apps`, `windows`, `workspaces`, `media-system`, `layout`, `shell`).
pub fn localize_keybind_category(cat: &str, locale: UiLocale) -> String {
    let lower = cat.trim().to_ascii_lowercase();
    match lower.as_str() {
        "custom" => return tr(locale, "自定义", "Custom").to_owned(),
        "recent-windows" => return tr(locale, "最近使用的窗口", "Recent windows").to_owned(),
        _ => {}
    }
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
    if let Some(t) = kb.title.as_deref().map(str::trim)
        && !t.is_empty()
        && (locale.is_zh() || !contains_cjk(t))
        && validate_single_language_copy(locale, t).is_ok()
    {
        return t.to_owned();
    }
    // Only a closed, argument-free desktop action vocabulary is translated.
    // Never fall back to the command line of a legacy index entry.
    let action = kb.action_name();
    match action {
        "spawn" | "spawn-sh" => tr(locale, "运行命令", "Run a command"),
        "desktop-launch-terminal" => tr(locale, "打开终端", "Open terminal"),
        "desktop-launch-files" => tr(locale, "打开文件管理器", "Open file manager"),
        "desktop-launch-browser" => tr(locale, "打开浏览器", "Open browser"),
        "desktop-launch-editor" => tr(locale, "打开代码编辑器", "Open code editor"),
        "desktop-launcher" => tr(locale, "呼出 Omni-Ray 启动器", "Toggle Omni-Ray Launcher"),
        "desktop-windows" => tr(locale, "切换窗口", "Switch windows"),
        "desktop-commands" => tr(locale, "打开命令面板", "Open command palette"),
        "desktop-theme-toggle" => tr(locale, "切换深浅色主题", "Switch light and dark themes"),
        "desktop-night-light-toggle" => tr(locale, "切换夜览", "Toggle night light"),
        "desktop-studio" => tr(
            locale,
            "打开 Studio 系统设置中心",
            "Open NiriDesk Studio Settings",
        ),
        "desktop-ai" => tr(locale, "呼出 AI 智能助手侧栏", "Toggle AI Assistant Drawer"),
        "desktop-quick" => tr(locale, "打开快捷控制面板", "Open quick controls"),
        "desktop-notifications" => tr(
            locale,
            "打开通知与日历抽屉",
            "Toggle Notifications & Calendar",
        ),
        "desktop-clipboard" => tr(locale, "呼出剪贴板历史面板", "Toggle Clipboard History"),
        "desktop-clipboard-clear" => tr(locale, "清空剪贴板历史", "Clear clipboard history"),
        "desktop-wallpaper" => tr(locale, "切换壁纸", "Switch wallpaper"),
        "desktop-shortcuts" => tr(locale, "查看快捷键", "Show shortcuts"),
        "desktop-color-pick" => tr(locale, "拾取颜色", "Pick a color"),
        "desktop-ocr" => tr(
            locale,
            "执行离线屏幕区域识字 OCR",
            "Capture Region Screen OCR",
        ),
        "desktop-record" => tr(
            locale,
            "开始或停止硬件加速录屏",
            "Toggle Hardware Screen Recording",
        ),
        "desktop-perf-cycle" => tr(locale, "切换性能档位", "Switch performance profile"),
        "desktop-perf-toggle-auto" => tr(
            locale,
            "切换自动性能调节",
            "Toggle automatic performance tuning",
        ),
        "desktop-reload" => tr(locale, "重新载入桌面", "Reload desktop"),
        "desktop-bar-toggle" => tr(locale, "切换状态栏", "Toggle the bar"),
        "desktop-dnd" => tr(locale, "切换勿扰模式", "Toggle Do Not Disturb"),
        "desktop-notifications-clear" => tr(locale, "清空通知", "Clear notifications"),
        "desktop-idle-toggle" => tr(locale, "切换防休眠", "Toggle idle inhibition"),
        "desktop-lock" => tr(locale, "立即锁定当前桌面会话", "Lock Desktop Session"),
        "desktop-power" => tr(locale, "打开电源菜单", "Open power menu"),
        "desktop-volume-up" => tr(locale, "提高音量", "Raise volume"),
        "desktop-volume-down" => tr(locale, "降低音量", "Lower volume"),
        "desktop-volume-mute" => tr(locale, "切换静音", "Toggle mute"),
        "desktop-volume-mic" => tr(locale, "切换麦克风静音", "Toggle microphone mute"),
        "desktop-brightness-up" => tr(locale, "提高亮度", "Raise brightness"),
        "desktop-brightness-down" => tr(locale, "降低亮度", "Lower brightness"),
        "desktop-media-play-pause" => tr(locale, "播放或暂停", "Play or pause"),
        "desktop-media-next" => tr(locale, "下一首", "Next track"),
        "desktop-media-previous" => tr(locale, "上一首", "Previous track"),
        "desktop-media-stop" => tr(locale, "停止播放", "Stop playback"),
        "desktop-island" => tr(locale, "切换动态岛", "Toggle island"),
        "center-column" => tr(locale, "居中对齐当前列", "Center the current column"),
        "center-visible-columns" => tr(locale, "居中对齐可见列", "Center visible columns"),
        "clear-dynamic-cast-target" => tr(locale, "清除共享目标", "Clear the screencast target"),
        "close-window" => tr(locale, "关闭当前聚焦窗口", "Close the focused window"),
        "consume-or-expel-window-left" => tr(
            locale,
            "移入左侧列或移出到左侧",
            "Move the window into or out of the column on the left",
        ),
        "consume-or-expel-window-right" => tr(
            locale,
            "移入右侧列或移出到右侧",
            "Move the window into or out of the column on the right",
        ),
        "consume-window-into-column" => tr(
            locale,
            "将相邻窗口并入当前列",
            "Add the neighboring window to this column",
        ),
        "expand-column-to-available-width" => tr(
            locale,
            "将当前列扩展到可用宽度",
            "Expand the column to the available width",
        ),
        "expel-window-from-column" => tr(
            locale,
            "将窗口移出当前列",
            "Move the window out of this column",
        ),
        "focus-column-first" => tr(locale, "切换到第一列", "Focus the first column"),
        "focus-column-last" => tr(locale, "切换到最后一列", "Focus the last column"),
        "focus-column-left" => tr(locale, "切换到左侧列", "Focus the column on the left"),
        "focus-column-right" => tr(locale, "切换到右侧列", "Focus the column on the right"),
        "focus-window-up" => tr(locale, "切换到上方窗口", "Focus the window above"),
        "focus-window-down" => tr(locale, "切换到下方窗口", "Focus the window below"),
        "focus-workspace" => tr(locale, "切换至目标工作区", "Switch to a workspace"),
        "focus-workspace-down" => tr(locale, "切换到下方工作区", "Switch to the workspace below"),
        "focus-workspace-previous" => tr(
            locale,
            "切换到上次使用的工作区",
            "Switch to the previous workspace",
        ),
        "focus-workspace-up" => tr(locale, "切换到上方工作区", "Switch to the workspace above"),
        "fullscreen-window" => tr(locale, "切换窗口全屏状态", "Toggle full screen"),
        "maximize-column" => tr(locale, "最大化当前平铺列", "Maximize the current column"),
        "maximize-window-to-edges" => tr(
            locale,
            "将窗口扩展到屏幕边缘",
            "Maximize the window to the screen edges",
        ),
        "move-column-left" => tr(locale, "将当前列左移", "Move the current column left"),
        "move-column-right" => tr(locale, "将当前列右移", "Move the current column right"),
        "move-column-to-first" => tr(
            locale,
            "将当前列移到最左侧",
            "Move the column to the first position",
        ),
        "move-column-to-last" => tr(
            locale,
            "将当前列移到最右侧",
            "Move the column to the last position",
        ),
        "move-column-to-workspace-down" => tr(
            locale,
            "将当前列移到下方工作区",
            "Move the column to the workspace below",
        ),
        "move-column-to-workspace-up" => tr(
            locale,
            "将当前列移到上方工作区",
            "Move the column to the workspace above",
        ),
        "move-window-down" => tr(locale, "将窗口下移", "Move the window down"),
        "move-window-up" => tr(locale, "将窗口上移", "Move the window up"),
        "move-window-to-workspace" => tr(
            locale,
            "将窗口移到目标工作区",
            "Move the window to a workspace",
        ),
        "move-window-to-workspace-down" => tr(
            locale,
            "将窗口移到下方工作区",
            "Move the window to the workspace below",
        ),
        "move-window-to-workspace-up" => tr(
            locale,
            "将窗口移到上方工作区",
            "Move the window to the workspace above",
        ),
        "next-window" => tr(locale, "切换到下一个窗口", "Switch to the next window"),
        "previous-window" => tr(locale, "切换到上一个窗口", "Switch to the previous window"),
        "power-on-monitors" => tr(locale, "唤醒显示器", "Wake the displays"),
        "quit" => tr(locale, "退出桌面会话", "End the desktop session"),
        "reset-window-height" => tr(locale, "还原窗口高度", "Reset window height"),
        "screenshot" => tr(locale, "启动交互式区域截图", "Capture a region"),
        "screenshot-screen" => tr(locale, "截取当前显示器全屏画面", "Capture this display"),
        "screenshot-window" => tr(locale, "截取当前聚焦窗口", "Capture the focused window"),
        "set-column-width" => tr(locale, "调整当前列宽", "Adjust column width"),
        "set-dynamic-cast-monitor" => tr(locale, "将显示器设为共享目标", "Share a display"),
        "set-dynamic-cast-window" => tr(locale, "将窗口设为共享目标", "Share a window"),
        "set-window-height" => tr(locale, "调整当前窗口高度", "Adjust window height"),
        "show-hotkey-overlay" => tr(locale, "查看快捷键", "Show shortcuts"),
        "switch-focus-between-floating-and-tiling" => tr(
            locale,
            "在悬浮与平铺窗口间切换焦点",
            "Switch focus between floating and tiled windows",
        ),
        "switch-preset-column-width" => {
            tr(locale, "循环切换预设列宽比例", "Cycle preset column widths")
        }
        "switch-preset-column-width-back" => tr(
            locale,
            "切换到上一个预设列宽",
            "Use the previous preset column width",
        ),
        "switch-preset-window-height" => tr(
            locale,
            "循环切换预设窗口高度",
            "Cycle preset window heights",
        ),
        "toggle-column-tabbed-display" => {
            tr(locale, "切换列的标签页显示", "Toggle tabs for the column")
        }
        "toggle-keyboard-shortcuts-inhibit" => {
            tr(locale, "切换快捷键拦截", "Toggle shortcut inhibition")
        }
        "toggle-overview" => tr(
            locale,
            "展开或收起全局工作区概览",
            "Toggle the workspace overview",
        ),
        "toggle-window-floating" => tr(locale, "切换窗口悬浮与平铺模式", "Toggle window floating"),
        "focus-monitor-left" => tr(locale, "切换到左侧显示器", "Focus the display to the left"),
        "move-window-to-monitor-left" => tr(
            locale,
            "将窗口移到左侧显示器",
            "Move the window to the display to the left",
        ),
        "focus-monitor-right" => tr(locale, "切换到右侧显示器", "Focus the display to the right"),
        "move-window-to-monitor-right" => tr(
            locale,
            "将窗口移到右侧显示器",
            "Move the window to the display to the right",
        ),
        "focus-monitor-up" => tr(locale, "切换到上方显示器", "Focus the display above"),
        "move-window-to-monitor-up" => tr(
            locale,
            "将窗口移到上方显示器",
            "Move the window to the display above",
        ),
        "focus-monitor-down" => tr(locale, "切换到下方显示器", "Focus the display below"),
        "move-window-to-monitor-down" => tr(
            locale,
            "将窗口移到下方显示器",
            "Move the window to the display below",
        ),
        _ => tr(
            locale,
            "执行 Niri 合成器快捷动作",
            "Trigger Compositor Shortcut Action",
        ),
    }
    .to_owned()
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
