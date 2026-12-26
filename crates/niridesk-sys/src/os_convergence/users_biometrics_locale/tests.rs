//! Unit tests for `users_biometrics_locale` (`users_groups`, `fprintd_pam`, and
//! `locale_vconsole`).
//!
//! - **What this file owns**: Deterministic offline unit checks verifying
//!   `MANAGED_DESKTOP_GROUPS` invariants, `getgrgid_r` `ERANGE` retry/clamping behavior,
//!   group-membership Polkit argument guards, idempotent `pam_fprintd.so` patching,
//!   allowlisted PAM service rejection, lossless `KEY=VALUE` rendering/validation,
//!   and bounded/Bidi-safe `locale.conf` + `vconsole.conf` parsing.
//! - **Explicitly does NOT own**: Privileged Polkit execution or live `fprintd` D-Bus calls.
//! - **Safety invariants**: Strictly read-only / isolated temp-dir checks; never mutates `/etc`,
//!   uses zero hardcoded host paths, and never calls `env::set_var`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::system_ops::SystemOpsError;

use super::users_groups::resolve_group_name_with_initial_cap;
use super::{
    FprintdPosture, MANAGED_DESKTOP_GROUPS, ManagedUserAccount, SystemLocaleConsole,
    build_group_membership_polkit_args, configure_fprintd_pam_via_polkit,
    list_regular_users_and_groups, patch_pam_fprintd_text, read_system_locale_vconsole_in,
    render_kv_conf_lossless, save_system_locale_vconsole_via_polkit,
};

type KvUpdates<'a> = &'a [(&'a str, &'a str)];

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScopedTempDir(PathBuf);

impl ScopedTempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const fn const_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[test]
fn managed_desktop_groups_invariants_const() {
    const {
        assert!(!MANAGED_DESKTOP_GROUPS.is_empty());
        let mut has_wheel = false;
        let mut i = 0;
        while i < MANAGED_DESKTOP_GROUPS.len() {
            let g = MANAGED_DESKTOP_GROUPS[i];
            let gb = g.as_bytes();
            assert!(!gb.is_empty() && gb.len() <= 32);
            if const_str_eq(g, "wheel") {
                has_wheel = true;
            }
            let mut k = 0;
            while k < gb.len() {
                let b = gb[k];
                assert!(b.is_ascii_lowercase() || b.is_ascii_digit());
                k += 1;
            }
            let mut j = i + 1;
            while j < MANAGED_DESKTOP_GROUPS.len() {
                assert!(!const_str_eq(g, MANAGED_DESKTOP_GROUPS[j]));
                j += 1;
            }
            i += 1;
        }
        assert!(has_wheel);
    }
}

#[test]
fn getgrgid_r_retries_and_clamps_across_initial_caps() {
    // SAFETY: `libc::getgid()` is infallible and thread-safe.
    let gid = unsafe { libc::getgid() };
    let baseline = resolve_group_name_with_initial_cap(gid, 4096);
    for cap in [0, 1, 2, 7, 64, usize::MAX] {
        assert_eq!(
            resolve_group_name_with_initial_cap(gid, cap),
            baseline,
            "cap={cap}"
        );
        assert_eq!(
            resolve_group_name_with_initial_cap(0, cap).as_deref(),
            Some("root"),
            "root cap={cap}"
        );
    }

    let high_gid = u32::MAX - 1;
    assert_eq!(
        resolve_group_name_with_initial_cap(high_gid, 0),
        resolve_group_name_with_initial_cap(high_gid, 4096)
    );
}

#[test]
fn group_membership_args_cover_allowlist_trim_and_boundary_usernames() {
    for &grp in MANAGED_DESKTOP_GROUPS {
        let added = build_group_membership_polkit_args("alice", grp, true, 0);
        assert!(matches!(
            added,
            Ok(ref args) if args == &["usermod", "-aG", grp, "--", "alice"]
        ));

        let removed = build_group_membership_polkit_args("alice", grp, false, 2);
        assert!(matches!(
            removed,
            Ok(ref args) if args == &["gpasswd", "-d", "alice", grp]
        ));

        if grp != "wheel" {
            let removed_zero = build_group_membership_polkit_args("alice", grp, false, 0);
            assert!(matches!(
                removed_zero,
                Ok(ref args) if args == &["gpasswd", "-d", "alice", grp]
            ));
        }
    }

    let trimmed = build_group_membership_polkit_args("\t alice \n", "  video  ", false, 1);
    assert!(matches!(
        trimmed,
        Ok(ref args) if args == &["gpasswd", "-d", "alice", "video"]
    ));
    assert!(matches!(
        build_group_membership_polkit_args("alice", "audio\n", true, 1),
        Ok(ref args) if args == &["usermod", "-aG", "audio", "--", "alice"]
    ));

    let max_user = "a".repeat(32);
    for valid_user in ["a", max_user.as_str(), "alice_1-2.3", "_svc", "User0"] {
        let res = build_group_membership_polkit_args(valid_user, "docker", true, 1);
        assert!(matches!(
            res,
            Ok(ref args) if args == &["usermod", "-aG", "docker", "--", valid_user]
        ));
    }
}

#[test]
fn group_membership_args_rejects_bad_users_groups_and_last_wheel_admin() {
    for admins in [0, 1] {
        assert!(matches!(
            build_group_membership_polkit_args("alice", " wheel ", false, admins),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }
    for admins in [2, usize::MAX] {
        assert!(matches!(
            build_group_membership_polkit_args("alice", "wheel", false, admins),
            Ok(ref args) if args == &["gpasswd", "-d", "alice", "wheel"]
        ));
    }
    assert!(matches!(
        build_group_membership_polkit_args("alice", "wheel", true, 0),
        Ok(ref args) if args == &["usermod", "-aG", "wheel", "--", "alice"]
    ));

    for bad_group in [
        "",
        "   ",
        "root",
        "shadow",
        "sudo",
        "WHEEL",
        "wheel,root",
        "video;id",
        "../wheel",
        "docker\0",
        "audio\nwheel",
    ] {
        assert!(
            matches!(
                build_group_membership_polkit_args("alice", bad_group, true, 2),
                Err(SystemOpsError::PermissionDenied(_))
            ),
            "bad_group={bad_group:?}"
        );
    }

    let overlong_user = "u".repeat(33);
    for bad_user in [
        "",
        "   ",
        overlong_user.as_str(),
        "-alice",
        ".",
        "..",
        "../root",
        "alice:bob",
        "alice\nbob",
        "alice bob",
        "alice\u{202E}",
        "al/ice",
        "alice@host",
        "alice;id",
    ] {
        assert!(
            matches!(
                build_group_membership_polkit_args(bad_user, "video", true, 2),
                Err(SystemOpsError::Validation(_))
            ),
            "bad_user={bad_user:?}"
        );
    }
}

#[test]
fn patch_pam_fprintd_handles_ordering_idempotence_duplicates_and_crlf() {
    let manual = "#%PAM-1.0\nauth sufficient pam_fprintd.so\naccount include system-auth\n";
    assert_eq!(patch_pam_fprintd_text(manual, true), manual);
    assert_eq!(patch_pam_fprintd_text(manual, false), manual);

    assert_eq!(
        patch_pam_fprintd_text("", true),
        "auth sufficient pam_fprintd.so # niridesk-fprintd\n"
    );
    assert_eq!(patch_pam_fprintd_text("", false), "\n");

    let standard = "#%PAM-1.0\n  auth required pam_unix.so\naccount include system-auth\n";
    let enabled = patch_pam_fprintd_text(standard, true);
    assert_eq!(
        enabled,
        "#%PAM-1.0\nauth sufficient pam_fprintd.so # niridesk-fprintd\n  auth required pam_unix.so\naccount include system-auth\n"
    );
    assert_eq!(patch_pam_fprintd_text(&enabled, true), enabled);
    assert_eq!(patch_pam_fprintd_text(&enabled, false), standard);
    assert_eq!(patch_pam_fprintd_text(standard, false), standard);

    let no_auth = "#%PAM-1.0\naccount include system-auth\n";
    let patched = patch_pam_fprintd_text(no_auth, true);
    assert!(patched.ends_with("auth sufficient pam_fprintd.so # niridesk-fprintd\n"));
    assert_eq!(patch_pam_fprintd_text(&patched, false), no_auth);

    let dupes = "#%PAM-1.0\nauth sufficient pam_fprintd.so # niridesk-fprintd\nauth sufficient pam_fprintd.so # niridesk-fprintd\nauth required pam_unix.so\n";
    let deduped = patch_pam_fprintd_text(dupes, true);
    assert_eq!(deduped.matches("# niridesk-fprintd").count(), 1);
    assert_eq!(
        patch_pam_fprintd_text(dupes, false),
        "#%PAM-1.0\nauth required pam_unix.so\n"
    );

    let commented = "#%PAM-1.0\n# auth sufficient pam_fprintd.so\nauth required pam_unix.so\n";
    let commented_on = patch_pam_fprintd_text(commented, true);
    assert_eq!(commented_on.matches("# niridesk-fprintd").count(), 1);

    let crlf = "#%PAM-1.0\r\nauth required pam_unix.so\r\n";
    let crlf_on = patch_pam_fprintd_text(crlf, true);
    assert!(!crlf_on.contains('\r'));
    assert!(crlf_on.ends_with('\n'));
    assert_eq!(
        crlf_on,
        "#%PAM-1.0\nauth sufficient pam_fprintd.so # niridesk-fprintd\nauth required pam_unix.so\n"
    );

    // Trailing comments, module suffixes, unrelated directives, and non-exact marker prose must not false-positive.
    let trailing_comment = "#%PAM-1.0\nauth required pam_unix.so # old pam_fprintd.so\n";
    assert_eq!(
        patch_pam_fprintd_text(trailing_comment, true),
        "#%PAM-1.0\nauth sufficient pam_fprintd.so # niridesk-fprintd\nauth required pam_unix.so # old pam_fprintd.so\n"
    );

    let suffix_mod = "#%PAM-1.0\nauth sufficient pam_fprintd.so.bak\nauth required pam_unix.so\n";
    assert_eq!(
        patch_pam_fprintd_text(suffix_mod, true),
        "#%PAM-1.0\nauth sufficient pam_fprintd.so # niridesk-fprintd\nauth sufficient pam_fprintd.so.bak\nauth required pam_unix.so\n"
    );

    // Full path, bracketed control with spaces, and `-auth` optional directive must be detected as existing.
    let full_path = "#%PAM-1.0\nauth [success=1 default=ignore] /usr/lib/security/pam_fprintd.so timeout=10\n";
    assert_eq!(patch_pam_fprintd_text(full_path, true), full_path);
    let optional_fprintd = "#%PAM-1.0\n-auth sufficient pam_fprintd.so\naccount include system-auth\n";
    assert_eq!(patch_pam_fprintd_text(optional_fprintd, true), optional_fprintd);

    // Insert before `-auth` when it is the first auth directive, and skip `authfoo` false matches.
    let optional_auth = "#%PAM-1.0\nauthfoo required pam_misc.so\n-auth required pam_unix.so\n";
    assert_eq!(
        patch_pam_fprintd_text(optional_auth, true),
        "#%PAM-1.0\nauthfoo required pam_misc.so\nauth sufficient pam_fprintd.so # niridesk-fprintd\n-auth required pam_unix.so\n"
    );

    // Exact marker removal removes dedicated `# niridesk-fprintd` and managed fprintd lines only,
    // preserving prose comments and unrelated directives mentioning the marker.
    let marker_edges = concat!(
        "#%PAM-1.0\n",
        "# see # niridesk-fprintd docs\n",
        "# niridesk-fprintd\n",
        "  # niridesk-fprintd  \n",
        "auth required pam_unix.so # niridesk-fprintd\n",
        "-auth sufficient pam_fprintd.so # niridesk-fprintd\n",
    );
    assert_eq!(
        patch_pam_fprintd_text(marker_edges, false),
        "#%PAM-1.0\n# see # niridesk-fprintd docs\nauth required pam_unix.so # niridesk-fprintd\n"
    );
}

#[test]
fn configure_fprintd_pam_rejects_unlisted_services() {
    for bad_service in [
        "",
        "sshd",
        "sudo",
        "login",
        "../niridesk-lock",
        " greetd ",
        "GREETD",
        "greetd\n",
        "niridesk-lock;id",
        "polkit-1\0",
    ] {
        assert!(
            matches!(
                configure_fprintd_pam_via_polkit(bad_service, true),
                Err(SystemOpsError::PermissionDenied(_))
            ),
            "bad_service={bad_service:?}"
        );
    }
}

#[test]
fn render_kv_conf_lossless_preserves_structure_and_updates_duplicates() {
    let empty_updates: KvUpdates<'_> = &[];
    assert_eq!(render_kv_conf_lossless("", empty_updates).unwrap(), "\n");
    assert_eq!(
        render_kv_conf_lossless("# keep\nFOO=bar", empty_updates).unwrap(),
        "# keep\nFOO=bar\n"
    );

    let existing = "# header\n  # KEYMAP=fr\n\n  LANG  =  \"fr_FR.UTF-8\"\nLC_TIME=de_DE.UTF-8\nLANG=old\n";
    let updates: KvUpdates<'_> = &[("LANG", "zh_CN.UTF-8"), ("KEYMAP", "us")];
    let rendered = render_kv_conf_lossless(existing, updates).unwrap();
    assert_eq!(
        rendered,
        "# header\n  # KEYMAP=fr\n\nLANG=zh_CN.UTF-8\nLC_TIME=de_DE.UTF-8\nLANG=zh_CN.UTF-8\nKEYMAP=us\n"
    );

    let crlf = "# h\r\nKEYMAP=fr\r\n";
    assert_eq!(
        render_kv_conf_lossless(crlf, &[("KEYMAP", "dvorak-programmer")]).unwrap(),
        "# h\nKEYMAP=dvorak-programmer\n"
    );

    let max_key = "A".repeat(32);
    let max_val = "v".repeat(64);
    assert_eq!(
        render_kv_conf_lossless("", &[("_", "C")]).unwrap(),
        "_=C\n"
    );
    assert_eq!(
        render_kv_conf_lossless("", &[(max_key.as_str(), max_val.as_str())]).unwrap(),
        format!("{max_key}={max_val}\n")
    );
    assert!(render_kv_conf_lossless("", &[("LANG", "sr_RS.UTF-8@latin")]).is_ok());
    assert!(render_kv_conf_lossless("", &[("FONT", "ter-v16n")]).is_ok());
    assert!(render_kv_conf_lossless("", &[("KEY_1", "_val_0.1@mod")]).is_ok());

    // Duplicate keys in `updates` must resolve last-wins without appending duplicates at EOF.
    let dup_updates: KvUpdates<'_> = &[
        ("LANG", "en_US.UTF-8"),
        ("KEYMAP", "fr"),
        ("LANG", "zh_CN.UTF-8"),
    ];
    assert_eq!(
        render_kv_conf_lossless("LANG=old\nLC_TIME=C\nLANG=older\n", dup_updates).unwrap(),
        "LANG=zh_CN.UTF-8\nLC_TIME=C\nLANG=zh_CN.UTF-8\nKEYMAP=fr\n"
    );
    assert_eq!(
        render_kv_conf_lossless("", dup_updates).unwrap(),
        "LANG=zh_CN.UTF-8\nKEYMAP=fr\n"
    );
}

#[test]
fn render_kv_conf_rejects_invalid_keys_and_values() {
    let overlong_key = "A".repeat(33);
    for bad_key in [
        "",
        overlong_key.as_str(),
        "1KEY",
        "lang",
        "Lang",
        "LANG-1",
        "LANG=EVIL",
        " LANG",
        "LANG ",
        "LANG\n",
        "LANG\u{202E}",
        "KÉY",
    ] {
        assert!(
            matches!(
                render_kv_conf_lossless("", &[(bad_key, "en_US.UTF-8")]),
                Err(SystemOpsError::Validation(_))
            ),
            "bad_key={bad_key:?}"
        );
    }

    let overlong_val = "a".repeat(65);
    for bad_val in [
        "",
        overlong_val.as_str(),
        "-us",
        "-",
        "..",
        "a..b",
        "../ter-v16n",
        "us;reboot",
        "us intl",
        "us/intl",
        "us$HOME",
        "\"us\"",
        "us\n",
        "us\u{202E}",
        "café",
        "us=1",
    ] {
        assert!(
            matches!(
                render_kv_conf_lossless("", &[("KEYMAP", bad_val)]),
                Err(SystemOpsError::Validation(_))
            ),
            "bad_val={bad_val:?}"
        );
    }

    assert!(matches!(
        render_kv_conf_lossless("", &[("LANG", "C.UTF-8"), ("KEYMAP", "bad;cmd")]),
        Err(SystemOpsError::Validation(_))
    ));
    // An invalid earlier duplicate must still be rejected even when overridden later.
    assert!(matches!(
        render_kv_conf_lossless("", &[("LANG", "bad;cmd"), ("LANG", "C.UTF-8")]),
        Err(SystemOpsError::Validation(_))
    ));
}

#[test]
fn read_system_locale_vconsole_in_handles_missing_quotes_bidi_and_fault_isolation() {
    let missing = ScopedTempDir::new("locale-missing");
    let _ = std::fs::remove_dir_all(missing.path());
    assert_eq!(
        read_system_locale_vconsole_in(missing.path()),
        SystemLocaleConsole::default()
    );

    // Last-wins semantics and matching single/double quote stripping (mismatched quotes stay intact).
    let dir = ScopedTempDir::new("locale-parse");
    let raw_lang = "# LANG=fr_FR.UTF-8\nLANG=en_US.UTF-8\nLANG='zh_CN.UTF-8'\nLC_TIME=de_DE.UTF-8\n";
    let raw_vcon = "  # KEYMAP=fr\n\n  FONT  =  \"ter-v16n\"  \nKEYMAP=\u{FEFF}us\u{200B}\n";
    std::fs::write(dir.path().join("locale.conf"), raw_lang).unwrap();
    std::fs::write(dir.path().join("vconsole.conf"), raw_vcon).unwrap();

    let got = read_system_locale_vconsole_in(dir.path());
    assert_eq!(got.lang, "zh_CN.UTF-8");
    assert_eq!(got.keymap, "us");
    assert_eq!(got.console_font, "ter-v16n");

    // Bidi/control stripping + 64-char clamping on the winning last assignment, plus mismatched quotes.
    let bidi_dir = ScopedTempDir::new("locale-bidi");
    let mut bidi_lang = String::from("LANG=C.UTF-8\nLANG=\"");
    bidi_lang.extend(ALL_17_BIDI_CHARS);
    bidi_lang.push_str("en_US.UTF-8\t\x07");
    bidi_lang.push_str(&"X".repeat(80));
    bidi_lang.push_str("\"\n");
    std::fs::write(bidi_dir.path().join("locale.conf"), bidi_lang).unwrap();
    std::fs::write(
        bidi_dir.path().join("vconsole.conf"),
        "KEYMAP=\"us'\nFONT=\"ter-v16n\n",
    )
    .unwrap();
    let bidi_got = read_system_locale_vconsole_in(bidi_dir.path());
    assert!(!crate::passkey::has_control_or_bidi(&bidi_got.lang));
    assert_eq!(bidi_got.lang.chars().count(), 64);
    assert!(bidi_got.lang.starts_with("en_US.UTF-8 "));
    assert_eq!(bidi_got.keymap, "\"us'");
    assert_eq!(bidi_got.console_font, "\"ter-v16n");

    // Non-UTF-8 locale.conf must degrade independently without breaking vconsole.conf parsing.
    let bad_utf8 = ScopedTempDir::new("locale-bad-utf8");
    std::fs::write(bad_utf8.path().join("locale.conf"), [0xFF, 0xFE, 0xFD]).unwrap();
    std::fs::write(bad_utf8.path().join("vconsole.conf"), "FONT='ter-v16b'\n").unwrap();
    let isolated = read_system_locale_vconsole_in(bad_utf8.path());
    assert_eq!(isolated.lang, "");
    assert_eq!(isolated.keymap, "");
    assert_eq!(isolated.console_font, "ter-v16b");

    // Pure whitespace/empty inputs are no-ops without touching `/etc` or invoking Polkit.
    assert!(save_system_locale_vconsole_via_polkit("", "", "").is_ok());
    assert!(save_system_locale_vconsole_via_polkit("  ", "\t", "\n").is_ok());
}

#[test]
fn serde_roundtrip_and_regular_users_invariants() {
    let posture = FprintdPosture {
        fprintd_available: true,
        enrolled_fingers: vec!["right-index-finger".to_string()],
        pam_module_installed: true,
        lock_pam_enabled: true,
        greetd_pam_enabled: false,
        polkit_pam_enabled: true,
    };
    let p_json = serde_json::to_string(&posture).unwrap();
    assert_eq!(serde_json::from_str::<FprintdPosture>(&p_json).unwrap(), posture);
    assert_eq!(
        serde_json::from_str::<FprintdPosture>(
            &serde_json::to_string(&FprintdPosture::default()).unwrap()
        )
        .unwrap(),
        FprintdPosture::default()
    );

    let locale = SystemLocaleConsole {
        lang: "zh_CN.UTF-8".to_string(),
        keymap: "us".to_string(),
        console_font: "ter-v16n".to_string(),
    };
    let l_json = serde_json::to_string(&locale).unwrap();
    assert_eq!(
        serde_json::from_str::<SystemLocaleConsole>(&l_json).unwrap(),
        locale
    );

    let account = ManagedUserAccount {
        username: "alice".to_string(),
        uid: 1000,
        gid: 1000,
        gecos: "Alice".to_string(),
        home: "/var/empty".to_string(),
        shell: "/bin/sh".to_string(),
        groups: vec!["video".to_string(), "wheel".to_string()],
    };
    let a_json = serde_json::to_string(&account).unwrap();
    assert_eq!(
        serde_json::from_str::<ManagedUserAccount>(&a_json).unwrap(),
        account
    );

    let users = list_regular_users_and_groups();
    for pair in users.windows(2) {
        assert!(pair[0].uid <= pair[1].uid);
    }
    for u in &users {
        assert!((1000..65534).contains(&u.uid));
        assert!(!u.username.is_empty());
        assert!(!crate::passkey::has_control_or_bidi(&u.username));
        let mut sorted = u.groups.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(u.groups, sorted);
    }
}
