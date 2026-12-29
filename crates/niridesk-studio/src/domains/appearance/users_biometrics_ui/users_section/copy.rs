//! Localized group effects and closed failure categories. These messages
//! contain no raw utility diagnostics, authentication files or secrets.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{AccountError, GroupError};

pub(super) fn hint(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "仅列出本机可交互登录的候选账户。主组不可切换，授权后将复核账户是否锁定。",
        "Local interactive accounts only. Primary groups are fixed. Account locks are checked after authorization.",
    )
}

pub(super) fn sensitive(group: &str) -> bool {
    matches!(group, "wheel" | "docker" | "libvirt" | "input")
}

pub(super) fn effect(loc: UiLocale, group: &str) -> &'static str {
    match group {
        "wheel" => tr(
            loc,
            "按本机授权策略，此组可能授予系统管理员权限。移除成员需要由另一位本地管理员操作。",
            "Depending on local policy, this group can grant system administrator access. Only another local administrator can remove a member.",
        ),
        "docker" => tr(
            loc,
            "操作系统级容器服务可能取得整台主机的管理员权限。组内应用也会获得这种能力。",
            "Access to a system container daemon can grant root control of the host, including to apps run by this account.",
        ),
        "input" => tr(
            loc,
            "此组可能直接读取键盘、鼠标等设备的输入，包括敏感按键。",
            "This group can read input devices directly, including sensitive keystrokes.",
        ),
        "libvirt" => tr(
            loc,
            "此组可能管理虚拟机及其磁盘，并通过虚拟化服务访问主机资源。",
            "This group may control virtual machines, their disks and access to host resources.",
        ),
        "video" => tr(
            loc,
            "此组可直接访问部分显示或视频设备。",
            "This group can directly access some display or video devices.",
        ),
        "render" => tr(
            loc,
            "此组可访问图形渲染设备。",
            "This group grants access to graphics rendering devices.",
        ),
        "tss" => tr(
            loc,
            "此组可能直接访问可信平台模块。",
            "This group may grant direct access to the Trusted Platform Module.",
        ),
        _ => tr(loc, "此组不受支持。", "This group is unsupported."),
    }
}

pub(super) fn error_text(loc: UiLocale, error: GroupError) -> &'static str {
    match error {
        GroupError::Policy(policy) => match policy {
            AccountError::Unreadable => tr(
                loc,
                "无法安全读取本地账户文件。请刷新重试。",
                "Local account files could not be read safely. Refresh to retry.",
            ),
            AccountError::UnsupportedPolicy => tr(
                loc,
                "无法确认本机登录策略或账户来源。已暂停组权限修改。",
                "Cannot verify login policy or the local account source. Group changes are paused.",
            ),
            AccountError::Ambiguous => tr(
                loc,
                "本机有重复或无法识别的账户或组记录。已暂停修改。",
                "Duplicate or unrecognized local account or group records prevent changes.",
            ),
            AccountError::UnknownUser => tr(
                loc,
                "无法核对此账户的身份。请刷新后重试。",
                "Cannot verify this account. Refresh to retry.",
            ),
            AccountError::UnknownGroup => tr(
                loc,
                "本机未配置此组，或其身份无法核实。",
                "This group is missing or its local identity cannot be verified.",
            ),
            AccountError::PrimaryGroup => tr(
                loc,
                "这是账户的主组，不能在此移除。",
                "This is the primary group and cannot be removed here.",
            ),
            AccountError::LastAdministrator => tr(
                loc,
                "不能移除最后一位可核实的本地管理员。",
                "Cannot remove the last verifiable local administrator.",
            ),
            AccountError::OtherAdministratorRequired => tr(
                loc,
                "请从另一位本地管理员的账户移除此权限，以保留管理员访问权。",
                "Remove this access from a different local administrator account to keep administrator access.",
            ),
            AccountError::NoChange => tr(
                loc,
                "此组关系已是所选状态。",
                "This membership already has the selected state.",
            ),
            AccountError::Changed => tr(
                loc,
                "账户或用户组已变化，请重新核对。",
                "The account or group changed. Review the refreshed information.",
            ),
            AccountError::Unverified => tr(
                loc,
                "无法确认最终组权限，请刷新核对。",
                "Cannot confirm the final membership. Refresh and verify it.",
            ),
        },
        GroupError::MissingHelper => tr(
            loc,
            "缺少可信的账户管理组件，目前只能查看。",
            "The trusted account management component is unavailable. Viewing only.",
        ),
        GroupError::Cancelled => tr(
            loc,
            "已取消授权，未请求修改。",
            "Authorization was canceled. No change was requested.",
        ),
        GroupError::Denied => tr(
            loc,
            "身份验证失败或无权执行此操作。",
            "Authentication failed or this action is not permitted.",
        ),
        GroupError::Locked => tr(
            loc,
            "账户已锁定、已过期或登录状态无法核实。",
            "The account is locked, expired or its login status cannot be verified.",
        ),
        GroupError::PrivateState => tr(
            loc,
            "此组可能还有其他授权方式，或安全记录不一致。已停止修改。",
            "This group may allow alternate access or its security records disagree. The change was blocked.",
        ),
        GroupError::TimedOut => tr(
            loc,
            "操作超时，最终状态未确认。请刷新核对，避免重复操作。",
            "The request timed out. Refresh and check the final state before trying again.",
        ),
        GroupError::PartialChange => tr(
            loc,
            "组成员记录已变化，但授权状态未能完整确认。请核对最新记录。",
            "Membership changed but its full authorization state could not be verified. Check the latest records.",
        ),
        GroupError::Failed => tr(
            loc,
            "未能确认组权限更新。请核对刷新后的状态。",
            "Could not verify the group change. Check the refreshed state.",
        ),
    }
}
