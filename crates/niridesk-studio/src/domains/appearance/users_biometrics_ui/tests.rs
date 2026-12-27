//! Display-free unit tests for `users_biometrics_ui` pure guards and bilingual copy helpers.
//!
//! - **What this file owns**: Verifying `CURATED_GROUPS`, last-`wheel`-admin lockout logic,
//!   canonical 17 Unicode Bidi / 65 control-char / Unicode whitespace sanitization, truncation
//!   boundaries, and bilingual `zh_CN`/`en_US` confirmation/summary/toast copy.
//! - **Does NOT own**: Live GTK widget tests, D-Bus `fprintd` probes, or Polkit execution.

use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{FprintdPosture, ManagedUserAccount};

use super::fprintd_section::{
    format_fprintd_summary, format_pam_failed_toast, format_pam_updated_toast,
};
use super::locale_section::format_locale_failed_toast;
use super::sanitize::{
    EMPTY_FIELD_FALLBACK, MAX_ERROR_CHARS, MAX_GROUP_CHARS, MAX_SERVICE_CHARS, MAX_SHELL_CHARS,
    MAX_USERNAME_CHARS, sanitize_display_text, sanitize_field_or_fallback,
};
use super::users_section::{
    CURATED_GROUPS, count_wheel_admins, format_group_confirm_body, format_group_failed_toast,
    format_shell_subtitle, format_user_row_title, is_locked_last_wheel,
};

/// Canonical 17 Unicode Bidi / zero-width / BOM format code points.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control Unicode `is_whitespace()` scalars (the other 6 are C0/C1 controls).
const NON_CONTROL_UNICODE_WS: [char; 19] = [
    '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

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

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

#[test]
fn curated_groups_and_last_wheel_lockout_behave_safely() {
    assert_eq!(
        CURATED_GROUPS,
        &["wheel", "video", "input", "render", "docker", "libvirt", "tss"]
    );
    assert_eq!(count_wheel_admins(&[]), 0);

    let single_admin = vec![
        sample_user("alice", 1000, &["wheel", "wheel", "video"]),
        sample_user("bob", 1001, &["WHEEL", "wheel ", "video"]),
    ];
    // Duplicate `wheel` on one account counts once; case/whitespace mismatches do not match.
    assert_eq!(count_wheel_admins(&single_admin), 1);
    assert!(is_locked_last_wheel("wheel", true, 1));
    assert!(is_locked_last_wheel("wheel", true, 0));
    assert!(!is_locked_last_wheel("wheel", false, 0));
    assert!(!is_locked_last_wheel("wheel", false, 1));
    assert!(!is_locked_last_wheel("video", true, 1));
    assert!(!is_locked_last_wheel("wheel", true, usize::MAX));

    let dual_admin = vec![
        sample_user("alice", 1000, &["wheel"]),
        sample_user("bob", 1001, &["wheel"]),
    ];
    assert_eq!(count_wheel_admins(&dual_admin), 2);
    assert!(!is_locked_last_wheel("wheel", true, 2));
}

#[test]
fn group_confirm_body_matches_exact_bilingual_copy_and_truncates() {
    assert_eq!(
        format_group_confirm_body(UiLocale::ZhCn, "alice", "docker", true),
        "确认将账户 alice 加入用户组 docker？"
    );
    assert_eq!(
        format_group_confirm_body(UiLocale::ZhCn, "alice", "docker", false),
        "确认将账户 alice 移出用户组 docker？"
    );
    let en_add = format_group_confirm_body(UiLocale::EnUs, "alice", "docker", true);
    let en_rem = format_group_confirm_body(UiLocale::EnUs, "alice", "docker", false);
    assert_eq!(en_add, "Add user alice to group docker?");
    assert_eq!(en_rem, "Remove user alice from group docker?");
    assert!(!contains_cjk(&en_add) && !contains_cjk(&en_rem));

    // Empty / Bidi-only identifiers fall back cleanly to `EMPTY_FIELD_FALLBACK`.
    assert_eq!(
        format_group_confirm_body(UiLocale::EnUs, "", "\u{202E}\x07", true),
        format!("Add user {EMPTY_FIELD_FALLBACK} to group {EMPTY_FIELD_FALLBACK}?")
    );

    // Over-long username / group respect MAX_USERNAME_CHARS / MAX_GROUP_CHARS.
    let long_user = "u".repeat(MAX_USERNAME_CHARS + 10);
    let long_group = "g".repeat(MAX_GROUP_CHARS + 10);
    let rendered = format_group_confirm_body(UiLocale::EnUs, &long_user, &long_group, true);
    assert!(rendered.contains(&format!("{}…", "u".repeat(MAX_USERNAME_CHARS - 1))));
    assert!(rendered.contains(&format!("{}…", "g".repeat(MAX_GROUP_CHARS - 1))));
}

#[test]
fn fprintd_summary_and_pam_toasts_cover_all_states_in_both_locales() {
    let cases = [
        (
            FprintdPosture {
                fprintd_available: true,
                enrolled_fingers: vec!["right-index".to_string(), "left-thumb".to_string()],
                pam_module_installed: true,
                lock_pam_enabled: true,
                greetd_pam_enabled: false,
                polkit_pam_enabled: false,
            },
            "fprintd 已就绪，已录入 2 枚指纹。PAM 模块：已安装",
            "fprintd ready (2 enrolled fingers). PAM module: installed",
        ),
        (
            FprintdPosture {
                fprintd_available: true,
                enrolled_fingers: Vec::new(),
                pam_module_installed: false,
                lock_pam_enabled: false,
                greetd_pam_enabled: false,
                polkit_pam_enabled: false,
            },
            "fprintd 已就绪，已录入 0 枚指纹。PAM 模块：未安装",
            "fprintd ready (0 enrolled fingers). PAM module: missing",
        ),
        (
            FprintdPosture {
                fprintd_available: false,
                enrolled_fingers: vec!["left-index".to_string()],
                pam_module_installed: true,
                lock_pam_enabled: true,
                greetd_pam_enabled: true,
                polkit_pam_enabled: true,
            },
            "未检测到活跃的 fprintd 指纹服务。PAM 模块：已安装",
            "No active fprintd reader detected. PAM module: installed",
        ),
        (
            FprintdPosture {
                fprintd_available: false,
                enrolled_fingers: Vec::new(),
                pam_module_installed: false,
                lock_pam_enabled: false,
                greetd_pam_enabled: false,
                polkit_pam_enabled: false,
            },
            "未检测到活跃的 fprintd 指纹服务。PAM 模块：未安装",
            "No active fprintd reader detected. PAM module: missing",
        ),
    ];

    for (posture, expected_zh, expected_en) in &cases {
        assert_eq!(format_fprintd_summary(UiLocale::ZhCn, posture), *expected_zh);
        let en = format_fprintd_summary(UiLocale::EnUs, posture);
        assert_eq!(en, *expected_en);
        assert!(!contains_cjk(&en));
    }

    assert_eq!(
        format_pam_updated_toast(UiLocale::ZhCn, "niridesk-lock"),
        "已更新 niridesk-lock 的 fprintd PAM 配置。"
    );
    assert_eq!(
        format_pam_updated_toast(UiLocale::EnUs, "niridesk-lock"),
        "Updated fprintd PAM setting for niridesk-lock."
    );
    assert_eq!(
        format_pam_updated_toast(UiLocale::EnUs, "\u{202E}\x07"),
        format!("Updated fprintd PAM setting for {EMPTY_FIELD_FALLBACK}.")
    );
    let long_svc = "s".repeat(MAX_SERVICE_CHARS + 5);
    let svc_toast = format_pam_updated_toast(UiLocale::EnUs, &long_svc);
    assert!(svc_toast.contains(&format!("{}…", "s".repeat(MAX_SERVICE_CHARS - 1))));

    assert_eq!(
        format_pam_failed_toast(UiLocale::ZhCn, &"denied"),
        "更新 PAM 失败：denied"
    );
    assert_eq!(
        format_pam_failed_toast(UiLocale::EnUs, &"denied"),
        "Failed updating PAM: denied"
    );
    assert_eq!(
        format_pam_failed_toast(UiLocale::EnUs, &"\u{202E}\x00"),
        "Failed updating PAM: unknown error"
    );
}

#[test]
fn sanitize_strips_all_17_bidi_65_controls_and_unicode_whitespace() {
    let all_17: String = CANONICAL_17_BIDI.into_iter().collect();
    assert_eq!(all_17.chars().count(), 17);
    assert_eq!(sanitize_display_text(&all_17, 64), "");
    assert_eq!(
        sanitize_field_or_fallback(&all_17, MAX_USERNAME_CHARS),
        EMPTY_FIELD_FALLBACK
    );

    // Each of the 17 Bidi/invisible scalars stripped individually without fusing neighbors.
    for ch in CANONICAL_17_BIDI {
        let s = format!("a{ch}b");
        assert_eq!(sanitize_display_text(&s, 64), "ab", "failed on U+{:04X}", ch as u32);
    }

    // All 65 control chars: 6 whitespace-controls collapse to `' '`, 59 others stripped silently.
    let mut ctrl_count = 0_usize;
    for code in (0x0000_u32..=0x001F).chain([0x007F]).chain(0x0080..=0x009F) {
        let ch = char::from_u32(code).expect("valid control scalar");
        assert!(ch.is_control());
        ctrl_count += 1;
        let s = format!("x{ch}y");
        let expected = if ch.is_whitespace() { "x y" } else { "xy" };
        assert_eq!(
            sanitize_display_text(&s, 64),
            expected,
            "control U+{code:04X}"
        );
    }
    assert_eq!(ctrl_count, 65);

    // All 19 non-control Unicode whitespace chars fold to single ASCII space and trim outer edges.
    for ws in NON_CONTROL_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control());
        let s = format!("{ws}alice{ws}{ws}doe{ws}");
        assert_eq!(
            sanitize_display_text(&s, 64),
            "alice doe",
            "unicode ws U+{:04X}",
            ws as u32
        );
    }

    let hostile = format!("  \u{202E}alice\r\n\t\u{00A0}\u{3000}{all_17}smith\x00\x07\x1b  ");
    assert_eq!(sanitize_display_text(&hostile, 64), "alice smith");
    assert_eq!(sanitize_display_text("alice", 0), "");
    assert_eq!(sanitize_field_or_fallback("alice", 0), EMPTY_FIELD_FALLBACK);
    assert_eq!(sanitize_display_text("alice", 1), "…");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("abc   defgh", 5), "abc…");
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("🎵🔥✨🎉", 3), "🎵🔥…");
}

#[test]
fn user_row_dialogs_and_error_toasts_sanitize_hostile_inputs_and_caps() {
    assert_eq!(format_user_row_title("alice", 0), "alice (UID 0)");
    assert_eq!(format_user_row_title("alice", u32::MAX), format!("alice (UID {})", u32::MAX));
    assert_eq!(
        format_user_row_title(" \u{202E}alice\r\n\u{200B}doe\x07 ", 1001),
        "alice doe (UID 1001)"
    );
    assert_eq!(
        format_user_row_title("\u{202E}\x00\u{FEFF}", 1002),
        format!("{EMPTY_FIELD_FALLBACK} (UID 1002)")
    );

    assert_eq!(format_shell_subtitle(""), None);
    assert_eq!(
        format_shell_subtitle("/bin/\u{202E}bash\r\n\u{200B}"),
        Some("/bin/bash".to_string())
    );
    // NOTE: `format_shell_subtitle` checks `shell.is_empty()` before sanitizing, so whitespace-only
    // or Bidi-only non-empty strings yield `Some("—")` rather than `None`.
    assert_eq!(
        format_shell_subtitle("\u{2066}\x07\u{FEFF}"),
        Some(EMPTY_FIELD_FALLBACK.to_string())
    );
    let exact_shell = format!("/{}", "a".repeat(MAX_SHELL_CHARS - 1));
    assert_eq!(format_shell_subtitle(&exact_shell), Some(exact_shell.clone()));
    let long_shell = format!("{exact_shell}z");
    let truncated_shell = format_shell_subtitle(&long_shell).expect("truncated shell");
    assert_eq!(truncated_shell.chars().count(), MAX_SHELL_CHARS);
    assert!(truncated_shell.ends_with('…'));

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
        format_group_failed_toast(UiLocale::ZhCn, &"   \t\u{200B}"),
        "更新用户组权限失败：未知错误"
    );
    assert_eq!(
        format_locale_failed_toast(UiLocale::ZhCn, &"\u{2066}\x1b\u{FEFF}"),
        "保存系统语言与 TTY 配置失败：未知错误"
    );
    assert_eq!(
        format_locale_failed_toast(UiLocale::EnUs, &"\u{2066}\x1b\u{FEFF}"),
        "Failed saving locale.conf and vconsole.conf: unknown error"
    );

    let exact_err = "e".repeat(MAX_ERROR_CHARS);
    assert_eq!(
        format_group_failed_toast(UiLocale::EnUs, &exact_err),
        format!("Failed updating group membership: {exact_err}")
    );
    let long_err = "e".repeat(MAX_ERROR_CHARS + 40);
    let rendered = format_group_failed_toast(UiLocale::EnUs, &long_err);
    let detail = rendered
        .strip_prefix("Failed updating group membership: ")
        .unwrap_or_default();
    assert_eq!(detail.chars().count(), MAX_ERROR_CHARS);
    assert!(detail.ends_with('…'));
    assert!(!detail.ends_with(" …"));
}
