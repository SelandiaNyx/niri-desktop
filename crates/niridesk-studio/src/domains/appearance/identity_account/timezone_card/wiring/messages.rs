//! Localized recovery and confirmation text. Never interpolate service
//! diagnostics, D-Bus detail strings, authorization data or alias files.

use super::super::format::{PolkitOutcome, hostname_apply_feedback, ntp_toggle_feedback};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{HostnameIssue, TimeSyncField, TimeSyncIssue};

pub(super) fn host(loc: UiLocale, issue: HostnameIssue) -> &'static str {
    use HostnameIssue::*;
    match issue {
        Invalid => tr(
            loc,
            "请输入 1 到 63 个字母、数字或连字符。不能全为数字、使用保留名或以连字符开头或结尾。",
            "Use 1–63 letters, digits or hyphens. Avoid reserved names, digits alone and leading or trailing hyphens.",
        ),
        Custom => tr(
            loc,
            "名称文件包含自定义内容或特殊权限。已保留原文件。",
            "The name file has custom content or permissions. It was left unchanged.",
        ),
        Transient => tr(
            loc,
            "当前名称无法可靠恢复，可能由网络临时分配。已保留原值。",
            "The current name may be temporary and cannot be restored reliably. It was left unchanged.",
        ),
        Alias => tr(
            loc,
            "本机已有同名地址或别名。请选择其他名称。",
            "That name is already mapped on this computer. Choose a different name.",
        ),
        AliasesUnavailable => tr(
            loc,
            "无法核对本机名称映射，已保留原值。",
            "Local name mappings could not be checked. The hostname is unchanged.",
        ),
        Same => tr(loc, "已使用该名称。", "This name is already in use."),
        Changed => tr(
            loc,
            "名称、来源或映射已变化。请重新读取后核对。",
            "The name, source or mappings changed. Reload and review them.",
        ),
        Busy => tr(
            loc,
            "另一项主机名更改尚未完成。",
            "A hostname change is already in progress.",
        ),
        Cancelled => tr(
            loc,
            "已取消授权，未更改名称。",
            "Authorization cancelled. The name is unchanged.",
        ),
        Unauthorized => hostname_apply_feedback(PolkitOutcome::Unauthorized, loc).message,
        Unavailable => hostname_apply_feedback(PolkitOutcome::Failed, loc).message,
        TimedOut => tr(
            loc,
            "核对或授权超时，未发送改名请求。",
            "Verification or authorization timed out. No rename request was sent.",
        ),
        Unconfirmed => tr(
            loc,
            "无法确认文件和当前名称是否一致。请重新读取，确认后再操作。",
            "The saved and current names could not be verified. Reload and check them before trying again.",
        ),
    }
}

pub(super) fn clock(loc: UiLocale, issue: TimeSyncIssue) -> &'static str {
    use TimeSyncIssue::*;
    match issue {
        Missing => tr(
            loc,
            "未找到可用的校时服务。",
            "No available time service was found.",
        ),
        Custom => tr(
            loc,
            "无法核对校时服务的归属或自定义设置，当前只能查看。",
            "The time service owner or custom settings could not be verified. The controls are read-only.",
        ),
        Multiple => tr(
            loc,
            "多个服务正在运行或会在开机时启动。为避免切换服务，已保留现状。",
            "Multiple time services are running or enabled at boot. Their settings have been preserved.",
        ),
        Unavailable => ntp_toggle_feedback(PolkitOutcome::Failed, false, loc).message,
        Busy => tr(
            loc,
            "校时服务正在切换或未正常运行。请稍后再读取。",
            "The time service is changing state or has failed. Check again later.",
        ),
        Changed => tr(
            loc,
            "校时服务或设置已变化。请重新读取后核对。",
            "The service or settings changed. Check the time service again.",
        ),
        Cancelled => tr(
            loc,
            "已取消授权，未更改服务。",
            "Authorization cancelled. The service is unchanged.",
        ),
        Unauthorized => ntp_toggle_feedback(PolkitOutcome::Unauthorized, false, loc).message,
        Linked => tr(
            loc,
            "开机设置包含关联服务或自定义链接，无法单独还原。",
            "Boot settings include related services or custom links that cannot be restored independently.",
        ),
        Unconfirmed => tr(
            loc,
            "无法确认变更结果。请重新读取运行和开机状态。",
            "The change could not be verified. Check the current and boot states again.",
        ),
        NoUndo => tr(
            loc,
            "状态已改变，但无法核实撤销条件。",
            "The state changed, but a safe undo could not be verified.",
        ),
    }
}

pub(super) fn effect(loc: UiLocale, field: TimeSyncField, target: bool) -> &'static str {
    match (field, target) {
        (TimeSyncField::Running, true) => tr(
            loc,
            "启动此校时服务。系统时间可能改变。开机设置不变，撤销只会停止该服务。",
            "Start this time service. The clock may change. Boot settings stay unchanged. Undo stops the service without resetting the clock.",
        ),
        (TimeSyncField::Running, false) => tr(
            loc,
            "停止此服务后，系统时间可能逐渐偏离。开机设置不变。",
            "Stop this time service. The clock may drift. Boot settings stay unchanged.",
        ),
        (TimeSyncField::Startup, true) => tr(
            loc,
            "让此服务在开机时启动。当前运行状态不变。",
            "Start this service at boot. Its current state stays unchanged.",
        ),
        (TimeSyncField::Startup, false) => tr(
            loc,
            "取消此服务的开机启动。当前运行状态不变。",
            "Disable startup at boot. Its current state stays unchanged.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
    use niridesk_sys::{HostnameIssue as H, TimeSyncIssue as T};

    #[test]
    fn all_review_and_recovery_messages_are_localized_and_distinguish_cancellation() {
        for locale in UiLocale::ALL {
            let check = |text: &str| {
                let design = match locale {
                    UiLocale::ZhCn => DesignLocale::ZhCn,
                    UiLocale::EnUs => DesignLocale::EnUs,
                };
                assert!(
                    validate_single_language_copy(design, text).is_ok(),
                    "{locale:?}: {text}"
                );
                assert!(!text.is_empty() && !text.chars().any(char::is_control));
            };
            for issue in [
                H::Unavailable,
                H::Invalid,
                H::Custom,
                H::Transient,
                H::Alias,
                H::AliasesUnavailable,
                H::Same,
                H::Changed,
                H::Busy,
                H::Cancelled,
                H::Unauthorized,
                H::TimedOut,
                H::Unconfirmed,
            ] {
                check(host(locale, issue));
            }
            for issue in [
                T::Missing,
                T::Custom,
                T::Multiple,
                T::Unavailable,
                T::Busy,
                T::Changed,
                T::Cancelled,
                T::Unauthorized,
                T::Linked,
                T::Unconfirmed,
                T::NoUndo,
            ] {
                check(clock(locale, issue));
            }
            assert_ne!(host(locale, H::Cancelled), host(locale, H::Unauthorized));
            assert_ne!(host(locale, H::TimedOut), host(locale, H::Unconfirmed));
            assert_ne!(clock(locale, T::Cancelled), clock(locale, T::Unauthorized));
            assert_ne!(clock(locale, T::NoUndo), clock(locale, T::Unconfirmed));
            let mut steps = std::collections::HashSet::new();
            for field in [TimeSyncField::Running, TimeSyncField::Startup] {
                for target in [false, true] {
                    let text = effect(locale, field, target);
                    check(text);
                    assert!(steps.insert(text));
                }
            }
        }
    }
}
