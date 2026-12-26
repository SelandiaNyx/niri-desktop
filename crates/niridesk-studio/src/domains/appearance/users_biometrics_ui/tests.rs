//! Display-free unit tests for `users_biometrics_ui` pure guards and bilingual copy helpers.
//!
//! - **What this file owns**: Verifying `CURATED_GROUPS`, last-`wheel`-admin lockout logic,
//!   and bilingual `zh_CN`/`en_US` confirmation/summary/toast copy.
//! - **Does NOT own**: Live GTK widget tests, D-Bus `fprintd` probes, or Polkit execution.

use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{FprintdPosture, ManagedUserAccount};

use super::fprintd_section::{
    format_fprintd_summary, format_pam_failed_toast, format_pam_updated_toast,
};
use super::locale_section::format_locale_failed_toast;
use super::sanitize::{
    MAX_ERROR_CHARS, MAX_USERNAME_CHARS, sanitize_display_text, sanitize_field_or_fallback,
};
use super::users_section::{
    CURATED_GROUPS, count_wheel_admins, format_group_confirm_body, format_group_failed_toast,
    format_shell_subtitle, format_user_row_title, is_locked_last_wheel,
};

fn sample_user(username: &str, uid: u32, groups: &[&str]) -> ManagedUserAccount {
    ManagedUserAccount {
        username: username.to_string(),
        uid,
        gid: uid,
        gecos: String::new(),
        home: format!("/home/{username}"),
        shell: "/bin/bash".to_string(),
        groups: groups.iter().map(|g| (*g).to_string()).collect(),
    }
}

#[test]
fn curated_groups_and_last_wheel_lockout_behave_safely() {
    assert_eq!(
        CURATED_GROUPS,
        &["wheel", "video", "input", "render", "docker", "libvirt", "tss"]
    );

    let single_admin = vec![
        sample_user("alice", 1000, &["wheel", "video"]),
        sample_user("bob", 1001, &["video"]),
    ];
    assert_eq!(count_wheel_admins(&single_admin), 1);
    assert!(is_locked_last_wheel("wheel", true, 1));
    assert!(is_locked_last_wheel("wheel", true, 0));
    assert!(!is_locked_last_wheel("wheel", false, 1));
    assert!(!is_locked_last_wheel("video", true, 1));

    let dual_admin = vec![
        sample_user("alice", 1000, &["wheel"]),
        sample_user("bob", 1001, &["wheel"]),
    ];
    assert_eq!(count_wheel_admins(&dual_admin), 2);
    assert!(!is_locked_last_wheel("wheel", true, 2));
}

#[test]
fn group_confirm_body_matches_exact_bilingual_copy() {
    assert_eq!(
        format_group_confirm_body(UiLocale::ZhCn, "alice", "docker", true),
        "确认将账户 alice 加入用户组 docker？"
    );
    assert_eq!(
        format_group_confirm_body(UiLocale::ZhCn, "alice", "docker", false),
        "确认将账户 alice 移出用户组 docker？"
    );
    assert_eq!(
        format_group_confirm_body(UiLocale::EnUs, "alice", "docker", true),
        "Add user alice to group docker?"
    );
    assert_eq!(
        format_group_confirm_body(UiLocale::EnUs, "alice", "docker", false),
        "Remove user alice from group docker?"
    );
}

#[test]
fn fprintd_summary_and_pam_toasts_cover_all_states_in_both_locales() {
    let ready = FprintdPosture {
        fprintd_available: true,
        enrolled_fingers: vec!["right-index".to_string(), "left-thumb".to_string()],
        pam_module_installed: true,
        lock_pam_enabled: true,
        greetd_pam_enabled: false,
        polkit_pam_enabled: false,
    };
    assert_eq!(
        format_fprintd_summary(UiLocale::ZhCn, &ready),
        "fprintd 已就绪，已录入 2 枚指纹。PAM 模块：已安装"
    );
    assert_eq!(
        format_fprintd_summary(UiLocale::EnUs, &ready),
        "fprintd ready (2 enrolled fingers). PAM module: installed"
    );

    let missing = FprintdPosture {
        fprintd_available: false,
        enrolled_fingers: Vec::new(),
        pam_module_installed: false,
        lock_pam_enabled: false,
        greetd_pam_enabled: false,
        polkit_pam_enabled: false,
    };
    assert_eq!(
        format_fprintd_summary(UiLocale::ZhCn, &missing),
        "未检测到活跃的 fprintd 指纹服务。PAM 模块：未安装"
    );
    assert_eq!(
        format_fprintd_summary(UiLocale::EnUs, &missing),
        "No active fprintd reader detected. PAM module: missing"
    );

    assert_eq!(
        format_pam_updated_toast(UiLocale::ZhCn, "niridesk-lock"),
        "已更新 niridesk-lock 的 fprintd PAM 配置。"
    );
    assert_eq!(
        format_pam_updated_toast(UiLocale::EnUs, "niridesk-lock"),
        "Updated fprintd PAM setting for niridesk-lock."
    );
    assert_eq!(
        format_pam_failed_toast(UiLocale::ZhCn, &"denied"),
        "更新 PAM 失败：denied"
    );
    assert_eq!(
        format_pam_failed_toast(UiLocale::EnUs, &"denied"),
        "Failed updating PAM: denied"
    );
}

#[test]
fn sanitize_strips_all_17_bidi_invisible_and_controls_before_collapsing() {
    let all_17 = concat!(
        "\u{061C}",
        "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
        "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
        "\u{2060}",
        "\u{2066}\u{2067}\u{2068}\u{2069}",
        "\u{FEFF}",
    );
    assert_eq!(all_17.chars().count(), 17);
    assert_eq!(sanitize_display_text(all_17, 64), "");
    assert_eq!(
        sanitize_field_or_fallback(all_17, MAX_USERNAME_CHARS),
        "—"
    );

    let hostile = format!("  \u{202E}alice\r\n\t\u{00A0}\u{3000}{all_17}smith\x00\x07\x1b  ");
    assert_eq!(sanitize_display_text(&hostile, 64), "alice smith");
    assert_eq!(sanitize_display_text("alice", 0), "");
    assert_eq!(sanitize_display_text("alice", 1), "…");
    assert_eq!(sanitize_display_text("abc   defgh", 5), "abc…");
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
}

#[test]
fn user_row_dialogs_and_error_toasts_sanitize_hostile_inputs() {
    assert_eq!(format_user_row_title("alice", 1000), "alice (UID 1000)");
    assert_eq!(
        format_user_row_title(" \u{202E}alice\r\n\u{200B}doe\x07 ", 1001),
        "alice doe (UID 1001)"
    );
    assert_eq!(format_user_row_title("\u{202E}\x00\u{FEFF}", 1002), "— (UID 1002)");

    assert_eq!(format_shell_subtitle(""), None);
    assert_eq!(
        format_shell_subtitle("/bin/\u{202E}bash\r\n\u{200B}"),
        Some("/bin/bash".to_string())
    );
    assert_eq!(
        format_shell_subtitle("\u{2066}\x07\u{FEFF}"),
        Some("—".to_string())
    );

    assert_eq!(
        format_group_confirm_body(UiLocale::ZhCn, "\u{202E}bob\n\u{200B}", "wh\u{2060}eel", true),
        "确认将账户 bob 加入用户组 wheel？"
    );
    assert_eq!(
        format_pam_updated_toast(UiLocale::EnUs, "greetd\u{202E}\x07\u{FEFF}"),
        "Updated fprintd PAM setting for greetd."
    );
    assert_eq!(
        format_pam_failed_toast(UiLocale::ZhCn, &"\u{202E}\x00\u{200B}"),
        "更新 PAM 失败：未知错误"
    );
    assert_eq!(
        format_group_failed_toast(UiLocale::EnUs, &"denied\r\n\u{202E}now"),
        "Failed updating group membership: denied now"
    );
    assert_eq!(
        format_locale_failed_toast(UiLocale::ZhCn, &"\u{2066}\x1b\u{FEFF}"),
        "保存系统语言与 TTY 配置失败：未知错误"
    );

    let long_err = "e".repeat(MAX_ERROR_CHARS + 40);
    let rendered = format_group_failed_toast(UiLocale::EnUs, &long_err);
    let detail = rendered
        .strip_prefix("Failed updating group membership: ")
        .unwrap_or_default();
    assert_eq!(detail.chars().count(), MAX_ERROR_CHARS);
    assert!(detail.ends_with('…'));
}
