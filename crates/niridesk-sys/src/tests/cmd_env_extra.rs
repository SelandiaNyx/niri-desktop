//! Extended edge-case unit tests for `niridesk_sys::cmd_env` binary lookup and env sanitization.
//!
//! - **What this file owns**: Parallel-safe, `env::set_var`-free edge-case tests covering PATH
//!   segment filtering, execute-bit/symlink variants, control-byte rejection, non-UTF-8 env
//!   validators, missing-HOME poison stripping, and all four `SessionEnvScope` constructor guards.
//! - **Explicitly does NOT touch**: Global process environment variables or host configuration.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::process::Command as TokioCommand;

use crate::fs_safe::private_runtime_or_temp_dir;

use super::super::{
    SAFE_SYSTEM_PATH, SessionEnvScope, apply_sanitized_env_std, apply_sanitized_env_tokio,
    is_valid_abs_env_path, is_valid_dbus_address, is_valid_session_type, is_valid_wayland_display,
    resolve_abs_bin_in_path_var, sanitized_std_command, sanitized_tokio_command,
};
use super::sorted_env_pairs;

fn unique_test_root(label: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    private_runtime_or_temp_dir(&format!("cmd-env-{label}-{}-{nanos}", std::process::id())).unwrap()
}

fn write_mode_file(path: &Path, mode: u32) {
    fs::write(path, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn resolve_handles_empty_relative_dotdot_trailing_slash_and_special_dirs() {
    let root = unique_test_root("segments");
    let primary = root.join("primary");
    let fallback = root.join("fallback");
    let special = root.join("dir with spaces & $ 'quotes'");
    fs::create_dir_all(&primary).unwrap();
    fs::create_dir_all(&fallback).unwrap();
    fs::create_dir_all(&special).unwrap();

    let fb_bin = fallback.join("fb-only");
    let special_bin = special.join("special-tool");
    write_mode_file(&fb_bin, 0o755);
    write_mode_file(&special_bin, 0o755);

    let fb_str = fallback.to_str().unwrap();

    // Empty PATH segments, relative segments, and `.` / `..` segments are skipped safely.
    assert_eq!(
        resolve_abs_bin_in_path_var("fb-only", Some(OsStr::new(":::.:..:./rel:bin/sub:")), fb_str),
        Some(fb_bin.clone())
    );
    // `None` PATH skips primary lookup and still consults the fallback path.
    assert_eq!(
        resolve_abs_bin_in_path_var("fb-only", None, fb_str),
        Some(fb_bin.clone())
    );
    // Empty fallback path yields None when nothing matches in PATH.
    assert_eq!(
        resolve_abs_bin_in_path_var("fb-only", Some(OsStr::new(":::.:..:./rel:")), ""),
        None
    );

    // Trailing slash on an absolute PATH segment still resolves the binary cleanly.
    let mut trailing = OsString::from("::");
    trailing.push(&special);
    trailing.push("/::");
    assert_eq!(
        resolve_abs_bin_in_path_var("special-tool", Some(&trailing), ""),
        Some(special.join("special-tool"))
    );

    // Absolute segment containing `..` still resolves only as an absolute path to the target.
    let parent_via_dotdot = special.join("..");
    let dotdot_path = parent_via_dotdot.as_os_str();
    assert_eq!(
        resolve_abs_bin_in_path_var("nonexistent-dotdot", Some(dotdot_path), ""),
        None
    );
    let primary_bin = primary.join("via-dotdot");
    write_mode_file(&primary_bin, 0o755);
    let mut abs_dotdot = OsString::new();
    abs_dotdot.push(&special);
    abs_dotdot.push("/../primary");
    assert_eq!(
        resolve_abs_bin_in_path_var("via-dotdot", Some(&abs_dotdot), ""),
        Some(special.join("../primary/via-dotdot"))
    );

    // `..` and trailing slashes in the binary name itself are always rejected.
    for bad in ["..", "../fb-only", "primary/fb-only", "fb-only/", "fb..only", "sh/"] {
        assert_eq!(
            resolve_abs_bin_in_path_var(bad, Some(&trailing), fb_str),
            None,
            "expected rejection for {bad:?}"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn resolve_handles_exec_bit_variants_and_symlink_targets() {
    let root = unique_test_root("symlinks");
    let primary = root.join("primary");
    let target_dir = root.join("real-dir");
    fs::create_dir_all(&primary).unwrap();
    fs::create_dir_all(&target_dir).unwrap();
    fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o755)).unwrap();

    // Non-executable regular file must be skipped even with read bits set.
    write_mode_file(&primary.join("mode-644"), 0o644);
    write_mode_file(&primary.join("mode-444"), 0o444);

    // Owner-, group-, and other-only execute bits all satisfy `mode & 0o111 != 0`.
    write_mode_file(&primary.join("mode-100"), 0o100);
    write_mode_file(&primary.join("mode-010"), 0o010);
    write_mode_file(&primary.join("mode-001"), 0o001);

    // Symlink to executable regular file resolves (e.g. Arch `/usr/bin/sh -> bash`).
    let sym_exec = primary.join("sym-exec");
    symlink(primary.join("mode-100"), &sym_exec).unwrap();

    // Symlink to non-executable regular file, symlink to dir, and broken symlink must fail.
    let sym_non_exec = primary.join("sym-non-exec");
    symlink(primary.join("mode-644"), &sym_non_exec).unwrap();
    let sym_dir = primary.join("sym-dir");
    symlink(&target_dir, &sym_dir).unwrap();
    let sym_broken = primary.join("sym-broken");
    symlink(root.join("does-not-exist"), &sym_broken).unwrap();

    let p = primary.as_os_str();
    assert_eq!(resolve_abs_bin_in_path_var("mode-644", Some(p), ""), None);
    assert_eq!(resolve_abs_bin_in_path_var("mode-444", Some(p), ""), None);
    assert_eq!(
        resolve_abs_bin_in_path_var("mode-100", Some(p), ""),
        Some(primary.join("mode-100"))
    );
    assert_eq!(
        resolve_abs_bin_in_path_var("mode-010", Some(p), ""),
        Some(primary.join("mode-010"))
    );
    assert_eq!(
        resolve_abs_bin_in_path_var("mode-001", Some(p), ""),
        Some(primary.join("mode-001"))
    );
    assert_eq!(
        resolve_abs_bin_in_path_var("sym-exec", Some(p), ""),
        Some(sym_exec)
    );
    assert_eq!(resolve_abs_bin_in_path_var("sym-non-exec", Some(p), ""), None);
    assert_eq!(resolve_abs_bin_in_path_var("sym-dir", Some(p), ""), None);
    assert_eq!(resolve_abs_bin_in_path_var("sym-broken", Some(p), ""), None);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn resolve_rejects_all_control_char_classes_and_nul_variants() {
    let bad_names = [
        "\0",
        "sh\0",
        "\0sh",
        "\x01bin",
        "bin\tname",
        "bin\rname",
        "bin\x1bname",
        "bin\x1fname",
        "bin\x7fname",
        "bin\u{0080}",
        "bin\u{009f}",
        "a\\b",
        "\\",
    ];
    for name in bad_names {
        assert_eq!(
            resolve_abs_bin_in_path_var(name, Some(OsStr::new("/usr/bin")), SAFE_SYSTEM_PATH),
            None,
            "expected rejection for {name:?}"
        );
    }
}

#[test]
fn env_validators_handle_non_utf8_and_c1_control_bytes() {
    assert!(is_valid_abs_env_path(OsStr::from_bytes(b"/tmp/\xffdir")));
    assert!(!is_valid_abs_env_path(OsStr::from_bytes(b"/tmp/\xff\nbad")));
    assert!(!is_valid_abs_env_path(OsStr::from_bytes(b"/tmp/\xff\x00")));
    assert!(!is_valid_abs_env_path(OsStr::from_bytes(b"/tmp/\xff\x7f")));
    assert!(!is_valid_abs_env_path(OsStr::from_bytes(b"rel/\xffdir")));
    assert!(!is_valid_abs_env_path(OsStr::new("/run/user/1000\u{0080}")));
    assert!(!is_valid_abs_env_path(OsStr::new("/run/user/1000\u{009f}")));

    assert!(is_valid_dbus_address(OsStr::from_bytes(b"unix:path=/tmp/\xffbus")));
    assert!(!is_valid_dbus_address(OsStr::from_bytes(b"unix:path=/tmp/\xff\x1b")));
    assert!(!is_valid_dbus_address(OsStr::new("unix:path=/tmp/a\u{0080}")));

    assert!(is_valid_wayland_display(OsStr::from_bytes(b"wayland-\xff")));
    assert!(!is_valid_wayland_display(OsStr::from_bytes(b"wayland-\xff/0")));
    assert!(!is_valid_wayland_display(OsStr::from_bytes(b"wayland-\xff\\0")));
    assert!(!is_valid_wayland_display(OsStr::from_bytes(b"wayland-..\xff")));
    assert!(!is_valid_wayland_display(OsStr::from_bytes(b"wayland-\xff\x07")));

    assert!(!is_valid_session_type(OsStr::from_bytes(b"wayland\xff")));
    assert!(!is_valid_session_type(OsStr::new(" wayland")));
    assert!(!is_valid_session_type(OsStr::new("wayland ")));
    assert!(!is_valid_session_type(OsStr::new("X11")));
}

#[test]
fn apply_sanitized_env_overwrites_defaults_handles_missing_home_and_partial_validity() {
    let poison_vars = [
        ("LD_PRELOAD", "/tmp/evil.so"),
        ("LD_LIBRARY_PATH", "/tmp/evil-lib"),
        ("BASH_ENV", "/tmp/evil.sh"),
        ("ENV", "/tmp/evil-env"),
        ("IFS", ":"),
        ("PYTHONHOME", "/tmp/evil-py"),
        ("PYTHONPATH", "/tmp/evil-py-path"),
        ("SHELLOPTS", "xtrace"),
        ("XDG_CONFIG_HOME", "/tmp/evil-cfg"),
        ("DISPLAY", ":99"),
        ("EDITOR", "/tmp/evil-ed"),
        ("PATH", "/tmp/evil-bin"),
        ("LC_ALL", "evil_LOCALE"),
        ("NO_COLOR", "0"),
        ("HOME", "/tmp/evil-home"),
    ];

    // `trusted_home = None` omits HOME while preserving fixed defaults and valid scoped vars.
    let partial_env = BTreeMap::from([
        ("XDG_RUNTIME_DIR", "relative/runtime"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
        ("WAYLAND_DISPLAY", "wayland-2"),
        ("XDG_SESSION_TYPE", "INVALID"),
        ("NIRI_SOCKET", "/run/user/1000/niri.sock"),
    ]);

    let expected_niri = vec![
        ("DBUS_SESSION_BUS_ADDRESS".to_string(), Some("unix:path=/run/user/1000/bus".to_string())),
        ("LC_ALL".to_string(), Some("C".to_string())),
        ("NIRI_SOCKET".to_string(), Some("/run/user/1000/niri.sock".to_string())),
        ("NO_COLOR".to_string(), Some("1".to_string())),
        ("PATH".to_string(), Some(SAFE_SYSTEM_PATH.to_string())),
        ("WAYLAND_DISPLAY".to_string(), Some("wayland-2".to_string())),
    ];

    let mut std_cmd = StdCommand::new("/bin/true");
    for (k, v) in poison_vars {
        std_cmd.env(k, v);
    }
    apply_sanitized_env_std(&mut std_cmd, SessionEnvScope::NiriSession, None, |k| {
        partial_env.get(k).copied().map(OsString::from)
    });
    assert_eq!(sorted_env_pairs(std_cmd.get_envs()), expected_niri);

    let mut tokio_cmd = TokioCommand::new("/bin/true");
    for (k, v) in poison_vars {
        tokio_cmd.env(k, v);
    }
    apply_sanitized_env_tokio(&mut tokio_cmd, SessionEnvScope::NiriSession, None, |k| {
        partial_env.get(k).copied().map(OsString::from)
    });
    assert_eq!(sorted_env_pairs(tokio_cmd.as_std().get_envs()), expected_niri);

    // Control characters (ESC / DEL / C1) in trusted_home are dropped without harming sibling vars.
    let bus_only = BTreeMap::from([("XDG_RUNTIME_DIR", "/run/user/1000")]);
    let expected_bus = vec![
        ("LC_ALL".to_string(), Some("C".to_string())),
        ("NO_COLOR".to_string(), Some("1".to_string())),
        ("PATH".to_string(), Some(SAFE_SYSTEM_PATH.to_string())),
        ("XDG_RUNTIME_DIR".to_string(), Some("/run/user/1000".to_string())),
    ];
    for bad_home in ["", "home/tester", "/home/a\x1bb", "/home/a\x7fb", "/home/a\u{0085}b"] {
        let mut cmd = StdCommand::new("/bin/true");
        apply_sanitized_env_std(
            &mut cmd,
            SessionEnvScope::UserBus,
            Some(OsStr::new(bad_home)),
            |k| bus_only.get(k).copied().map(OsString::from),
        );
        assert_eq!(sorted_env_pairs(cmd.get_envs()), expected_bus, "bad_home={bad_home:?}");
    }
}

#[test]
fn sanitized_command_constructors_enforce_all_four_scopes_and_reject_bad_names() {
    let scopes: [(SessionEnvScope, &[&str]); 4] = [
        (SessionEnvScope::Minimal, &["HOME", "LC_ALL", "NO_COLOR", "PATH"]),
        (
            SessionEnvScope::UserBus,
            &["DBUS_SESSION_BUS_ADDRESS", "HOME", "LC_ALL", "NO_COLOR", "PATH", "XDG_RUNTIME_DIR"],
        ),
        (
            SessionEnvScope::WaylandSession,
            &[
                "DBUS_SESSION_BUS_ADDRESS",
                "HOME",
                "LC_ALL",
                "NO_COLOR",
                "PATH",
                "WAYLAND_DISPLAY",
                "XDG_RUNTIME_DIR",
                "XDG_SESSION_TYPE",
            ],
        ),
        (
            SessionEnvScope::NiriSession,
            &[
                "DBUS_SESSION_BUS_ADDRESS",
                "HOME",
                "LC_ALL",
                "NIRI_SOCKET",
                "NO_COLOR",
                "PATH",
                "WAYLAND_DISPLAY",
                "XDG_RUNTIME_DIR",
                "XDG_SESSION_TYPE",
            ],
        ),
    ];

    for (scope, allowed) in scopes {
        let std_cmd = sanitized_std_command("sh", scope).unwrap();
        let tokio_cmd = sanitized_tokio_command("sh", scope).unwrap();

        for cmd in [&std_cmd, tokio_cmd.as_std()] {
            let prog = Path::new(cmd.get_program());
            assert!(prog.is_absolute(), "{scope:?} program must be absolute: {prog:?}");
            let meta = fs::metadata(prog).unwrap();
            assert!(meta.is_file() && (meta.permissions().mode() & 0o111) != 0);
            assert!(cmd.get_args().next().is_none(), "{scope:?} must start with zero args");

            let envs = sorted_env_pairs(cmd.get_envs());
            assert!(envs.contains(&("PATH".to_string(), Some(SAFE_SYSTEM_PATH.to_string()))));
            assert!(envs.contains(&("LC_ALL".to_string(), Some("C".to_string()))));
            assert!(envs.contains(&("NO_COLOR".to_string(), Some("1".to_string()))));
            for (k, v) in &envs {
                assert!(
                    allowed.contains(&k.as_str()),
                    "{scope:?} leaked unexpected env key {k:?} = {v:?}"
                );
                if matches!(k.as_str(), "HOME" | "XDG_RUNTIME_DIR" | "NIRI_SOCKET")
                    && let Some(val) = v
                {
                    assert!(is_valid_abs_env_path(OsStr::new(val)), "{k:?} invalid: {val:?}");
                }
                if k == "WAYLAND_DISPLAY"
                    && let Some(val) = v
                {
                    assert!(is_valid_wayland_display(OsStr::new(val)), "invalid: {val:?}");
                }
                if k == "XDG_SESSION_TYPE"
                    && let Some(val) = v
                {
                    assert!(is_valid_session_type(OsStr::new(val)), "invalid: {val:?}");
                }
            }
        }
    }

    for bad in ["", ".", "..", "sh/", "a\\b", "sh\0", "sh\n", "sh\u{0085}"] {
        assert_eq!(
            sanitized_std_command(bad, SessionEnvScope::NiriSession).unwrap_err().kind(),
            io::ErrorKind::NotFound,
            "expected NotFound for std {bad:?}"
        );
        assert_eq!(
            sanitized_tokio_command(bad, SessionEnvScope::NiriSession).unwrap_err().kind(),
            io::ErrorKind::NotFound,
            "expected NotFound for tokio {bad:?}"
        );
    }
}
