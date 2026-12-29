//! Short, actionable display guidance. Keep hardware names on the dedicated
//! row title. Never echo an untrusted DDC response as user-facing status.
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::BrightnessError;

pub(super) fn issue(loc: UiLocale, error: BrightnessError) -> &'static str {
    use BrightnessError::*;
    match error {
        NoDisplayAvailable => tr(loc, "未发现可调节的屏幕", "No adjustable display detected"),
        Ambiguous => tr(
            loc,
            "多台屏幕共用连接，已停用调节",
            "Shared display connection. Adjustment disabled.",
        ),
        NotRead => tr(
            loc,
            "读取亮度后即可调节",
            "Read brightness to enable adjustment",
        ),
        Sleeping => tr(
            loc,
            "显示设备在休眠，唤醒后可重新检测",
            "Display asleep. Rescan after it wakes.",
        ),
        Unverified => tr(
            loc,
            "无法确认连接，已停用调节",
            "Unverified connection. Adjustment disabled.",
        ),
        MissingTool => tr(
            loc,
            "外接屏幕需要安装调光工具",
            "Optional brightness tool required",
        ),
        Permission => tr(
            loc,
            "当前用户无法访问此亮度接口",
            "Permission denied for this brightness control",
        ),
        Unreadable => tr(
            loc,
            "读取失败，请检查屏幕是否支持调节",
            "Read failed. Check display support.",
        ),
        Changed => tr(
            loc,
            "屏幕或亮度已改变，请重新读取",
            "Display or level changed. Read again.",
        ),
        InvalidLevel => tr(
            loc,
            "亮度范围为 1% 至 100%",
            "Choose a level from 1% to 100%",
        ),
        Busy => tr(
            loc,
            "设备正忙，请稍后重试",
            "Display busy. Try again shortly.",
        ),
        Unconfirmed => tr(
            loc,
            "无法确认亮度，未重试。请重新读取",
            "Brightness unconfirmed. No retry. Read again.",
        ),
        Unavailable => tr(
            loc,
            "亮度服务不可用，请稍后重试",
            "Brightness unavailable. Try again shortly.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BrightnessError::*;

    #[test]
    fn all_brightness_problems_use_localized_actionable_copy() {
        for error in [
            NoDisplayAvailable,
            Ambiguous,
            NotRead,
            Sleeping,
            Unverified,
            MissingTool,
            Permission,
            Unreadable,
            Changed,
            InvalidLevel,
            Busy,
            Unconfirmed,
            Unavailable,
        ] {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let msg = issue(loc, error);
                assert!(!msg.is_empty());
                assert!(
                    niridesk_design::validate_single_language_copy(loc, msg).is_ok(),
                    "{msg}"
                );
            }
        }
    }
}
