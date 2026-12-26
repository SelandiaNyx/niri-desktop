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

fn owned_args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn exec_parser_handles_mixed_and_empty_quoting_boundaries() {
    // Adjacent unquoted/double/single segments coalesce into a single argument.
    assert_eq!(
        parse_desktop_exec(r#"pre"mid space"'tail "q"' "" '' """" ''"" "#),
        Ok(owned_args(&[r#"premid spacetail "q""#, "", "", "", ""]))
    );
    // Double quotes treat single quotes literally; single quotes treat double quotes and backslashes literally.
    assert_eq!(
        parse_desktop_exec(r#""it's ok" 'a"b\c' "a\"b" 'x\'"#),
        Ok(owned_args(&["it's ok", r#"a"b\c"#, r#"a"b"#, r"x\"]))
    );
    // Intentional empty quoted arg is preserved even when alone; stripped-only quoted token is dropped.
    assert_eq!(parse_desktop_exec(r#""""#), Ok(owned_args(&[""])));
    assert_eq!(parse_desktop_exec("''"), Ok(owned_args(&[""])));
    assert_eq!(
        parse_desktop_exec(r#"cmd ""%f ""%u """#),
        Ok(owned_args(&["cmd", ""]))
    );
    // Unterminated single or double quotes return UnterminatedQuote with the raw input.
    assert_eq!(
        parse_desktop_exec("cmd 'unterminated"),
        Err(SessionParseError::UnterminatedQuote(
            "cmd 'unterminated".to_string()
        ))
    );
    assert_eq!(
        parse_desktop_exec(r#"cmd "unterminated"#),
        Err(SessionParseError::UnterminatedQuote(
            r#"cmd "unterminated"#.to_string()
        ))
    );
    // Unterminated empty quote variants.
    assert!(matches!(
        parse_desktop_exec("\""),
        Err(SessionParseError::UnterminatedQuote(_))
    ));
    assert!(matches!(
        parse_desktop_exec("'"),
        Err(SessionParseError::UnterminatedQuote(_))
    ));
    // Re-opened single quote after literal close (`'\''` closes at 2nd quote and re-opens at 3rd).
    assert!(matches!(
        parse_desktop_exec(r"'\''"),
        Err(SessionParseError::UnterminatedQuote(_))
    ));
}

#[test]
fn exec_parser_handles_unquoted_and_double_quoted_escapes() {
    // Unquoted backslash escapes the next char directly, including spaces, quotes, `%`, and `\`.
    assert_eq!(
        parse_desktop_exec(r#"my\ app --eq\=1 \\ \" \' \%f \$ \`x\` \t"#),
        Ok(owned_args(&[
            "my app", "--eq=1", r"\", "\"", "'", "%f", "$", "`x`", "t"
        ]))
    );
    // Double-quoted backslash unescapes only `"`, `\`, `$`, and `` ` ``; others keep the backslash.
    assert_eq!(
        parse_desktop_exec(r#""\" \\ \$ \` \n \t \' \%f" "end\\""#),
        Ok(owned_args(&[r#"" \ $ ` \n \t \' \%f"#, r"end\"]))
    );
    // Trailing unquoted backslash does not emit a literal backslash or fail.
    assert_eq!(parse_desktop_exec(r"cmd \"), Ok(owned_args(&["cmd"])));
    assert_eq!(
        parse_desktop_exec(r"\"),
        Err(SessionParseError::EmptyCommand)
    );
}

#[test]
fn exec_parser_strips_field_codes_and_decodes_percent_sequences() {
    // All spec field codes are stripped standalone, while `%%` becomes literal `%`.
    assert_eq!(
        parse_desktop_exec("app %f %F %u %U %d %D %n %N %i %c %k %v %m %%"),
        Ok(owned_args(&["app", "%"]))
    );
    // Combined `%f`/`%u` with surrounding text and `%%` adjacency.
    assert_eq!(
        parse_desktop_exec(r#"app --file=%f "--url=%u" %%%f %%f %%%% % "#),
        Ok(owned_args(&[
            "app", "--file=", "--url=", "%", "%f", "%%", "%"
        ]))
    );
    // Trailing percent right before closing double quote is preserved.
    assert_eq!(
        parse_desktop_exec(r#"app "100%""#),
        Ok(owned_args(&["app", "100%"]))
    );
    // Single quotes prevent both field-code stripping and `%%` decoding.
    assert_eq!(
        parse_desktop_exec("app '%f' '%u' '%%'"),
        Ok(owned_args(&["app", "%f", "%u", "%%"]))
    );
    // Command composed solely of stripped field codes yields EmptyCommand.
    assert_eq!(
        parse_desktop_exec("%f %u %F %U"),
        Err(SessionParseError::EmptyCommand)
    );
}

#[test]
fn exec_parser_preserves_bidi_and_control_chars_without_panicking() {
    let rlo = '\u{202E}';
    let lri = '\u{2066}';
    let pdi = '\u{2069}';
    let zwsp = '\u{200B}';
    let nul = '\u{0000}';
    let esc = '\u{001B}';
    let bidi_arg = format!("app{rlo}gpj.exe{lri}x{pdi}");
    let ctrl_arg = format!("a{zwsp}b{nul}c{esc}[31m");
    let input = format!("{bidi_arg} \"{ctrl_arg}\" \"tab\there\nline\r\" \t\n\r{bidi_arg}\u{00A0}end");

    assert_eq!(
        parse_desktop_exec(&input),
        Ok(vec![
            bidi_arg.clone(),
            ctrl_arg,
            "tab\there\nline\r".to_string(),
            bidi_arg,
            "end".to_string(),
        ])
    );
    // Non-empty Unicode whitespace only behaves as EmptyCommand.
    assert_eq!(
        parse_desktop_exec("\u{00A0}\u{2003}\u{3000}\t\r\n"),
        Err(SessionParseError::EmptyCommand)
    );
}

#[test]
fn exec_parser_handles_oversized_exec_lines_and_discovery_cap() {
    // 64 KiB quoted argument + 1000 short tokens with interleaved `%f`/`%u`/`%%`.
    let big_arg = "x".repeat(64 * 1024);
    let mut parts = Vec::with_capacity(1002);
    parts.push("viewer".to_string());
    parts.push(format!("\"{big_arg}\""));
    for i in 0..1000 {
        parts.push(format!("--arg-{i}=%%val%f%u"));
    }
    let big_exec = parts.join(" ");
    let parsed = parse_desktop_exec(&big_exec);
    let Ok(argv) = parsed else {
        panic!("oversized valid Exec= line should parse cleanly");
    };
    assert_eq!(argv.len(), 1002);
    assert_eq!(argv[0], "viewer");
    assert_eq!(argv[1].len(), 64 * 1024);
    assert_eq!(argv[2], "--arg-0=%val");
    assert_eq!(argv[1001], "--arg-999=%val");

    // Oversized unterminated quote returns UnterminatedQuote intact.
    let bad_big = format!("\"{big_arg}");
    assert!(matches!(
        parse_desktop_exec(&bad_big),
        Err(SessionParseError::UnterminatedQuote(s)) if s.len() == bad_big.len()
    ));

    // Directory discovery rejects `.desktop` files exceeding the 256 KiB bounded read cap.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = env::temp_dir().join(format!(
        "niridesk-greeter-oversized-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&base).unwrap();
    let oversized_exec = "a".repeat(260 * 1024);
    let oversized_desktop = format!("[Desktop Entry]\nName=Huge\nExec=huge {oversized_exec}\n");
    fs::write(base.join("huge.desktop"), oversized_desktop).unwrap();

    let discovered = discover_sessions_in_dirs(&[base.as_path()], &[], false);
    assert_eq!(discovered, vec![DesktopSession::default_niri()]);

    let _ = fs::remove_dir_all(&base);
}
