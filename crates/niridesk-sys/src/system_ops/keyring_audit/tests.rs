//! Unit tests for `keyring_audit` 6-state classification, PAM rule parsing/patching, and Polkit
//! installer TOCTOU symlink guards.
//!
//! - **Owns**: Offline unit tests for `keyring_audit::{types, pam_rules, probe_and_apply}`.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::probe_and_apply::build_polkit_pam_install_args;
use super::types::{LOGIN_COLLECTION_PATH, MAX_PAM_FILE_BYTES};
use super::*;

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_pam_dir(tag: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "niridesk-keyring-audit-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn classifies_all_six_keyring_states_accurately() {
    assert_eq!(
        classify_keyring_state(false, false, false, None, None, None),
        KeyringUnlockState::NotInstalled
    );
    assert_eq!(
        classify_keyring_state(false, false, true, Some(false), None, None),
        KeyringUnlockState::NotInstalled
    );
    assert_eq!(
        classify_keyring_state(true, true, true, Some(false), None, None),
        KeyringUnlockState::ServiceInactive
    );
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), Some(None), None),
        KeyringUnlockState::LoginCollectionMissing
    );
    assert_eq!(
        classify_keyring_state(
            true,
            true,
            true,
            Some(true),
            Some(Some(LOGIN_COLLECTION_PATH)),
            Some(true)
        ),
        KeyringUnlockState::Locked
    );
    assert_eq!(
        classify_keyring_state(
            true,
            true,
            true,
            Some(true),
            Some(Some(LOGIN_COLLECTION_PATH)),
            Some(false)
        ),
        KeyringUnlockState::Unlocked
    );
    assert_eq!(
        classify_keyring_state(true, true, false, None, None, None),
        KeyringUnlockState::Indeterminate
    );
    assert_eq!(
        classify_keyring_state(true, true, true, Some(true), None, None),
        KeyringUnlockState::Indeterminate
    );
    assert_eq!(
        classify_keyring_state(
            true,
            true,
            true,
            Some(true),
            Some(Some(LOGIN_COLLECTION_PATH)),
            None
        ),
        KeyringUnlockState::Indeterminate
    );
}

#[test]
fn pam_rule_parser_ignores_comments_and_handles_optional_dash_prefix() {
    let commented = "\
# auth optional pam_gnome_keyring.so
# session optional pam_gnome_keyring.so auto_start
auth include system-local-login
session optional pam_gnome_keyring.so
";
    assert!(!pam_text_has_keyring_rule(commented, "auth", false));
    assert!(pam_text_has_keyring_rule(commented, "session", false));
    assert!(!pam_text_has_keyring_rule(commented, "session", true));

    let dashed = "\
-auth optional /usr/lib/security/pam_gnome_keyring.so
-session optional pam_gnome_keyring.so auto_start
-password optional pam_gnome_keyring.so
";
    assert!(pam_text_has_keyring_rule(dashed, "auth", false));
    assert!(pam_text_has_keyring_rule(dashed, "session", true));
    assert!(pam_text_has_keyring_rule(dashed, "password", false));
}

#[test]
fn greetd_and_passwd_pam_patchers_preserve_custom_rules_and_are_idempotent() {
    let custom_greetd = "\
#%PAM-1.0
auth       required     pam_securetty.so
auth       sufficient   pam_u2f.so cue
auth       include      system-local-login
account    include      system-local-login
session    include      system-local-login
";
    let once = render_greetd_pam_with_keyring(custom_greetd).unwrap();
    let twice = render_greetd_pam_with_keyring(&once).unwrap();
    assert_eq!(once, twice, "greetd patcher must be strictly idempotent");
    assert!(once.contains("pam_u2f.so cue"));
    assert!(pam_text_has_keyring_rule(&once, "auth", false));
    assert!(pam_text_has_keyring_rule(&once, "session", true));
    // Ensure auth keyring line lands after `system-local-login`
    let auth_sys_pos = once
        .find("auth       include      system-local-login")
        .unwrap();
    let auth_kr_pos = once
        .find("auth       optional     pam_gnome_keyring.so")
        .unwrap();
    assert!(auth_kr_pos > auth_sys_pos);

    let custom_passwd = "\
#%PAM-1.0
auth\t\tinclude\t\tsystem-auth
account\t\tinclude\t\tsystem-auth
password\tinclude\t\tsystem-auth
";
    let pw_once = render_passwd_pam_with_keyring(custom_passwd).unwrap();
    let pw_twice = render_passwd_pam_with_keyring(&pw_once).unwrap();
    assert_eq!(
        pw_once, pw_twice,
        "passwd patcher must be strictly idempotent"
    );
    assert!(pam_text_has_keyring_rule(&pw_once, "password", false));
}

#[test]
fn inspects_temp_pam_dir_with_and_without_module_and_greeter_isolation() {
    let dir = temp_pam_dir("inspect");
    let pam_dir = dir.join("pam.d");
    let mod_path = dir.join("pam_gnome_keyring.so");
    fs::create_dir_all(&pam_dir).unwrap();
    fs::write(
        pam_dir.join("greetd"),
        "auth include system-local-login\nsession include system-local-login\n",
    )
    .unwrap();
    fs::write(pam_dir.join("passwd"), "password include system-auth\n").unwrap();

    // Missing module -> cannot remediate, degrades cleanly.
    let no_mod = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
    assert!(!no_mod.pam_module_installed);
    assert!(!no_mod.can_apply_pam_remediation());

    // Present module -> detects missing greetd/passwd rules & greeter isolation.
    fs::write(&mod_path, b"elf").unwrap();
    let missing = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
    assert!(missing.pam_module_installed);
    assert!(missing.greetd_pam_present);
    assert!(!missing.greetd_autounlock_ready());
    assert!(!missing.greeter_pam_isolated);
    assert!(missing.can_apply_pam_remediation());

    // After applying rendered patches + greeter isolation -> fully ready.
    let g = render_greetd_pam_with_keyring(&fs::read_to_string(pam_dir.join("greetd")).unwrap())
        .unwrap();
    let p = render_passwd_pam_with_keyring(&fs::read_to_string(pam_dir.join("passwd")).unwrap())
        .unwrap();
    fs::write(pam_dir.join("greetd"), g).unwrap();
    fs::write(pam_dir.join("passwd"), p).unwrap();
    fs::write(pam_dir.join("greetd-greeter"), GREETD_GREETER_PAM_TEMPLATE).unwrap();

    let ready = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
    assert!(ready.greetd_autounlock_ready());
    assert!(ready.greeter_pam_isolated);
    assert!(ready.passwd_sync_configured);
    assert!(!ready.can_apply_pam_remediation());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_nul_bytes_and_oversized_pam_inputs() {
    assert!(render_greetd_pam_with_keyring("auth\0bad").is_err());
    assert!(render_passwd_pam_with_keyring(&"a".repeat(MAX_PAM_FILE_BYTES + 1)).is_err());
}

#[test]
fn polkit_pam_install_args_enforce_symlink_guard_and_cleanup_trap() {
    let args = build_polkit_pam_install_args(&[(
        "/run/user/1000/stage-pam".into(),
        "/etc/pam.d/greetd".into(),
    )]);
    assert_eq!(args[0], "/usr/bin/sh");
    assert_eq!(args[1], "-eu");
    assert_eq!(args[2], "-c");
    assert!(args[3].contains("trap cleanup EXIT"));
    assert!(args[3].contains("[ ! -L \"$dst\" ]"));
    assert!(args[3].contains("mv -f -- \"$tmp\" \"$dst\""));
    assert_eq!(args[5], "/run/user/1000/stage-pam");
    assert_eq!(args[6], "/etc/pam.d/greetd");
}
