//! Recognize whole navigation requests in either language. A card match
//! can only reveal a page. No scans, file reads, system actions or theme
//! changes are scheduled while matching. Unrecognized queries keep normal
//! per-token ranking, including mixed-language shortcut searches.

use super::catalog_system_domains::LOGIN_KEYWORDS;
use super::{JumpAction, JumpItem};
use niridesk_ipc::StudioTab;

/// Two catalog rows share one public anchor. Always resolve the selected
/// row first, even when the user deliberately chooses the second result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstalledSection {
    Apps,
    Login,
    Packages,
}

fn installed_row(item: &JumpItem) -> Option<InstalledSection> {
    match item.action {
        JumpAction::NavigateCard {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-browser",
        } if item.keywords == LOGIN_KEYWORDS => Some(InstalledSection::Login),
        JumpAction::NavigateCard {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-browser",
        } => Some(InstalledSection::Apps),
        _ => None,
    }
}

pub(crate) fn installed_section(item: &JumpItem, query: &str) -> Option<InstalledSection> {
    let row = installed_row(item)?;
    if row == InstalledSection::Apps && preferred(&query.to_lowercase()) == Some(Request::Packages)
    {
        Some(InstalledSection::Packages)
    } else {
        Some(row)
    }
}

/// A page badge describes its whole domain. For example, “Services”
/// appears on disk rows too. A concrete request takes precedence over
/// that badge, incidental subtitle hits and fuzzy letter matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Request {
    Apps,
    Login,
    Packages,
    Card(&'static str),
}

impl Request {
    pub(super) fn matches(self, item: &JumpItem) -> bool {
        match self {
            Self::Apps | Self::Packages => installed_row(item) == Some(InstalledSection::Apps),
            Self::Login => installed_row(item) == Some(InstalledSection::Login),
            Self::Card(id) => {
                matches!(item.action, JumpAction::NavigateCard { card_id, .. } if id == card_id)
            }
        }
    }
}

fn unit_name(query: &str) -> bool {
    let Some(stem) = query.strip_suffix(".service") else {
        return false;
    };
    !stem.is_empty()
        && query.len() <= 128
        && stem
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_:@.".contains(&c))
}

fn process_number(query: &str) -> bool {
    // A number is only a hint toward the task manager, never an identity
    // for an action. The user still chooses a live process in the card.
    let number = query
        .strip_prefix("pid ")
        .or_else(|| query.strip_prefix("pid:"))
        .or_else(|| query.strip_prefix("进程 "))
        .unwrap_or(query)
        .trim();
    !number.starts_with('0')
        && number.bytes().all(|b| b.is_ascii_digit())
        && number.parse::<i32>().is_ok_and(|n| n > 0)
}

/// These are full phrases. Never drop extra words (for example “default
/// apps”, “app permissions” and “startup time” have separate destinations).
pub(super) fn preferred(lower: &str) -> Option<Request> {
    if lower.len() > 512 {
        return None;
    }
    let compact = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let q = compact.as_str();
    Some(match q {
        "应用"
        | "应用程序"
        | "管理应用"
        | "应用管理"
        | "已安装"
        | "已装应用"
        | "已安装应用"
        | "已安装的应用"
        | "查看已安装应用"
        | "安装的软件"
        | "已安装软件"
        | "已安装的软件"
        | "软件"
        | "软件管理"
        | "管理软件"
        | "启动应用"
        | "运行应用"
        | "卸载软件"
        | "卸载应用"
        | "程序"
        | "app"
        | "apps"
        | "application"
        | "applications"
        | "programs"
        | "software"
        | "installed"
        | "installed applications"
        | "installed apps"
        | "installed software"
        | "manage apps"
        | "manage applications"
        | "manage software"
        | "app settings"
        | "app control"
        | "app manager"
        | "uninstall"
        | "uninstall app"
        | "uninstall apps"
        | "remove app"
        | "remove software"
        | "uninstall software"
        | "launch app" => Request::Apps,
        "默认应用" | "默认程序" | "default apps" | "default applications" => {
            Request::Card("default-apps")
        }
        "软件包" | "全部软件包" | "已安装软件包" | "卸载软件包" | "package" | "packages"
        | "all packages" | "installed packages" | "remove package" | "uninstall package" => {
            Request::Packages
        }
        "开机启动"
        | "开机自启"
        | "开机启动项"
        | "启动项"
        | "自启"
        | "自启动"
        | "自动启动"
        | "登录自启"
        | "登录启动"
        | "登录项"
        | "应用自启"
        | "开机启动应用"
        | "startup"
        | "autostart"
        | "startup apps"
        | "startup applications"
        | "startup items"
        | "login items"
        | "login apps"
        | "start on login" => Request::Login,
        "服务"
        | "服务列表"
        | "服务管理"
        | "管理服务"
        | "后台服务"
        | "用户服务"
        | "系统服务"
        | "系统服务管理"
        | "启动服务"
        | "停止服务"
        | "关闭服务"
        | "重启服务"
        | "重新启动服务"
        | "禁用服务"
        | "启用服务"
        | "服务自启"
        | "service"
        | "services"
        | "systemd"
        | "systemctl"
        | "service manager"
        | "manage services"
        | "system services"
        | "user services"
        | "background services"
        | "start service"
        | "stop service"
        | "restart service"
        | "disable service"
        | "enable service" => Request::Card("services-systemd"),
        "服务日志" | "系统日志" | "service logs" | "system logs" => {
            Request::Card("services-journal")
        }
        "进程"
        | "进程列表"
        | "进程管理"
        | "进程管理器"
        | "任务管理器"
        | "查看进程"
        | "应用进程"
        | "后台进程"
        | "运行中的应用"
        | "正在运行"
        | "结束进程"
        | "结束任务"
        | "关闭程序"
        | "暂停进程"
        | "终止进程"
        | "进程号"
        | "进程优先级"
        | "强制退出"
        | "pid"
        | "process"
        | "processes"
        | "process list"
        | "process manager"
        | "running processes"
        | "running apps"
        | "background processes"
        | "task"
        | "tasks"
        | "task manager"
        | "kill"
        | "end task"
        | "kill process"
        | "terminate process"
        | "stop process"
        | "end process"
        | "force quit" => Request::Card("perf-processes"),
        "配置"
        | "配置文件"
        | "配置编辑器"
        | "编辑配置"
        | "编辑配置文件"
        | "原始配置"
        | "系统配置"
        | "系统设置"
        | "查看配置"
        | "配置管理"
        | "niri 配置"
        | "niri配置"
        | "config"
        | "configs"
        | "configuration"
        | "configuration files"
        | "configuration file"
        | "config file"
        | "config files"
        | "config editor"
        | "settings editor"
        | "system settings"
        | "settings"
        | "edit config"
        | "edit configuration"
        | "niri config"
        | "config.kdl"
        | "niri/config.kdl"
        | "alacritty.toml"
        | "alacritty/alacritty.toml" => Request::Card("configs-editor"),
        "快捷键" | "键盘快捷键" | "keyboard shortcuts" | "shortcuts" | "key bindings"
        | "keybindings" | "keybinds" => Request::Card("keybinds-table"),
        "主题" | "主题预设" | "主题设置" | "theme" | "themes" | "theme settings"
        | "theme presets" | "theme preset" => Request::Card("appearance-presets"),
        "wifi" | "wi-fi" | "wi fi" | "无线网络" => Request::Card("net-wifi"),
        "音频" | "声音" | "audio" | "sound" => Request::Card("audio-master"),
        _ if unit_name(q) => Request::Card("services-systemd"),
        _ if process_number(q) => Request::Card("perf-processes"),
        _ => return None,
    })
}

/// Only offer immediate theme actions for a preset name, identifier, or
/// explicit theme request. The verb “Apply” alone matched “app” before.
pub(super) fn preset_requested(item: &JumpItem, query: &str) -> bool {
    let JumpAction::ApplyThemePreset { preset_id } = item.action else {
        return true;
    };
    let name = item
        .title_en
        .split_once(": ")
        .map_or(item.title_en.as_str(), |(_, s)| s);
    let zh = item
        .title_zh
        .split_once('：')
        .map_or(item.title_zh.as_str(), |(_, s)| s);
    query == item.title_en.to_lowercase()
        || query == item.title_zh.to_lowercase()
        || query
            .split_whitespace()
            .any(|s| matches!(s, "theme" | "preset"))
        || query.contains("主题")
        || query.contains("预设")
        || (query.len() >= 3 && (preset_id.contains(query) || name.to_lowercase().contains(query)))
        || (query.chars().count() >= 2 && zh.to_lowercase().contains(query))
}
