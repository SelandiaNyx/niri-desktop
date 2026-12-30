//! Fixed, localized review and recovery messages. Daemon errors, agent
//! prompts and paths can contain sensitive values and are never printed.

use super::{Action, Issue, UiLocale, tr};

pub(super) fn title(loc: UiLocale, action: Action) -> &'static str {
    match action {
        Action::Power(true) => tr(loc, "开启适配器", "Turn on adapter"),
        Action::Power(false) => tr(loc, "关闭适配器", "Turn off adapter"),
        Action::Scan => tr(loc, "搜索设备", "Find devices"),
        Action::Connect => tr(loc, "连接", "Connect"),
        Action::Disconnect => tr(loc, "断开", "Disconnect"),
        Action::Pair => tr(loc, "配对", "Pair"),
        Action::Trust(true) => tr(loc, "信任", "Trust"),
        Action::Trust(false) => tr(loc, "取消信任", "Revoke trust"),
        Action::Forget => tr(loc, "解除配对", "Forget device"),
    }
}

pub(super) fn effect(loc: UiLocale, action: Action) -> &'static str {
    match action {
        Action::Power(true) => tr(
            loc,
            "开启此适配器后，已配对的设备可能自动连接。已有连接时无法撤销开启操作。",
            "Paired devices may reconnect automatically. Turning the adapter back off is blocked while devices are connected.",
        ),
        Action::Power(false) => tr(
            loc,
            "关闭此适配器后，外设将无法通过它连接。其他适配器不受影响。",
            "Devices cannot use this adapter while it is off. Other adapters stay available.",
        ),
        Action::Scan => tr(
            loc,
            "仅在此适配器上搜索附近设备，约 15 秒后自动停止。可随时停止，离开本页也会停止。不会自动配对。",
            "Discover nearby devices on this adapter for about 15 seconds. Stop early or leave the page. Devices will not pair automatically.",
        ),
        Action::Connect => tr(
            loc,
            "连接已配对的设备。音频输出可能切换，输入设备或类型不明的连接将受到保护，不能在此断开。",
            "Connect this paired device. Audio output may change. Input devices and unidentified connections cannot be disconnected here.",
        ),
        Action::Disconnect => tr(
            loc,
            "断开此设备的所有蓝牙连接，音频可能中断。配对和信任设置保留。",
            "Disconnect all Bluetooth profiles for this device. Audio may stop. Pairing and trust settings stay unchanged.",
        ),
        Action::Pair => tr(
            loc,
            "仅与认识的设备配对。请核对系统提示，配对可能保存密钥并建立连接。本次不会主动授予信任，解除配对需另行确认。",
            "Pair only with a device you recognize. Check the system prompt. Pairing can save keys and connect. Studio will not grant trust. Forgetting needs a separate review.",
        ),
        Action::Trust(true) => tr(
            loc,
            "这台设备今后可能无需再次确认即可使用蓝牙服务。取消信任无法撤回已经发生的访问。",
            "This device may use Bluetooth services without further confirmation. Revoking trust cannot undo past access.",
        ),
        Action::Trust(false) => tr(
            loc,
            "保留配对，但下次使用蓝牙服务时可能需要重新授权。",
            "Keep this pairing. Future use of Bluetooth services may require authorization.",
        ),
        Action::Forget => tr(
            loc,
            "将从此适配器删除设备及配对密钥，无法撤销。再次使用需要重新配对，设备端可能也要清除旧配对。",
            "Remove this device and its pairing keys from this adapter. This cannot be undone. You must pair again and may need to clear the pairing on the device too.",
        ),
    }
}

pub(super) fn consent(loc: UiLocale, action: Action) -> Option<&'static str> {
    Some(match action {
        Action::Trust(true) => tr(
            loc,
            "我信任这台设备并允许后续访问",
            "I trust this device and allow future access",
        ),
        Action::Trust(false) => tr(
            loc,
            "我了解此设备可能需要重新授权",
            "I understand authorization may be needed again",
        ),
        Action::Forget => tr(
            loc,
            "我确认删除配对密钥，且无法撤销",
            "I understand that deleting pairing keys is permanent",
        ),
        Action::Disconnect => tr(
            loc,
            "我确认可以中断此连接",
            "It is safe to interrupt this connection",
        ),
        Action::Pair => tr(loc, "我认识这台设备", "I recognize this device"),
        _ => return None,
    })
}

pub(super) fn verified(loc: UiLocale, action: Action, reversible: bool) -> &'static str {
    match action {
        Action::Scan => tr(
            loc,
            "搜索已结束。请在一分钟内选择新发现的设备配对。",
            "Discovery finished. Select a newly found device within a minute to pair.",
        ),
        Action::Pair => tr(
            loc,
            "设备已配对。如需移除，请另行确认解除配对。",
            "Device paired. Forgetting the device requires a separate confirmation.",
        ),
        Action::Forget => tr(
            loc,
            "已解除配对。再次使用需要重新配对。",
            "Pairing removed. Pair again before use.",
        ),
        Action::Power(true) if !reversible => tr(
            loc,
            "适配器已开启。为保护当前连接，已停用撤销。",
            "Adapter on. Undo is unavailable to protect current connections.",
        ),
        Action::Connect if !reversible => tr(
            loc,
            "设备已连接。为保护输入设备或未知连接，已停用撤销。",
            "Connected. Undo is unavailable to protect input or unidentified devices.",
        ),
        _ => tr(loc, "已更改并核实蓝牙状态。", "Bluetooth change verified."),
    }
}

pub(super) fn issue(loc: UiLocale, why: Issue) -> &'static str {
    match why {
        Issue::Unavailable => tr(loc, "蓝牙服务暂不可用。", "Bluetooth service unavailable."),
        Issue::Permission => tr(
            loc,
            "蓝牙服务拒绝了此次操作。",
            "Bluetooth access was denied.",
        ),
        Issue::Session => tr(
            loc,
            "请在本机活动会话中操作，并检查是否有远程登录。",
            "Use an active local session and check for remote logins.",
        ),
        Issue::Incomplete => tr(
            loc,
            "部分蓝牙信息不完整，受影响的适配器只能查看。",
            "Some Bluetooth data is missing. Affected adapters are read-only.",
        ),
        Issue::Busy => tr(
            loc,
            "蓝牙正在执行其他操作，请稍后再试。",
            "Bluetooth is busy. Try again shortly.",
        ),
        Issue::Changed => tr(
            loc,
            "设备状态已变化或确认已过期，请重新核对。",
            "Device state changed or the review expired. Review again.",
        ),
        Issue::PowerOff => tr(loc, "请先开启此适配器。", "Turn on this adapter first."),
        Issue::Occupied => tr(
            loc,
            "为保护现有连接，请先安全断开相关设备。",
            "Disconnect the affected devices safely before continuing.",
        ),
        Issue::ProtectedInput => tr(
            loc,
            "为保护键盘、鼠标等输入设备，此处不能断开。",
            "Input devices such as keyboards and mice are protected from disconnection.",
        ),
        Issue::UnknownInput => tr(
            loc,
            "无法排除输入设备，为安全起见不会断开。",
            "This might be an input device. Disconnection is blocked.",
        ),
        Issue::Blocked => tr(
            loc,
            "系统已阻止此设备。",
            "The system has blocked this device.",
        ),
        Issue::PairFirst => tr(loc, "请先配对。", "Pair the device first."),
        Issue::ScanFirst => tr(
            loc,
            "请重新搜索以确认设备仍在附近。",
            "Search again to check that this device is nearby.",
        ),
        Issue::Discovering => tr(
            loc,
            "其他程序正在搜索设备，请等待搜索结束。",
            "Another application is discovering devices. Wait for it to finish.",
        ),
        Issue::Cancelled => tr(loc, "已取消操作。", "Action cancelled."),
        Issue::Authentication => tr(
            loc,
            "未能完成配对。请检查系统配对提示和设备上的确认码。",
            "Pairing failed. Check the system prompt and the code on your device.",
        ),
        Issue::Unsupported => tr(
            loc,
            "此设备或服务不支持该操作。",
            "This action is not supported by the device or service.",
        ),
        Issue::Failed => tr(
            loc,
            "蓝牙操作失败，请检查设备和系统配对提示。",
            "Bluetooth action failed. Check the device and any system pairing prompt.",
        ),
        Issue::Timeout => tr(
            loc,
            "读取蓝牙状态超时。请刷新后重试。",
            "Bluetooth status timed out. Refresh and try again.",
        ),
        Issue::Unverified => tr(
            loc,
            "无法核实操作结果，更改可能已生效。请先刷新，不会自动重试。",
            "The change may have taken effect. Refresh to check the result. It will not be retried automatically.",
        ),
    }
}
