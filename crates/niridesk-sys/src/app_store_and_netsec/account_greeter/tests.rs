//! Focused Unit Tests for `account_greeter` (`niridesk-sys`).
//!
//! - **What this file owns**: Isolated unit tests using process-scoped RAII temp directories:
//!   - `/etc/shells` & `/etc/passwd` edge-case parsing (CRLF, overflow, duplicate UID, GECOS,
//!     all 17 Bidi/invisible format scalars, all 65 C0+DEL+C1 controls, all 18 non-control
//!     non-ASCII Unicode whitespace scalars) and `is_admin_wheel_member` classification.
//!   - `probe_user_groups_libc` safety on current UID and nonexistent high UIDs.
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

use super::passwd_probe::is_admin_wheel_member;
use super::{
    GREETD_CONFIG_PATH, GREETER_BG_TARGET_PATH, build_chsh_args_with_shells,
    build_greeter_wallpaper_install_args, parse_etc_passwd_for_uid, parse_etc_shells,
    probe_user_groups_libc, set_user_login_shell_via_polkit, sync_wallpaper_to_greeter_via_polkit,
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

    // SAFETY: `getuid()` is thread-safe and infallible.
    let current_groups = probe_user_groups_libc(unsafe { libc::getuid() });
    assert!(!current_groups.is_empty());
    assert!(current_groups.iter().all(|g| !g.is_empty()));
    let mut dedup = current_groups.clone();
    dedup.sort();
    dedup.dedup();
    assert_eq!(dedup.len(), current_groups.len());

    // Extremely high UIDs should safely return an empty list without crashing.
    assert!(probe_user_groups_libc(u32::MAX - 1).is_empty());
    assert!(probe_user_groups_libc(u32::MAX).is_empty());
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

#[test]
fn greeter_wallpaper_validation_covers_formats_magic_and_symlinks() {
    let tmp = TempFixtureDir::new("acct-greeter-wp");

    let png = tmp.0.join("ok.png");
    fs::write(&png, b"\x89PNG\r\n\x1a\n").expect("write minimal 8-byte png");
    let jpg = tmp.0.join("ok.JPG");
    fs::write(&jpg, b"\xff\xd8\xff").expect("write minimal 3-byte jpg");
    let jpeg = tmp.0.join("ok.JpEg");
    fs::write(&jpeg, b"\xff\xd8\xff\xe0\x00\x10JFIF").expect("write jpeg");
    let webp = tmp.0.join("ok.WeBp");
    fs::write(&webp, b"RIFF\x00\x00\x00\x00WEBP").expect("write minimal 12-byte webp");
    // Malicious-looking shell metacharacters in a regular filename must still work safely.
    let weird = tmp.0.join("my 'wall' & $100%.pNg");
    fs::write(&weird, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").expect("write weird-name png");

    for valid in [&png, &jpg, &jpeg, &webp, &weird] {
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

    // Symlink (live and dangling) must be rejected as PermissionDenied.
    let link = tmp.0.join("link.png");
    std::os::unix::fs::symlink(&png, &link).expect("create symlink");
    assert!(matches!(
        validate_greeter_wallpaper_source(&link),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    let dangling = tmp.0.join("dangling.png");
    std::os::unix::fs::symlink(tmp.0.join("gone.png"), &dangling).expect("create dangling link");
    assert!(matches!(
        validate_greeter_wallpaper_source(&dangling),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Exact truncated magic-byte boundaries & wrong RIFF FourCC.
    for (name, bytes) in [
        ("short7.png", b"\x89PNG\r\n\x1a".as_slice()),
        ("short2.jpg", b"\xff\xd8".as_slice()),
        ("short11.webp", b"RIFF\x00\x00\x00\x00WEB".as_slice()),
        ("avi.webp", b"RIFF\x00\x00\x00\x00AVI ".as_slice()),
        ("spoofed.webp", b"not-a-real-webp-file".as_slice()),
        ("empty.jpg", b"".as_slice()),
    ] {
        let p = tmp.0.join(name);
        fs::write(&p, bytes).expect("write bad magic fixture");
        assert!(
            matches!(validate_greeter_wallpaper_source(&p), Err(SystemOpsError::Validation(_))),
            "expected '{name}' to fail Validation"
        );
    }

    // Empty path, NUL byte, all 17 Bidi chars, all 65 C0/DEL/C1 control chars.
    assert!(validate_greeter_wallpaper_source(Path::new("")).is_err());
    let nul_path = Path::new(OsStr::from_bytes(b"bad\0name.png"));
    assert!(validate_greeter_wallpaper_source(nul_path).is_err());
    for ch in BIDI_AND_FORMAT_17 {
        let p = tmp.0.join(format!("bad{ch}.png"));
        assert!(
            validate_greeter_wallpaper_source(&p).is_err(),
            "expected wallpaper path with Bidi U+{:04X} to be rejected",
            ch as u32
        );
    }
    for ch in control_chars_65() {
        let p = tmp.0.join(format!("bad{ch}.png"));
        assert!(
            validate_greeter_wallpaper_source(&p).is_err(),
            "expected wallpaper path with control U+{:04X} to be rejected",
            ch as u32
        );
    }

    // Missing extension, unsupported extension, directory, missing file.
    let no_ext = tmp.0.join("noext");
    fs::write(&no_ext, b"\x89PNG\r\n\x1a\n").expect("write noext");
    assert!(validate_greeter_wallpaper_source(&no_ext).is_err());
    let bad_ext = tmp.0.join("bad.svg");
    fs::write(&bad_ext, b"<svg/>").expect("write svg");
    assert!(validate_greeter_wallpaper_source(&bad_ext).is_err());
    assert!(validate_greeter_wallpaper_source(&tmp.0).is_err());
    assert!(validate_greeter_wallpaper_source(&tmp.0.join("missing.png")).is_err());

    // Exact 128 MiB size boundary via sparse file (`set_len` allocates zero data blocks).
    let at_limit = tmp.0.join("at_limit.png");
    let mut f = fs::File::create(&at_limit).expect("create at_limit");
    std::io::Write::write_all(&mut f, b"\x89PNG\r\n\x1a\n").expect("write magic");
    f.set_len(MAX_GREETER_WALLPAPER_BYTES).expect("set exact limit");
    assert!(validate_greeter_wallpaper_source(&at_limit).is_ok());

    let over_limit = tmp.0.join("over_limit.png");
    let f2 = fs::File::create(&over_limit).expect("create over_limit");
    f2.set_len(MAX_GREETER_WALLPAPER_BYTES + 1).expect("set over limit");
    assert!(matches!(
        validate_greeter_wallpaper_source(&over_limit),
        Err(SystemOpsError::Validation(_))
    ));

    // Detected magic format must match the extension family (no cross-format spoofing).
    for (name, bytes) in [
        ("png_named.jpg", b"\x89PNG\r\n\x1a\n".as_slice()),
        ("png_named.jpeg", b"\x89PNG\r\n\x1a\n".as_slice()),
        ("png_named.webp", b"\x89PNG\r\n\x1a\n".as_slice()),
        ("jpg_named.png", b"\xff\xd8\xff\xe0\x00\x10JFIF".as_slice()),
        ("jpg_named.webp", b"\xff\xd8\xff\xe0\x00\x10JFIF".as_slice()),
        ("webp_named.png", b"RIFF\x00\x00\x00\x00WEBP".as_slice()),
        ("webp_named.jpg", b"RIFF\x00\x00\x00\x00WEBP".as_slice()),
        ("webp_named.jpeg", b"RIFF\x00\x00\x00\x00WEBP".as_slice()),
    ] {
        let mismatch = tmp.0.join(name);
        fs::write(&mismatch, bytes).expect("write mismatched image");
        assert!(
            matches!(validate_greeter_wallpaper_source(&mismatch), Err(SystemOpsError::Validation(_))),
            "expected extension/magic mismatch '{name}' to fail Validation"
        );
    }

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

#[test]
fn validate_opened_wallpaper_file_rechecks_fd_size_bounds() {
    use super::greeter_wallpaper::{GreeterImageFormat, read_validated_wallpaper_bytes, validate_opened_wallpaper_file};
    use std::io::Write;
    let tmp = TempFixtureDir::new("acct-fd-size");
    for (name, len, expect_ok) in [
        ("empty.png", 0_u64, false),
        ("exact.png", MAX_GREETER_WALLPAPER_BYTES, true),
        ("over.png", MAX_GREETER_WALLPAPER_BYTES + 1, false),
    ] {
        let p = tmp.0.join(name);
        let mut f = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&p).expect("create");
        if len > 0 { f.write_all(b"\x89PNG\r\n\x1a\n").expect("write png magic"); }
        f.set_len(len).expect("set sparse len");
        let mut rd = fs::File::open(&p).expect("reopen");
        let res = validate_opened_wallpaper_file(&p, GreeterImageFormat::Png, &mut rd);
        assert_eq!(res.is_ok(), expect_ok, "{name} len={len}: {res:?}");
        if !expect_ok {
            assert!(matches!(res, Err(SystemOpsError::Validation(m)) if m.contains("invalid size")));
            assert!(matches!(read_validated_wallpaper_bytes(&p, GreeterImageFormat::Png), Err(SystemOpsError::Validation(m)) if m.contains("invalid size")));
        }
    }
}
