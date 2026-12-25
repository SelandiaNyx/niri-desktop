//! Focused unit tests for `desktop_sessions` submodules (`types`, `exec_parser`, `discovery`,
//! and `selection`).
//!
//! Zero-GTK test boundary: uses temporary directories cleaned up inline and never mutates process
//! `PATH` or host `/usr/share/*-sessions`.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

#[test]
fn is_niri_matches_id_name_desktop_names_and_binary() {
    let by_binary = DesktopSession {
        id: "custom-wm".to_string(),
        name: "My WM".to_string(),
        exec_raw: "/usr/bin/niri-session".to_string(),
        command: vec!["/usr/bin/niri-session".to_string()],
        desktop_names: Vec::new(),
        kind: SessionKind::Wayland,
        source_path: None,
    };
    assert!(by_binary.is_niri());
    assert_eq!(by_binary.session_env(), vec!["XDG_SESSION_TYPE=wayland"]);

    let non_niri = DesktopSession {
        id: "sway".to_string(),
        name: "Sway".to_string(),
        exec_raw: "sway".to_string(),
        command: vec!["sway".to_string()],
        desktop_names: vec!["sway".to_string()],
        kind: SessionKind::Wayland,
        source_path: None,
    };
    assert!(!non_niri.is_niri());
}

#[test]
fn exec_parser_handles_escapes_trailing_backslash_and_unknown_percent() {
    assert_eq!(
        parse_desktop_exec(r#""a\$b\\c\`d\e" 'x%Uy' %z "" "%U""#).unwrap(),
        vec![r#"a$b\c`d\e"#, "x%Uy", "%z", ""]
    );
    assert!(matches!(
        parse_desktop_exec(r#""trailing\"#),
        Err(SessionParseError::UnterminatedQuote(_))
    ));
    assert!(matches!(
        parse_desktop_exec("   "),
        Err(SessionParseError::EmptyCommand)
    ));
}

#[test]
fn parse_desktop_file_str_filters_visibility_try_exec_and_extra_sections() {
    let content = "\
[Ignored]
Name=Wrong
Exec=wrong
[Desktop Entry]
Name=Example
Name=DuplicateIgnored
Exec=example-wm --start
DesktopNames=EXAMPLE;WL
[Desktop Action Extra]
NoDisplay=true
Exec=ignored
";
    let parsed = parse_desktop_file_str(content, "example", SessionKind::Wayland, None, false)
        .expect("entry should parse");
    assert_eq!(parsed.name, "Example");
    assert_eq!(parsed.command, vec!["example-wm", "--start"]);
    assert_eq!(parsed.desktop_names, vec!["EXAMPLE", "WL"]);

    let no_display = "[Desktop Entry]\nName=Hidden\nExec=wm\nNoDisplay=true\n";
    assert!(parse_desktop_file_str(no_display, "h", SessionKind::X11, None, false).is_none());

    let missing_try_exec =
        "[Desktop Entry]\nName=Missing\nExec=wm\nTryExec=/nonexistent/niridesk-bin\n";
    assert!(
        parse_desktop_file_str(missing_try_exec, "m", SessionKind::Wayland, None, true).is_none()
    );
    assert!(
        parse_desktop_file_str(missing_try_exec, "m", SessionKind::Wayland, None, false).is_some()
    );
}

#[test]
fn executable_exists_checks_explicit_paths_and_blank_inputs() {
    assert!(!executable_exists(""));
    assert!(!executable_exists("   "));

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = env::temp_dir().join(format!(
        "niridesk-greeter-exec-check-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&base).unwrap();
    let exec_path = base.join("run-session");
    let plain_path = base.join("plain-file");
    fs::write(&exec_path, "#!/bin/sh\n").unwrap();
    fs::write(&plain_path, "not exec\n").unwrap();
    fs::set_permissions(&exec_path, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&plain_path, fs::Permissions::from_mode(0o644)).unwrap();

    assert!(executable_exists(&exec_path.to_string_lossy()));
    assert!(!executable_exists(&plain_path.to_string_lossy()));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn default_session_index_prefers_niri_then_wayland_then_zero() {
    let x11 = DesktopSession {
        id: "openbox".to_string(),
        name: "Openbox".to_string(),
        exec_raw: "openbox-session".to_string(),
        command: vec!["openbox-session".to_string()],
        desktop_names: vec!["OPENBOX".to_string()],
        kind: SessionKind::X11,
        source_path: None,
    };
    let wayland = DesktopSession {
        id: "sway".to_string(),
        name: "Sway".to_string(),
        exec_raw: "sway".to_string(),
        command: vec!["sway".to_string()],
        desktop_names: vec!["sway".to_string()],
        kind: SessionKind::Wayland,
        source_path: None,
    };
    let niri = DesktopSession::default_niri();

    assert_eq!(default_session_index(std::slice::from_ref(&x11)), 0);
    assert_eq!(default_session_index(&[x11.clone(), wayland.clone()]), 1);
    assert_eq!(default_session_index(&[x11, wayland, niri]), 2);
}

#[test]
fn resolve_sessions_with_override_handles_custom_and_empty_lists() {
    let (empty_resolved, empty_idx) = resolve_sessions_with_override(Vec::new(), None).unwrap();
    assert_eq!(empty_idx, 0);
    assert_eq!(empty_resolved, vec![DesktopSession::default_niri()]);

    let (custom, custom_idx) =
        resolve_sessions_with_override(Vec::new(), Some("/usr/local/bin/my-wm --flag")).unwrap();
    assert_eq!(custom_idx, 0);
    assert_eq!(custom[0].id, "custom");
    assert_eq!(custom[0].name, "my-wm");
    assert_eq!(custom[0].kind, SessionKind::Custom);
    assert!(custom[0].desktop_names.is_empty());

    assert!(matches!(
        resolve_sessions_with_override(Vec::new(), Some(r#"bad "quote"#)),
        Err(SessionParseError::UnterminatedQuote(_))
    ));
}
