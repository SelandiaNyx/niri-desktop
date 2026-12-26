//! Focused Unit Tests for `account_greeter` (`niridesk-sys`).
//!
//! - **What this file owns**: Isolated unit tests using process-scoped temp directories covering:
//!   - `/etc/shells` & `/etc/passwd` edge-case parsing and `is_admin_wheel_member` classification.
//!   - `probe_user_groups_libc` safety on current UID and nonexistent UID.
//!   - `validate_posix_username` boundaries and `build_chsh_args_with_shells` executable/allowlist
//!     enforcement (including `require_shell_file = true`).
//!   - `validate_greeter_wallpaper_source` format, magic-byte, control-char, size, and symlink
//!     guards plus `build_greeter_wallpaper_install_args`.
//!   - Async pre-flight Polkit rejections (`set_user_login_shell_via_polkit`,
//!     `sync_wallpaper_to_greeter_via_polkit`) never spawning `pkexec` on invalid input.
//! - **Explicitly does NOT touch**: Host `/etc`, `/usr/share/backgrounds`, or Polkit dialogs.
//! - **Safety & fault-isolation boundaries**: All filesystem fixtures live inside a unique
//!   self-cleaning temp directory under `$XDG_RUNTIME_DIR` or `std::env::temp_dir()`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::system_ops::SystemOpsError;

use super::passwd_probe::is_admin_wheel_member;
use super::{
    GREETD_CONFIG_PATH, GREETER_BG_TARGET_PATH, build_chsh_args_with_shells,
    build_greeter_wallpaper_install_args, parse_etc_passwd_for_uid, parse_etc_shells,
    probe_user_groups_libc, set_user_login_shell_via_polkit, sync_wallpaper_to_greeter_via_polkit,
    validate_greeter_wallpaper_source, validate_posix_username,
};

struct TempFixtureDir(PathBuf);

impl TempFixtureDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp fixture dir");
        Self(dir)
    }
}

impl Drop for TempFixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn parses_etc_shells_deduplicating_and_filtering_invalid_lines() {
    let raw = "\
# Comment line
   # Indented comment

  /bin/sh  
/bin/bash
/bin/bash
relative/sh
/usr/bin/bad shell
/usr/bin/bad\tctrl
/usr/bin/fish\x07
/usr/bin/bidi\u{202E}sh
/usr/bin/zsh
";
    assert_eq!(
        parse_etc_shells(raw),
        vec!["/bin/sh", "/bin/bash", "/usr/bin/zsh"]
    );
}

#[test]
fn parses_etc_passwd_for_uid_handling_gecos_and_malformed_rows() {
    let raw = "\
# comment
malformed:too:few:fields
baduid:x:notanumber:100::/tmp:/bin/sh
alice:x:1000:1000:Alice Doe,Room 101,555:/home/alice:/usr/bin/zsh
bob:x:1001:1001::/home/bob:/bin/bash
charlie:x:1002:1002:,extra:/home/charlie:/usr/bin/fish
";
    let alice = parse_etc_passwd_for_uid(raw, 1000).expect("alice must parse");
    assert_eq!(alice, ("alice".into(), "Alice Doe".into(), "/usr/bin/zsh".into()));

    let bob = parse_etc_passwd_for_uid(raw, 1001).expect("bob must parse");
    assert_eq!(bob, ("bob".into(), "bob".into(), "/bin/bash".into()));

    let charlie = parse_etc_passwd_for_uid(raw, 1002).expect("charlie must parse");
    assert_eq!(
        charlie,
        ("charlie".into(), "charlie".into(), "/usr/bin/fish".into())
    );

    assert!(parse_etc_passwd_for_uid(raw, 9999).is_none());
}

#[test]
fn admin_wheel_classifier_and_libc_group_probe_behave_safely() {
    assert!(is_admin_wheel_member(&["users".into(), "wheel".into()]));
    assert!(is_admin_wheel_member(&["sudo".into()]));
    assert!(!is_admin_wheel_member(&["users".into(), "video".into()]));
    assert!(!is_admin_wheel_member(&[]));

    // SAFETY: `getuid()` is thread-safe and infallible.
    let current_groups = probe_user_groups_libc(unsafe { libc::getuid() });
    assert!(!current_groups.is_empty());
    let mut dedup = current_groups.clone();
    dedup.sort();
    dedup.dedup();
    assert_eq!(dedup.len(), current_groups.len());

    // Extremely high UID should safely return an empty list without crashing.
    assert!(probe_user_groups_libc(u32::MAX - 1).is_empty());
}

#[test]
fn validates_posix_username_boundaries() {
    assert!(validate_posix_username("a").is_ok());
    assert!(validate_posix_username("_svc-01.test").is_ok());
    assert!(validate_posix_username(&"u".repeat(32)).is_ok());

    for bad in [
        "",
        "-flag",
        ".",
        "..",
        "has space",
        "root:x",
        "dir/name",
        "ctrl\nname",
        "非ascii",
    ] {
        assert!(
            validate_posix_username(bad).is_err(),
            "expected '{bad:?}' to be rejected"
        );
    }
    assert!(validate_posix_username(&"u".repeat(33)).is_err());
}

#[test]
fn build_chsh_args_enforces_allowlist_syntax_and_executable_file() {
    let tmp = TempFixtureDir::new("acct-chsh");
    let exec_shell = tmp.0.join("fake-shell");
    fs::write(&exec_shell, b"#!/bin/sh\n").expect("write exec shell");
    fs::set_permissions(&exec_shell, fs::Permissions::from_mode(0o755))
        .expect("chmod exec shell");

    let nonexec_shell = tmp.0.join("nonexec-shell");
    fs::write(&nonexec_shell, b"not executable\n").expect("write nonexec shell");
    fs::set_permissions(&nonexec_shell, fs::Permissions::from_mode(0o644))
        .expect("chmod nonexec shell");

    let exec_str = exec_shell.to_string_lossy().into_owned();
    let nonexec_str = nonexec_shell.to_string_lossy().into_owned();
    let missing_str = tmp.0.join("missing-shell").to_string_lossy().into_owned();
    let dir_str = tmp.0.to_string_lossy().into_owned();
    let overlong = format!("/{}", "a".repeat(256));

    let allowed = vec![
        exec_str.clone(),
        nonexec_str.clone(),
        missing_str.clone(),
        dir_str.clone(),
        overlong.clone(),
    ];

    assert_eq!(
        build_chsh_args_with_shells("alice", &exec_str, &allowed, true).expect("valid exec shell"),
        vec!["chsh", "-s", &exec_str, "alice"]
    );
    assert!(build_chsh_args_with_shells("alice", &nonexec_str, &allowed, true).is_err());
    assert!(build_chsh_args_with_shells("alice", &missing_str, &allowed, true).is_err());
    assert!(build_chsh_args_with_shells("alice", &dir_str, &allowed, true).is_err());
    assert!(build_chsh_args_with_shells("alice", "/usr/bin/unlisted", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", "bin/bash", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", "/bin/bad sh", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", "/bin/bad\x07sh", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", "/bin/bidi\u{202E}sh", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", &overlong, &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("-evil", &exec_str, &allowed, true).is_err());
}

#[test]
fn greeter_wallpaper_validation_covers_formats_magic_and_symlinks() {
    let tmp = TempFixtureDir::new("acct-greeter-wp");

    let png = tmp.0.join("ok.png");
    fs::write(&png, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").expect("write png");
    let jpg = tmp.0.join("ok.JPG");
    fs::write(&jpg, b"\xff\xd8\xff\xe0\x00\x10JFIF").expect("write jpg");
    let webp = tmp.0.join("ok.webp");
    fs::write(&webp, b"RIFF\x00\x00\x00\x00WEBP").expect("write webp");

    for valid in [&png, &jpg, &webp] {
        let out = validate_greeter_wallpaper_source(valid).expect("valid image must pass");
        assert_eq!(out, *valid);
        assert_eq!(
            build_greeter_wallpaper_install_args(&out),
            vec![
                "install",
                "-Dm0644",
                out.to_string_lossy().as_ref(),
                GREETER_BG_TARGET_PATH,
            ]
        );
    }

    // Symlink must be rejected as PermissionDenied.
    let link = tmp.0.join("link.png");
    std::os::unix::fs::symlink(&png, &link).expect("create symlink");
    assert!(matches!(
        validate_greeter_wallpaper_source(&link),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Empty path, control/Bidi char, missing ext, bad ext, directory, empty file, spoofed magic.
    assert!(validate_greeter_wallpaper_source(Path::new("")).is_err());
    assert!(validate_greeter_wallpaper_source(Path::new("/tmp/bad\n.png")).is_err());
    assert!(validate_greeter_wallpaper_source(Path::new("/tmp/bad\u{202E}.png")).is_err());
    let no_ext = tmp.0.join("noext");
    fs::write(&no_ext, b"\x89PNG\r\n\x1a\n").expect("write noext");
    assert!(validate_greeter_wallpaper_source(&no_ext).is_err());

    let bad_ext = tmp.0.join("bad.svg");
    fs::write(&bad_ext, b"<svg/>").expect("write svg");
    assert!(validate_greeter_wallpaper_source(&bad_ext).is_err());

    assert!(validate_greeter_wallpaper_source(&tmp.0).is_err());

    let empty = tmp.0.join("empty.jpg");
    fs::write(&empty, b"").expect("write empty");
    assert!(validate_greeter_wallpaper_source(&empty).is_err());

    let spoofed = tmp.0.join("spoofed.webp");
    fs::write(&spoofed, b"not-a-real-webp-file").expect("write spoofed");
    assert!(validate_greeter_wallpaper_source(&spoofed).is_err());

    assert!(validate_greeter_wallpaper_source(&tmp.0.join("missing.png")).is_err());
    assert_eq!(GREETD_CONFIG_PATH, "/etc/greetd/config.toml");
    assert_eq!(
        GREETER_BG_TARGET_PATH,
        "/usr/share/backgrounds/niridesk-greeter.jpg"
    );
}

#[tokio::test]
async fn async_polkit_entrypoints_reject_invalid_inputs_before_spawn() {
    let tmp = TempFixtureDir::new("acct-async-guard");
    let png = tmp.0.join("ok.png");
    fs::write(&png, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").expect("write png");
    let link = tmp.0.join("sym.png");
    std::os::unix::fs::symlink(&png, &link).expect("create symlink");

    assert!(matches!(
        set_user_login_shell_via_polkit("-bad", "/bin/sh").await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        set_user_login_shell_via_polkit("nobody", "/nonexistent/niridesk-shell").await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(&link).await,
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(Path::new("/tmp/nope.bmp")).await,
        Err(SystemOpsError::Validation(_))
    ));
}
