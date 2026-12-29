//! Localized scope and outcome labels. Only compile-time registry names and
//! validated scalar differences enter technical details. A raw diagnostic
//! may contain credentials or a private path and is never shown, even after
//! removing control characters.
use crate::i18n_helpers::format_bytes_compact;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    PortableBundleAction as Action, PortableBundleItem as Item, PortableBundleStatus as Status,
    PortableFileCategory, PortableScope as Scope,
};

pub(super) const BUNDLE_PATH_MAX_CHARS: usize = 160;
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_bundle_display_text;

pub(in crate::domains::configs_audit) fn format_bundle_category_badge(
    cat: Option<PortableFileCategory>,
    loc: UiLocale,
) -> &'static str {
    match cat {
        Some(PortableFileCategory::NiriConfig) => tr(loc, "Niri 配置", "Niri KDL"),
        Some(PortableFileCategory::DesktopConfig) => tr(loc, "桌面偏好", "Desktop Config"),
        Some(PortableFileCategory::NiriDeskState) => tr(loc, "系统状态", "Studio State"),
        None => tr(loc, "清单文件", "Manifest"),
    }
}

pub(in crate::domains::configs_audit) fn format_bundle_preview_summary(
    count: usize,
    total_bytes: u64,
    has_kdl: bool,
    loc: UiLocale,
) -> String {
    let size_str = format_bytes_compact(total_bytes);
    let suffix = if has_kdl {
        tr(
            loc,
            " · 导入前校验完整 KDL 配置",
            " · KDL changes require validation",
        )
    } else {
        ""
    };
    if loc.is_zh() {
        format!("可用 {count} 项 · 配置内容 {size_str}{suffix}")
    } else {
        format!("Ready {count} · Profile data {size_str}{suffix}")
    }
}

pub(super) fn scope_name(scope: Scope, l: UiLocale) -> &'static str {
    match scope {
        Scope::Appearance => tr(l, "界面外观", "Appearance"),
        Scope::NightLight => tr(l, "夜灯与色温", "Night light"),
        Scope::Performance => tr(l, "性能偏好", "Performance mode"),
        Scope::Idle => tr(l, "锁屏、熄屏与休眠时间", "Idle timers"),
        Scope::Language => tr(l, "界面语言", "Interface language"),
        Scope::DayNight => tr(l, "昼夜外观计划", "Day and night schedule"),
        Scope::Desktop => tr(l, "桌面行为", "Desktop behavior"),
        Scope::Input => tr(l, "输入与指针", "Input and pointer"),
        Scope::Layout => tr(l, "窗口布局", "Window layout"),
        Scope::Animation => tr(l, "过渡动画", "Animations"),
        Scope::DisplayColors => tr(l, "桌面配色", "Desktop colors"),
        Scope::ThemeTerminal => tr(l, "主题终端配色", "Theme terminal colors"),
        Scope::Terminal => tr(l, "终端自定义配色", "Local terminal colors"),
    }
}

pub(super) fn label(item: &Item, l: UiLocale) -> String {
    if let Some(scope) = item.scope {
        return scope_name(scope, l).to_owned();
    }
    let name = item
        .legacy
        .and_then(|s| s.rsplit('/').next())
        .unwrap_or_default();
    format!(
        "{} · {}",
        tr(l, "旧版项目", "Legacy entry"),
        sanitize_bundle_display_text(name, BUNDLE_PATH_MAX_CHARS)
    )
}

pub(super) fn reason(item: &Item, l: UiLocale) -> &'static str {
    match item.status {
        Status::Ready if item.removing => tr(
            l,
            "撤销将移除上次导入新建的文件。",
            "Undo removes the file created by the import.",
        ),
        Status::Ready if item.creating => tr(
            l,
            "将在本机新建偏好文件。",
            "Creates a new preferences file.",
        ),
        Status::Ready => tr(
            l,
            "可查看具体设置。",
            "Review the settings before continuing.",
        ),
        Status::Same => tr(
            l,
            "设置相同，无需写入。",
            "Already matches. No write needed.",
        ),
        Status::Missing => tr(l, "本机没有对应文件。", "No matching local file."),
        Status::Protected => tr(
            l,
            "权限、链接、文件属性或撤销凭据无法核实。",
            "Permissions, links, metadata or undo record could not be verified.",
        ),
        Status::InvalidProfile => tr(
            l,
            "文件格式或字段值不受支持。",
            "Unsupported format or setting value.",
        ),
        Status::Location => tr(
            l,
            "按纬度调色的计划仅保留在本机。",
            "Schedules based on latitude stay on the local device.",
        ),
        Status::NoFields => tr(
            l,
            "没有可迁移的公开设置。",
            "No portable settings were found.",
        ),
        Status::NoUndo => tr(
            l,
            "本机没有与当前版本匹配的导入记录。",
            "No import record matches this file version.",
        ),
        Status::Shape => tr(
            l,
            "本机的自定义字段或结构与迁移包不匹配，已保留原文。",
            "Local custom values or structure differ. The original is preserved.",
        ),
        Status::Tree => tr(
            l,
            "无法核实本机引用关系，或完整配置未通过检查。",
            "Local includes or full configuration validation could not be verified.",
        ),
        Status::LegacyOnly => match item.legacy.unwrap_or_default() {
            name if name.contains("environment") => tr(
                l,
                "环境变量可能包含凭据，已排除。",
                "Environment variables can contain credentials.",
            ),
            name if name.contains("bind")
                || name.contains("startup")
                || name.contains("config.kdl") =>
            {
                tr(
                    l,
                    "可能启动程序或引用其他文件，仅显示名称。",
                    "Can start programs or include other files. Listed only.",
                )
            }
            name if name.starts_with("state/") => tr(
                l,
                "程序清单和本机选择不会迁移。",
                "Application lists and machine choices stay local.",
            ),
            _ => tr(
                l,
                "可能包含命令、硬件标识或私有路径，仅显示名称。",
                "May contain commands, hardware IDs or private paths. Listed only.",
            ),
        },
    }
}

pub(super) fn excluded(l: UiLocale) -> &'static str {
    tr(
        l,
        "不包含启动命令、快捷键、环境变量、设备标识、应用清单、字体路径和位置。自动性能切换及禁用锁屏的设置也留在本机。",
        "Commands, shortcuts, environment variables, device IDs, app lists, font paths and location stay local. Automatic performance switching and disabled screen locking are also excluded.",
    )
}

pub(super) fn blocked(action: Action, save: bool, l: UiLocale) -> &'static str {
    match (action, save) {
        (Action::Export, false) => tr(
            l,
            "请选择有写入权限的本地目录和未使用的文件名。",
            "Choose a writable local folder and an unused filename.",
        ),
        (Action::Import, false) => tr(
            l,
            "无法核实迁移包。请选择本机拥有、格式完整且不含链接的文件。",
            "Could not verify the bundle. Choose a complete local file you own with no links.",
        ),
        (Action::Undo, false) => tr(
            l,
            "无法核对本机导入记录。",
            "Could not verify local import records.",
        ),
        (Action::Export, true) => tr(
            l,
            "无法确认导出结果。请核对目录和源文件，重新预览。",
            "Could not verify the export. Check the folder and source files, then review again.",
        ),
        (_, true) => tr(
            l,
            "内容或权限有变化，或保存结果无法核实。请重新预览并核对当前设置。",
            "A file or permission changed, or the result could not be verified. Review the current settings again.",
        ),
    }
}
