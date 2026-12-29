//! Short brightness guidance shared by the deck and OSD. Never expose
//! a monitor serial number, bus path or raw process error in an overlay.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::BrightnessError;

pub(crate) fn brightness_issue(loc: UiLocale, issue: BrightnessError) -> &'static str {
    use BrightnessError::*;
    match issue {
        NotRead => tr(loc, "读取屏幕亮度", "Read display brightness"),
        Ambiguous => tr(loc, "在控制中心选择屏幕", "Choose a display in Studio"),
        Changed => tr(
            loc,
            "屏幕已更改，请重新选择",
            "Display changed. Select it again.",
        ),
        InvalidLevel => tr(
            loc,
            "亮度范围为 1% 至 100%",
            "Choose a level from 1% to 100%",
        ),
        Busy => tr(
            loc,
            "屏幕正忙，请稍后重试",
            "Display busy. Try again shortly.",
        ),
        Permission => tr(loc, "没有调节亮度的权限", "Brightness access denied"),
        Unconfirmed => tr(
            loc,
            "屏幕未确认亮度，请重新读取",
            "Brightness unconfirmed. Read again.",
        ),
        MissingTool => tr(
            loc,
            "缺少外接屏幕调节工具",
            "External display utility missing",
        ),
        Sleeping => tr(loc, "屏幕正在休眠", "Display asleep"),
        Unverified => tr(loc, "无法确认屏幕连接", "Display connection unverified"),
        Unreadable => tr(loc, "无法读取屏幕亮度", "Cannot read display brightness"),
        NoDisplayAvailable | Unavailable => tr(loc, "暂无可调节的屏幕", "No adjustable display"),
    }
}
