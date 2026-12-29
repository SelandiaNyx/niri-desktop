//! Focused Unit Tests for `account_greeter` (`niridesk-sys`).
//!
//! - **What this file owns**: Isolated unit tests using process-scoped RAII temp directories:
//!   - `/etc/shells` & `/etc/passwd` edge-case parsing (CRLF, overflow, duplicate UID, GECOS,
//!     all 17 Bidi/invisible format scalars, all 65 C0+DEL+C1 controls, all 18 non-control
//!     non-ASCII Unicode whitespace scalars) and `is_admin_wheel_member` classification.
//!   - Group lookup safety with synthetic current, unknown and high UIDs.
//!   - `validate_posix_username` boundaries and `build_chsh_args_with_shells` executable/allowlist
//!     and length-boundary (`256` vs `257`) enforcement (including `require_shell_file = true`).
//!   - `validate_greeter_wallpaper_source` format, mixed-case extension, exact magic-byte boundary,
//!     128 MiB size boundary, special-character path, control/Bidi/NUL, and symlink guards plus
//!     `build_greeter_wallpaper_install_args`.
//!   - Async pre-flight Polkit rejections (`set_user_login_shell_via_polkit`,
//!     `sync_wallpaper_to_greeter_via_polkit`) never spawning `pkexec` on invalid input.
//! - **Explicitly does NOT touch**: Host `/etc`, `/usr/share/backgrounds`, or Polkit dialogs.
//! - **Safety & fault-isolation boundaries**: All filesystem fixtures live inside a unique
//!   self-cleaning RAII temp directory keyed by PID + atomic counter under `std::env::temp_dir()`.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::system_ops::SystemOpsError;

use super::passwd_probe::{is_admin_wheel_member, user_groups_from};
use super::{
    GREETD_CONFIG_PATH, GREETER_BG_TARGET_PATH, build_chsh_args_with_shells,
    build_greeter_wallpaper_install_args, parse_etc_passwd_for_uid, parse_etc_shells,
    set_user_login_shell_via_polkit, sync_wallpaper_to_greeter_via_polkit,
    validate_greeter_wallpaper_source, validate_posix_username,
};

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars.
const BIDI_AND_FORMAT_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control, non-ASCII Unicode whitespace scalars (`Zs`/`Zl`/`Zp`; excludes `U+0085`).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 65 Unicode C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`) control scalars.
fn control_chars_65() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for code in 0x00_u32..=0x1F {
        out.push(char::from_u32(code).expect("valid C0 scalar"));
    }
    out.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        out.push(char::from_u32(code).expect("valid C1 scalar"));
    }
    assert_eq!(out.len(), 65);
    out
}

const MAX_GREETER_WALLPAPER_BYTES: u64 = 128 * 1024 * 1024;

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
fn parses_etc_shells_rejects_bidi_controls_unicode_ws_and_handles_crlf() {
    assert!(parse_etc_shells("").is_empty());
    assert!(parse_etc_shells("   \t\r\n# only comments\n  # two\r\n").is_empty());

    // CRLF line endings and Unicode whitespace around an otherwise valid path are trimmed.
    assert_eq!(
        parse_etc_shells("\u{3000}/bin/sh\u{00A0}\r\n/bin/zsh\r\n/bin/sh\r\n"),
        vec!["/bin/sh", "/bin/zsh"]
    );

    // Every canonical Bidi/invisible format scalar embedded mid-path must be rejected.
    for ch in BIDI_AND_FORMAT_17 {
        let raw = format!("/usr/bin/a{ch}b\n/bin/ok\n");
        assert_eq!(
            parse_etc_shells(&raw),
            vec!["/bin/ok"],
            "expected U+{:04X} to be rejected in /etc/shells",
            ch as u32
        );
    }

    // Every C0/DEL/C1 control char embedded mid-path (except CR/LF which split lines) is rejected.
    for ch in control_chars_65() {
        if ch == '\r' || ch == '\n' {
            continue;
        }
        let raw = format!("/usr/bin/a{ch}b\n/bin/ok\n");
        assert_eq!(
            parse_etc_shells(&raw),
            vec!["/bin/ok"],
            "expected control U+{:04X} to be rejected in /etc/shells",
            ch as u32
        );
    }

    // Every non-control non-ASCII Unicode whitespace char embedded mid-path is rejected.
    for ch in NON_CONTROL_UNICODE_WS_18 {
        let raw = format!("/usr/bin/a{ch}b\n/bin/ok\n");
        assert_eq!(
            parse_etc_shells(&raw),
            vec!["/bin/ok"],
            "expected WS U+{:04X} to be rejected in /etc/shells",
            ch as u32
        );
    }

    // Enforce the same 256-byte path limit as `build_chsh_args_with_shells`.
    let exact_256 = format!("/{}", "a".repeat(255));
    let overlong_257 = format!("/{}", "a".repeat(256));
    let overlong_300 = format!("/{}", "a".repeat(300));
    let len_raw = format!("{exact_256}\n{overlong_257}\n{overlong_300}\n/bin/ok\n");
    assert_eq!(parse_etc_shells(&len_raw), vec![exact_256, "/bin/ok".into()]);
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
fn parses_etc_passwd_uid_boundaries_overflow_duplicates_and_whitespace() {
    assert!(parse_etc_passwd_for_uid("", 0).is_none());
    assert!(parse_etc_passwd_for_uid("# only comment\n   \r\n", 0).is_none());

    let raw = "\
root:x:0:0:Super User:/root:/bin/bash\r\n\
sixfields:x:10:10:Six:/home/six\r\n\
neg:x:-1:100:Neg:/home/neg:/bin/sh\r\n\
overflow:x:4294967296:100:Big:/home/big:/bin/sh\r\n\
first:x:1000:1000:   ,room:/home/first:/bin/zsh\r\n\
second:x:1000:1000:Second:/home/second:/bin/bash\r\n\
spaced :x: 1005 :1005:  Jane  ,office:/home/jane:  /usr/bin/fish  :extra\r\n\
noshell:x:1006:1006:No Shell:/home/ns:\r\n\
maxuid:x:4294967295:4294967295:Max:/nonexistent:/usr/bin/nologin\r\n";

    assert_eq!(
        parse_etc_passwd_for_uid(raw, 0),
        Some(("root".into(), "Super User".into(), "/bin/bash".into()))
    );
    assert!(parse_etc_passwd_for_uid(raw, 10).is_none());
    // Duplicate UID: first matching row wins; whitespace-only GECOS falls back to username.
    assert_eq!(
        parse_etc_passwd_for_uid(raw, 1000),
        Some(("first".into(), "first".into(), "/bin/zsh".into()))
    );
    // Extra trailing fields (> 7) still return fields[6] trimmed.
    assert_eq!(
        parse_etc_passwd_for_uid(raw, 1005),
        Some(("spaced".into(), "Jane".into(), "/usr/bin/fish".into()))
    );
    assert_eq!(
        parse_etc_passwd_for_uid(raw, 1006),
        Some(("noshell".into(), "No Shell".into(), String::new()))
    );
    assert_eq!(
        parse_etc_passwd_for_uid(raw, u32::MAX),
        Some(("maxuid".into(), "Max".into(), "/usr/bin/nologin".into()))
    );

    // Non-canonical UID strings (e.g. leading `+` sign or empty field) must be rejected.
    for bad_uid in ["+2000", "+0", ""] {
        let bad_row = format!("quirk:x:{bad_uid}:2000:Quirk:/home/quirk:/bin/sh\n");
        assert!(
            parse_etc_passwd_for_uid(&bad_row, 2000).is_none()
                && parse_etc_passwd_for_uid(&bad_row, 0).is_none(),
            "expected UID '{bad_uid}' to be rejected"
        );
    }
}

#[test]
fn admin_wheel_classifier_and_libc_group_probe_behave_safely() {
    assert!(is_admin_wheel_member(&["users".into(), "wheel".into()]));
    assert!(is_admin_wheel_member(&["sudo".into()]));
    assert!(!is_admin_wheel_member(&["users".into(), "video".into()]));
    assert!(!is_admin_wheel_member(&[]));
    // Exact lowercase match only: case variants, substrings, and padded names do not grant admin.
    assert!(!is_admin_wheel_member(&[
        "WHEEL".into(),
        "Sudo".into(),
        "wheelers".into(),
        "pseudo".into(),
        " wheel".into(),
    ]));

    let lookup = |uid| (uid == 2137).then(|| ("alex".to_owned(), 3071));
    let mut calls = 0;
    let groups = user_groups_from(
        2137,
        lookup,
        |name, primary, entries| {
            calls += 1;
            assert_eq!(name.to_bytes(), b"alex");
            assert_eq!(primary, 3071);
            if entries.len() == 32 {
                return Err(48);
            }
            assert_eq!(entries.len(), 48);
            entries[..5].copy_from_slice(&[3071, 901, 901, 902, 903]);
            Ok(5)
        },
        |gid| match gid {
            3071 => Some("users".into()),
            901 => Some("wheel".into()),
            902 => Some(String::new()),
            _ => None,
        },
    );
    assert_eq!(calls, 2);
    assert_eq!(groups, ["users", "wheel"]);
    for uid in [u32::MAX - 1, u32::MAX] {
        assert!(
            user_groups_from(
                uid,
                lookup,
                |_, _, _| panic!("unknown user"),
                |_| panic!("unexpected lookup")
            )
            .is_empty()
        );
    }
    for invalid in [Ok(33), Err(0), Err(16), Err(48), Err(1025), Err(usize::MAX)] {
        assert!(
            user_groups_from(2137, lookup, |_, _, _| invalid, |_| panic!("invalid count"))
                .is_empty()
        );
    }
}

#[test]
fn validates_posix_username_boundaries() {
    for ok in [
        "a",
        "0",
        "Z_9-a.b",
        "_svc-01.test",
        "a-",
        "a..b",
        "...",
    ] {
        assert!(
            validate_posix_username(ok).is_ok(),
            "expected '{ok:?}' to be accepted"
        );
    }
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
            matches!(validate_posix_username(bad), Err(SystemOpsError::Validation(_))),
            "expected '{bad:?}' to fail Validation"
        );
    }
    assert!(matches!(
        validate_posix_username(&"u".repeat(33)),
        Err(SystemOpsError::Validation(_))
    ));

    for ch in BIDI_AND_FORMAT_17 {
        let s = format!("u{ch}a");
        assert!(
            validate_posix_username(&s).is_err(),
            "expected username with Bidi U+{:04X} to be rejected",
            ch as u32
        );
    }
    for ch in control_chars_65() {
        let s = format!("u{ch}a");
        assert!(
            validate_posix_username(&s).is_err(),
            "expected username with control U+{:04X} to be rejected",
            ch as u32
        );
    }
    for ch in NON_CONTROL_UNICODE_WS_18 {
        let s = format!("u{ch}a");
        assert!(
            validate_posix_username(&s).is_err(),
            "expected username with WS U+{:04X} to be rejected",
            ch as u32
        );
    }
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

    let group_exec = tmp.0.join("group-exec-shell");
    fs::write(&group_exec, b"#!/bin/sh\n").expect("write group exec shell");
    fs::set_permissions(&group_exec, fs::Permissions::from_mode(0o010))
        .expect("chmod group exec shell");

    let other_exec = tmp.0.join("other-exec-shell");
    fs::write(&other_exec, b"#!/bin/sh\n").expect("write other exec shell");
    fs::set_permissions(&other_exec, fs::Permissions::from_mode(0o001))
        .expect("chmod other exec shell");

    let symlink_shell = tmp.0.join("link-shell");
    std::os::unix::fs::symlink(&exec_shell, &symlink_shell).expect("symlink shell");

    let exec_str = exec_shell.to_string_lossy().into_owned();
    let nonexec_str = nonexec_shell.to_string_lossy().into_owned();
    let group_exec_str = group_exec.to_string_lossy().into_owned();
    let other_exec_str = other_exec.to_string_lossy().into_owned();
    let symlink_str = symlink_shell.to_string_lossy().into_owned();
    let missing_str = tmp.0.join("missing-shell").to_string_lossy().into_owned();
    let dir_str = tmp.0.to_string_lossy().into_owned();
    let exact_256 = format!("/{}", "a".repeat(255));
    let overlong_257 = format!("/{}", "a".repeat(256));

    let allowed = vec![
        exec_str.clone(),
        nonexec_str.clone(),
        group_exec_str.clone(),
        other_exec_str.clone(),
        symlink_str.clone(),
        missing_str.clone(),
        dir_str.clone(),
        exact_256.clone(),
        overlong_257.clone(),
    ];

    assert_eq!(
        build_chsh_args_with_shells("alice", &exec_str, &allowed, true).expect("valid exec shell"),
        vec!["chsh", "-s", &exec_str, "alice"]
    );
    // Any execute bit (`0o111`) and symlinks to executable regular files (e.g. `/bin/sh`) pass.
    assert!(build_chsh_args_with_shells("alice", &group_exec_str, &allowed, true).is_ok());
    assert!(build_chsh_args_with_shells("alice", &other_exec_str, &allowed, true).is_ok());
    assert!(build_chsh_args_with_shells("alice", &symlink_str, &allowed, true).is_ok());

    // Exact 256-byte path passes when `require_shell_file = false`; 257-byte fails.
    assert!(build_chsh_args_with_shells("alice", &exact_256, &allowed, false).is_ok());
    assert!(build_chsh_args_with_shells("alice", &overlong_257, &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", &missing_str, &allowed, false).is_ok());

    assert!(build_chsh_args_with_shells("alice", &nonexec_str, &allowed, true).is_err());
    assert!(build_chsh_args_with_shells("alice", &missing_str, &allowed, true).is_err());
    assert!(build_chsh_args_with_shells("alice", &dir_str, &allowed, true).is_err());
    assert!(build_chsh_args_with_shells("alice", "", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", &exec_str, &[], false).is_err());
    assert!(build_chsh_args_with_shells("alice", "/usr/bin/unlisted", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", "bin/bash", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("alice", "/bin/bad sh", &allowed, false).is_err());
    assert!(build_chsh_args_with_shells("-evil", &exec_str, &allowed, true).is_err());

    // Bidi, control, and non-control Unicode whitespace chars are rejected even if allowlisted.
    for ch in BIDI_AND_FORMAT_17 {
        let bad = format!("/bin/a{ch}b");
        assert!(
            build_chsh_args_with_shells("alice", &bad, std::slice::from_ref(&bad), false).is_err(),
            "expected shell with Bidi U+{:04X} to be rejected",
            ch as u32
        );
    }
    for ch in control_chars_65() {
        let bad = format!("/bin/a{ch}b");
        assert!(
            build_chsh_args_with_shells("alice", &bad, std::slice::from_ref(&bad), false).is_err(),
            "expected shell with control U+{:04X} to be rejected",
            ch as u32
        );
    }
    for ch in NON_CONTROL_UNICODE_WS_18 {
        let bad = format!("/bin/a{ch}b");
        assert!(
            build_chsh_args_with_shells("alice", &bad, std::slice::from_ref(&bad), false).is_err(),
            "expected shell with WS U+{:04X} to be rejected",
            ch as u32
        );
    }
}

mod wallpaper;

#[tokio::test]
async fn async_polkit_entrypoints_reject_invalid_inputs_before_spawn() {
    let tmp = TempFixtureDir::new("acct-async-guard");
    let png = tmp.0.join("ok.png");
    fs::write(&png, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").expect("write png");
    let link = tmp.0.join("sym.png");
    std::os::unix::fs::symlink(&png, &link).expect("create symlink");
    let dangling = tmp.0.join("dangling.png");
    std::os::unix::fs::symlink(tmp.0.join("missing.png"), &dangling).expect("create dangling");
    let spoofed = tmp.0.join("spoofed.png");
    fs::write(&spoofed, b"not-an-image").expect("write spoofed");
    let mismatched = tmp.0.join("png_named.jpg");
    fs::write(&mismatched, b"\x89PNG\r\n\x1a\n").expect("write mismatched");
    let bmp = tmp.0.join("nope.bmp");

    assert!(matches!(
        set_user_login_shell_via_polkit("-bad", "/bin/sh").await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        set_user_login_shell_via_polkit("alice\u{202E}", "/bin/sh").await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        set_user_login_shell_via_polkit("nobody", "/nonexistent/niridesk-shell").await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        set_user_login_shell_via_polkit("nobody", "/bin/sh\x07").await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(&link).await,
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(&dangling).await,
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(&bmp).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(&spoofed).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(&mismatched).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(Path::new("")).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(&tmp.0).await,
        Err(SystemOpsError::Validation(_))
    ));
}
