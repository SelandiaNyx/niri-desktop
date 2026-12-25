//! Pure unit tests for `header_actions` copy formatting, badge mapping, and state predicates.
//!
//! - **Owns**: Display-server-free tests verifying exact `zh_CN` / `en_US` strings, badge tones,
//!   sensitivity matrices, `Update All` eligibility, and `(app_id, scope)` identity checks.
//! - **Does NOT own**: Live GTK button rendering or Flatpak subprocess execution.

use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppInfo, FlatpakAppsReport, FlatpakPermissions, FlatpakScope, SystemOpsError,
};

use super::action_helpers::{can_update_all, is_same_selected_app};
use super::card::{compute_button_sensitivities, format_app_detail_line, resolve_override_badge};
use super::launch_and_reset::{
    format_launch_result_toast, format_reset_dialog_copy, format_reset_result_toast,
};
use super::uninstall::{format_uninstall_dialog_copy, format_uninstall_result_toast};
use crate::domains::BadgeKind;

fn sample_app() -> FlatpakAppInfo {
    FlatpakAppInfo {
        app_id: "org.example.Demo".to_string(),
        name: "Demo App".to_string(),
        version: "1.2.3".to_string(),
        branch: "stable".to_string(),
        origin: "flathub".to_string(),
        scope: FlatpakScope::User,
        size: "120 MB".to_string(),
    }
}

#[test]
fn format_app_detail_line_joins_non_empty_fields() {
    let full = sample_app();
    assert_eq!(
        format_app_detail_line(&full),
        "org.example.Demo · 1.2.3 · flathub · 120 MB"
    );

    let minimal = FlatpakAppInfo {
        version: String::new(),
        origin: String::new(),
        size: String::new(),
        ..full
    };
    assert_eq!(format_app_detail_line(&minimal), "org.example.Demo");

    let partial = FlatpakAppInfo {
        version: String::new(),
        size: String::new(),
        ..sample_app()
    };
    assert_eq!(
        format_app_detail_line(&partial),
        "org.example.Demo · flathub"
    );
}

#[test]
fn resolve_override_badge_maps_all_states_bilingually() {
    assert_eq!(
        resolve_override_badge(None, UiLocale::ZhCn),
        (BadgeKind::Neutral, "读取中…")
    );
    assert_eq!(
        resolve_override_badge(None, UiLocale::EnUs),
        (BadgeKind::Neutral, "Loading...")
    );

    let default_perms = FlatpakPermissions::default();
    assert_eq!(
        resolve_override_badge(Some(&default_perms), UiLocale::ZhCn),
        (BadgeKind::Ok, "默认权限")
    );
    assert_eq!(
        resolve_override_badge(Some(&default_perms), UiLocale::EnUs),
        (BadgeKind::Ok, "Default")
    );

    let overridden = FlatpakPermissions {
        has_user_overrides: true,
        ..default_perms
    };
    assert_eq!(
        resolve_override_badge(Some(&overridden), UiLocale::ZhCn),
        (BadgeKind::Warn, "已覆写")
    );
    assert_eq!(
        resolve_override_badge(Some(&overridden), UiLocale::EnUs),
        (BadgeKind::Warn, "Overridden")
    );
}

#[test]
fn compute_button_sensitivities_respects_ro_busy_and_overrides() {
    let default_perms = FlatpakPermissions::default();
    let overridden = FlatpakPermissions {
        has_user_overrides: true,
        ..default_perms.clone()
    };

    assert_eq!(
        compute_button_sensitivities(true, false, Some(&overridden)),
        (false, false, false)
    );
    assert_eq!(
        compute_button_sensitivities(false, true, Some(&overridden)),
        (false, false, false)
    );
    assert_eq!(
        compute_button_sensitivities(false, false, None),
        (true, false, true)
    );
    assert_eq!(
        compute_button_sensitivities(false, false, Some(&default_perms)),
        (true, false, true)
    );
    assert_eq!(
        compute_button_sensitivities(false, false, Some(&overridden)),
        (true, true, true)
    );
}

#[test]
fn can_update_all_and_selection_identity_behave_accurately() {
    let empty_report = FlatpakAppsReport {
        flatpak_installed: true,
        apps: Vec::new(),
        error: None,
    };
    let populated = FlatpakAppsReport {
        flatpak_installed: true,
        apps: vec![sample_app()],
        error: None,
    };
    let missing = FlatpakAppsReport {
        flatpak_installed: false,
        apps: vec![sample_app()],
        error: None,
    };

    assert!(!can_update_all(true, &populated));
    assert!(!can_update_all(false, &empty_report));
    assert!(!can_update_all(false, &missing));
    assert!(can_update_all(false, &populated));

    let sel = ("org.example.Demo".to_string(), FlatpakScope::User);
    assert!(is_same_selected_app(
        Some(&sel),
        "org.example.Demo",
        FlatpakScope::User
    ));
    assert!(!is_same_selected_app(
        Some(&sel),
        "org.example.Demo",
        FlatpakScope::System
    ));
    assert!(!is_same_selected_app(
        Some(&sel),
        "org.other.App",
        FlatpakScope::User
    ));
    assert!(!is_same_selected_app(
        None,
        "org.example.Demo",
        FlatpakScope::User
    ));
}

#[test]
fn launch_reset_and_uninstall_copy_match_bilingual_contract() {
    let cmd_err = SystemOpsError::CommandFailed("boom".to_string());
    let denied = SystemOpsError::PermissionDenied("cancelled".to_string());

    assert_eq!(
        format_launch_result_toast("Demo App", None, UiLocale::ZhCn),
        "已启动 Flatpak 应用：Demo App"
    );
    assert_eq!(
        format_launch_result_toast("Demo App", None, UiLocale::EnUs),
        "Launched Demo App"
    );
    assert_eq!(
        format_launch_result_toast("Demo App", Some(&cmd_err), UiLocale::ZhCn),
        format!("启动失败：{cmd_err}")
    );
    assert_eq!(
        format_launch_result_toast("Demo App", Some(&cmd_err), UiLocale::EnUs),
        format!("Launch failed: {cmd_err}")
    );

    assert_eq!(
        format_reset_dialog_copy("Demo App", "org.example.Demo", UiLocale::ZhCn),
        (
            "重置 Demo App 的沙盒权限覆写？".to_string(),
            "将清除 org.example.Demo 的全部用户级沙盒覆写并恢复应用默认权限。".to_string(),
        )
    );
    assert_eq!(
        format_reset_dialog_copy("Demo App", "org.example.Demo", UiLocale::EnUs),
        (
            "Reset sandbox overrides for Demo App?".to_string(),
            "Clears all user sandbox overrides for org.example.Demo and restores defaults."
                .to_string(),
        )
    );
    assert_eq!(
        format_reset_result_toast("Demo App", None, UiLocale::ZhCn),
        "已重置 Demo App 的用户沙盒权限"
    );
    assert_eq!(
        format_reset_result_toast("Demo App", None, UiLocale::EnUs),
        "Reset sandbox overrides for Demo App"
    );
    assert_eq!(
        format_reset_result_toast("Demo App", Some(&cmd_err), UiLocale::ZhCn),
        format!("重置权限失败：{cmd_err}")
    );
    assert_eq!(
        format_reset_result_toast("Demo App", Some(&cmd_err), UiLocale::EnUs),
        format!("Reset failed: {cmd_err}")
    );

    assert_eq!(
        format_uninstall_dialog_copy(
            "Demo App",
            "org.example.Demo",
            FlatpakScope::System,
            UiLocale::ZhCn
        ),
        (
            "卸载 Flatpak 应用 Demo App？".to_string(),
            "将从系统范围卸载 Demo App (org.example.Demo)。".to_string(),
        )
    );
    assert_eq!(
        format_uninstall_dialog_copy(
            "Demo App",
            "org.example.Demo",
            FlatpakScope::User,
            UiLocale::EnUs
        ),
        (
            "Uninstall Flatpak app Demo App?".to_string(),
            "Uninstalls Demo App (org.example.Demo) from User scope.".to_string(),
        )
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", None, UiLocale::ZhCn),
        "已卸载 Flatpak 应用：Demo App"
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", None, UiLocale::EnUs),
        "Uninstalled Demo App"
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", Some(&denied), UiLocale::ZhCn),
        "已取消卸载授权，应用状态未变更。"
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", Some(&denied), UiLocale::EnUs),
        "Authorization cancelled; Flatpak app unchanged."
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", Some(&cmd_err), UiLocale::ZhCn),
        format!("卸载失败：{cmd_err}")
    );
    assert_eq!(
        format_uninstall_result_toast("Demo App", Some(&cmd_err), UiLocale::EnUs),
        format!("Uninstall failed: {cmd_err}")
    );
}
