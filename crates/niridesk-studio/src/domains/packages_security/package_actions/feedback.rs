//! Localized feedback for package previews, revalidation and Polkit results.
//! The only dynamic identifier allowed here is a validated dependent package name.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PackageError;

pub(in crate::domains::packages_security) fn message(loc: UiLocale, error: &PackageError) -> String {
    match error {
        PackageError::Invalid => tr(
            loc,
            "软件包或软件源名称无效。",
            "The package or repository name is invalid.",
        ),
        PackageError::Protected => tr(
            loc,
            "已保护系统核心软件包和内核，无法在这里卸载。",
            "Core system packages and kernels are protected.",
        ),
        PackageError::Changed => tr(
            loc,
            "软件包或依赖关系已变化，请重新查看清单。",
            "Packages or dependencies changed. Review the list again.",
        ),
        PackageError::RequiredBy(dep) => {
            return format!(
                "{} {dep}",
                tr(loc, "无法卸载，以下软件仍需要它", "Still required by")
            );
        }
        PackageError::Blocked => tr(
            loc,
            "无法确认更改范围，操作已停止。",
            "Could not verify the list of changes. No changes made.",
        ),
        PackageError::CacheEmpty => tr(
            loc,
            "没有需要清理的旧版本缓存。",
            "No old package archives to remove.",
        ),
        PackageError::CacheUnverified => tr(
            loc,
            "无法安全核对缓存目录或文件，已停止清理。",
            "Could not verify the cache directories or files. Cleanup stopped.",
        ),
        PackageError::CacheToolMissing => tr(
            loc,
            "可安装 pacman-contrib 以清理旧版本缓存。安装后需再次确认清理。",
            "Install pacman-contrib to review old archives. Cleanup needs separate confirmation.",
        ),
        PackageError::AlreadyInstalled => tr(
            loc,
            "所选软件已安装，正在刷新软件列表。",
            "Already installed. Refreshing the list.",
        ),
        PackageError::NeedsUpgrade => tr(
            loc,
            "需先完成系统更新，再安装这个软件。",
            "Update the system before installing this package.",
        ),
        PackageError::Repository => tr(
            loc,
            "软件源数据不完整或找不到软件包。可先在“仓库与滚更”中更新系统。",
            "Repository data is incomplete or the package is unavailable. Check Repos & Upgrade.",
        ),
        PackageError::SnapshotUnavailable => tr(
            loc,
            "未能确认根文件系统的快照配置，已停止。若接受无快照更新，请关闭快照选项并重新核对。",
            "Cannot verify the root snapshot setup. To proceed without a snapshot, turn off the option and review again.",
        ),
        PackageError::SnapshotListUnavailable => tr(
            loc,
            "当前账户无法读取根快照列表，更新未启动。请检查读取权限和快照服务状态。",
            "This account cannot list root snapshots. The upgrade did not start. Check read access and the snapshot service.",
        ),
        PackageError::SnapshotUnverified => tr(
            loc,
            "无法确认已创建根快照，未启动系统更新。",
            "Could not verify the root snapshot. The upgrade did not start.",
        ),
        PackageError::Unavailable => tr(
            loc,
            "软件包管理器或授权工具不可用。",
            "The package manager or authorization tool is unavailable.",
        ),
        PackageError::TimedOut => tr(
            loc,
            "操作超时，正在重新检查安装状态。",
            "Operation timed out. Rechecking installed packages.",
        ),
        PackageError::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        PackageError::Authorization => tr(
            loc,
            "授权失败或无法启动软件包管理器。",
            "Authorization failed or the package manager could not start.",
        ),
        PackageError::Failed => tr(
            loc,
            "操作失败，正在重新检查安装状态。",
            "Operation failed. Rechecking installed packages.",
        ),
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_feedback_localizes_failures_and_distinguishes_cancellation() {
        for e in [
            PackageError::Invalid,
            PackageError::Protected,
            PackageError::Changed,
            PackageError::RequiredBy("test-pkg".into()),
            PackageError::Blocked,
            PackageError::CacheEmpty,
            PackageError::CacheUnverified,
            PackageError::CacheToolMissing,
            PackageError::AlreadyInstalled,
            PackageError::NeedsUpgrade,
            PackageError::Repository,
            PackageError::SnapshotUnavailable,
            PackageError::SnapshotListUnavailable,
            PackageError::SnapshotUnverified,
            PackageError::Unavailable,
            PackageError::TimedOut,
            PackageError::Cancelled,
            PackageError::Authorization,
            PackageError::Failed,
        ] {
            assert!(niridesk_design::contains_cjk(&message(UiLocale::ZhCn, &e)));
            assert!(!niridesk_design::contains_cjk(&message(UiLocale::EnUs, &e)));
        }
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            assert_ne!(
                message(loc, &PackageError::Cancelled),
                message(loc, &PackageError::Authorization)
            );
        }
    }
}
