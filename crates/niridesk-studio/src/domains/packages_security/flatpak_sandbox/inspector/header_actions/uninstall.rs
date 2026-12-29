//! Irreversible Flatpak operations. Removal binds one explicit deployment.
//! Updates apply to all app-bearing installations from the reviewed list,
//! including their runtimes. User-data deletion is never offered here.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FlatpakAppInfo as App, FlatpakAppsReport as Report, FlatpakScope as Scope};
use std::collections::BTreeSet;

use super::super::super::helpers::scope_detail;
use super::Confirmation;
use super::launch_and_reset::identity;

pub(super) fn uninstall(app: &App, loc: UiLocale) -> Confirmation {
    let mut body = identity(app, loc);
    body.push_str("\n\n");
    body.push_str(tr(loc,"仅卸载此版本，保留应用数据和其他安装。卸载无法直接撤销。",
        "Only this version will be removed. App data and other installations are kept. Removal cannot be undone here."));
    if app.scope != Scope::User {
        body.push_str(tr(
            loc,
            "此操作影响所有用户，需要管理员授权。",
            " This affects all users and requires administrator approval.",
        ));
    }
    Confirmation {
        title: tr(loc, "卸载所选版本？", "Uninstall this version?"),
        body,
        accept: tr(loc, "卸载", "Uninstall"),
        destructive: true,
    }
}

pub(super) fn update(report: &Report, loc: UiLocale) -> Confirmation {
    let scopes: BTreeSet<_> = report.apps.iter().map(|a| &a.scope).collect();
    let mut body=tr(loc,"联网更新以下安装位置的全部应用和运行时，包括被筛选隐藏的应用。无法在此撤销。",
        "Download updates for all apps and runtimes in these installations, including filtered apps. This cannot be undone here.").to_string();
    for scope in scopes.iter().take(8) {
        body.push_str(&format!("\n• {}", scope_detail(scope, loc)))
    }
    if scopes.len() > 8 {
        body.push_str(&format!("\n… ({})", scopes.len()))
    }
    if scopes.iter().any(|s| **s != Scope::User) {
        body.push_str("\n\n");
        body.push_str(tr(
            loc,
            "系统级更新影响所有用户，需要管理员授权。",
            "System updates affect all users and require administrator approval.",
        ));
    }
    Confirmation {
        title: tr(loc, "更新全部应用和运行时？", "Update apps and runtimes?"),
        body,
        accept: tr(loc, "全部更新", "Update All"),
        destructive: false,
    }
}
