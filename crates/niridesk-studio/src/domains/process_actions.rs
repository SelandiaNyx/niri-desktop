//! Shared Studio process work and feedback. Keep procfs, pidfds and scheduler calls
//! on the blocking pool. UI callers supply a sampled identity, never a cached PID.
//! Raw kernel and helper text stays out of both language variants.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PriorityError, TargetError};

pub(crate) async fn process_job<T: Send + 'static>(
    loc: UiLocale,
    work: impl FnOnce() -> Result<T, TargetError> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| {
            tr(
                loc,
                "后台任务中断，请刷新后重试。",
                "Background task interrupted. Refresh and try again.",
            )
            .to_owned()
        })?
        .map_err(|e| target_issue(loc, &e).to_owned())
}

pub(crate) fn target_issue(loc: UiLocale, issue: &TargetError) -> &'static str {
    match issue {
        TargetError::Gone => tr(
            loc,
            "进程已退出，请刷新列表。",
            "The process exited. Refresh the list.",
        ),
        TargetError::Changed => tr(
            loc,
            "进程已变化或确认已过期，请重新选择。",
            "The process changed or confirmation expired. Select it again.",
        ),
        TargetError::Protected => tr(
            loc,
            "受保护或无法核验的进程仅供查看。",
            "Protected or unverified processes are read-only.",
        ),
        TargetError::Unsupported => tr(
            loc,
            "系统无法安全识别此进程。",
            "The system cannot safely identify this process.",
        ),
        TargetError::Denied => tr(
            loc,
            "当前用户无权执行此操作。",
            "Your account cannot perform this action.",
        ),
        TargetError::RestrictedMask => tr(
            loc,
            "部分核心不可用，请刷新后重新选择。",
            "Some cores are unavailable. Refresh and choose again.",
        ),
        TargetError::TooManyThreads => tr(
            loc,
            "线程过多，无法安全地一次调整。",
            "Too many threads to adjust safely at once.",
        ),
        TargetError::Partial { .. } => tr(
            loc,
            "仅部分线程已更改，无法完全恢复。请检查当前状态。",
            "Some threads changed and could not be restored. Check their current state.",
        ),
        TargetError::Invalid => tr(
            loc,
            "请选择有效的进程和设置。",
            "Choose a valid process and setting.",
        ),
        TargetError::ElevationRequired => tr(
            loc,
            "请先通过管理员授权。",
            "Administrator authorization is required.",
        ),
        TargetError::Io(_) => tr(
            loc,
            "无法读取进程信息，请刷新后重试。",
            "Cannot read process information. Refresh and try again.",
        ),
    }
}

pub(crate) fn priority_issue(loc: UiLocale, issue: &PriorityError) -> &'static str {
    match issue {
        PriorityError::Target(err) => target_issue(loc, err),
        PriorityError::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        PriorityError::Authorization => tr(
            loc,
            "管理员授权失败。",
            "Administrator authorization failed.",
        ),
        PriorityError::HelperUnavailable => tr(
            loc,
            "系统优先级组件不可用，仍可降低优先级。",
            "The system priority helper is unavailable. You can still lower priority.",
        ),
        PriorityError::IncompatibleHelper => tr(
            loc,
            "优先级组件版本不一致。请将控制中心和系统助手升级至同一版本。",
            "Priority support is out of date. Update Studio and the system helper together.",
        ),
        PriorityError::TimedOut => tr(
            loc,
            "授权超时，结果尚未确认。请刷新查看线程优先级。",
            "Authorization timed out. Refresh to check thread priorities.",
        ),
        PriorityError::Partial => tr(
            loc,
            "部分线程的优先级可能已更改，无法确认全部恢复。请刷新核对。",
            "Some priorities may have changed. Full recovery could not be verified. Refresh to check.",
        ),
        PriorityError::Incomplete => tr(
            loc,
            "无法确认所有线程的优先级。请刷新核对结果。",
            "Could not verify all thread priorities. Refresh to check the result.",
        ),
        PriorityError::Failed => tr(
            loc,
            "系统未能应用此优先级。",
            "The system could not apply this priority.",
        ),
    }
}
