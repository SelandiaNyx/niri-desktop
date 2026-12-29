//! Confirmation copy for a pinned launch and reversible per-user edits.
//! The installation applies to launching. Permission changes affect the
//! same app ID on every branch for this account.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAction as Action, FlatpakAppInfo as App, FlatpakPermission as Permission,
};

use super::super::super::helpers::{
    flatpak_permission_meta, sanitize_flatpak_single_line, target_label,
};
use super::Confirmation;

pub(super) fn identity(app: &App, loc: UiLocale) -> String {
    let name = sanitize_flatpak_single_line(&app.name, 128);
    let id = sanitize_flatpak_single_line(&app.app_id, 255);
    format!("{name}\n{id}\n{} · {}", target_label(app, loc), app.active)
}

fn impact(action: Action, redo: bool, loc: UiLocale) -> (&'static str, String, &'static str, bool) {
    match action {
        Action::Set(perm,on)=>{
            let (_,name,desc)=flatpak_permission_meta(perm,loc);
            let label=if on{tr(loc,"允许","Allow")}else{tr(loc,"关闭","Disable")};
            let warning=if on&&matches!(perm,Permission::FsHome|Permission::FsHost) {
                tr(loc,"将授予读写权限。","This grants read and write access.")
            }else if !on{tr(loc,"相关功能可能无法使用。","Some features may stop working.")}else{""};
            (tr(loc,"更改沙盒权限？","Change sandbox permission?"),
                format!("{name} → {label}\n{desc}\n{warning}"),label,
                on && matches!(perm,Permission::AllDevices|Permission::FsHome|Permission::FsHost|Permission::X11))
        }
        Action::Reset=>(tr(loc,"重置这些权限？","Reset these permissions?"),
            tr(loc,"移除面板中十项权限的个人设置。保留其他路径、环境变量和通信规则。",
                "Remove your overrides for the ten switches. Keep custom paths, environment variables and bus rules.").into(),tr(loc,"重置","Reset"),true),
        Action::Undo=>{
            let (title,label)=if redo{(tr(loc,"重做权限更改？","Redo permission change?"),tr(loc,"重做","Redo"))}
                else{(tr(loc,"撤销权限更改？","Undo permission change?"),tr(loc,"撤销","Undo"))};
            (title,tr(loc,"恢复上次保存的权限快照。如果设置已被其他程序修改，将停止恢复。",
                "Restore the saved permission snapshot. A newer external edit will stop the restore.").into(),label,false)
        }
        _=>(tr(loc,"启动此版本？","Launch this version?"),
            tr(loc,"使用此安装位置、分支和当前权限。","Use this installation, branch and current permissions.").into(),tr(loc,"启动","Launch"),false),
    }
}

pub(super) fn confirmation(
    app: &App,
    peers: &[App],
    action: Action,
    redo: bool,
    loc: UiLocale,
) -> Confirmation {
    let (title, description, accept, destructive) = impact(action, redo, loc);
    let mut body = format!("{}\n\n{}", identity(app, loc), description.trim());
    if action != Action::Launch {
        let n = peers.len();
        let scope = match loc {
            UiLocale::ZhCn => {
                format!("仅更改当前账户的权限，影响此应用的全部 {n} 个安装。重新启动应用后生效。")
            }
            UiLocale::EnUs => format!(
                "For your account only, across all {n} installations of this app. Restart the app to apply."
            ),
        };
        body.push_str(&format!("\n\n{scope}"));
        if n > 1 {
            for peer in peers.iter().take(5) {
                body.push_str(&format!("\n• {}", target_label(peer, loc)))
            }
            if n > 5 {
                body.push_str("\n…")
            }
        }
    }
    Confirmation {
        title,
        body,
        accept,
        destructive,
    }
}

pub(super) fn launch_message(new_instance: bool, loc: UiLocale) -> &'static str {
    if new_instance {
        tr(
            loc,
            "已检测到此版本的新实例。",
            "A new instance of this version was detected.",
        )
    } else {
        tr(
            loc,
            "已发送启动请求，未确认新实例。应用可能复用了现有窗口。",
            "Launch requested. No new instance was confirmed. The app may have reused a window.",
        )
    }
}

/// Report observed switches after re-reading the effective context. Removing
/// an explicit rule may leave its inherited value unchanged.
pub(super) fn changed_permissions(
    before: Option<&niridesk_sys::FlatpakPermissions>,
    after: &niridesk_sys::FlatpakPermissions,
    loc: UiLocale,
) -> String {
    let mut message = tr(
        loc,
        "已核实权限设置。重新启动应用后生效。",
        "Permissions verified. Restart the app to apply them.",
    )
    .to_string();
    if let Some(before) = before {
        let toggled: Vec<_> = Permission::ALL
            .into_iter()
            .filter(|p| before.value(*p) != after.value(*p))
            .collect();
        let state = |active| {
            if active {
                tr(loc, "开启", "On")
            } else {
                tr(loc, "关闭", "Off")
            }
        };
        if let [permission] = toggled.as_slice() {
            let (_, label, _) = flatpak_permission_meta(*permission, loc);
            message = format!(
                "{label}  {} → {}  {message}",
                state(before.value(*permission)),
                state(after.value(*permission))
            );
        } else if !toggled.is_empty() {
            let count = toggled.len();
            let summary = match loc {
                UiLocale::ZhCn => format!("已变更 {count} 项权限。"),
                UiLocale::EnUs => format!("{count} permissions changed."),
            };
            message = format!("{summary} {message}");
        }
    }
    message
}
