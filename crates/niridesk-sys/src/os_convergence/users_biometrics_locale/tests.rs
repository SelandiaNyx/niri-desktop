//! Unit tests for `users_biometrics_locale` (`users_groups`, `fprintd_pam`, and
//! `locale_vconsole`).
//!
//! - **What this file owns**: Focused offline unit checks verifying `getgrgid_r` `ERANGE` retry
//!   behavior, group-membership Polkit argument guards, idempotent `pam_fprintd.so` patching, and
//!   lossless `KEY=VALUE` rendering/validation.
//! - **Explicitly does NOT own**: Privileged Polkit execution or live `fprintd` D-Bus calls.
//! - **Safety invariants**: Strictly read-only / pure-memory checks; never mutates `/etc`.

use super::users_groups::resolve_group_name_with_initial_cap;
use super::{
    build_group_membership_polkit_args, configure_fprintd_pam_via_polkit, patch_pam_fprintd_text,
    render_kv_conf_lossless,
};

#[test]
fn getgrgid_r_retries_cleanly_on_erange() {
    // SAFETY: `libc::getgid()` is infallible and thread-safe.
    let gid = unsafe { libc::getgid() };
    assert_eq!(
        resolve_group_name_with_initial_cap(gid, 1),
        resolve_group_name_with_initial_cap(gid, 4096)
    );
    assert_eq!(
        resolve_group_name_with_initial_cap(0, 1).as_deref(),
        Some("root")
    );
}

#[test]
fn group_membership_args_handle_remove_trim_and_invalid_user() {
    let removed = build_group_membership_polkit_args("  alice  ", " video ", false, 1);
    assert!(matches!(
        removed,
        Ok(args) if args == ["gpasswd", "-d", "alice", "video"]
    ));
    assert!(build_group_membership_polkit_args("../root", "video", true, 1).is_err());
    assert!(build_group_membership_polkit_args("alice", "wheel", false, 0).is_err());
}

#[test]
fn patch_pam_fprintd_respects_existing_entry_and_missing_auth_line() {
    let manual = "#%PAM-1.0\nauth sufficient pam_fprintd.so\naccount include system-auth\n";
    assert_eq!(patch_pam_fprintd_text(manual, true), manual);

    let no_auth = "#%PAM-1.0\naccount include system-auth\n";
    let patched = patch_pam_fprintd_text(no_auth, true);
    assert!(patched.ends_with("auth sufficient pam_fprintd.so # niridesk-fprintd\n"));
    assert_eq!(patch_pam_fprintd_text(&patched, false), no_auth);

    assert!(configure_fprintd_pam_via_polkit("sshd", true).is_err());
}

#[test]
fn render_kv_conf_appends_missing_and_rejects_bad_tokens() {
    let rendered = render_kv_conf_lossless("# header\n# KEYMAP=fr\n", &[("KEYMAP", "us")]);
    assert!(matches!(
        rendered,
        Ok(ref s) if s == "# header\n# KEYMAP=fr\nKEYMAP=us\n"
    ));
    assert!(render_kv_conf_lossless("", &[("LANG", "")]).is_err());
    let too_long = "a".repeat(65);
    assert!(render_kv_conf_lossless("", &[("FONT", too_long.as_str())]).is_err());
    assert!(render_kv_conf_lossless("", &[("KEYMAP", "us;reboot")]).is_err());
}
