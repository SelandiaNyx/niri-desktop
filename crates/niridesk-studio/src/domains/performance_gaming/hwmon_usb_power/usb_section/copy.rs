//! Bilingual USB and ACPI explanations. Keep model-wide legacy files,
//! per-connection policy, actual driver state, and observed effects distinct.
//! Confirmation never interpolates device-provided product or manufacturer.

use super::{Field, Issue, Source, UiLocale, tr};
use niridesk_sys::hardware_control::usb_autosuspend::{Legacy, Peripheral, Runtime, Value};

pub(super) fn heading(loc: UiLocale, source: Source) -> (&'static str, &'static str, &'static str) {
    match source {
        Source::Usb(Field::Control) => (
            tr(loc, "外设省电", "Peripheral power"),
            tr(
                loc,
                "按连接查看，排除集线器。仅更改当前策略。",
                "Review one connection at a time. Hubs are excluded.",
            ),
            tr(loc, "检查 USB", "Check USB"),
        ),
        Source::Usb(Field::Wakeup) => (
            tr(
                loc,
                "允许外设唤醒电脑",
                "Allow devices to wake the computer",
            ),
            tr(
                loc,
                "仅限当前连接。实际唤醒还取决于上级设备和固件。",
                "For this connection only. Wake also depends on parent devices and firmware.",
            ),
            tr(loc, "检查 USB", "Check USB"),
        ),
        Source::Acpi => (
            tr(loc, "固件唤醒记录", "Firmware wake records"),
            tr(
                loc,
                "内核接口只能翻转状态，无法指定目标值。",
                "The kernel interface toggles a state without specifying a desired value.",
            ),
            tr(loc, "查看记录", "View records"),
        ),
    }
}

pub(super) fn failure(loc: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::Unavailable => tr(
            loc,
            "无法读取内核设备记录。",
            "Kernel device records are unavailable.",
        ),
        Issue::Unsupported => tr(
            loc,
            "设备未提供此功能。",
            "Feature unavailable on this device.",
        ),
        Issue::Unsafe => tr(
            loc,
            "无法核实连接或设置，只能查看。",
            "Connection or setting unverified. View only.",
        ),
        Issue::ReadOnly => tr(loc, "此设置只读。", "This setting is read only."),
        Issue::NoSession => tr(
            loc,
            "无法核实会话中的撤销记录，只能查看。",
            "Undo storage could not be verified. View only.",
        ),
        Issue::NoHelper => tr(
            loc,
            "授权助手不可用，只能查看。",
            "Authorization helper unavailable. View only.",
        ),
        Issue::NoUndo => tr(
            loc,
            "当前连接没有可撤销的更改。",
            "There is no matching change to undo.",
        ),
        Issue::Changed => tr(
            loc,
            "连接、设置或撤销记录已变化，请重新核对。",
            "The connection, setting or undo history changed. Please review it again.",
        ),
        Issue::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        Issue::Denied => tr(
            loc,
            "未获授权或无法执行助手。",
            "Authorization failed or the helper could not run.",
        ),
        Issue::Unconfirmed => tr(
            loc,
            "无法核实最终结果，设置可能已经变化。请检查当前状态。",
            "The result could not be verified. Check the current setting before retrying.",
        ),
    }
}

pub(super) fn state(loc: UiLocale, value: Option<Value>) -> &'static str {
    match value {
        Some(Value::On) => tr(loc, "禁止自动休眠", "Autosuspend blocked"),
        Some(Value::Auto) => tr(loc, "允许自动休眠", "Autosuspend allowed"),
        Some(Value::Enabled) => tr(loc, "允许唤醒", "Wake allowed"),
        Some(Value::Disabled) => tr(loc, "禁止唤醒", "Wake disabled"),
        None => tr(loc, "设置未知", "Setting unknown"),
    }
}

pub(super) fn action(loc: UiLocale, next: Value, undo: bool) -> &'static str {
    if undo {
        return tr(loc, "撤销上次更改", "Undo last change");
    }
    match next {
        Value::On => tr(loc, "禁止自动休眠", "Block autosuspend"),
        Value::Auto => tr(loc, "允许自动休眠", "Allow autosuspend"),
        Value::Enabled => tr(loc, "允许唤醒", "Allow wake"),
        Value::Disabled => tr(loc, "禁止唤醒", "Disable wake"),
    }
}

fn runtime(loc: UiLocale, status: Runtime) -> &'static str {
    match status {
        Runtime::Active => tr(loc, "运行中", "Active"),
        Runtime::Suspended => tr(loc, "已挂起", "Suspended"),
        Runtime::Transition => tr(loc, "切换中", "Transitioning"),
        Runtime::Failed => tr(loc, "驱动报告错误", "Driver reported an error"),
        Runtime::Unsupported => tr(
            loc,
            "运行时省电不可用",
            "Runtime power management unavailable",
        ),
        Runtime::Unknown => tr(loc, "运行状态未知", "Runtime state unknown"),
    }
}

fn delay(loc: UiLocale, ms: Option<i32>) -> String {
    match ms {
        Some(n) if n < 0 => tr(
            loc,
            "负延时仍会阻止自动休眠",
            "A negative delay still blocks autosuspend",
        )
        .into(),
        Some(n) => format!("{n} {}", tr(loc, "毫秒延时", "ms delay")),
        None => tr(loc, "延时未知", "Delay unknown").into(),
    }
}

/// The address is a visible disambiguator only. A kernel fingerprint is
/// mandatory even if a newly plugged device has exactly this address.
pub(super) fn address(device: &Peripheral) -> String {
    match device.ids {
        Some((vid, pid)) => format!("USB {} · {vid:04x}:{pid:04x}", device.id),
        None => format!("USB {}", device.id),
    }
}

pub(super) fn detail(loc: UiLocale, device: &Peripheral, field: Field, readonly: bool) -> String {
    let mut parts = vec![state(loc, device.value).to_owned()];
    if field == Field::Control {
        parts.push(runtime(loc, device.runtime).into());
        parts.push(delay(loc, device.delay_ms));
    }
    if device.legacy == Legacy::Present {
        parts.push(tr(loc, "旧规则匹配此型号", "Legacy rule matches this model").into());
    }
    if !readonly && let Err(problem) = &device.action {
        parts.push(failure(loc, *problem).into());
    }
    parts.join(" · ")
}

pub(super) fn confirm(loc: UiLocale, device: &Peripheral, value: Value) -> String {
    let next = value.opposite();
    let mut body = vec![address(device),
        format!("{} → {}", state(loc, Some(value)), state(loc, Some(next))),
        tr(loc, "仅修改当前内核识别的这次连接，不改持久规则。其他电源工具可能覆盖设置。撤销要求连接和设置仍匹配，系统睡眠或重新插入后请重新检查。",
            "Only this kernel device instance will change. Persistent rules stay intact. Other power tools may override it. Undo requires a matching connection and setting. Check again after system sleep or reconnecting.").into(),
        match next {
            Value::On => tr(loc, "外设可能立即恢复运行并消耗更多电量。", "The device may resume immediately and use more power."),
            Value::Auto => tr(loc, "允许驱动在空闲时省电，可能造成延迟或短暂断连。实际休眠取决于驱动和延时。", "Idle devices may respond slowly or briefly disconnect. The driver and delay determine whether they suspend."),
            Value::Enabled => tr(loc, "之后睡眠时外设可能意外唤醒电脑，实际效果还取决于上级设备和固件。", "The device may wake the computer unexpectedly during a later sleep. This also depends on parent devices and firmware."),
            Value::Disabled => tr(loc, "之后可能无法用此外设唤醒电脑。请先确认有其他唤醒方式。", "This device may no longer wake the computer. Make sure another way to wake it is available."),
        }.into()];
    if matches!(next, Value::On | Value::Auto) {
        body.push(format!(
            "{} · {}",
            tr(loc, "延时保持不变", "Delay remains unchanged"),
            delay(loc, device.delay_ms)
        ));
    }
    body.join("\n\n")
}
