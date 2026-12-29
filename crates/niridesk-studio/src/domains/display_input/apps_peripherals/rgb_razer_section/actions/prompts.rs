//! Bilingual confirmation text and protocol errors for an explicitly
//! selected mouse. No device access or GTK work happens here.

use super::super::super::rgb_helpers::format_rgb_error_copy;
use super::{Failure, MouseSettings, Request, ReviewError, UiLocale, tr};

fn values(s: MouseSettings) -> String {
    format!(
        "{} × {} DPI · {} Hz · {} s",
        s.dpi.x,
        s.dpi.y,
        s.polling.as_hz(),
        s.idle_seconds
    )
}

pub(super) fn confirmation(
    request: Request,
    target: &str,
    loc: UiLocale,
) -> (&'static str, String, &'static str) {
    let (heading, details, accept) = match request {
        Request::Read => (
            tr(loc, "读取鼠标状态？", "Read mouse status?"),
            tr(
                loc,
                "发送电量和设置查询，不更改设置。",
                "Query battery and settings without changing them.",
            )
            .to_string(),
            tr(loc, "读取", "Read"),
        ),
        Request::Change {
            before,
            after,
            undo,
        } => (
            if undo {
                tr(loc, "恢复鼠标设置？", "Restore mouse settings?")
            } else {
                tr(loc, "应用鼠标设置？", "Apply mouse settings?")
            },
            format!(
                "{}  →  {}\n{}",
                values(before),
                values(after),
                tr(
                    loc,
                    "当前 DPI 不写入板载档位。回报率和休眠设置可能保留。仅本次选择支持撤销上一步，切换设备或重新扫描会清除记录。",
                    "Current DPI does not change onboard stages. Polling and sleep may persist. Undo is limited to the last change until you switch devices or rescan."
                )
            ),
            if undo {
                tr(loc, "恢复", "Restore")
            } else {
                tr(loc, "应用", "Apply")
            },
        ),
    };
    let wake = tr(
        loc,
        "此操作可能短暂唤醒鼠标。",
        "This may briefly wake the mouse.",
    );
    (
        heading,
        format!("Razer DeathAdder V3 HyperSpeed\n{target}\n\n{details}\n{wake}"),
        accept,
    )
}

pub(super) fn failure_copy(error: Failure, loc: UiLocale) -> String {
    match error {
        Failure::Device(err) => return format_rgb_error_copy(&err, loc),
        Failure::Expired => tr(
            loc,
            "选择已过期，请重新读取。",
            "Selection expired. Read the device again.",
        ),
        Failure::Review(ReviewError::Invalid) => tr(
            loc,
            "无法确认鼠标支持这些参数，未更改设置。",
            "These settings could not be verified. No changes were made.",
        ),
        Failure::Review(ReviewError::Unavailable) => tr(
            loc,
            "无法读取设备，请检查连接后重试。",
            "Could not read the device. Check the connection and try again.",
        ),
        Failure::Review(ReviewError::Conflict) => tr(
            loc,
            "设置已变化，未覆盖。请重新读取。",
            "Settings changed. Nothing was overwritten. Read the device again.",
        ),
        Failure::Review(ReviewError::Restored) => tr(
            loc,
            "应用失败，已核对原设置。请重新读取。",
            "The update failed. Original settings were verified. Read the device again.",
        ),
        Failure::Review(ReviewError::Unconfirmed) => tr(
            loc,
            "无法确认恢复结果，部分设置可能已更改。请重新读取。",
            "Could not verify recovery. Some settings may have changed. Read the device again.",
        ),
    }
    .into()
}
