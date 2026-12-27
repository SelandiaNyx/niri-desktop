//! Unit tests for FreeDesktop session discovery, `Exec=` parsing, and login user enumeration.
//!
//! - **Owns**: End-to-end tests for `session` (`desktop_sessions` + `login_users`), covering
//!   quoting/escaping/field-code boundaries, `.desktop` discovery deduplication & fallback,
//!   `/etc/login.defs` UID range parsing, `/etc/passwd` + `systemd-homed` filtering, and
//!   Bidi/control/Unicode-whitespace/overflow handling.
//! - **Does NOT own**: Production code (zero `env::set_var`, zero GTK display, zero hardcoded
//!   host user paths). All filesystem fixtures use a panic-safe RAII `TempDir` (`PID + AtomicU64`).

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::*;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Panic-safe temporary directory scoped by process ID and monotonic counter.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

const BIDI_17: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: &[char] = &[
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

#[test]
fn desktop_exec_parser_handles_quotes_escapes_and_field_codes() {
    assert_eq!(
        parse_desktop_exec("niri-session").unwrap(),
        vec!["niri-session"]
    );

    assert_eq!(
        parse_desktop_exec(
            r#""/usr/local/bin/my compositor" --config 'a b' --flag="hi \"niridesk\"" %U %f %%literal"#
        )
        .unwrap(),
        vec![
            "/usr/local/bin/my compositor",
            "--config",
            "a b",
            "--flag=hi \"niridesk\"",
            "%literal",
        ]
    );

    assert_eq!(
        parse_desktop_exec(r#"env WAYLAND_DISPLAY=1 dbus-run-session -- sway --file=%f %F"#)
            .unwrap(),
        vec![
            "env",
            "WAYLAND_DISPLAY=1",
            "dbus-run-session",
            "--",
            "sway",
            "--file=",
        ]
    );

    assert_eq!(
        parse_desktop_exec(r#"my\ app --empty "" %k"#).unwrap(),
        vec!["my app", "--empty", ""]
    );

    assert!(matches!(
        parse_desktop_exec(r#"niri "unterminated"#),
        Err(SessionParseError::UnterminatedQuote(_))
    ));
    assert!(matches!(
        parse_desktop_exec("   %U %f  "),
        Err(SessionParseError::EmptyCommand)
    ));
}

#[test]
fn desktop_exec_parser_unicode_ws_bidi_and_control_boundaries() {
    // All 18 non-ASCII non-control Unicode whitespace codepoints act as argument separators.
    for &ws in UNICODE_WS_18 {
        let input = format!("niri{ws}--session");
        assert_eq!(
            parse_desktop_exec(&input).unwrap(),
            vec!["niri", "--session"],
            "U+{:04X} should split unquoted tokens",
            ws as u32
        );
        let ws_only = ws.to_string();
        assert_eq!(
            parse_desktop_exec(&ws_only),
            Err(SessionParseError::EmptyCommand),
            "U+{:04X}-only Exec= should be EmptyCommand",
            ws as u32
        );
    }

    // All 17 Bidi/invisible format codepoints do not crash or split tokens.
    let bidi_blob: String = BIDI_17.iter().collect();
    let exec = format!("app {bidi_blob}x");
    let parsed = parse_desktop_exec(&exec).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0], "app");
    assert_eq!(parsed[1], format!("{bidi_blob}x"));

    // All 65 control chars (C0 0x00..=0x1F, DEL 0x7F, C1 0x80..=0x9F) parse without panic.
    let mut ctrl_count = 0_usize;
    for cp in (0x00u32..=0x1F).chain(std::iter::once(0x7F)).chain(0x80u32..=0x9F) {
        let ch = char::from_u32(cp).unwrap();
        assert!(ch.is_control());
        ctrl_count += 1;
        let quoted = format!("cmd \"{ch}\"");
        let args = parse_desktop_exec(&quoted).unwrap();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "cmd");
        assert_eq!(args[1].chars().next(), Some(ch));
    }
    assert_eq!(ctrl_count, 65);
}

#[test]
fn desktop_session_discovery_prefers_niri_and_supports_xsessions_fallback() {
    let temp = TempDir::new("niridesk-greeter-sessions");
    let wl_dir = temp.path().join("wayland-sessions");
    let x11_dir = temp.path().join("xsessions");
    fs::create_dir_all(&wl_dir).unwrap();
    fs::create_dir_all(&x11_dir).unwrap();

    fs::write(
        wl_dir.join("01-hyprland.desktop"),
        "[Desktop Entry]\nName=Hyprland\nExec=Hyprland %U\nDesktopNames=Hyprland\n",
    )
    .unwrap();
    fs::write(
        wl_dir.join("02-niri.desktop"),
        "[Desktop Entry]\nName=Niri\nComment=Scrollable tiling\nExec=niri-session\nDesktopNames=niri;\n[Desktop Action Extra]\nName=Ignored\nExec=wrong\n",
    )
    .unwrap();
    fs::write(
        wl_dir.join("03-hidden.desktop"),
        "[Desktop Entry]\nName=Hidden\nExec=secret\nHidden=true\n",
    )
    .unwrap();
    fs::write(
        x11_dir.join("openbox.desktop"),
        "[Desktop Entry]\nName=Openbox\nExec=/usr/bin/openbox-session\nDesktopNames=OPENBOX;X11\n",
    )
    .unwrap();

    let sessions = discover_sessions_in_dirs(&[&wl_dir], &[&x11_dir], false);
    assert_eq!(sessions.len(), 3);
    assert_eq!(default_session_index(&sessions), 1);
    assert_eq!(sessions[1].name, "Niri");
    assert_eq!(sessions[1].command, vec!["niri-session"]);
    assert_eq!(
        sessions[1].session_env(),
        vec![
            "XDG_SESSION_TYPE=wayland",
            "XDG_CURRENT_DESKTOP=niri",
            "XDG_SESSION_DESKTOP=niri",
        ]
    );
    assert_eq!(sessions[2].kind, SessionKind::X11);
    assert_eq!(
        sessions[2].session_env(),
        vec![
            "XDG_SESSION_TYPE=x11",
            "XDG_CURRENT_DESKTOP=OPENBOX:X11",
            "XDG_SESSION_DESKTOP=OPENBOX",
        ]
    );

    // Verify `--session` custom override prepends & selects cleanly.
    let (overridden, idx) =
        resolve_sessions_with_override(sessions.clone(), Some("niri --session")).unwrap();
    assert_eq!(idx, 0);
    assert_eq!(overridden[0].command, vec!["niri", "--session"]);
    assert_eq!(overridden[0].name, "Niri");

    // Verify matching existing session name selects it without duplicating.
    let (matched, midx) = resolve_sessions_with_override(sessions, Some("Openbox")).unwrap();
    assert_eq!(midx, 2);
    assert_eq!(matched[midx].name, "Openbox");

    // Verify empty directories fall back cleanly to built-in Niri session.
    let empty_fallback = discover_sessions_in_dirs(
        &[&temp.path().join("missing-wl")],
        &[&temp.path().join("missing-x11")],
        false,
    );
    assert_eq!(empty_fallback.len(), 1);
    assert_eq!(empty_fallback[0], DesktopSession::default_niri());
}

#[test]
fn desktop_session_discovery_deduplicates_per_kind_and_filters_invalid_entries() {
    let temp = TempDir::new("niridesk-greeter-dedup");
    let wl1 = temp.path().join("wl1");
    let wl2 = temp.path().join("wl2");
    let x11 = temp.path().join("x11");
    fs::create_dir_all(&wl1).unwrap();
    fs::create_dir_all(&wl2).unwrap();
    fs::create_dir_all(&x11).unwrap();

    // Subdirectory ending in `.desktop` and non-desktop file must be ignored.
    fs::create_dir_all(wl1.join("fake-dir.desktop")).unwrap();
    fs::write(
        wl1.join("README.txt"),
        "[Desktop Entry]\nName=Ignored\nExec=nope\n",
    )
    .unwrap();

    // First dir wins case-insensitively on stem within same SessionKind.
    fs::write(
        wl1.join("Shared.desktop"),
        "[Desktop Entry]\nName=First Shared\nExec=first-wm\n",
    )
    .unwrap();
    fs::write(
        wl2.join("shared.DESKTOP"),
        "[Desktop Entry]\nName=Second Shared\nExec=second-wm\n",
    )
    .unwrap();

    // Same stem in X11 is kept because dedup key is `(SessionKind, stem)`.
    fs::write(
        x11.join("shared.desktop"),
        "[Desktop Entry]\nName=X11 Shared\nExec=x11-wm\n",
    )
    .unwrap();

    // Broken Exec= line and missing Name= are skipped cleanly.
    fs::write(
        wl2.join("broken.desktop"),
        "[Desktop Entry]\nName=Broken\nExec=bad \"quote\n",
    )
    .unwrap();
    fs::write(wl2.join("nameless.desktop"), "[Desktop Entry]\nExec=wm\n").unwrap();

    // TryExec= checks executable permissions on explicit path.
    let exec_bin = temp.path().join("valid-wm");
    fs::write(&exec_bin, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&exec_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let non_exec_bin = temp.path().join("non-exec-wm");
    fs::write(&non_exec_bin, "data\n").unwrap();
    fs::set_permissions(&non_exec_bin, fs::Permissions::from_mode(0o644)).unwrap();

    fs::write(
        wl2.join("ok-tryexec.desktop"),
        format!(
            "[Desktop Entry]\nName=OkTry\nExec=ok-wm\nTryExec={}\n",
            exec_bin.display()
        ),
    )
    .unwrap();
    fs::write(
        wl2.join("bad-tryexec.desktop"),
        format!(
            "[Desktop Entry]\nName=BadTry\nExec=bad-wm\nTryExec={}\n",
            non_exec_bin.display()
        ),
    )
    .unwrap();

    let sessions = discover_sessions_in_dirs(&[&wl1, &wl2], &[&x11], true);
    let names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["First Shared", "OkTry", "X11 Shared"]);
    assert!(!executable_exists("foo\0bar"));
    assert!(!executable_exists("."));
    assert!(!executable_exists(".."));
}

#[test]
fn desktop_file_parser_and_override_edge_cases() {
    // Empty/whitespace `session_override` falls back to default selection.
    let sessions = vec![
        DesktopSession {
            id: "sway".to_string(),
            name: "Sway".to_string(),
            exec_raw: "sway-run".to_string(),
            command: vec!["sway-run".to_string()],
            desktop_names: vec!["sway".to_string()],
            kind: SessionKind::Wayland,
            source_path: None,
        },
        DesktopSession::default_niri(),
    ];
    let (_, idx_ws) = resolve_sessions_with_override(sessions.clone(), Some("   \t ")).unwrap();
    assert_eq!(idx_ws, 1);

    // Override matches by `id`, `name`, or raw `Exec=` case-insensitively without duplicating.
    let (m_id, i_id) = resolve_sessions_with_override(sessions.clone(), Some("SWAY")).unwrap();
    assert_eq!(m_id.len(), 2);
    assert_eq!(i_id, 0);
    let (m_exec, i_exec) = resolve_sessions_with_override(sessions, Some("SWAY-RUN")).unwrap();
    assert_eq!(m_exec.len(), 2);
    assert_eq!(i_exec, 0);

    // DesktopNames drops empty segments and trims whitespace around semicolons.
    let parsed = parse_desktop_file_str(
        "[Desktop Entry]\nName=Test\nExec=env A=1 test-wm\nDesktopNames= ; foo ; ; bar ; \n",
        "test",
        SessionKind::Wayland,
        None,
        false,
    )
    .unwrap();
    assert_eq!(parsed.command, vec!["env", "A=1", "test-wm"]);
    assert_eq!(parsed.desktop_names, vec!["foo", "bar"]);
    assert_eq!(
        parsed.session_env(),
        vec![
            "XDG_SESSION_TYPE=wayland",
            "XDG_CURRENT_DESKTOP=foo:bar",
            "XDG_SESSION_DESKTOP=foo",
        ]
    );

    // `Hidden=`/`NoDisplay=` match `Name=`/`Exec=`/`DesktopNames=`/`TryExec=` with first-value-wins.
    let hidden_first = parse_desktop_file_str(
        "[Desktop Entry]\nName=First\nName=Second\nExec=wm\nHidden=true\nHidden=false\n",
        "hidden_first",
        SessionKind::Wayland,
        None,
        false,
    );
    assert!(hidden_first.is_none());
    let visible_first = parse_desktop_file_str(
        "[Desktop Entry]\nName=First\nName=Second\nExec=wm\nHidden=false\nHidden=true\n",
        "visible_first",
        SessionKind::Wayland,
        None,
        false,
    );
    assert_eq!(visible_first.unwrap().name, "First");
}

#[test]
fn passwd_parser_filters_system_users_and_defaults_to_first_user_or_override() {
    let passwd = "\
root:x:0:0:root:/root:/usr/bin/bash
greeter:x:969:969:greetd greeter:/var/lib/greeter:/usr/bin/nologin
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
alice:x:1001:1001:Alice Doe,,,:/home/alice:/usr/bin/zsh
bob:x:1000:1000:Bob Example:/home/bob:/usr/bin/bash
servicebot:x:1002:1002:Bot:/srv/bot:/bin/false
";

    let (users, idx) = parse_login_users_from_passwd(passwd, None);
    assert_eq!(users.len(), 2);
    assert_eq!(users[idx].username, "alice");
    assert_eq!(users[idx].display_name.as_deref(), Some("Alice Doe"));

    let (users_bob, idx_bob) = parse_login_users_from_passwd(passwd, Some("bob"));
    assert_eq!(users_bob.len(), 2);
    assert_eq!(users_bob[idx_bob].username, "bob");

    let (users_custom, idx_custom) = parse_login_users_from_passwd(passwd, Some("guest"));
    assert_eq!(users_custom.len(), 3);
    assert_eq!(idx_custom, 0);
    assert_eq!(users_custom[0].username, "guest");
    assert_eq!(users_custom[0].uid, None);

    let (fallback, fb_idx) = parse_login_users_from_passwd("", None);
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[fb_idx].username, DEFAULT_GREETER_USER);
    assert!(fallback[fb_idx].username.is_empty());
    assert_eq!(fallback[fb_idx].uid, None);

    let system_only = "\
root:x:0:0:root:/root:/usr/bin/bash
greeter:x:969:969:greetd greeter:/var/lib/greeter:/usr/bin/nologin
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
";
    let (sys_fb, sys_idx) = parse_login_users_from_passwd(system_only, None);
    assert_eq!(sys_fb.len(), 1);
    assert_eq!(sys_fb[sys_idx].username, "");
    assert_eq!(sys_fb[sys_idx].uid, None);
}

#[test]
fn login_defs_uid_boundaries_and_overflow_inputs() {
    assert_eq!(
        parse_login_defs_uid_range("# comment\nUID_MIN 1000\nUID_MAX 60000\nSYS_UID_MAX 999\n"),
        (1000, 60000)
    );
    // Inverted range falls back to `(1000, 60000)`.
    assert_eq!(
        parse_login_defs_uid_range("UID_MIN 5000\nUID_MAX 100"),
        (1000, 60000)
    );
    // Inline comments and tabs are tolerated; negative / u32-overflow / non-numeric values ignored.
    assert_eq!(
        parse_login_defs_uid_range(
            "UID_MIN\t2000 # start\nUID_MAX\t50000\nUID_MIN -5\nUID_MAX 4294967296\nUID_MIN abc\n"
        ),
        (2000, 50000)
    );
    // Missing keys keep defaults; single-token lines are skipped.
    assert_eq!(parse_login_defs_uid_range("UID_MIN\nUID_MAX\n"), (1000, 60000));
    assert_eq!(parse_login_defs_uid_range("UID_MIN 1500\n"), (1500, 60000));

    // Exact UID boundary enforcement: 0 and >=65534 are always blocked even under wide login.defs;
    // systemd-homed 60001..=60513 is always admitted even under narrow login.defs.
    let edge_passwd = "\
zero:x:0:0:Zero:/:/bin/sh
below:x:999:999:Below:/:/bin/sh
minok:x:1000:1000:Min:/:/bin/sh
maxok:x:5000:5000:Max:/:/bin/sh
gap:x:5001:5001:Gap:/:/bin/sh
homed_lo:x:60001:60001:HomedLo:/:/bin/sh
homed_hi:x:60513:60513:HomedHi:/:/bin/sh
homed_over:x:60514:60514:HomedOver:/:/bin/sh
nobody_edge:x:65534:65534:Nobody:/:/bin/sh
high_uid:x:4294967295:4294967295:MaxU32:/:/bin/sh
overflow_uid:x:4294967296:4294967296:Overflow:/:/bin/sh
";
    let (users, _) = parse_login_users_with_uid_range(edge_passwd, (0, u32::MAX), None);
    let names: Vec<&str> = users.iter().map(|u| u.username.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "below",
            "minok",
            "maxok",
            "gap",
            "homed_lo",
            "homed_hi",
            "homed_over"
        ]
    );

    let (narrow, _) = parse_login_users_with_uid_range(edge_passwd, (1000, 5000), None);
    let narrow_names: Vec<&str> = narrow.iter().map(|u| u.username.as_str()).collect();
    assert_eq!(narrow_names, vec!["minok", "maxok", "homed_lo", "homed_hi"]);
}

#[test]
fn passwd_parser_shell_filtering_malformed_lines_and_nss_bounds() {
    let tricky = "\
# comment line

short:x:1000:1000
:x:1000:1000::/home/e:/bin/sh
baduid:x:notnum:1000::/home/b:/bin/sh
nologin_upper:x:1001:1001::/home/n:/usr/bin/NOLOGIN
sync_shell:x:1002:1002::/home/s:/bin/sync
halt_shell:x:1003:1003::/home/h:/sbin/halt
shutdown_shell:x:1004:1004::/home/d:/sbin/shutdown
empty_shell:x:1005:1005::/home/e:
valid_empty_gecos:x:1006:1006:,,,:/home/v:/bin/bash
valid_whitespace:x:1007:1007:  Jane  :/home/j:/bin/zsh
";
    let (users, idx) = parse_login_users_with_uid_range(tricky, (1000, 60000), Some("   \t  "));
    assert_eq!(idx, 0);
    assert_eq!(users.len(), 2);
    assert_eq!(users[0].username, "valid_empty_gecos");
    assert_eq!(users[0].display_name, None);
    assert_eq!(users[1].username, "valid_whitespace");
    assert_eq!(users[1].display_name.as_deref(), Some("Jane"));

    // NSS bounded enumeration: 0 returns None, small entry bound returns valid entries incl. root;
    // `run_getent_passwd_bounded` enforces both `NSS_PASSWD_MAX_ENTRIES` (4096) and `max_bytes`.
    assert!(enumerate_nss_passwd_bounded(0).is_none());
    let passwd_out = enumerate_nss_passwd_bounded(64).expect("NSS passwd should yield entries");
    assert!(passwd_out.lines().any(|l| l.starts_with("root:")));
    assert!(passwd_out.lines().count() <= 64);
    assert!(super::login_users::run_getent_passwd_bounded(Duration::from_millis(500), 0).is_none());
    let byte_capped =
        super::login_users::run_getent_passwd_bounded(Duration::from_millis(500), passwd_out.len())
            .expect("NSS passwd within full byte budget should yield entries");
    assert!(byte_capped.len() <= passwd_out.len());
    if let Some(first_len) = byte_capped.lines().next().map(|l| l.len() + 1)
        && first_len > 0
    {
        let tight =
            super::login_users::run_getent_passwd_bounded(Duration::from_millis(500), first_len)
                .expect("single-line byte budget should yield first NSS entry");
        assert!(tight.len() <= first_len);
        assert!(
            super::login_users::run_getent_passwd_bounded(
                Duration::from_millis(500),
                first_len - 1
            )
            .is_none()
        );
    }

    let merged = "\
root:x:0:0:root:/root:/usr/bin/bash
alice:x:1000:1000:Alice:/home/alice:/usr/bin/fish
homeduser:x:60123:60123:Homed User:/home/homeduser:/usr/bin/bash
alice:x:1000:1000:Alice Duplicate:/home/alice:/usr/bin/fish
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
";
    let (deduped, d_idx) = parse_login_users_with_uid_range(merged, (1000, 60000), None);
    assert_eq!(deduped.len(), 2);
    assert_eq!(deduped[d_idx].username, "alice");
    assert_eq!(deduped[1].username, "homeduser");
    assert_eq!(deduped[1].uid, Some(60123));

    // Pure username-input fallback when no regular or homed users exist.
    let (empty, empty_idx) =
        parse_login_users_with_uid_range("root:x:0:0:r:/root:/bin/bash\n", (1000, 60000), None);
    assert_eq!(empty.len(), 1);
    assert_eq!(empty[empty_idx].username, DEFAULT_GREETER_USER);
}
