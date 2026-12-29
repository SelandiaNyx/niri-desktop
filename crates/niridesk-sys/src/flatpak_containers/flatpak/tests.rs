//! Focused unit tests for the `flatpak` submodule covering scope mapping, parser edge cases,
//! override argument generation, and launch spec fallback behavior.
//!
//! - **Owns**: Offline fixture tests for `types`, `parse`, and pure helper logic in `flatpak`.
//! - **Does NOT own**: Cross-module container/Waydroid tests (`flatpak_containers/tests.rs`) or
//!   live host Flatpak mutations.
//! - **Safety boundary**: Zero subprocess execution against host Flatpak state.

use super::*;

const REV: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const PIN: &str = "--commit=1111111111111111111111111111111111111111111111111111111111111111";
fn launch_for(
    id: &str,
    path: Option<&std::ffi::OsStr>,
    active: bool,
) -> Result<super::super::DetachedLaunchSpec, FlatpakError> {
    let app = FlatpakAppInfo {
        app_id: id.into(),
        name: "App".into(),
        version: String::new(),
        branch: "main".into(),
        origin: "flathub".into(),
        arch: "x86_64".into(),
        scope: FlatpakScope::User,
        size: String::new(),
        active: REV[..12].into(),
    };
    build_flatpak_launch_spec(&app, REV, path, active)
}

#[test]
fn flatpak_scope_and_list_edge_cases_degrade_gracefully() {
    assert_eq!(FlatpakScope::from_installation("user"), FlatpakScope::User);
    assert_eq!(
        FlatpakScope::from_installation("system"),
        FlatpakScope::System
    );
    assert_eq!(
        FlatpakScope::from_installation("system (storage-1)"),
        FlatpakScope::Named("storage-1".into())
    );
    assert_eq!(FlatpakScope::User.as_flag().as_deref(), Some("--user"));
    assert_eq!(FlatpakScope::System.as_flag().as_deref(), Some("--system"));
    assert_eq!(FlatpakScope::Unknown.as_flag(), None);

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
    // Missing name falls back to app_id; missing installation must stay unknown.
    assert_eq!(apps[1].app_id, "org.example.NoName");
    assert_eq!(apps[1].name, "org.example.NoName");
    assert_eq!(apps[1].scope, FlatpakScope::Unknown);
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
    let sanitized_launch = launch_for("org.example.App", None, true);
    let spec = match sanitized_launch {
        Ok(s) => s,
        Err(err) => panic!("expected valid launch spec, got {err:?}"),
    };
    assert!(!spec.use_systemd_scope);
    assert_eq!(spec.program, "flatpak");
    assert_eq!(
        spec.args,
        vec!["run", "--user", PIN, "app/org.example.App/x86_64/main"]
    );
}

#[test]
fn flatpak_scope_trimming_and_list_bounds_sorting() {
    for invalid in [
        "  USER  ",
        "PER-USER:default",
        "user custom",
        "user2",
        "user-local",
        "",
        "system (default)",
        "system (--force)",
        "system (a/b)",
    ] {
        assert_eq!(
            FlatpakScope::from_installation(invalid),
            FlatpakScope::Unknown
        );
    }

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
    let reenable_ovr =
        "[Context]\nshared=network;!ipc;ipc;\nsockets=!x11;\nfilesystems=home:create;\n";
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
        (
            FlatpakPermission::PulseAudio,
            true,
            &["--socket=pulseaudio"],
        ),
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

    assert!(
        build_flatpak_override_args("-org.example.App", FlatpakPermission::Network, true).is_err()
    );
    assert!(launch_for("-org.example.App", None, true).is_err());
}

#[test]
fn flatpak_launch_spec_rejects_non_executable_and_relative_systemd_run() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("niridesk-fp-{tag}-{}-{seq}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            assert!(std::fs::create_dir_all(&path).is_ok());
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let tmp_non_exec = TempDir::new("nonexec");
    let non_exec = tmp_non_exec.0.join("systemd-run");
    assert!(std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n").is_ok());
    if let Ok(meta) = std::fs::metadata(&non_exec) {
        let mut perms = meta.permissions();
        perms.set_mode(0o644);
        assert!(std::fs::set_permissions(&non_exec, perms).is_ok());
    }
    let spec = launch_for("org.example.App", Some(tmp_non_exec.0.as_os_str()), true)
        .expect("valid launch spec");
    assert!(!spec.use_systemd_scope);
    assert_eq!(spec.program, "flatpak");

    // Directory named `systemd-run` must not count as an executable binary.
    let tmp_dir_bin = TempDir::new("dirbin");
    assert!(std::fs::create_dir_all(tmp_dir_bin.0.join("systemd-run")).is_ok());
    let dir_spec = launch_for("org.example.App", Some(tmp_dir_bin.0.as_os_str()), true)
        .expect("valid dir launch spec");
    assert!(!dir_spec.use_systemd_scope);
    assert_eq!(dir_spec.program, "flatpak");

    // Relative PATH segment must be ignored.
    let rel_spec = launch_for(
        "org.example.App",
        Some(std::ffi::OsStr::new("relative/bin")),
        true,
    )
    .expect("valid rel launch spec");
    assert!(!rel_spec.use_systemd_scope);
    assert_eq!(rel_spec.program, "flatpak");

    // Multi-segment PATH: non-exec first dir shadowed by executable second dir.
    let tmp_exec = TempDir::new("exec");
    let exec_bin = tmp_exec.0.join("systemd-run");
    assert!(std::fs::write(&exec_bin, "#!/bin/sh\nexit 0\n").is_ok());
    if let Ok(meta) = std::fs::metadata(&exec_bin) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        assert!(std::fs::set_permissions(&exec_bin, perms).is_ok());
    }
    let joined = std::env::join_paths([&tmp_non_exec.0, &tmp_exec.0]).expect("join paths");
    let scoped =
        launch_for("org.example.App", Some(joined.as_os_str()), true).expect("scoped launch spec");
    assert!(scoped.use_systemd_scope);
    assert_eq!(scoped.program, "systemd-run");
    assert_eq!(
        scoped.args,
        vec![
            "--user",
            "--scope",
            "--slice=app.slice",
            "--quiet",
            "--collect",
            "--expand-environment=no",
            "--description=NiriDesk",
            "--",
            "flatpak",
            "run",
            "--user",
            PIN,
            "app/org.example.App/x86_64/main",
        ]
    );

    // Even with executable `systemd-run`, inactive user systemd falls back directly.
    let inactive = launch_for("org.example.App", Some(joined.as_os_str()), false)
        .expect("inactive systemd launch spec");
    assert!(!inactive.use_systemd_scope);
    assert_eq!(inactive.program, "flatpak");
    assert_eq!(
        inactive.args,
        vec!["run", "--user", PIN, "app/org.example.App/x86_64/main"]
    );
}

const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: [char; 18] = [
    '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{3000}',
];

fn all_c0_c1_controls_65() -> Vec<char> {
    (0x00u8..=0x1Fu8)
        .chain(0x7Fu8..=0x9Fu8)
        .map(char::from)
        .collect()
}

#[test]
fn flatpak_metadata_strips_17_bidi_65_controls_and_handles_18_unicode_ws() {
    let controls = all_c0_c1_controls_65();
    assert_eq!(controls.len(), 65);

    // Every 17 Bidi char is stripped from `app_id`, list `name`, and `raw_overrides`.
    for ch in BIDI_17 {
        let p =
            parse_flatpak_permissions(&format!("org.ex{ch}ample.App"), "", &format!("K=v{ch}w"));
        assert!(
            !p.app_id.contains(ch),
            "bidi U+{:04X} leaked into app_id",
            ch as u32
        );
        assert_eq!(p.app_id, "org.example.App");
        assert!(
            !p.raw_overrides.contains(ch),
            "bidi U+{:04X} leaked into raw_overrides",
            ch as u32
        );
        assert_eq!(p.raw_overrides, "K=vw");

        let row = format!("org.example.App\tMy{ch}App\t1.0\tstable\tflathub\tuser\t1 MB\n");
        let apps = parse_flatpak_list_output(&row);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "MyApp");
        assert!(
            build_flatpak_override_args(
                &format!("org.ex{ch}App.Id"),
                FlatpakPermission::Network,
                true
            )
            .is_err()
        );
        assert!(launch_for(&format!("org.ex{ch}App.Id"), None, false).is_err());
    }

    // All 65 C0+C1 control chars: never leak verbatim into `app_id` or `name`.
    for ch in controls {
        let p = parse_flatpak_permissions(&format!("A{ch}B"), "", "");
        assert!(
            !p.app_id.chars().any(char::is_control),
            "control U+{:04X} leaked",
            ch as u32
        );
        // Every whitespace control char (HT, LF, VT, FF, CR, NEL) collapses to a single space
        // without fusing adjacent tokens; all other non-ESC controls are stripped.
        if ch.is_whitespace() {
            assert_eq!(p.app_id, "A B", "expected space for U+{:04X}", ch as u32);
        } else if ch != '\x1b' {
            assert_eq!(p.app_id, "AB", "expected strip for U+{:04X}", ch as u32);
        }
    }

    // All 18 Unicode whitespace chars (including U+0085 NEL) normalize to space.
    for ch in UNICODE_WS_18 {
        let p = parse_flatpak_permissions(&format!("Foo{ch}Bar"), "", "");
        assert_eq!(p.app_id, "Foo Bar", "ws U+{:04X} not normalized", ch as u32);
    }
}

#[test]
fn flatpak_list_exact_byte_boundary_column_counts_and_field_caps() {
    // Exact 4 MiB byte boundary succeeds; 4 MiB + 1 byte returns empty Vec.
    let single = "org.example.Boundary\tB\t1.0\tstable\tflathub\tuser\t1 MB\n";
    let pad_len = 4 * 1024 * 1024 - single.len();
    let exact = format!("{single}{}", " ".repeat(pad_len));
    assert_eq!(exact.len(), 4 * 1024 * 1024);
    assert_eq!(parse_flatpak_list_output(&exact).len(), 1);
    let over = format!("{exact} ");
    assert_eq!(over.len(), 4 * 1024 * 1024 + 1);
    assert!(parse_flatpak_list_output(&over).is_empty());

    // 5-col, 6-col, and 8-col (extra trailing col ignored) rows + per-field char caps (128 / 64).
    let long_name = "n".repeat(160);
    let long_ver = "v".repeat(90);
    let rows = format!(
        "org.example.Five\tfive\t1.0\tstable\tflathub\n\
         org.example.Six\tsix\t2.0\tbeta\tflathub\tuser\n\
         org.example.Eight\t{long_name}\t{long_ver}\t{long_ver}\t{long_ver}\tsystem\t{long_ver}\textra\n"
    );
    let apps = parse_flatpak_list_output(&rows);
    assert_eq!(apps.len(), 3);
    assert_eq!(apps[0].app_id, "org.example.Five");
    assert_eq!(apps[0].scope, FlatpakScope::Unknown);
    assert_eq!(apps[0].size, "");
    assert_eq!(apps[1].app_id, "org.example.Eight");
    assert_eq!(apps[1].name.chars().count(), 128);
    assert_eq!(apps[1].version.chars().count(), 64);
    assert_eq!(apps[1].branch.chars().count(), 64);
    assert_eq!(apps[1].origin.chars().count(), 64);
    assert_eq!(apps[1].size.chars().count(), 64);
    assert_eq!(apps[2].app_id, "org.example.Six");
    assert_eq!(apps[2].scope, FlatpakScope::User);
    assert_eq!(apps[2].size, "");
}

#[test]
fn flatpak_permissions_ansi_variants_exact_64kib_and_section_boundaries() {
    // Strip CSI, OSC (BEL & ST), DCS, APC, PM, SOS, and bare ESC sequences from `raw_overrides`.
    let raw = concat!(
        "[Context]\n",
        "shared=network;\x1b[1;32m\x1b]0;title\x07\x1b]8;;https://ex\x1b\\\n",
        "\x1bPdcs\x1b\\\x1b_apc\x1b\\\x1b^pm\x1b\\\x1bXsos\x1b\\\n",
        "[Context] # trailing comment is stripped cleanly\n",
        "sockets=wayland;\n",
        "[Environment] # switching away with trailing comment\n",
        "sockets=x11;\n",
        "[Context]   # re-enter with whitespace + comment\n",
        "features=bluetooth;\n",
        "[Context] trailing-garbage\n",
        "devices=all;\n",
    );
    let p = parse_flatpak_permissions("org.example.Esc", "", raw);
    assert!(p.network);
    assert!(p.wayland);
    assert!(!p.x11);
    assert!(p.bluetooth);
    assert!(!p.all_devices);
    assert!(!p.raw_overrides.contains('\x1b'));
    assert!(!p.raw_overrides.contains("title"));
    assert!(!p.raw_overrides.contains("dcs"));
    assert!(!p.raw_overrides.contains("apc"));
    assert!(!p.raw_overrides.contains("pm"));
    assert!(!p.raw_overrides.contains("sos"));

    // Exact 64 KiB boundary keeps all bytes; 64 KiB + 1 truncates to 64 KiB.
    let prefix = "[Environment]\nA=";
    let exact_ovr = format!("{prefix}{}", "x".repeat(64 * 1024 - prefix.len()));
    assert_eq!(exact_ovr.len(), 64 * 1024);
    let p_exact = parse_flatpak_permissions("org.example.Kib", "", &exact_ovr);
    assert_eq!(p_exact.raw_overrides.len(), 64 * 1024);
    let p_over = parse_flatpak_permissions("org.example.Kib", "", &format!("{exact_ovr}y"));
    assert_eq!(p_over.raw_overrides.len(), 64 * 1024);

    // Override `app_id` length validation boundaries (255 ok, 256 err, empty, single segment, dot edge).
    let id_255 = format!("a.{}", "b".repeat(253));
    let id_256 = format!("a.{}", "b".repeat(254));
    assert_eq!(id_255.len(), 255);
    assert!(build_flatpak_override_args(&id_255, FlatpakPermission::Ipc, true).is_ok());
    assert!(build_flatpak_override_args(&id_256, FlatpakPermission::Ipc, true).is_err());
    for bad in ["", "single", "a.", ".b", "a..b", "a.b ", " a.b", "a.b/c"] {
        assert!(
            build_flatpak_override_args(bad, FlatpakPermission::Ipc, true).is_err(),
            "accepted {bad:?}"
        );
        assert!(launch_for(bad, None, false).is_err(), "accepted {bad:?}");
    }
}
