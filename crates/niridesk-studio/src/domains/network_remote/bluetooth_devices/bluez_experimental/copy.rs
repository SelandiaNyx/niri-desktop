//! Describe file intent separately from the live daemon. The experimental
//! D-Bus interfaces are global, unstable and independent of battery support.

use super::{Problem, Setting, State};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) fn state(loc: UiLocale, state: State) -> &'static str {
    match state {
        State::Stopped => tr(
            loc,
            "蓝牙服务未运行。这里只预设下次启动时读取的值，不会启动服务。",
            "Bluetooth is stopped. This sets a preference for its next start without starting it.",
        ),
        State::Running => tr(
            loc,
            "服务正在运行。当前使用的值可能与文件不同。更改可能要等下次服务启动才生效。",
            "Bluetooth is running. Its live state may differ from the file. Changes may take effect only at the next service start.",
        ),
        State::Unverified => tr(
            loc,
            "无法核实标准服务和启动参数。自定义配置、待重载的服务或权限不足时仅供查看。",
            "The standard service and launch options could not be verified. Custom settings, pending reloads or missing permissions make this view read-only.",
        ),
    }
}

pub(super) fn value(loc: UiLocale, setting: Setting) -> &'static str {
    match setting {
        Setting::Template => tr(loc, "保留默认值（已注释）", "Default (commented out)"),
        Setting::Enabled => tr(loc, "开启", "Enabled"),
        Setting::Disabled => tr(loc, "关闭", "Disabled"),
    }
}

pub(super) fn action(loc: UiLocale, undo: bool, next: Setting) -> &'static str {
    if undo {
        tr(loc, "撤销上次更改", "Undo last change")
    } else if next == Setting::Enabled {
        tr(loc, "开启实验接口", "Enable experimental interfaces")
    } else {
        tr(loc, "关闭实验接口", "Disable experimental interfaces")
    }
}

pub(super) fn risk(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "实验接口面向所有用户，可能影响蓝牙应用的兼容性和稳定性。只修改此字段，不会重启蓝牙服务。",
        "Experimental interfaces affect all users and may disrupt Bluetooth apps. Only this field changes. Bluetooth will not restart.",
    )
}

pub(super) fn confirm(loc: UiLocale, from: Setting, to: Setting, status: State) -> String {
    format!(
        "{}  {} → {}\n\n{}\n\n{}",
        tr(loc, "全局配置", "Global setting"),
        value(loc, from),
        value(loc, to),
        risk(loc),
        state(loc, status)
    )
}

pub(super) fn failure(loc: UiLocale, problem: Problem) -> &'static str {
    use Problem::*;
    match problem {
        MissingFile => tr(
            loc,
            "未找到蓝牙主配置。可能尚未安装蓝牙服务，不会自动创建文件。",
            "No Bluetooth configuration was found. The service may be absent. No file will be created.",
        ),
        NoField => tr(
            loc,
            "文件中没有可识别的实验接口设置，不会插入新字段。",
            "No recognized experimental setting was found. No field will be added.",
        ),
        Ambiguous => tr(
            loc,
            "配置存在重复项或不支持的格式。已保护原文件。",
            "Duplicate settings or an unsupported format prevent a safe edit.",
        ),
        Private => tr(
            loc,
            "配置可能含有私密信息，已隐藏预览并禁止写入。",
            "The configuration may contain private data. Preview and editing are blocked.",
        ),
        Unsafe => tr(
            loc,
            "无法确认文件权限、服务来源或安全写入条件。请重新检查。",
            "File permissions, service identity or write safety could not be verified. Check again.",
        ),
        Changed => tr(
            loc,
            "配置或服务已变化。请重新查看后再决定。",
            "The file or service changed. Review it again before continuing.",
        ),
        Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        HelperUnavailable => tr(
            loc,
            "配置助手或授权组件不可用。",
            "The configuration helper or authorization service is unavailable.",
        ),
        Unconfirmed => tr(
            loc,
            "未能确认最终状态。请重新查看配置，再决定是否重试。",
            "The final state is uncertain. Check the file again before retrying.",
        ),
        Failed => tr(
            loc,
            "无法完成操作。请重新检查。",
            "Could not complete the operation. Check again.",
        ),
    }
}
