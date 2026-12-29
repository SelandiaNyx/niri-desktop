//! Untrusted PAM text and synthetic service-directory fixtures. Never
//! open system policy, resolve real credentials or start authentication.

use super::{Directory, LIMIT, PamRuleState::*, Policy, Rule::*, Service, parser::classify};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};

#[test]
fn legacy_marker_is_evidence_only_at_exact_expected_line() {
    let legacy = "auth sufficient pam_fprintd.so # niridesk-fprintd";
    assert_eq!(
        classify(
            &format!("#%PAM-1.0\r\n{legacy}\r\nauth include system-auth\r\n"),
            Fingerprint
        ),
        LegacyFingerprint
    );
    for rule in [
        "-auth sufficient pam_fprintd.so",
        "auth sufficient /usr/lib/security/pam_fprintd.so",
        "auth sufficient pam_fprintd.so # niridesk-fprintd-user",
        "auth sufficient pam_fprintd.so # site policy",
        "auth sufficient pam_fprintd.so\nauth required pam_fprintd.so",
    ] {
        assert_eq!(classify(rule, Fingerprint), EarlySuccess);
    }
    for rule in [
        "auth required pam_unix.so # niridesk-fprintd",
        "auth required pam_exec.so pam_fprintd.so",
        "auth required pam_fprintd.so.bak",
        "account sufficient pam_fprintd.so",
    ] {
        assert_eq!(classify(rule, Fingerprint), NoDirectRule);
    }
    assert_eq!(
        classify("# auth sufficient pam_fprintd.so\n# 中文注释", Fingerprint),
        Empty
    );
    assert_eq!(classify("", LoginKeyring), Empty);
}

#[test]
fn conditions_and_nested_stacks_never_count_as_a_simple_direct_rule() {
    for rule in [
        "auth include system-auth",
        "-auth substack local",
        "@include custom",
    ] {
        assert_eq!(classify(rule, Fingerprint), Includes);
    }
    for rule in [
        "auth [success=1 default=ignore] /usr/lib/security/pam_fprintd.so",
        "auth optional /site/lib/pam_fprintd.so",
        "auth required pam_fprintd.so\nauth optional pam_fprintd.so",
        "auth optional pam_fprintd.so only_if=foo",
    ] {
        assert_eq!(classify(rule, Fingerprint), Conditional);
    }
    assert_eq!(
        classify("\t-auth\toptional\tpam_fprintd.so\t# auth", Fingerprint),
        Direct
    );
    assert_eq!(
        classify("session include system-login", LoginKeyring),
        NoDirectRule
    );
    assert_eq!(
        classify("session include system-login", SessionKeyring),
        Includes
    );
}

#[test]
fn keyring_checks_the_module_column_and_exact_session_argument() {
    for rule in [
        "-session optional pam_gnome_keyring.so auto_start",
        "session\toptional\t/usr/lib/security/pam_gnome_keyring.so\tauto_start\t# 中文",
    ] {
        assert_eq!(classify(rule, SessionKeyring), Direct);
    }
    for rule in [
        "session optional pam_gnome_keyring.so auto_start_later",
        "session optional pam_gnome_keyring.so # auto_start",
        "session optional pam_gnome_keyring.so auto_start only_if=login",
        "session [success=ok default=bad] pam_gnome_keyring.so auto_start",
    ] {
        assert_eq!(classify(rule, SessionKeyring), Conditional);
    }
    assert_eq!(
        classify(
            "session optional pam_exec.so pam_gnome_keyring.so auto_start",
            SessionKeyring
        ),
        NoDirectRule
    );
    assert_eq!(
        classify("password optional pam_gnome_keyring.so", PasswordKeyring),
        Direct
    );
    assert_eq!(
        classify("auth optional pam_gnome_keyring.so", LoginKeyring),
        Direct
    );
    assert_eq!(
        classify(
            "auth optional pam_gnome_keyring.so only_if=greetd",
            LoginKeyring
        ),
        Conditional
    );
}

#[test]
fn broken_syntax_bidi_and_oversized_input_degrade_without_displaying_text() {
    for rule in [
        "auth",
        "auth required",
        "auth [success=ok default=bad pam_fprintd.so",
        "auth [success=ok]pam_fprintd.so",
        "auth unsafe pam_fprintd.so",
        "auth required pam_unix.so \\\nauth optional pam_fprintd.so",
        "auth\u{2002}required pam_fprintd.so",
        "auth optional \u{202e}pam_fprintd.so",
        "auth optional pam_fprintd.so\0#hidden",
    ] {
        assert_eq!(classify(rule, Fingerprint), Unsupported);
    }
    assert_eq!(classify(&"#".repeat(LIMIT), Fingerprint), Empty);
    assert_eq!(classify(&"#".repeat(LIMIT + 1), Fingerprint), Unsupported);
    assert_eq!(
        classify(
            &format!("auth optional pam_fprintd.so {}", "x".repeat(4096)),
            Fingerprint
        ),
        Unsupported
    );
}

#[test]
fn strict_directory_distinguishes_missing_unsafe_and_malformed_without_writes() {
    let base = std::env::temp_dir().join(niridesk_config::proof::new_nonce().unwrap());
    fs::DirBuilder::new().mode(0o700).create(&base).unwrap();
    let policy = Policy(Some(
        Directory::open(&base, niridesk_fs::effective_uid()).unwrap(),
    ));
    let read = || policy.read(Service::Greetd).evidence(Fingerprint);
    assert_eq!(read(), Missing);
    let target = base.join("greetd");
    let original = "auth required pam_fprintd.so \t# preserved\r\n";
    fs::write(&target, original).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(read(), Direct);
    assert_eq!(fs::read_to_string(&target).unwrap(), original);
    symlink(&target, base.join("polkit-1")).unwrap();
    assert_eq!(
        policy.read(Service::Polkit).evidence(Fingerprint),
        SourceRejected
    );
    fs::hard_link(&target, base.join("passwd")).unwrap();
    assert_eq!(read(), SourceRejected);
    fs::remove_file(base.join("passwd")).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o660)).unwrap();
    assert_eq!(read(), SourceRejected);
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&target, [0xff]).unwrap();
    assert_eq!(read(), Unsupported);
    fs::write(&target, "#".repeat(LIMIT + 1)).unwrap();
    assert_eq!(read(), Unsupported);
    fs::create_dir(base.join("greetd-greeter")).unwrap();
    assert_eq!(
        policy.read(Service::Greeter).evidence(LoginKeyring),
        SourceRejected
    );
    assert_eq!(
        Policy(None).read(Service::Lock).evidence(Fingerprint),
        SourceRejected
    );
    fs::remove_dir_all(base).unwrap();
}
