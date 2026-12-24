//! Unit tests for FreeDesktop session discovery, `Exec=` parsing, and login user enumeration.

use std::env;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

    #[test]
    fn desktop_exec_parser_handles_quotes_escapes_and_field_codes() {
        assert_eq!(
            parse_desktop_exec("niri-session").unwrap(),
            vec!["niri-session"]
        );

        assert_eq!(
            parse_desktop_exec(r#""/usr/local/bin/my compositor" --config 'a b' --flag="hi \"niridesk\"" %U %f %%literal"#)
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
    fn desktop_session_discovery_prefers_niri_and_supports_xsessions_fallback() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = env::temp_dir().join(format!(
            "niridesk-greeter-sessions-{}-{nanos}",
            std::process::id()
        ));
        let wl_dir = base.join("wayland-sessions");
        let x11_dir = base.join("xsessions");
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
        let (matched, midx) =
            resolve_sessions_with_override(sessions, Some("Openbox")).unwrap();
        assert_eq!(midx, 2);
        assert_eq!(matched[midx].name, "Openbox");

        // Verify empty directories fall back cleanly to built-in Niri session.
        let empty_fallback =
            discover_sessions_in_dirs(&[&base.join("missing-wl")], &[&base.join("missing-x11")], false);
        assert_eq!(empty_fallback.len(), 1);
        assert_eq!(empty_fallback[0], DesktopSession::default_niri());

        let _ = fs::remove_dir_all(&base);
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

        let (users_bob, idx_bob) = parse_login_users_from_passwd(passwd, Some("bob"));
        assert_eq!(users_bob.len(), 2);
        assert_eq!(users_bob[idx_bob].username, "bob");

        let (users_custom, idx_custom) = parse_login_users_from_passwd(passwd, Some("guest"));
        assert_eq!(users_custom.len(), 3);
        assert_eq!(idx_custom, 0);
        assert_eq!(users_custom[0].username, "guest");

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
    fn login_defs_and_systemd_homed_nss_enumeration_work_and_deduplicate() {
        let defs = "\
# Comment
UID_MIN 1000
UID_MAX 60000
SYS_UID_MAX 999
";
        assert_eq!(parse_login_defs_uid_range(defs), (1000, 60000));
        let passwd_out = enumerate_nss_passwd_bounded(64).expect("NSS passwd should yield entries");
        assert!(passwd_out.lines().any(|l| l.starts_with("root:")));
        assert_eq!(parse_login_defs_uid_range("UID_MIN 5000\nUID_MAX 100"), (1000, 60000));

        let merged = "\
root:x:0:0:root:/root:/usr/bin/bash
alice:x:1000:1000:Alice:/home/alice:/usr/bin/fish
homeduser:x:60123:60123:Homed User:/home/homeduser:/usr/bin/bash
alice:x:1000:1000:Alice Duplicate:/home/alice:/usr/bin/fish
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
";
        let (users, idx) = parse_login_users_with_uid_range(merged, (1000, 60000), None);
        assert_eq!(users.len(), 2);
        assert_eq!(users[idx].username, "alice");
        assert_eq!(users[1].username, "homeduser");
        assert_eq!(users[1].uid, Some(60123));

        // Pure username-input fallback when no regular or homed users exist.
        let (empty, empty_idx) = parse_login_users_with_uid_range("root:x:0:0:r:/root:/bin/bash\n", (1000, 60000), None);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[empty_idx].username, DEFAULT_GREETER_USER);
    }
