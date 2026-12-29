//! User-facing outcomes for reviewed configuration changes across Studio.
//! Match only known backend codes. Never include raw helper output, paths,
//! parser diagnostics or configuration contents in toast messages.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemOpsError;
use std::io::ErrorKind;

/// All permission failures end an authorization attempt. Callers must never
/// retry automatically, including when the trusted helper is unavailable.
pub(crate) fn config_write_cancelled(error: &SystemOpsError) -> bool {
    matches!(error, SystemOpsError::PermissionDenied(_))
}

/// An interrupted write can have reached disk. Require a new snapshot before
/// accepting another operation, including an attempt to undo the same edit.
pub(crate) fn outcome_uncertain(error: &SystemOpsError) -> bool {
    matches!(error, SystemOpsError::CommandFailed(code) if code == "config-readback-failed")
        || matches!(error, SystemOpsError::Io(e) if e.kind() == ErrorKind::TimedOut)
}

pub(crate) fn config_write_error_text(loc: UiLocale, error: &SystemOpsError) -> &'static str {
    match error {
        SystemOpsError::PermissionDenied(code) if code == "config-helper-unavailable" => tr(
            loc,
            "可信配置助手不可用，无法修改系统文件。",
            "The trusted configuration helper is unavailable. System files cannot be changed.",
        ),
        SystemOpsError::PermissionDenied(code) if code == "config-authorization-cancelled" => tr(
            loc,
            "已取消授权，未修改文件。",
            "Authorization cancelled. The file was left unchanged.",
        ),
        SystemOpsError::PermissionDenied(code) if code == "config-authentication-failed" => tr(
            loc,
            "身份验证失败，未修改文件。",
            "Authentication failed. The file was left unchanged.",
        ),
        SystemOpsError::PermissionDenied(_) => tr(
            loc,
            "未获授权或文件路径不安全。",
            "Permission was denied or the file path is unsafe.",
        ),
        SystemOpsError::CommandFailed(code) if code == "config-write-failed" => tr(
            loc,
            "无法写入配置文件。请检查文件状态后再试。",
            "Could not write the configuration. Check the file before trying again.",
        ),
        SystemOpsError::CommandFailed(code) if code == "config-readback-failed" => tr(
            loc,
            "配置可能已写入，但未能核实结果。请重新载入并检查内容。",
            "The file may have changed, but verification failed. Reload and inspect it before continuing.",
        ),
        SystemOpsError::Io(e) if e.kind() == ErrorKind::TimedOut => tr(
            loc,
            "操作超时，无法确认文件状态。请重新载入并核对。",
            "The operation timed out. Reload and check the file before continuing.",
        ),
        SystemOpsError::Io(e) if e.kind() == ErrorKind::AlreadyExists => tr(
            loc,
            "文件或撤销记录已变化。请重新载入并核对。",
            "The file or undo record changed. Reload and review the changes.",
        ),
        SystemOpsError::Validation(code) if code == "syntax validator unavailable" => tr(
            loc,
            "此类文件的语法检查工具不可用。草稿可以保留，暂时不能写入。",
            "The syntax checker for this file is unavailable. You can keep the draft but cannot save it yet.",
        ),
        SystemOpsError::Validation(_) => tr(
            loc,
            "配置未通过语法或安全校验。请核对格式和可编辑范围。",
            "Validation failed. Check the syntax and which settings can be edited.",
        ),
        _ => tr(
            loc,
            "无法确认配置文件状态。请重新检查。",
            "Could not verify the configuration file. Check its current state.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn authorization_failures_and_unconfirmed_writes_are_distinct_in_both_locales() {
        use SystemOpsError::{CommandFailed, Io, PermissionDenied};
        let errors = [
            PermissionDenied("config-helper-unavailable".into()),
            PermissionDenied("config-authorization-cancelled".into()),
            PermissionDenied("config-authentication-failed".into()),
            CommandFailed("config-write-failed".into()),
            CommandFailed("config-readback-failed".into()),
            Io(ErrorKind::TimedOut.into()),
            Io(ErrorKind::AlreadyExists.into()),
            PermissionDenied("private-diagnostic".into()),
            CommandFailed("config-readback-failed private-diagnostic".into()),
            SystemOpsError::Validation("private-diagnostic".into()),
        ];
        for loc in UiLocale::ALL {
            let mut seen = HashSet::new();
            for (index, error) in errors.iter().enumerate() {
                let text = config_write_error_text(loc, error);
                assert!(seen.insert(text));
                assert!(!text.contains("private-diagnostic"));
                assert_eq!(text.is_ascii(), loc == UiLocale::EnUs);
                assert_eq!(outcome_uncertain(error), matches!(index, 4 | 5));
                assert_eq!(config_write_cancelled(error), index < 3 || index == 7);
            }
        }
    }
}
