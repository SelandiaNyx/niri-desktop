//! Human-readable draft, storage and live-session outcomes for a day/night
//! plan. Never display raw IPC errors, JSON fragments or local filenames.

use super::{Action, Mode, Settings, Status};
use niridesk_design::{format_hhmm, tr};
use niridesk_ipc::UiLocale;
use std::io::ErrorKind;

impl Status {
    pub(super) fn message(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Working(Action::Read) => tr(loc, "正在读取昼夜计划…", "Reading the schedule…"),
            Self::Working(Action::Save) => tr(
                loc,
                "正在保存并核对计划…",
                "Saving and checking the schedule…",
            ),
            Self::Working(Action::Undo) => {
                tr(loc, "正在恢复上次计划…", "Restoring the previous schedule…")
            }
            Self::Working(Action::Apply) => {
                tr(loc, "正在核对桌面配色…", "Checking the desktop colors…")
            }
            Self::Ready => tr(
                loc,
                "保存后从下个切换时间开始。手动选择会保留到下个时段。",
                "Saving keeps the current colors until the next change. Manual choices last until the next period.",
            ),
            Self::Draft => tr(
                loc,
                "计划尚未保存。保存后保留当前配色，立即应用需另行选择。",
                "Unsaved schedule. Save keeps your current colors. Choose Apply Now separately to change them.",
            ),
            Self::Collision => tr(
                loc,
                "深色和浅色的开始时间需要错开。",
                "Choose different start times for light and dark.",
            ),
            Self::ReadOnly => tr(
                loc,
                "只读预览，无法修改计划或应用配色。",
                "This preview is read-only.",
            ),
            Self::Saved {
                session: true,
                undo: true,
                ..
            } => tr(
                loc,
                "已恢复上次计划，当前配色保持不变。",
                "Previous schedule restored. Current colors kept.",
            ),
            Self::Saved {
                session: true,
                off: true,
                ..
            } => tr(
                loc,
                "已关闭自动切换，保留当前配色。",
                "Automatic switching is off. Current colors kept.",
            ),
            Self::Saved { session: true, .. } => tr(
                loc,
                "计划已保存并启用，当前配色保持不变。",
                "Schedule saved and active. Current colors kept.",
            ),
            Self::Saved {
                session: false,
                undo: true,
                ..
            } => tr(
                loc,
                "已恢复上次计划，当前桌面未确认。下次启动时会读取恢复的计划。",
                "Previous schedule restored. The desktop did not confirm and will read it at next startup.",
            ),
            Self::Saved { session: false, .. } => tr(
                loc,
                "计划已保存，当前桌面未确认。下次启动时会读取新计划。",
                "Schedule saved. The desktop did not confirm and will read it at next startup.",
            ),
            Self::Applied(true) => tr(
                loc,
                "已按计划核对当前深浅色。若要恢复之前的配色，可在外观设置中撤销。",
                "Desktop colors match the schedule. You can undo a color change in Appearance.",
            ),
            Self::Applied(false) => tr(
                loc,
                "未能确认本次切换。请先核对桌面配色，已保存的计划保持不变。",
                "The desktop did not confirm the switch. Check its colors before retrying. The schedule is still saved.",
            ),
            Self::Failed(ErrorKind::AlreadyExists) => tr(
                loc,
                "计划或配色已在其他位置修改，请刷新后重新核对。",
                "The schedule or appearance changed elsewhere. Refresh and review it again.",
            ),
            Self::Failed(ErrorKind::InvalidData | ErrorKind::FileTooLarge) => tr(
                loc,
                "计划文件格式异常、内容重复或过大。已暂停编辑，请刷新后核对。",
                "The schedule is invalid, ambiguous or too large. Editing is paused. Refresh to recheck.",
            ),
            Self::Failed(ErrorKind::PermissionDenied) => tr(
                loc,
                "无法安全访问计划文件，请检查文件权限或链接后刷新。",
                "Cannot safely access the schedule. Check file permissions and links, then refresh.",
            ),
            Self::Failed(_) => tr(
                loc,
                "无法确认计划状态。请刷新后核对，再决定是否重试。",
                "Could not verify the schedule. Refresh and review it before retrying.",
            ),
        }
    }
}

pub(super) fn summary(loc: UiLocale, plan: Settings) -> String {
    let text = match plan.mode {
        Mode::Off => tr(loc, "关闭", "Off").into(),
        Mode::FixedClock => format!(
            "{} {} · {} {}",
            tr(loc, "浅色", "Light"),
            format_hhmm(plan.day_start_min),
            tr(loc, "深色", "Dark"),
            format_hhmm(plan.night_start_min)
        ),
        Mode::SolarLatitude => format!(
            "{} {}°",
            tr(loc, "日出日落，纬度", "Sunrise and sunset at latitude"),
            plan.latitude_deg
        ),
    };
    format!("{} · {text}", tr(loc, "撤销后", "After undo"))
}
