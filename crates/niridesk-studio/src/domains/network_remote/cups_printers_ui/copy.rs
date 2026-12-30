//! Closed bilingual copy for outcomes and risks. Never include IPP
//! status messages, document metadata, names of users or raw errors.

use super::{CupsAction, CupsIssue, PrintError, PrintJobState, UiLocale, tr};

pub(super) fn title(loc: UiLocale, action: Option<CupsAction>) -> &'static str {
    match action {
        Some(CupsAction::Pause) => tr(loc, "暂停队列", "Pause queue"),
        Some(CupsAction::Resume) => tr(loc, "恢复队列", "Resume queue"),
        Some(CupsAction::SetDefault) => tr(loc, "设为系统默认", "Set system default"),
        None => tr(loc, "取消作业", "Cancel job"),
    }
}

pub(super) fn effect(loc: UiLocale, action: Option<CupsAction>, undo: bool) -> &'static str {
    if undo && action == Some(CupsAction::Pause) {
        return tr(
            loc,
            "再次暂停后，所有账户的新作业都需要等待。不会删除作业。",
            "Pausing again will make all accounts’ new jobs wait. No jobs are deleted.",
        );
    }
    if undo && action == Some(CupsAction::Resume) {
        return tr(
            loc,
            "恢复后，所有账户的新作业都可开始打印，可能会有纸张输出。",
            "Resuming allows new jobs from all accounts to start printing. Pages may be produced.",
        );
    }
    match action {
        Some(CupsAction::Pause) => tr(
            loc,
            "暂停后，所有账户的新作业都需要等待。不会删除作业。队列仍为空且状态未变时才可撤销。",
            "New jobs from all accounts will wait. No jobs are deleted. Undo requires the queue to stay empty and unchanged.",
        ),
        Some(CupsAction::Resume) => tr(
            loc,
            "所有账户的新作业都可开始打印，可能会有纸张输出。队列仍为空且状态未变时才可撤销。",
            "New jobs from all accounts may start printing and pages may be produced. Undo requires an empty, unchanged queue.",
        ),
        Some(CupsAction::SetDefault) => tr(
            loc,
            "使用系统默认设置的账户可能会将文档打印到此队列。应用和个人指定的打印机不变。",
            "Accounts using the system default may send documents here. Individual and application overrides stay in effect.",
        ),
        None => tr(
            loc,
            "仅取消下列本人作业，无法恢复。打印机可能已经收到部分内容，已输出的页面无法撤回。",
            "Only your selected job will be cancelled. This cannot be undone. The printer may have received some data. Printed pages cannot be recalled.",
        ),
    }
}

pub(super) fn consent(loc: UiLocale, action: Option<CupsAction>) -> &'static str {
    if action.is_some() {
        tr(
            loc,
            "我了解此更改会影响其他账户，并同意申请系统授权。",
            "I understand the impact on other accounts and agree to request system authorization.",
        )
    } else {
        tr(
            loc,
            "我已核对队列和作业编号，了解取消后无法恢复。",
            "I checked the queue and job number and understand cancellation is permanent.",
        )
    }
}

pub(super) fn job_state(loc: UiLocale, state: PrintJobState) -> &'static str {
    match state {
        PrintJobState::Pending => tr(loc, "排队中", "Pending"),
        PrintJobState::Held => tr(loc, "暂缓", "Held"),
        PrintJobState::Printing => tr(loc, "打印中", "Printing"),
        PrintJobState::Stopped => tr(loc, "已停止", "Stopped"),
        PrintJobState::Cancelled => tr(loc, "已取消", "Cancelled"),
        PrintJobState::Aborted => tr(loc, "已中止", "Aborted"),
        PrintJobState::Completed => tr(loc, "已完成", "Completed"),
    }
}

pub(super) fn verified(
    loc: UiLocale,
    action: Option<CupsAction>,
    undo: bool,
    reversible: bool,
) -> &'static str {
    if action.is_none() {
        return tr(
            loc,
            "已核实本人作业已取消，无法恢复。",
            "Your job was verified as cancelled. This cannot be undone.",
        );
    }
    if undo {
        return tr(
            loc,
            "已核实上一次队列更改已撤销。",
            "The last queue change was undone and verified.",
        );
    }
    if !reversible {
        return tr(
            loc,
            "队列更改已核实，当前无法安全撤销。",
            "Queue change verified. Undo is currently unavailable.",
        );
    }
    match action {
        Some(CupsAction::SetDefault) => tr(
            loc,
            "已核实新的系统默认打印机。",
            "New system default printer verified.",
        ),
        Some(CupsAction::Pause) => tr(loc, "已核实队列已暂停。", "Queue verified as paused."),
        _ => tr(loc, "已核实队列已恢复。", "Queue verified as resumed."),
    }
}

pub(super) fn issue(loc: UiLocale, why: PrintError) -> &'static str {
    use CupsIssue::*;
    match why {
        PrintError::MissingHelper => tr(
            loc,
            "系统授权组件不可用，队列设置只读。",
            "System authorization helper unavailable. Queue settings are read-only.",
        ),
        PrintError::Dismissed => tr(
            loc,
            "已取消授权，未提交更改。",
            "Authorization cancelled. No change was submitted.",
        ),
        PrintError::Authorization => tr(
            loc,
            "系统授权未通过。",
            "System authorization was not granted.",
        ),
        PrintError::InProgress => tr(
            loc,
            "另一个打印操作尚未结束。",
            "Another print action is still in progress.",
        ),
        PrintError::Service(reason) => match reason {
            Unavailable => tr(
                loc,
                "本机打印服务不可用。服务恢复后可重新读取。",
                "Local printing is unavailable. Reload when the service becomes available.",
            ),
            Unsafe => tr(
                loc,
                "无法确认本机打印服务的身份，已停止访问。",
                "The local print service could not be verified. Access stopped.",
            ),
            Account => tr(
                loc,
                "无法确认当前普通账户的身份。",
                "The current user account could not be verified.",
            ),
            Denied => tr(
                loc,
                "打印服务拒绝访问或不允许此操作。",
                "The print service denied access or refused the action.",
            ),
            Timeout => tr(
                loc,
                "本机打印服务响应超时，请稍后重新读取。",
                "The local print service timed out. Try reloading later.",
            ),
            Invalid => tr(
                loc,
                "打印服务的回复无法安全解析。",
                "The print service response could not be read safely.",
            ),
            NotFound | Changed => tr(
                loc,
                "目标已变化或确认已过期，请重新核对。",
                "The target changed or confirmation expired. Review it again.",
            ),
            Unverified => tr(
                loc,
                "操作可能已生效，但无法核实结果。请重新读取状态，勿重复提交。",
                "The change may have taken effect. Reload to verify before taking any further action.",
            ),
            Incomplete => tr(
                loc,
                "信息缺失或有冲突，无法确认目标。",
                "Missing or conflicting details prevent verification.",
            ),
            Busy => tr(
                loc,
                "仅可暂停或恢复没有作业的空闲队列。",
                "Pause and resume require an empty queue with no active jobs.",
            ),
            Stopped => tr(
                loc,
                "队列未就绪，或因故障停止。无法安全更改。",
                "The queue is unavailable or stopped by an error. Changes are disabled.",
            ),
            Unsupported => tr(
                loc,
                "此打印服务或授权组件不支持该操作。",
                "The print service or authorization helper does not support this action.",
            ),
            NoDefault => tr(
                loc,
                "无法确认现有系统默认打印机，暂不可更改。",
                "The existing system default could not be verified. Changes are disabled.",
            ),
        },
    }
}
