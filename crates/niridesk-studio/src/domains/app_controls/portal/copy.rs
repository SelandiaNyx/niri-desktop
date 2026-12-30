//! User-facing permission scope and failure states. Never relay D-Bus
//! details, installation paths, unsupported tokens or other app records.

use super::*;

pub(super) fn title(loc: UiLocale) -> &'static str {
    tr(loc, "应用门户权限", "App portal permissions")
}

pub(super) fn scope(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "这里仅显示门户记住的选择。沙盒的固定权限和当前采集活动需分别查看。更改不会停止正在进行的采集。",
        "These are choices saved by the portal. Sandbox permissions and current activity are separate. A change will not stop ongoing capture.",
    )
}

pub(super) fn idle(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "仅读取所选应用，不会启动门户服务。只有已明确允许或拒绝的记录可更改。",
        "Only this app is checked. The service must already be running. Only saved allow or deny choices can be changed.",
    )
}

pub(super) fn device(loc: UiLocale, device: Device) -> &'static str {
    match device {
        Device::Camera => tr(loc, "摄像头", "Camera"),
        Device::Microphone => tr(loc, "麦克风", "Microphone"),
    }
}

pub(super) fn preference(loc: UiLocale, pref: Preference) -> &'static str {
    match pref {
        Preference::Allow => tr(loc, "已允许", "Allowed"),
        Preference::Deny => tr(loc, "已拒绝", "Denied"),
        Preference::Ask => tr(loc, "每次询问，只读", "Ask each time · read only"),
        Preference::Missing => tr(loc, "没有已保存的选择", "No saved choice"),
        Preference::Other => tr(
            loc,
            "无法识别的选择，只读",
            "Unrecognized choice · read only",
        ),
    }
}

pub(super) fn action(loc: UiLocale, allow: bool) -> &'static str {
    if allow {
        tr(loc, "允许", "Allow")
    } else {
        tr(loc, "拒绝", "Deny")
    }
}

pub(super) fn effect(loc: UiLocale, allow: bool) -> &'static str {
    if allow {
        tr(
            loc,
            "采用此偏好的门户以后可能不再询问，直接允许该应用使用此设备。选择按应用标识保存，后续同标识安装也可能沿用。",
            "A portal that honors this choice may let the app use this device without asking again. Future installs with the same app ID may inherit it.",
        )
    } else {
        tr(
            loc,
            "采用此偏好的门户会拒绝以后的请求。已有直接访问权限的应用仍可能使用设备。后续同标识安装也可能沿用此选择。",
            "Portals that honor this choice will deny future requests. Apps with direct access may still use the device. Other installs with this ID may inherit the choice.",
        )
    }
}

pub(super) fn risk(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "保存前会再次核对。若其他工具同时更改或删除此记录，仍可能被覆盖或重新建立。",
        "Studio checks again before saving. A simultaneous edit in another tool can still be overwritten, or a deleted choice recreated.",
    )
}

pub(super) fn consent(loc: UiLocale, allow: bool) -> &'static str {
    if allow {
        tr(
            loc,
            "我同意该应用以后可能无需询问即可访问。",
            "I accept that this app may get access without another prompt.",
        )
    } else {
        tr(
            loc,
            "我了解此操作不会中断正在进行的采集。",
            "I understand this will not stop ongoing capture.",
        )
    }
}

pub(super) fn issue(loc: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::Unsupported => tr(
            loc,
            "仅支持能核实来源的沙盒应用及已有的明确选择。",
            "Only verified Flatpak apps with existing explicit choices are supported.",
        ),
        Issue::Inventory => tr(
            loc,
            "无法核实安装来源或分支，未读取权限。请刷新应用列表。",
            "The installation source or branch could not be verified. Refresh the app list.",
        ),
        Issue::SharedId => tr(
            loc,
            "多个安装或分支共用此应用标识，无法只修改其中一个。",
            "Several installs or branches share this app ID. They cannot be changed separately.",
        ),
        Issue::Launcher => tr(
            loc,
            "应用入口已更改或被覆盖。请刷新应用列表后重新选择。",
            "The launcher changed or is shadowed. Refresh the app list and select the app again.",
        ),
        Issue::Session => tr(
            loc,
            "无法核实当前账户的门户服务。未向其他服务查询。",
            "The portal service for this account could not be verified. No other service was queried.",
        ),
        Issue::Stopped => tr(
            loc,
            "权限服务尚未运行。可在应用使用门户后重新读取。",
            "The permission service is not running. Check again after the app uses a portal.",
        ),
        Issue::Protocol => tr(
            loc,
            "此服务不支持可靠的单应用读取。",
            "This service cannot safely read a single app.",
        ),
        Issue::Denied => tr(
            loc,
            "服务拒绝了请求。请重新读取后核对状态。",
            "The service denied the request. Check again to verify the current choice.",
        ),
        Issue::Busy => tr(
            loc,
            "另一项门户更改尚未完成。请稍后重新读取。",
            "Another portal change is in progress. Check again shortly.",
        ),
        Issue::Expired => tr(
            loc,
            "本次审阅已过期。请重新读取。",
            "This review expired. Check again.",
        ),
        Issue::Changed => tr(
            loc,
            "应用、权限或服务已变化。请重新读取后审阅。",
            "The app, permission or service changed. Check again before reviewing.",
        ),
        Issue::Unavailable => tr(
            loc,
            "暂时无法核实权限。请稍后重新读取。",
            "The choice could not be verified. Check again later.",
        ),
        Issue::Unverified => tr(
            loc,
            "更改可能已经生效，但无法确认。未自动重试或回退，请重新读取。",
            "The change may have taken effect. Studio did not retry or roll it back. Check again.",
        ),
    }
}
