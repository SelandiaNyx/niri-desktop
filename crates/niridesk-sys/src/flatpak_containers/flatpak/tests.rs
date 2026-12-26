//! Focused unit tests for the `flatpak` submodule covering scope mapping, parser edge cases,
//! override argument generation, and launch spec fallback behavior.
//!
//! - **Owns**: Offline fixture tests for `types`, `parse`, and pure helper logic in `flatpak`.
//! - **Does NOT own**: Cross-module container/Waydroid tests (`flatpak_containers/tests.rs`) or
//!   live host Flatpak mutations.
//! - **Safety boundary**: Zero subprocess execution against host Flatpak state.

use super::*;

#[test]
fn flatpak_scope_and_list_edge_cases_degrade_gracefully() {
    assert_eq!(FlatpakScope::from_installation("user"), FlatpakScope::User);
    assert_eq!(
        FlatpakScope::from_installation("Per-User"),
        FlatpakScope::User
    );
    assert_eq!(
        FlatpakScope::from_installation("user (custom)"),
        FlatpakScope::User
    );
    assert_eq!(
        FlatpakScope::from_installation("system"),
        FlatpakScope::System
    );
    assert_eq!(
        FlatpakScope::from_installation("unknown"),
        FlatpakScope::System
    );
    assert_eq!(FlatpakScope::User.as_flag(), "--user");
    assert_eq!(FlatpakScope::System.as_flag(), "--system");

    let list = "\
\n\
short\trow\t1.0\tstable\n\
org.example.NoName\t   \t2.0\tstable\tflathub\n\
com.example.Alpha\talpha\t1.0\tmain\tflathub\tuser\t12 MB\n\
";
    let apps = parse_flatpak_list_output(list);
    assert_eq!(apps.len(), 2);
    assert_eq!(apps[0].app_id, "com.example.Alpha");
    assert_eq!(apps[0].scope, FlatpakScope::User);
    assert_eq!(apps[0].size, "12 MB");
    // Missing name falls back to app_id; missing installation defaults to System.
    assert_eq!(apps[1].app_id, "org.example.NoName");
    assert_eq!(apps[1].name, "org.example.NoName");
    assert_eq!(apps[1].scope, FlatpakScope::System);
    assert_eq!(apps[1].size, "");
}

#[test]
fn flatpak_permissions_ignore_comments_and_non_context_and_handle_suffixes() {
    let info = "\
# leading comment
[context]
shared=ipc;
sockets=x11;fallback-x11;
filesystems=home:create;host:reset;

[Session Bus Policy]
shared=network;
devices=all;
";
    let comment_only_override = "\
# just a comment
[Context]
";
    let parsed = parse_flatpak_permissions("org.example.App", info, comment_only_override);
    assert!(!parsed.network);
    assert!(parsed.ipc);
    assert!(parsed.x11);
    assert!(!parsed.all_devices);
    assert!(parsed.fs_home);
    assert!(parsed.fs_host);
    assert!(!parsed.has_user_overrides);
    assert!(parsed.raw_overrides.is_empty());

    // Clearing only `x11` leaves `fallback-x11` active until it is negated too.
    let partial_override = "[Context]\nsockets=!x11;\nfilesystems=!host:ro;\n";
    let after_partial = parse_flatpak_permissions("org.example.App", info, partial_override);
    assert!(after_partial.x11);
    assert!(!after_partial.fs_host);
    assert!(after_partial.has_user_overrides);

    // Every permission variant builds valid `--user` override args and rejects invalid IDs.
    for perm in FlatpakPermission::ALL {
        let allow_args = build_flatpak_override_args("org.example.App", perm, true);
        let deny_args = build_flatpak_override_args("org.example.App", perm, false);
        assert!(allow_args.is_ok());
        assert!(deny_args.is_ok());
        assert!(build_flatpak_override_args("--bad", perm, true).is_err());
    }
    let sanitized_launch = build_flatpak_launch_spec("org.example.App", None, true);
    let spec = match sanitized_launch {
        Ok(s) => s,
        Err(err) => panic!("expected valid launch spec, got {err}"),
    };
    assert!(!spec.use_systemd_scope);
    assert_eq!(spec.program, "flatpak");
    assert_eq!(spec.args, vec!["run", "org.example.App"]);
}

#[test]
fn flatpak_scope_trimming_and_list_bounds_sorting() {
    assert_eq!(FlatpakScope::from_installation("  USER  "), FlatpakScope::User);
    assert_eq!(
        FlatpakScope::from_installation("PER-USER:default"),
        FlatpakScope::User
    );
    assert_eq!(
        FlatpakScope::from_installation("user custom"),
        FlatpakScope::User
    );
    assert_eq!(FlatpakScope::from_installation("user2"), FlatpakScope::System);
    assert_eq!(
        FlatpakScope::from_installation("user-local"),
        FlatpakScope::System
    );
    assert_eq!(FlatpakScope::from_installation(""), FlatpakScope::System);

    // Oversized list output (> 4 MiB) degrades to empty Vec.
    let huge = "org.example.App\tApp\t1.0\tstable\tflathub\tuser\t1 MB\n".repeat(90_000);
    assert!(huge.len() > 4 * 1024 * 1024);
    assert!(parse_flatpak_list_output(&huge).is_empty());

    // Cap at MAX_FLATPAK_APPS (1024).
    let mut many = String::new();
    for i in 0..1030 {
        many.push_str(&format!(
            "org.example.App{i}\tApp {i:04}\t1.0\tstable\tflathub\tsystem\t1 MB\n"
        ));
    }
    assert_eq!(parse_flatpak_list_output(&many).len(), 1024);

    // CRLF, invalid/flag-injecting IDs, trimming, and deterministic sort:
    // case-insensitive name -> app_id -> scope (User < System).
    let messy = concat!(
        "  --system\tBad\t1.0\tstable\tflathub\tsystem\t1 MB\r\n",
        "org.example.Same\tBeta\t1.0\tstable\tflathub\tsystem\t2 MB\r\n",
        "org.example.Same\tbeta\t1.0\tstable\tflathub\tuser\t2 MB\r\n",
        "com.example.Same\tbeta\t1.0\tstable\tflathub\tsystem\t3 MB\r\n",
        "org.example.Alpha\t  alpha  \t 2.0 \t main \t flathub \t user \t 4 MB \r\n",
        "only\tfour\tcols\there\r\n",
        "   \r\n",
    );
    let apps = parse_flatpak_list_output(messy);
    assert_eq!(apps.len(), 4);
    assert_eq!(apps[0].app_id, "org.example.Alpha");
    assert_eq!(apps[0].name, "alpha");
    assert_eq!(apps[0].version, "2.0");
    assert_eq!(apps[0].branch, "main");
    assert_eq!(apps[0].origin, "flathub");
    assert_eq!(apps[0].scope, FlatpakScope::User);
    assert_eq!(apps[0].size, "4 MB");
    assert_eq!(apps[1].app_id, "com.example.Same");
    assert_eq!(apps[2].app_id, "org.example.Same");
    assert_eq!(apps[2].scope, FlatpakScope::User);
    assert_eq!(apps[3].app_id, "org.example.Same");
    assert_eq!(apps[3].scope, FlatpakScope::System);
}

#[test]
fn flatpak_override_ini_edge_cases_and_truncation_boundary() {
    let base = "\
[ContextExtra]
shared=network;

[CONTEXT]
SHARED=NETWORK;IPC;
SOCKETS=WAYLAND;X11;FALLBACK-X11;PULSEAUDIO;
DEVICES=DRI;ALL;
FEATURES=BLUETOOTH;
FILESYSTEMS=HOME:ro;HOST:rw;host-os:ro;host-etc;xdg-download;home-extra;
malformed-line-without-equals
";
    // Empty tokens, bare negations, spaced `!` negations, and last-token-wins inside one line.
    let ovr = "\
[context]
shared=;;!;! ;! network;!ipc;ipc;
sockets=!wayland;!x11;!fallback-x11;!pulseaudio;
devices=!dri;!all;
features=!bluetooth;
filesystems=! home:rw;! host:create;
";
    let p = parse_flatpak_permissions("org.example.App", base, ovr);
    assert!(!p.network);
    assert!(p.ipc);
    assert!(!p.wayland);
    assert!(!p.x11);
    assert!(!p.pulseaudio);
    assert!(!p.dri_gpu);
    assert!(!p.all_devices);
    assert!(!p.bluetooth);
    assert!(!p.fs_home);
    assert!(!p.fs_host);
    assert!(p.has_user_overrides);

    // Re-enabling a permission denied in base, and `fallback-x11` alone still keeps `x11 == true`.
    let denied_base = "[Context]\nshared=ipc;\nsockets=fallback-x11;\n";
    let reenable_ovr = "[Context]\nshared=network;!ipc;ipc;\nsockets=!x11;\nfilesystems=home:create;\n";
    let p2 = parse_flatpak_permissions("org.example.App", denied_base, reenable_ovr);
    assert!(p2.network);
    assert!(p2.ipc);
    assert!(p2.x11);
    assert!(p2.fs_home);

    // Negating only `fallback-x11` clears `x11` when `x11` itself was not enabled.
    let p3 = parse_flatpak_permissions(
        "org.example.App",
        denied_base,
        "[Context]\nsockets=!fallback-x11;\n",
    );
    assert!(!p3.x11);

    // `[Environment]` key=val marks `has_user_overrides`, but does not mutate `[Context]` bools.
    let env_only = "  [Environment]\nFOO=bar\x1b[31m\u{202E}  \n";
    let p4 = parse_flatpak_permissions("org.example.App", "[Context]\nshared=network;\n", env_only);
    assert!(p4.network);
    assert!(p4.has_user_overrides);
    assert_eq!(p4.raw_overrides, "[Environment]\nFOO=bar");

    // ANSI/Bidi-only override degrades to no overrides.
    let noise_only = "  \x1b[31m\u{202E}\u{200B}  \n# comment\n[Context]\n";
    let p5 = parse_flatpak_permissions("org.example.App", "", noise_only);
    assert!(!p5.has_user_overrides);
    assert!(p5.raw_overrides.is_empty());

    // Multibyte UTF-8 override exceeding 64 KiB truncates cleanly on a char boundary.
    // Prefix length is 23 bytes, so 65_536 lands inside a 3-byte '中' (boundary at 65_534).
    let long_ovr = format!("[Context]\nfilesystems=a{}", "中".repeat(22_000));
    assert!(long_ovr.len() > 64 * 1024);
    let p6 = parse_flatpak_permissions("org.example.App", "", &long_ovr);
    assert!(p6.has_user_overrides);
    assert_eq!(p6.raw_overrides.len(), 65_534);
    assert!(p6.raw_overrides.ends_with('中'));

    // `app_id` metadata in parsed output is sanitized single-line and bounded to 255 chars.
    let noisy_id = format!("org.example.\tApp\x1b[31m\u{202E}{}", "z".repeat(260));
    let p7 = parse_flatpak_permissions(&noisy_id, "", "");
    assert_eq!(p7.app_id.chars().count(), 255);
    assert!(!p7.app_id.contains('\x1b'));
    assert!(!p7.app_id.contains('\u{202E}'));
    assert!(!p7.app_id.contains('\t'));
}

#[test]
fn flatpak_override_args_cover_all_twenty_permission_flag_mappings() {
    let cases: [(FlatpakPermission, bool, &[&str]); 20] = [
        (FlatpakPermission::Network, true, &["--share=network"]),
        (FlatpakPermission::Network, false, &["--unshare=network"]),
        (FlatpakPermission::Ipc, true, &["--share=ipc"]),
        (FlatpakPermission::Ipc, false, &["--unshare=ipc"]),
        (FlatpakPermission::Wayland, true, &["--socket=wayland"]),
        (FlatpakPermission::Wayland, false, &["--nosocket=wayland"]),
        (FlatpakPermission::X11, true, &["--socket=x11"]),
        (
            FlatpakPermission::X11,
            false,
            &["--nosocket=x11", "--nosocket=fallback-x11"],
        ),
        (FlatpakPermission::PulseAudio, true, &["--socket=pulseaudio"]),
        (
            FlatpakPermission::PulseAudio,
            false,
            &["--nosocket=pulseaudio"],
        ),
        (FlatpakPermission::DriGpu, true, &["--device=dri"]),
        (FlatpakPermission::DriGpu, false, &["--nodevice=dri"]),
        (FlatpakPermission::AllDevices, true, &["--device=all"]),
        (FlatpakPermission::AllDevices, false, &["--nodevice=all"]),
        (FlatpakPermission::Bluetooth, true, &["--allow=bluetooth"]),
        (
            FlatpakPermission::Bluetooth,
            false,
            &["--disallow=bluetooth"],
        ),
        (FlatpakPermission::FsHome, true, &["--filesystem=home"]),
        (FlatpakPermission::FsHome, false, &["--nofilesystem=home"]),
        (FlatpakPermission::FsHost, true, &["--filesystem=host"]),
        (FlatpakPermission::FsHost, false, &["--nofilesystem=host"]),
    ];
    for (perm, allow, flags) in cases {
        let mut expected = vec!["override".to_string(), "--user".to_string()];
        expected.extend(flags.iter().map(|s| (*s).to_string()));
        expected.push("org.example.App".to_string());
        assert_eq!(
            build_flatpak_override_args("org.example.App", perm, allow).ok(),
            Some(expected),
            "mismatch for {perm:?} allow={allow}"
        );
    }

    assert!(build_flatpak_override_args("-org.example.App", FlatpakPermission::Network, true).is_err());
    assert!(build_flatpak_launch_spec("-org.example.App", None, true).is_err());
}

#[test]
fn flatpak_launch_spec_rejects_non_executable_and_relative_systemd_run() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = std::env::temp_dir().join(format!(
        "niridesk-fp-exec-check-{}-{}",
        std::process::id(),
        crate::system_ops::current_unix_ms()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(std::fs::create_dir_all(&tmp).is_ok());

    let non_exec = tmp.join("systemd-run");
    assert!(std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n").is_ok());
    if let Ok(meta) = std::fs::metadata(&non_exec) {
        let mut perms = meta.permissions();
        perms.set_mode(0o644);
        assert!(std::fs::set_permissions(&non_exec, perms).is_ok());
    }

    let spec = build_flatpak_launch_spec("org.example.App", Some(tmp.as_os_str()), true);
    assert!(spec.is_ok());
    if let Ok(s) = spec {
        assert!(!s.use_systemd_scope);
        assert_eq!(s.program, "flatpak");
    }

    let rel_spec = build_flatpak_launch_spec(
        "org.example.App",
        Some(std::ffi::OsStr::new("relative/bin")),
        true,
    );
    assert!(rel_spec.is_ok());
    if let Ok(s) = rel_spec {
        assert!(!s.use_systemd_scope);
        assert_eq!(s.program, "flatpak");
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
