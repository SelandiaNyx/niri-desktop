//! Unit tests for `niridesk_sys::cmd_env` binary lookup and environment sanitization.
//!
//! - **What this file owns**: Parallel-safe, `env::set_var`-free unit tests verifying bare-name
//!   rejection, absolute-only `PATH` + fallback resolution, env-variable validators, `env_clear()`
//!   poison stripping, and `SessionEnvScope` scoping for both `std::process::Command` and
//!   `tokio::process::Command`.
//! - **Explicitly does NOT touch**: Global process environment variables or host configuration.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command as StdCommand;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::process::Command as TokioCommand;

use crate::fs_safe::private_runtime_or_temp_dir;

use super::{
    SAFE_SYSTEM_PATH, SessionEnvScope, apply_sanitized_env_std, apply_sanitized_env_tokio,
    is_valid_abs_env_path, is_valid_dbus_address, is_valid_session_type, is_valid_wayland_display,
    resolve_abs_bin_in_path, resolve_abs_bin_in_path_var, sanitized_std_command,
    sanitized_tokio_command,
};

fn sorted_env_pairs<'a>(
    envs: impl Iterator<Item = (&'a OsStr, Option<&'a OsStr>)>,
) -> Vec<(String, Option<String>)> {
    let mut pairs: Vec<_> = envs
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|val| val.to_string_lossy().into_owned()),
            )
        })
        .collect();
    pairs.sort_unstable();
    pairs
}

fn full_valid_env() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
        ("WAYLAND_DISPLAY", "wayland-1"),
        ("XDG_SESSION_TYPE", "wayland"),
        ("NIRI_SOCKET", "/run/user/1000/niri.wayland-1.42.sock"),
        ("LD_PRELOAD", "/tmp/evil.so"),
        ("BASH_ENV", "/tmp/evil.sh"),
        ("PYTHONHOME", "/tmp/evil-py"),
    ])
}

#[test]
fn resolve_rejects_unsafe_binary_names() {
    let bad_names = [
        "", ".", "..", "../sh", "/bin/sh", "a/b", r"a\b",
        "foo..bar", "foo\0bar", "foo\nbar", "foo\x7fbar", "foo\u{0085}bar",
    ];
    for name in bad_names {
        assert_eq!(
            resolve_abs_bin_in_path_var(name, Some(OsStr::new("/usr/bin")), SAFE_SYSTEM_PATH),
            None,
            "expected rejection for {name:?}"
        );
        assert_eq!(
            resolve_abs_bin_in_path(name),
            None,
            "expected rejection from live PATH helper for {name:?}"
        );
    }
}

#[test]
fn resolve_searches_absolute_path_then_fallback_and_checks_exec_bit() {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = private_runtime_or_temp_dir(&format!("cmd-env-test-{}-{nanos}", std::process::id()))
        .unwrap();
    let primary = root.join("primary");
    let fallback = root.join("fallback");
    fs::create_dir_all(&primary).unwrap();
    fs::create_dir_all(&fallback).unwrap();

    // Non-executable file and directory in primary must be skipped.
    let non_exec = primary.join("demo-tool");
    fs::write(&non_exec, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();

    let dir_collision = primary.join("dir-bin");
    fs::create_dir_all(&dir_collision).unwrap();
    fs::set_permissions(&dir_collision, fs::Permissions::from_mode(0o755)).unwrap();

    // Executable in fallback must be picked when primary has only a non-executable file.
    let fb_tool = fallback.join("demo-tool");
    fs::write(&fb_tool, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fb_tool, fs::Permissions::from_mode(0o755)).unwrap();

    let mut noisy_path = OsString::from(":./relative:bin:");
    noisy_path.push(&primary);
    let fb_str = fallback.to_str().unwrap();

    assert_eq!(
        resolve_abs_bin_in_path_var("demo-tool", Some(&noisy_path), fb_str),
        Some(fb_tool.clone())
    );
    assert_eq!(resolve_abs_bin_in_path_var("dir-bin", Some(&noisy_path), fb_str), None);

    // Once primary's file becomes executable, it wins over fallback.
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        resolve_abs_bin_in_path_var("demo-tool", Some(&noisy_path), fb_str),
        Some(non_exec)
    );

    // Relative-only PATH skips CWD and still resolves through fallback.
    assert_eq!(
        resolve_abs_bin_in_path_var("demo-tool", Some(OsStr::new(":./bin:rel")), fb_str),
        Some(fb_tool)
    );

    let sh_path = resolve_abs_bin_in_path("sh").expect("sh must resolve via PATH or fallback");
    assert!(sh_path.is_absolute());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn env_validators_enforce_path_and_control_char_rules() {
    assert!(is_valid_abs_env_path(OsStr::new("/run/user/1000")));
    assert!(is_valid_abs_env_path(OsStr::new("/run/user/1000/niri.wayland-1.42.sock")));
    for bad in [
        "", "run/user/1000", "./sock",
        "/run/user/1000\0", "/run/user/1000\n", "/run/user/1000\t",
        "/run/user/1000\x7f", "/run/user/1000\u{0085}",
    ] {
        assert!(!is_valid_abs_env_path(OsStr::new(bad)), "expected invalid abs path for {bad:?}");
    }

    assert!(is_valid_dbus_address(OsStr::new("unix:path=/run/user/1000/bus")));
    for bad in [
        "", "unix:path=/tmp/a\0b", "unix:path=/tmp/a\nb",
        "unix:path=/tmp/a\rb", "unix:path=/tmp/a\x7fb", "unix:path=/tmp/a\u{0085}b",
    ] {
        assert!(!is_valid_dbus_address(OsStr::new(bad)), "expected invalid dbus addr for {bad:?}");
    }

    for good in ["wayland-0", "wayland-1", "niri.wayland-1.1234.sock"] {
        assert!(is_valid_wayland_display(OsStr::new(good)), "expected valid WAYLAND_DISPLAY: {good:?}");
    }
    for bad in ["", ".", "..", "a..b", "sub/wayland-0", r"sub\wayland-0", "wayland-0\0", "wayland-0\n"] {
        assert!(!is_valid_wayland_display(OsStr::new(bad)), "expected invalid WAYLAND_DISPLAY: {bad:?}");
    }

    for good in ["wayland", "x11", "tty", "mir", "unspecified"] {
        assert!(is_valid_session_type(OsStr::new(good)));
    }
    for bad in ["", "WAYLAND", "wayland\n", "wayland;id", "custom"] {
        assert!(!is_valid_session_type(OsStr::new(bad)));
    }
}

#[test]
fn apply_sanitized_env_clears_poison_and_scopes_both_command_types() {
    let fake_env = full_valid_env();
    let home = OsStr::new("/home/tester");

    let cases = [
        (
            SessionEnvScope::Minimal,
            vec![
                ("HOME", Some("/home/tester")),
                ("LC_ALL", Some("C")),
                ("NO_COLOR", Some("1")),
                ("PATH", Some(SAFE_SYSTEM_PATH)),
            ],
        ),
        (
            SessionEnvScope::UserBus,
            vec![
                ("DBUS_SESSION_BUS_ADDRESS", Some("unix:path=/run/user/1000/bus")),
                ("HOME", Some("/home/tester")),
                ("LC_ALL", Some("C")),
                ("NO_COLOR", Some("1")),
                ("PATH", Some(SAFE_SYSTEM_PATH)),
                ("XDG_RUNTIME_DIR", Some("/run/user/1000")),
            ],
        ),
        (
            SessionEnvScope::WaylandSession,
            vec![
                ("DBUS_SESSION_BUS_ADDRESS", Some("unix:path=/run/user/1000/bus")),
                ("HOME", Some("/home/tester")),
                ("LC_ALL", Some("C")),
                ("NO_COLOR", Some("1")),
                ("PATH", Some(SAFE_SYSTEM_PATH)),
                ("WAYLAND_DISPLAY", Some("wayland-1")),
                ("XDG_RUNTIME_DIR", Some("/run/user/1000")),
                ("XDG_SESSION_TYPE", Some("wayland")),
            ],
        ),
        (
            SessionEnvScope::NiriSession,
            vec![
                ("DBUS_SESSION_BUS_ADDRESS", Some("unix:path=/run/user/1000/bus")),
                ("HOME", Some("/home/tester")),
                ("LC_ALL", Some("C")),
                ("NIRI_SOCKET", Some("/run/user/1000/niri.wayland-1.42.sock")),
                ("NO_COLOR", Some("1")),
                ("PATH", Some(SAFE_SYSTEM_PATH)),
                ("WAYLAND_DISPLAY", Some("wayland-1")),
                ("XDG_RUNTIME_DIR", Some("/run/user/1000")),
                ("XDG_SESSION_TYPE", Some("wayland")),
            ],
        ),
    ];

    for (scope, expected) in cases {
        let expected_owned: Vec<(String, Option<String>)> = expected
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.map(str::to_string)))
            .collect();

        let mut std_cmd = StdCommand::new("/bin/true");
        std_cmd.env("LD_PRELOAD", "/tmp/evil.so").env("BASH_ENV", "/tmp/evil.sh");
        apply_sanitized_env_std(&mut std_cmd, scope, Some(home), |k| {
            fake_env.get(k).copied().map(OsString::from)
        });
        assert_eq!(sorted_env_pairs(std_cmd.get_envs()), expected_owned, "{scope:?} std");

        let mut tokio_cmd = TokioCommand::new("/bin/true");
        tokio_cmd.env("LD_PRELOAD", "/tmp/evil.so").env("BASH_ENV", "/tmp/evil.sh");
        apply_sanitized_env_tokio(&mut tokio_cmd, scope, Some(home), |k| {
            fake_env.get(k).copied().map(OsString::from)
        });
        assert_eq!(sorted_env_pairs(tokio_cmd.as_std().get_envs()), expected_owned, "{scope:?} tokio");
    }
}

#[test]
fn apply_sanitized_env_drops_invalid_session_values() {
    let invalid_env = BTreeMap::from([
        ("XDG_RUNTIME_DIR", "relative/runtime"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/tmp/bus\nbad"),
        ("WAYLAND_DISPLAY", "../wayland-0"),
        ("XDG_SESSION_TYPE", "wayland;evil"),
        ("NIRI_SOCKET", "relative/niri.sock"),
    ]);
    let expected = vec![
        ("LC_ALL".to_string(), Some("C".to_string())),
        ("NO_COLOR".to_string(), Some("1".to_string())),
        ("PATH".to_string(), Some(SAFE_SYSTEM_PATH.to_string())),
    ];

    let mut std_cmd = StdCommand::new("/bin/true");
    apply_sanitized_env_std(
        &mut std_cmd,
        SessionEnvScope::NiriSession,
        Some(OsStr::new("relative/home\n")),
        |k| invalid_env.get(k).copied().map(OsString::from),
    );
    assert_eq!(sorted_env_pairs(std_cmd.get_envs()), expected);

    let mut tokio_cmd = TokioCommand::new("/bin/true");
    apply_sanitized_env_tokio(
        &mut tokio_cmd,
        SessionEnvScope::NiriSession,
        Some(OsStr::new("/home/bad\0user")),
        |k| invalid_env.get(k).copied().map(OsString::from),
    );
    assert_eq!(sorted_env_pairs(tokio_cmd.as_std().get_envs()), expected);
}

#[test]
fn sanitized_command_constructors_resolve_abs_bin_and_enforce_not_found() {
    let std_cmd = sanitized_std_command("sh", SessionEnvScope::Minimal).unwrap();
    assert!(Path::new(std_cmd.get_program()).is_absolute());
    let std_envs = sorted_env_pairs(std_cmd.get_envs());
    for (k, v) in &std_envs {
        assert!(
            matches!(k.as_str(), "HOME" | "LC_ALL" | "NO_COLOR" | "PATH"),
            "unexpected env key {k:?} = {v:?}"
        );
    }
    assert!(std_envs.contains(&("PATH".to_string(), Some(SAFE_SYSTEM_PATH.to_string()))));
    assert!(std_envs.contains(&("LC_ALL".to_string(), Some("C".to_string()))));
    assert!(std_envs.contains(&("NO_COLOR".to_string(), Some("1".to_string()))));

    let tokio_cmd = sanitized_tokio_command("sh", SessionEnvScope::UserBus).unwrap();
    assert!(Path::new(tokio_cmd.as_std().get_program()).is_absolute());
    for (k, _) in sorted_env_pairs(tokio_cmd.as_std().get_envs()) {
        assert!(
            matches!(
                k.as_str(),
                "HOME" | "LC_ALL" | "NO_COLOR" | "PATH" | "XDG_RUNTIME_DIR" | "DBUS_SESSION_BUS_ADDRESS"
            ),
            "unexpected env key {k:?}"
        );
    }

    for bad in ["../sh", "/bin/sh", "definitely-not-a-real-niridesk-bin-xyz"] {
        assert_eq!(
            sanitized_std_command(bad, SessionEnvScope::Minimal).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            sanitized_tokio_command(bad, SessionEnvScope::Minimal).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}

#[path = "tests/cmd_env_extra.rs"]
mod extra;

#[test]
fn helper_executes_the_current_image_with_a_minimal_environment() {
    let cmd = super::sanitized_tokio_reexec();
    let argv = cmd.as_std();
    assert_eq!(argv.get_program(), std::ffi::OsStr::new("/proc/self/exe"));
    let env: std::collections::HashMap<_, _> = argv.get_envs().collect();
    assert_eq!(env[std::ffi::OsStr::new("LC_ALL")],Some(std::ffi::OsStr::new("C")));
    assert!(env.keys().all(|k| matches!(k.to_str(),Some("PATH"|"HOME"|"LC_ALL"|"NO_COLOR"))));
}
