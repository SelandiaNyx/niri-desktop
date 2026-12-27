//! Display-free unit tests for `users_biometrics_ui` pure guards and bilingual copy helpers.
//!
//! - **What this file owns**: Verifying `CURATED_GROUPS`, last-`wheel`-admin lockout logic,
//!   canonical 17 Unicode Bidi / 65 C0+C1 control-char / 19 non-control Unicode whitespace
//!   (1 ASCII + 18 non-ASCII) sanitization, overflow/saturation and truncation boundaries,
//!   `trigger_refresh` weak-slot lifecycle, and bilingual `zh_CN`/`en_US` confirmation, summary,
//!   and toast copy hygiene.
//! - **Does NOT own**: Live GTK widget tests, D-Bus `fprintd` probes, or Polkit execution.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt;
use std::rc::Rc;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{FprintdPosture, ManagedUserAccount};

use super::fprintd_section::{
    format_fprintd_summary, format_pam_failed_toast, format_pam_updated_toast,
};
use super::locale_section::format_locale_failed_toast;
use super::sanitize::{
    EMPTY_FIELD_FALLBACK, MAX_ERROR_CHARS, MAX_GROUP_CHARS, MAX_SERVICE_CHARS, MAX_SHELL_CHARS,
    MAX_USERNAME_CHARS, format_error_toast, sanitize_display_text, sanitize_field_or_fallback,
};
use super::users_section::{
    CURATED_GROUPS, count_wheel_admins, format_group_confirm_body, format_group_failed_toast,
    format_shell_subtitle, format_user_row_title, is_locked_last_wheel,
};
use super::{RefreshSlot, trigger_refresh};

/// Canonical 17 Unicode Bidi / zero-width / BOM format code points.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control Unicode `is_whitespace()` scalars: ASCII `U+0020` plus 18 non-ASCII spaces
/// (the other 6 Unicode `White_Space` code points are C0/C1 controls).
const NON_CONTROL_UNICODE_WS: [char; 19] = [
    '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const BOTH_LOCALES: [(UiLocale, DesignLocale); 2] = [
    (UiLocale::ZhCn, DesignLocale::ZhCn),
    (UiLocale::EnUs, DesignLocale::EnUs),
];

struct RawDisplay<'a>(&'a str);

impl fmt::Display for RawDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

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
    s.chars().any(|c| {
        matches!(
            c,
            '\u{3000}'..='\u{303F}'
                | '\u{3400}'..='\u{4DBF}'
                | '\u{4E00}'..='\u{9FFF}'
                | '\u{F900}'..='\u{FAFF}'
                | '\u{FF00}'..='\u{FFEF}'
        )
    })
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || CANONICAL_17_BIDI.contains(&c))
}

#[test]
fn unicode_fixture_sets_match_exact_canonical_counts() {
    let bidi_set: HashSet<char> = CANONICAL_17_BIDI.into_iter().collect();
    assert_eq!(bidi_set.len(), 17);
    assert!(CANONICAL_17_BIDI.iter().all(|c| !c.is_whitespace()));

    let mut ctrl_ws = 0_usize;
    let mut ctrl_non_ws = 0_usize;
    for code in (0x0000_u32..=0x001F).chain([0x007F]).chain(0x0080..=0x009F) {
        let ch = char::from_u32(code).expect("valid control scalar");
        assert!(ch.is_control());
        if ch.is_whitespace() {
            ctrl_ws += 1;
        } else {
            ctrl_non_ws += 1;
        }
    }
    assert_eq!(ctrl_ws, 6);
    assert_eq!(ctrl_non_ws, 59);
    assert_eq!(ctrl_ws + ctrl_non_ws, 65);

    let ws_set: HashSet<char> = NON_CONTROL_UNICODE_WS.into_iter().collect();
    assert_eq!(ws_set.len(), 19);
    assert_eq!(
        NON_CONTROL_UNICODE_WS.iter().filter(|c| **c != ' ').count(),
        18
    );
    assert!(
        NON_CONTROL_UNICODE_WS
            .iter()
            .all(|c| c.is_whitespace() && !c.is_control())
    );
}

#[test]
fn curated_groups_and_last_wheel_lockout_behave_safely() {
    assert_eq!(
        CURATED_GROUPS,
        &[
            "wheel", "video", "input", "render", "docker", "libvirt", "tss"
        ]
    );
    let mut unique = HashSet::new();
    for &grp in CURATED_GROUPS {
        assert!(unique.insert(grp), "duplicate curated group: {grp}");
        assert!(!grp.is_empty());
        assert!(grp.chars().all(|c| c.is_ascii_lowercase()));
    }
    assert_eq!(count_wheel_admins(&[]), 0);

    let empty_groups = vec![sample_user("nobody_user", 1005, &[])];
    assert_eq!(count_wheel_admins(&empty_groups), 0);

    let single_admin = vec![
        sample_user("alice", 1000, &["wheel", "wheel", "video"]),
        sample_user(
            "bob",
            1001,
            &["WHEEL", "wheel ", " wheel", "\u{200B}wheel", "video"],
        ),
    ];
    // Duplicate `wheel` on one account counts once; case/whitespace/Bidi mismatches do not match.
    assert_eq!(count_wheel_admins(&single_admin), 1);
    assert!(is_locked_last_wheel("wheel", true, 1));
    assert!(is_locked_last_wheel("wheel", true, 0));
    assert!(!is_locked_last_wheel("wheel", false, 0));
    assert!(!is_locked_last_wheel("wheel", false, 1));
    assert!(!is_locked_last_wheel("wheel", true, usize::MAX));

    for &grp in CURATED_GROUPS {
        if grp != "wheel" {
            assert!(!is_locked_last_wheel(grp, true, 0));
            assert!(!is_locked_last_wheel(grp, true, 1));
        }
    }
    // Non-exact `wheel` spellings are not treated as the protected admin group.
    for variant in ["WHEEL", "wheel ", " wheel", "\u{202E}wheel", ""] {
        assert!(!is_locked_last_wheel(variant, true, 1));
    }

    let boundary_admins = vec![
        sample_user("root_like", 0, &["wheel"]),
        sample_user("max_uid", u32::MAX, &["wheel"]),
    ];
    assert_eq!(count_wheel_admins(&boundary_admins), 2);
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

    for (ipc_loc, des_loc) in BOTH_LOCALES {
        for add in [true, false] {
            let msg = format_group_confirm_body(ipc_loc, EMPTY_FIELD_FALLBACK, EMPTY_FIELD_FALLBACK, add);
            assert_eq!(validate_single_language_copy(des_loc, &msg), Ok(()));
            assert!(!has_control_or_bidi(&msg));
        }
        // `en_US` copy stays single-language even with arbitrary runtime ASCII identifiers.
        if ipc_loc == UiLocale::EnUs {
            for add in [true, false] {
                let msg = format_group_confirm_body(ipc_loc, "alice", "docker", add);
                assert_eq!(validate_single_language_copy(des_loc, &msg), Ok(()));
                assert!(!has_control_or_bidi(&msg));
            }
        }
    }

    // Empty, whitespace-only, all-17-Bidi, and control-only identifiers fall back cleanly.
    let all_17: String = CANONICAL_17_BIDI.into_iter().collect();
    for bad in ["", "   \t\r\n\u{0085}\u{00A0}\u{3000}", all_17.as_str(), "\x00\x07\x1b\x7f"] {
        assert_eq!(
            format_group_confirm_body(UiLocale::EnUs, bad, bad, true),
            format!("Add user {EMPTY_FIELD_FALLBACK} to group {EMPTY_FIELD_FALLBACK}?")
        );
        assert_eq!(
            format_group_confirm_body(UiLocale::ZhCn, bad, bad, false),
            format!("确认将账户 {EMPTY_FIELD_FALLBACK} 移出用户组 {EMPTY_FIELD_FALLBACK}？")
        );
    }

    // Exact cap fits without ellipsis; +1 truncates strictly to cap.
    let exact_user = "u".repeat(MAX_USERNAME_CHARS);
    let exact_group = "g".repeat(MAX_GROUP_CHARS);
    assert_eq!(
        format_group_confirm_body(UiLocale::EnUs, &exact_user, &exact_group, true),
        format!("Add user {exact_user} to group {exact_group}?")
    );

    let long_user = "u".repeat(MAX_USERNAME_CHARS + 1);
    let long_group = "g".repeat(MAX_GROUP_CHARS + 1);
    let rendered = format_group_confirm_body(UiLocale::EnUs, &long_user, &long_group, true);
    assert!(rendered.contains(&format!("{}…", "u".repeat(MAX_USERNAME_CHARS - 1))));
    assert!(rendered.contains(&format!("{}…", "g".repeat(MAX_GROUP_CHARS - 1))));

    // CJK and 4-byte emoji identifiers truncate on scalar boundaries.
    let cjk_user = "用".repeat(MAX_USERNAME_CHARS + 5);
    let emoji_group = "🔒".repeat(MAX_GROUP_CHARS + 5);
    let uni_rendered = format_group_confirm_body(UiLocale::ZhCn, &cjk_user, &emoji_group, true);
    assert!(uni_rendered.contains(&format!("{}…", "用".repeat(MAX_USERNAME_CHARS - 1))));
    assert!(uni_rendered.contains(&format!("{}…", "🔒".repeat(MAX_GROUP_CHARS - 1))));
    assert!(!has_control_or_bidi(&uni_rendered));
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
            // NOTE: `format_fprintd_summary` uses plural `"fingers"` even when count is 1 in
            // `en_US` (`"1 enrolled fingers"`). Hostile finger names are not surfaced.
            FprintdPosture {
                fprintd_available: true,
                enrolled_fingers: vec!["\u{202E}right-index\r\n\x07".to_string()],
                pam_module_installed: true,
                lock_pam_enabled: false,
                greetd_pam_enabled: true,
                polkit_pam_enabled: true,
            },
            "fprintd 已就绪，已录入 1 枚指纹。PAM 模块：已安装",
            "fprintd ready (1 enrolled fingers). PAM module: installed",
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
        let zh = format_fprintd_summary(UiLocale::ZhCn, posture);
        let en = format_fprintd_summary(UiLocale::EnUs, posture);
        assert_eq!(zh, *expected_zh);
        assert_eq!(en, *expected_en);
        assert!(!contains_cjk(&en));
        assert!(!has_control_or_bidi(&zh) && !has_control_or_bidi(&en));
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &en), Ok(()));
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
    assert_eq!(
        format_pam_updated_toast(UiLocale::ZhCn, "   \r\n\u{FEFF}"),
        format!("已更新 {EMPTY_FIELD_FALLBACK} 的 fprintd PAM 配置。")
    );

    let exact_svc = "s".repeat(MAX_SERVICE_CHARS);
    assert_eq!(
        format_pam_updated_toast(UiLocale::EnUs, &exact_svc),
        format!("Updated fprintd PAM setting for {exact_svc}.")
    );
    let long_svc = "s".repeat(MAX_SERVICE_CHARS + 5);
    let svc_toast = format_pam_updated_toast(UiLocale::EnUs, &long_svc);
    assert!(svc_toast.contains(&format!("{}…", "s".repeat(MAX_SERVICE_CHARS - 1))));
    assert!(!contains_cjk(&svc_toast));

    assert_eq!(
        format_pam_failed_toast(UiLocale::ZhCn, &RawDisplay("denied")),
        "更新 PAM 失败：denied"
    );
    assert_eq!(
        format_pam_failed_toast(UiLocale::EnUs, &RawDisplay("denied")),
        "Failed updating PAM: denied"
    );
    assert_eq!(
        format_pam_failed_toast(UiLocale::EnUs, &RawDisplay("\u{202E}\x00")),
        "Failed updating PAM: unknown error"
    );
    assert_eq!(
        format_pam_failed_toast(UiLocale::EnUs, &RawDisplay("line1\r\n\tline2\x07\u{2066}!")),
        "Failed updating PAM: line1 line2!"
    );
    for (ipc_loc, des_loc) in BOTH_LOCALES {
        let fallback_msg = format_pam_failed_toast(ipc_loc, &RawDisplay(""));
        assert_eq!(validate_single_language_copy(des_loc, &fallback_msg), Ok(()));
        assert!(!has_control_or_bidi(&fallback_msg));
    }
    assert_eq!(
        validate_single_language_copy(
            DesignLocale::EnUs,
            &format_pam_failed_toast(UiLocale::EnUs, &RawDisplay("polkit denied"))
        ),
        Ok(())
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

    // Each of the 17 Bidi/invisible scalars stripped individually without fusing spaces.
    for ch in CANONICAL_17_BIDI {
        let wrapped = format!("a{ch}b");
        assert_eq!(
            sanitize_display_text(&wrapped, 64),
            "ab",
            "failed on U+{:04X}",
            ch as u32
        );
        assert_eq!(sanitize_display_text(&ch.to_string(), 64), "");
        assert_eq!(
            sanitize_field_or_fallback(&ch.to_string(), 64),
            EMPTY_FIELD_FALLBACK
        );
    }

    // All 65 control chars: 6 whitespace-controls collapse to `' '`, 59 others stripped silently.
    let mut ctrl_count = 0_usize;
    for code in (0x0000_u32..=0x001F).chain([0x007F]).chain(0x0080..=0x009F) {
        let ch = char::from_u32(code).expect("valid control scalar");
        assert!(ch.is_control());
        ctrl_count += 1;
        let s = format!("x{ch}y");
        let expected = if ch.is_whitespace() { "x y" } else { "xy" };
        assert_eq!(sanitize_display_text(&s, 64), expected, "control U+{code:04X}");
        assert_eq!(
            sanitize_field_or_fallback(&ch.to_string(), 64),
            EMPTY_FIELD_FALLBACK,
            "sole control U+{code:04X}"
        );
    }
    assert_eq!(ctrl_count, 65);

    // All 19 non-control Unicode whitespace chars (ASCII U+0020 + 18 non-ASCII) fold & trim.
    for ws in NON_CONTROL_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control());
        let s = format!("{ws}alice{ws}{ws}doe{ws}");
        assert_eq!(
            sanitize_display_text(&s, 64),
            "alice doe",
            "unicode ws U+{:04X}",
            ws as u32
        );
        assert_eq!(
            sanitize_field_or_fallback(&ws.to_string(), 64),
            EMPTY_FIELD_FALLBACK
        );
    }

    let hostile = format!("  \u{202E}alice\r\n\t\u{0085}\u{00A0}\u{3000}{all_17}smith\x00\x07\x1b  ");
    assert_eq!(sanitize_display_text(&hostile, 64), "alice smith");

    // Zero, 1-char, exact-fit, space-before-ellipsis, CJK, emoji, and `usize::MAX` saturation.
    assert_eq!(sanitize_display_text("", 64), "");
    assert_eq!(sanitize_display_text("alice", 0), "");
    assert_eq!(sanitize_field_or_fallback("alice", 0), EMPTY_FIELD_FALLBACK);
    assert_eq!(sanitize_display_text("alice", 1), "…");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("a ", 1), "a");
    assert_eq!(sanitize_display_text("a\u{200B}b", 1), "…");
    assert_eq!(sanitize_display_text("abc   defgh", 5), "abc…");
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("🎵🔥✨🎉", 3), "🎵🔥…");
    assert_eq!(sanitize_display_text("🎵", 1), "🎵");
    assert_eq!(sanitize_display_text("ok", usize::MAX), "ok");
    assert_eq!(sanitize_field_or_fallback("ok", usize::MAX), "ok");
}

#[test]
fn user_row_dialogs_and_error_toasts_sanitize_hostile_inputs_and_caps() {
    assert_eq!(format_user_row_title("alice", 0), "alice (UID 0)");
    assert_eq!(
        format_user_row_title("alice", u32::MAX),
        format!("alice (UID {})", u32::MAX)
    );
    assert_eq!(
        format_user_row_title(" \u{202E}alice\r\n\u{200B}doe\x07 ", 1001),
        "alice doe (UID 1001)"
    );
    assert_eq!(
        format_user_row_title("\u{202E}\x00\u{FEFF}", 1002),
        format!("{EMPTY_FIELD_FALLBACK} (UID 1002)")
    );
    let over_user = "a".repeat(MAX_USERNAME_CHARS + 5);
    let over_title = format_user_row_title(&over_user, 1003);
    assert_eq!(
        over_title,
        format!("{}… (UID 1003)", "a".repeat(MAX_USERNAME_CHARS - 1))
    );

    assert_eq!(format_shell_subtitle(""), None);
    assert_eq!(
        format_shell_subtitle("/bin/\u{202E}bash\r\n\u{200B}"),
        Some("/bin/bash".to_string())
    );
    // NOTE: `format_shell_subtitle` checks `shell.is_empty()` before sanitizing, so whitespace-,
    // control-, or Bidi-only non-empty strings yield `Some("—")` rather than `None`.
    for invis in ["   \t\r\n", "\x00\x07\x1b", "\u{2066}\x07\u{FEFF}"] {
        assert_eq!(
            format_shell_subtitle(invis),
            Some(EMPTY_FIELD_FALLBACK.to_string())
        );
    }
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
        format_pam_failed_toast(UiLocale::ZhCn, &RawDisplay("\u{202E}\x00\u{200B}")),
        "更新 PAM 失败：未知错误"
    );
    assert_eq!(
        format_group_failed_toast(UiLocale::EnUs, &RawDisplay("denied\r\n\u{202E}now")),
        "Failed updating group membership: denied now"
    );
    assert_eq!(
        format_group_failed_toast(UiLocale::ZhCn, &RawDisplay("   \t\u{200B}")),
        "更新用户组权限失败：未知错误"
    );
    assert_eq!(
        format_locale_failed_toast(UiLocale::ZhCn, &RawDisplay("\u{2066}\x1b\u{FEFF}")),
        "保存系统语言与 TTY 配置失败：未知错误"
    );
    assert_eq!(
        format_locale_failed_toast(UiLocale::EnUs, &RawDisplay("\u{2066}\x1b\u{FEFF}")),
        "Failed saving locale.conf and vconsole.conf: unknown error"
    );
    assert_eq!(
        format_locale_failed_toast(UiLocale::EnUs, &RawDisplay("bad\u{0085}lang\x07\u{202E}!")),
        "Failed saving locale.conf and vconsole.conf: bad lang!"
    );

    // Direct `format_error_toast` coverage including exact cap, +1, trailing-space trim, and emoji.
    assert_eq!(
        format_error_toast(UiLocale::ZhCn, "前缀", "Prefix", &RawDisplay("")),
        "前缀：未知错误"
    );
    assert_eq!(
        format_error_toast(UiLocale::EnUs, "前缀", "Prefix", &RawDisplay("\u{202E}\t\x00")),
        "Prefix: unknown error"
    );
    let spaced_over = format!("{}    overflow", "x".repeat(MAX_ERROR_CHARS - 2));
    let spaced_rendered =
        format_error_toast(UiLocale::EnUs, "前缀", "Prefix", &RawDisplay(&spaced_over));
    let spaced_detail = spaced_rendered
        .strip_prefix("Prefix: ")
        .unwrap_or_default();
    assert!(spaced_detail.chars().count() <= MAX_ERROR_CHARS);
    assert!(spaced_detail.ends_with('…'));
    assert!(!spaced_detail.ends_with(" …"));

    let exact_err = "e".repeat(MAX_ERROR_CHARS);
    assert_eq!(
        format_group_failed_toast(UiLocale::EnUs, &RawDisplay(&exact_err)),
        format!("Failed updating group membership: {exact_err}")
    );
    let long_err = "e".repeat(MAX_ERROR_CHARS + 40);
    let rendered = format_group_failed_toast(UiLocale::EnUs, &RawDisplay(&long_err));
    let detail = rendered
        .strip_prefix("Failed updating group membership: ")
        .unwrap_or_default();
    assert_eq!(detail.chars().count(), MAX_ERROR_CHARS);
    assert!(detail.ends_with('…'));
    assert!(!detail.ends_with(" …"));

    let emoji_err = "💥".repeat(MAX_ERROR_CHARS + 5);
    let emoji_rendered = format_locale_failed_toast(UiLocale::EnUs, &RawDisplay(&emoji_err));
    assert!(!contains_cjk(&emoji_rendered));
    assert!(!has_control_or_bidi(&emoji_rendered));
    let emoji_detail = emoji_rendered
        .strip_prefix("Failed saving locale.conf and vconsole.conf: ")
        .unwrap_or_default();
    assert_eq!(emoji_detail.chars().count(), MAX_ERROR_CHARS);
    assert!(emoji_detail.ends_with('…'));
}

#[test]
fn trigger_refresh_handles_empty_dropped_and_reentrant_slots() {
    let slot: RefreshSlot = Rc::new(RefCell::new(None));
    let weak = Rc::downgrade(&slot);
    // Empty slot is a safe no-op.
    trigger_refresh(&weak);

    let calls = Rc::new(Cell::new(0_usize));
    let slot_in_cb = Rc::clone(&slot);
    let calls_in_cb = Rc::clone(&calls);
    let cb: Rc<dyn Fn()> = Rc::new(move || {
        calls_in_cb.set(calls_in_cb.get() + 1);
        // Clearing inside callback must not panic because `trigger_refresh` releases the borrow
        // after cloning the `Rc` callback.
        // NOTE: `trigger_refresh` in `mod.rs:39` uses `s.borrow()` rather than `try_borrow()`
        // (unlike `network_remote::sync_hooks`), so calling it while an external caller holds
        // `slot.borrow_mut()` would panic.
        slot_in_cb.borrow_mut().take();
        trigger_refresh(&Rc::downgrade(&slot_in_cb));
    });
    *slot.borrow_mut() = Some(cb);

    trigger_refresh(&weak);
    assert_eq!(calls.get(), 1);
    assert!(slot.borrow().is_none());

    // Dropping the owning `RefreshSlot` makes the `Weak` safely inert.
    drop(slot);
    trigger_refresh(&weak);
    assert_eq!(calls.get(), 1);
}
