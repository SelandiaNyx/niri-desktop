//! Focused unit tests for `desktop_sessions` submodules (`types`, `exec_parser`, `discovery`,
//! and `selection`).
//!
//! Zero-GTK test boundary: uses RAII temporary directories keyed by PID + monotonic `AtomicU64`
//! sequence and never mutates process `PATH` or host `/usr/share/*-sessions`.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}',
];

fn all_65_c0_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-greeter-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn owned_args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn session_kind_and_is_niri_and_session_env_cover_all_variants() {
    assert_eq!(SessionKind::Wayland.xdg_session_type(), "wayland");
    assert_eq!(SessionKind::Custom.xdg_session_type(), "wayland");
    assert_eq!(SessionKind::X11.xdg_session_type(), "x11");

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

    let by_id = DesktopSession {
        id: "NIRI".to_string(),
        name: "Other".to_string(),
        exec_raw: "wm".to_string(),
        command: vec!["wm".to_string()],
        desktop_names: Vec::new(),
        kind: SessionKind::Wayland,
        source_path: None,
    };
    assert!(by_id.is_niri());

    let by_desktop_names = DesktopSession {
        id: "custom".to_string(),
        name: "Custom".to_string(),
        exec_raw: "wm".to_string(),
        command: vec!["wm".to_string()],
        desktop_names: vec!["foo".to_string(), "NiRi".to_string()],
        kind: SessionKind::X11,
        source_path: None,
    };
    assert!(by_desktop_names.is_niri());
    assert_eq!(
        by_desktop_names.session_env(),
        vec![
            "XDG_SESSION_TYPE=x11",
            "XDG_CURRENT_DESKTOP=foo:NiRi",
            "XDG_SESSION_DESKTOP=foo",
        ]
    );

    // `is_niri()` compares binary basename ASCII case-insensitively like `id`/`name`/`desktop_names`.
    for exe in ["/usr/bin/NIRI", "/usr/bin/Niri-Session"] {
        let upper_bin = DesktopSession {
            id: "other".to_string(),
            name: "Other".to_string(),
            exec_raw: exe.to_string(),
            command: vec![exe.to_string()],
            desktop_names: Vec::new(),
            kind: SessionKind::Wayland,
            source_path: None,
        };
        assert!(upper_bin.is_niri(), "expected is_niri() for {exe}");
    }

    let non_niri = DesktopSession {
        id: "sway".to_string(),
        name: "Sway".to_string(),
        exec_raw: "sway".to_string(),
        command: vec!["sway".to_string()],
        desktop_names: vec!["sway".to_string()],
        kind: SessionKind::Custom,
        source_path: None,
    };
    assert!(!non_niri.is_niri());
    assert_eq!(
        non_niri.session_env(),
        vec![
            "XDG_SESSION_TYPE=wayland",
            "XDG_CURRENT_DESKTOP=sway",
            "XDG_SESSION_DESKTOP=sway",
        ]
    );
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
        parse_desktop_exec(""),
        Err(SessionParseError::EmptyCommand)
    ));
    assert!(matches!(
        parse_desktop_exec("   "),
        Err(SessionParseError::EmptyCommand)
    ));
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
    // All 13 spec field codes are stripped standalone, while `%%` becomes literal `%`.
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
fn exec_parser_handles_all_17_bidi_all_65_controls_and_all_18_unicode_ws() {
    // All 17 Bidi/invisible format chars are preserved inside tokens without panicking.
    for ch in ALL_17_BIDI {
        let arg = format!("app{ch}end");
        assert_eq!(parse_desktop_exec(&arg), Ok(vec![arg]));
    }

    // All 65 C0+C1 control chars: whitespace controls split unquoted tokens; non-WS stay intact.
    let mut ctrl_count = 0usize;
    for ch in all_65_c0_c1_controls() {
        ctrl_count += 1;
        let input = format!("a{ch}b");
        let expected = if ch.is_whitespace() {
            owned_args(&["a", "b"])
        } else {
            vec![input.clone()]
        };
        assert_eq!(
            parse_desktop_exec(&input),
            Ok(expected),
            "unexpected control handling: U+{:04X}",
            ch as u32
        );
        // Inside double quotes, all controls are preserved verbatim.
        let quoted = format!("\"{input}\"");
        assert_eq!(parse_desktop_exec(&quoted), Ok(vec![input]));
    }
    assert_eq!(ctrl_count, 65);

    // All 18 non-control Unicode whitespace chars split unquoted tokens and yield EmptyCommand alone.
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(
            parse_desktop_exec(&format!("left{ws}right")),
            Ok(owned_args(&["left", "right"])),
            "expected Unicode WS split: U+{:04X}",
            ws as u32
        );
        assert_eq!(
            parse_desktop_exec(&ws.to_string()),
            Err(SessionParseError::EmptyCommand)
        );
    }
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
    let Ok(argv) = parse_desktop_exec(&big_exec) else {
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
    let base = TempDirGuard::new("oversized");
    let oversized_exec = "a".repeat(260 * 1024);
    let oversized_desktop = format!("[Desktop Entry]\nName=Huge\nExec=huge {oversized_exec}\n");
    fs::write(base.path().join("huge.desktop"), oversized_desktop).unwrap();

    let discovered = discover_sessions_in_dirs(&[base.path()], &[], false);
    assert_eq!(discovered, vec![DesktopSession::default_niri()]);
}

#[test]
fn parse_desktop_file_str_filters_visibility_crlf_duplicates_and_bad_exec() {
    let content = "\
[Ignored]\r\n\
Name=Wrong\r\n\
Exec=wrong\r\n\
[Desktop Entry]\r\n\
# comment line\r\n\
NoEqualsLine\r\n\
Name=\r\n\
Name=Example\r\n\
Name=DuplicateIgnored\r\n\
Name[zh_CN]=示例\r\n\
Exec=env FOO=bar example-wm --start %u\r\n\
Exec=ignored-second\r\n\
DesktopNames=EXAMPLE; ; WL;;\r\n\
[Desktop Action Extra]\r\n\
NoDisplay=true\r\n\
Exec=ignored\r\n";
    let src = PathBuf::from("/virtual/example.desktop");
    let parsed = parse_desktop_file_str(content, "example", SessionKind::Wayland, Some(src.clone()), false)
        .expect("entry should parse");
    assert_eq!(parsed.name, "Example");
    assert_eq!(parsed.command, vec!["env", "FOO=bar", "example-wm", "--start"]);
    assert_eq!(parsed.desktop_names, vec!["EXAMPLE", "WL"]);
    assert_eq!(parsed.source_path, Some(src));

    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Hidden\nExec=wm\nNoDisplay=true\n", "h", SessionKind::X11, None, false).is_none());
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Hidden\nExec=wm\nHidden=TRUE\n", "h", SessionKind::X11, None, false).is_none());
    // Missing Name, missing Exec, or malformed Exec returns None.
    assert!(parse_desktop_file_str("[Desktop Entry]\nExec=wm\n", "m", SessionKind::Wayland, None, false).is_none());
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=NoExec\n", "m", SessionKind::Wayland, None, false).is_none());
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Bad\nExec=\"unterminated\n", "m", SessionKind::Wayland, None, false).is_none());
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=OnlyCode\nExec=%f %u\n", "m", SessionKind::Wayland, None, false).is_none());

    // `Hidden` and `NoDisplay` follow the same first-wins rule as `Name`/`Exec`/`DesktopNames`/`TryExec`.
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Hide\nExec=wm\nHidden=true\nHidden=false\n", "h1", SessionKind::Wayland, None, false).is_none());
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Show\nExec=wm\nHidden=false\nHidden=true\n", "h2", SessionKind::Wayland, None, false).is_some());
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Hide\nExec=wm\nNoDisplay=true\nNoDisplay=false\n", "n1", SessionKind::Wayland, None, false).is_none());
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Show\nExec=wm\nNoDisplay=false\nNoDisplay=true\n", "n2", SessionKind::Wayland, None, false).is_some());
    // Empty `Hidden=`/`NoDisplay=` is ignored so the first non-empty value wins.
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Hide\nExec=wm\nHidden=\nHidden=true\n", "h3", SessionKind::Wayland, None, false).is_none());
    assert!(parse_desktop_file_str("[Desktop Entry]\nName=Hide\nExec=wm\nNoDisplay=\nNoDisplay=true\n", "n3", SessionKind::Wayland, None, false).is_none());

    let missing_try_exec =
        "[Desktop Entry]\nName=Missing\nExec=wm\nTryExec=/nonexistent/niridesk-bin\n";
    assert!(parse_desktop_file_str(missing_try_exec, "m", SessionKind::Wayland, None, true).is_none());
    assert!(parse_desktop_file_str(missing_try_exec, "m", SessionKind::Wayland, None, false).is_some());
}

#[test]
fn executable_exists_checks_permissions_dirs_nul_and_dot_segments() {
    for bad in ["", "   ", ".", "..", "foo\0bar", "./sh", "../bin/sh", "bin/sh"] {
        assert!(!executable_exists(bad), "expected false for {bad:?}");
    }

    let base = TempDirGuard::new("exec-check");
    let exec_u = base.path().join("exec-user");
    let exec_g = base.path().join("exec-group");
    let exec_o = base.path().join("exec-other");
    let plain_path = base.path().join("plain-file");
    let dir_path = base.path().join("exec-dir");
    for (p, mode) in [
        (&exec_u, 0o100),
        (&exec_g, 0o010),
        (&exec_o, 0o001),
        (&plain_path, 0o644),
    ] {
        fs::write(p, "#!/bin/sh\n").unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    }
    fs::create_dir_all(&dir_path).unwrap();
    fs::set_permissions(&dir_path, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(executable_exists(&exec_u.to_string_lossy()));
    assert!(!executable_exists(&format!("{}/./exec-user", base.path().display())));
    assert!(!executable_exists(&format!("{}/sub/../exec-user", base.path().display())));
    assert!(executable_exists(&exec_g.to_string_lossy()));
    assert!(executable_exists(&exec_o.to_string_lossy()));
    assert!(!executable_exists(&plain_path.to_string_lossy()));
    assert!(!executable_exists(&dir_path.to_string_lossy()));
    assert!(!executable_exists(&base.path().join("missing").to_string_lossy()));
}

#[test]
fn discover_sessions_deduplicates_per_kind_ignores_non_desktop_and_follows_symlinks() {
    let wl_dir_a = TempDirGuard::new("wl-a");
    let wl_dir_b = TempDirGuard::new("wl-b");
    let x11_dir = TempDirGuard::new("x11");

    // Same stem with different case deduplicates within Wayland (first sorted wins).
    fs::write(wl_dir_a.path().join("Alpha.desktop"), "[Desktop Entry]\nName=AlphaA\nExec=alpha-a\n").unwrap();
    fs::write(wl_dir_b.path().join("alpha.desktop"), "[Desktop Entry]\nName=AlphaB\nExec=alpha-b\n").unwrap();
    // Uppercase extension `.DESKTOP` is accepted; `.txt` and directory named `dir.desktop` ignored.
    fs::write(wl_dir_a.path().join("beta.DESKTOP"), "[Desktop Entry]\nName=Beta\nExec=beta\n").unwrap();
    fs::write(wl_dir_a.path().join("ignored.txt"), "[Desktop Entry]\nName=Txt\nExec=txt\n").unwrap();
    fs::create_dir_all(wl_dir_a.path().join("dir.desktop")).unwrap();
    // Symlink is followed because `discovery.rs` calls `read_string_bounded_strict(..., false)`.
    let real_file = wl_dir_b.path().join("real.conf");
    fs::write(&real_file, "[Desktop Entry]\nName=Link\nExec=link\n").unwrap();
    symlink(&real_file, wl_dir_a.path().join("link.desktop")).unwrap();

    // Same stem in X11 is kept because dedup key is `(SessionKind, stem)`.
    fs::write(x11_dir.path().join("alpha.desktop"), "[Desktop Entry]\nName=AlphaX11\nExec=alpha-x11\n").unwrap();

    let missing_dir = wl_dir_a.path().join("does-not-exist");
    let sessions = discover_sessions_in_dirs(
        &[missing_dir.as_path(), wl_dir_a.path(), wl_dir_b.path()],
        &[x11_dir.path()],
        false,
    );
    let summary: Vec<(&str, &str, SessionKind)> = sessions
        .iter()
        .map(|s| (s.id.as_str(), s.name.as_str(), s.kind))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("Alpha", "AlphaA", SessionKind::Wayland),
            ("beta", "Beta", SessionKind::Wayland),
            ("link", "Link", SessionKind::Wayland),
            ("alpha", "AlphaX11", SessionKind::X11),
        ]
    );
}

#[test]
fn default_session_index_and_resolve_override_cover_matching_and_custom() {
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
        exec_raw: "sway --debug".to_string(),
        command: vec!["sway".to_string(), "--debug".to_string()],
        desktop_names: vec!["sway".to_string()],
        kind: SessionKind::Wayland,
        source_path: None,
    };
    let niri = DesktopSession::default_niri();

    assert_eq!(default_session_index(&[]), 0);
    assert_eq!(default_session_index(std::slice::from_ref(&x11)), 0);
    assert_eq!(default_session_index(&[x11.clone(), wayland.clone()]), 1);
    assert_eq!(default_session_index(&[x11.clone(), wayland.clone(), niri.clone()]), 2);

    // Blank override behaves like None.
    let (empty_resolved, empty_idx) = resolve_sessions_with_override(Vec::new(), Some("   ")).unwrap();
    assert_eq!(empty_idx, 0);
    assert_eq!(empty_resolved, vec![DesktopSession::default_niri()]);

    // Existing match by id, name, and raw exec (case-insensitive).
    let list = vec![x11.clone(), wayland.clone(), niri.clone()];
    assert_eq!(resolve_sessions_with_override(list.clone(), Some("SWAY")).unwrap().1, 1);
    assert_eq!(resolve_sessions_with_override(list.clone(), Some("openbox")).unwrap().1, 0);
    assert_eq!(resolve_sessions_with_override(list, Some("SWAY --DEBUG")).unwrap().1, 1);

    // Custom override prepended at index 0; niri binary override promoted to Wayland/Niri.
    let (custom, custom_idx) =
        resolve_sessions_with_override(vec![x11.clone()], Some("/usr/local/bin/my-wm --flag")).unwrap();
    assert_eq!(custom_idx, 0);
    assert_eq!(custom.len(), 2);
    assert_eq!(custom[0].id, "custom");
    assert_eq!(custom[0].name, "my-wm");
    assert_eq!(custom[0].kind, SessionKind::Custom);
    assert!(custom[0].desktop_names.is_empty());

    let (niri_custom, niri_idx) =
        resolve_sessions_with_override(vec![x11], Some("/usr/local/bin/niri-session")).unwrap();
    assert_eq!(niri_idx, 0);
    assert_eq!(niri_custom[0].name, "Niri");
    assert_eq!(niri_custom[0].kind, SessionKind::Wayland);
    assert_eq!(niri_custom[0].desktop_names, vec!["niri"]);

    assert!(matches!(
        resolve_sessions_with_override(Vec::new(), Some(r#"bad "quote"#)),
        Err(SessionParseError::UnterminatedQuote(_))
    ));
    assert!(matches!(
        resolve_sessions_with_override(Vec::new(), Some("%f %u")),
        Err(SessionParseError::EmptyCommand)
    ));
}
