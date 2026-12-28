//! Unit tests for `launch_spec`: GTK4 non-Tokio process spawning, `sched_setaffinity()` CPU
//! core pinning, `systemd-run --user --scope` wrapping/fallback, `AppLaunchProfile`
//! (`gamemoderun`/`mangohud`/Wayland/validated `custom_env`) composition, and defensive
//! rejection of dangerous env keys, malformed argv, double-wrapping, and `0x0x` PCI prefixes.
//!
//! - **What this file owns**: Tests exercising `launch_desktop_app*` and `build_app_launch_spec*`
//!   wrapping, affinity, and validation rules.
//! - **Explicitly does NOT own**: Multi-vendor DRM GPU offload matrix (`gpu_routing.rs`),
//!   `.desktop` scanning (`scanner_and_state.rs`), or Omni-Ray math (`omniray_and_colors.rs`).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::device_tree::AppLaunchProfile;
use crate::hardware::GpuDeviceInfo;

use super::TempTestDir;
use super::super::AppsStoreError;
use super::super::desktop_scanner::{DesktopAppEntry, parse_desktop_entry_str};
use super::super::launch_spec::{
    GpuLaunchMode, build_app_launch_spec, build_app_launch_spec_with_gpus,
    build_app_launch_spec_with_gpus_and_profile, launch_desktop_app,
    launch_desktop_app_with_affinity,
};

#[test]
fn launch_desktop_app_succeeds_outside_tokio_runtime() {
    let sample = "[Desktop Entry]\nType=Application\nName=True\nExec=/usr/bin/true\nTerminal=false\n";
    let entry = parse_desktop_entry_str(
        "test-true.desktop",
        Path::new("/usr/share/applications/test-true.desktop"),
        sample,
    )
    .expect("parse synthetic .desktop");
    // Run on a plain OS thread with NO Tokio runtime (mirrors GTK4 main loop)
    let pid = std::thread::spawn(move || launch_desktop_app(&entry, GpuLaunchMode::Auto))
        .join()
        .expect("must not panic without a Tokio reactor")
        .expect("spawning /usr/bin/true should succeed");
    assert!(pid > 0);
}

#[test]
fn launch_desktop_app_with_affinity_pins_child_cpus_allowed_list() {
    let tmp = TempTestDir::new("niridesk-launch-affinity");
    let out_file = tmp.path().join("cpus '$VAR 100% & \\.txt");
    let current = rustix::thread::sched_getaffinity(None).unwrap();
    let selected = (0..rustix::thread::CpuSet::MAX_CPU).find(|&id|current.is_set(id)).unwrap();

    let entry = DesktopAppEntry {
        desktop_id: "test-affinity.desktop".into(),
        desktop_path: PathBuf::from("/usr/share/applications/test-affinity.desktop"),
        name_en: "Affinity Probe".into(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: "test affinity".into(),
        exec_argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            r#"grep Cpus_allowed_list /proc/self/status > "$1""#.into(),
            "probe".into(),
            out_file.display().to_string(),
        ],
        working_dir: None,
        terminal: false,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    };

    let pid = launch_desktop_app_with_affinity(&entry, GpuLaunchMode::Auto, Some(&[selected as u32]))
        .expect("launch with a permitted CPU");
    assert!(pid > 0);

    let mut content = String::new();
    for _ in 0..40 {
        if let Ok(raw) = fs::read_to_string(&out_file)
            && !raw.trim().is_empty()
        {
            content = raw;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    let allowed = content
        .split_once(':')
        .map(|(_, v)| v.trim())
        .unwrap_or("");
    assert_eq!(
        allowed, selected.to_string(),
        "expected child to inherit CPU {selected}, got: {content:?}"
    );
}

#[test]
fn launch_plan_uses_systemd_user_scope_when_active_and_falls_back_cleanly() {
    let tmp_dir = TempTestDir::new("niridesk-launch-plan");
    let tmp = tmp_dir.path();

    let systemd_run = tmp.join("systemd-run");
    fs::write(&systemd_run, "#!/bin/sh\nexit 0\n").unwrap();
    // Non-executable `systemd-run` must be ignored
    fs::set_permissions(&systemd_run, fs::Permissions::from_mode(0o644)).unwrap();

    let path_str = tmp.to_string_lossy().into_owned();
    let entry = parse_desktop_entry_str(
        "steam.desktop",
        Path::new("/usr/share/applications/steam.desktop"),
        "[Desktop Entry]\nType=Application\nName=Steam\nExec=/usr/bin/steam -silent\nTerminal=false\n",
    )
    .unwrap();

    let sample_gpus = vec![
        GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: tmp.join("missing0"),
            sysfs_device_path: tmp.join("missing0/device"),
            render_node: None,
            pci_bdf: "0000:0a:00.0".into(),
            vendor_id: "8086".into(),
            device_id: "e20b".into(),
            driver: "xe".into(),
            model_name: "Intel Arc B580".into(),
            has_connected_display: true,
        },
        GpuDeviceInfo {
            card_name: "card1".into(),
            sysfs_card_path: tmp.join("missing1"),
            sysfs_device_path: tmp.join("missing1/device"),
            render_node: None,
            pci_bdf: "0000:00:02.0".into(),
            vendor_id: "8086".into(),
            device_id: "7d67".into(),
            driver: "i915".into(),
            model_name: "Intel Arrow Lake Graphics".into(),
            has_connected_display: false,
        },
    ];

    let fallback = build_app_launch_spec_with_gpus(
        &entry,
        GpuLaunchMode::Dgpu,
        Some(&path_str),
        true,
        &sample_gpus,
    )
    .unwrap();
    assert!(!fallback.use_systemd_scope);
    assert_eq!(fallback.program, "/usr/bin/steam");
    assert_eq!(fallback.args, vec!["-silent"]);
    assert_eq!(
        fallback.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_0a_00_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "8086:e20b".to_string()),
        ]
    );

    // Make `systemd-run` executable -> uses `--user --scope --slice=app.slice --quiet --collect ... --`
    fs::set_permissions(&systemd_run, fs::Permissions::from_mode(0o755)).unwrap();
    let scoped = build_app_launch_spec_with_gpus(
        &entry,
        GpuLaunchMode::Igpu,
        Some(&path_str),
        true,
        &sample_gpus,
    )
    .unwrap();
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
            "/usr/bin/steam",
            "-silent",
        ]
    );
    assert_eq!(
        scoped.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_00_02_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "8086:7d67".to_string()),
        ]
    );

    // If user systemd is inactive, even executable `systemd-run` falls back cleanly
    let no_systemd =
        build_app_launch_spec(&entry, GpuLaunchMode::Auto, Some(&path_str), false).unwrap();
    assert!(!no_systemd.use_systemd_scope);
    assert_eq!(no_systemd.program, "/usr/bin/steam");
    assert!(no_systemd.env_overrides.is_empty());
}

#[test]
fn app_launch_profile_wraps_gamemode_mangohud_wayland_custom_env_and_gpu_offload() {
    let tmp_dir = TempTestDir::new("niridesk-launch-recipe");
    let tmp = tmp_dir.path();

    for bin in ["systemd-run", "gamemoderun", "mangohud", "alacritty"] {
        let p = tmp.join(bin);
        fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path_str = tmp.to_string_lossy().into_owned();

    let entry = parse_desktop_entry_str(
        "cyber-game.desktop",
        Path::new("/usr/share/applications/cyber-game.desktop"),
        "[Desktop Entry]\nType=Application\nName=CyberGame\nExec=/usr/games/cyber -dx12\nTerminal=false\n",
    )
    .unwrap();

    let gpus = vec![
        GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: tmp.join("missing0"),
            sysfs_device_path: tmp.join("missing0/device"),
            render_node: None,
            pci_bdf: "0000:00:02.0".into(),
            vendor_id: "8086".into(),
            device_id: "7d67".into(),
            driver: "i915".into(),
            model_name: "Intel Integrated".into(),
            has_connected_display: false,
        },
        GpuDeviceInfo {
            card_name: "card1".into(),
            sysfs_card_path: tmp.join("missing1"),
            sysfs_device_path: tmp.join("missing1/device"),
            render_node: None,
            pci_bdf: "0000:0a:00.0".into(),
            vendor_id: "8086".into(),
            device_id: "e20b".into(),
            driver: "xe".into(),
            model_name: "Intel Arc B580".into(),
            has_connected_display: true,
        },
    ];

    let mut custom_env = BTreeMap::new();
    custom_env.insert("DXVK_HUD".to_string(), "fps,frametimes".to_string());
    custom_env.insert("LD_PRELOAD".to_string(), "/tmp/bad.so".to_string());
    custom_env.insert("BAD_VAL".to_string(), "one\ntwo".to_string());

    let profile = AppLaunchProfile {
        gamemode: true,
        mangohud: true,
        force_wayland: true,
        custom_env,
    };

    let spec = build_app_launch_spec_with_gpus_and_profile(
        &entry,
        GpuLaunchMode::Dgpu,
        Some(&path_str),
        true,
        &gpus,
        &profile,
    )
    .unwrap();

    assert!(spec.use_systemd_scope);
    assert_eq!(spec.program, "systemd-run");
    assert_eq!(
        spec.args,
        vec![
            "--user",
            "--scope",
            "--slice=app.slice",
            "--quiet",
            "--collect",
            "--expand-environment=no",
            "--description=NiriDesk",
            "--",
            "gamemoderun",
            "mangohud",
            "/usr/games/cyber",
            "-dx12",
        ]
    );
    assert_eq!(
        spec.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_0a_00_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "8086:e20b".to_string()),
            ("PROTON_ENABLE_WAYLAND", "1".to_string()),
            ("SDL_VIDEODRIVER", "wayland".to_string()),
            ("ELECTRON_OZONE_PLATFORM_HINT", "wayland".to_string()),
        ]
    );
    assert_eq!(
        spec.custom_env_overrides,
        vec![("DXVK_HUD".to_string(), "fps,frametimes".to_string())]
    );

    // Missing gamemoderun/mangohud in PATH degrades gracefully without failing or wrapping
    let empty_bin_dir = tmp.join("empty_bin");
    fs::create_dir_all(&empty_bin_dir).unwrap();
    let empty_path = empty_bin_dir.to_string_lossy().into_owned();
    let degraded = build_app_launch_spec_with_gpus_and_profile(
        &entry,
        GpuLaunchMode::Auto,
        Some(&empty_path),
        false,
        &gpus,
        &profile,
    )
    .unwrap();
    assert_eq!(degraded.program, "/usr/games/cyber");
    assert_eq!(degraded.args, vec!["-dx12"]);
    assert_eq!(
        degraded.env_overrides,
        vec![
            ("PROTON_ENABLE_WAYLAND", "1".to_string()),
            ("SDL_VIDEODRIVER", "wayland".to_string()),
            ("ELECTRON_OZONE_PLATFORM_HINT", "wayland".to_string()),
        ]
    );

    // Terminal=true wraps gamemoderun/mangohud inside the terminal invocation
    let mut term_entry = entry.clone();
    term_entry.terminal = true;
    let term_spec = build_app_launch_spec_with_gpus_and_profile(
        &term_entry,
        GpuLaunchMode::Auto,
        Some(&path_str),
        false,
        &gpus,
        &profile,
    )
    .unwrap();
    assert_eq!(term_spec.program, "alacritty");
    assert_eq!(
        term_spec.args,
        vec!["-e", "gamemoderun", "mangohud", "/usr/games/cyber", "-dx12"]
    );
}

#[test]
fn launch_spec_rejects_dangerous_env_bad_argv_double_wrap_and_double_hex_prefix() {
    let tmp_dir = TempTestDir::new("niridesk-launch-i92");
    let tmp = tmp_dir.path();
    for bin in ["gamemoderun", "mangohud"] {
        let p = tmp.join(bin);
        fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path_str = tmp.to_string_lossy().into_owned();
    let mk_app = |id: &str, argv: Vec<&str>| DesktopAppEntry {
        desktop_id: id.into(),
        desktop_path: PathBuf::from(format!("/usr/share/applications/{id}")),
        name_en: "Test".into(),
        name_zh: None, generic_name: None, comment_en: None, comment_zh: None, icon: None,
        exec_raw: argv.join(" "),
        exec_argv: argv.into_iter().map(str::to_string).collect(),
        working_dir: None, terminal: false, categories: vec![], keywords: vec![],
        startup_wm_class: None, prefers_dgpu: false,
    };
    let mk_gpu = |card: &str, bdf: &str, vid: &str, did: &str, drv: &str| GpuDeviceInfo {
        card_name: card.into(),
        sysfs_card_path: tmp.join(card),
        sysfs_device_path: tmp.join(card).join("device"),
        render_node: None, pci_bdf: bdf.into(), vendor_id: vid.into(), device_id: did.into(),
        driver: drv.into(), model_name: format!("{vid}:{did}"),
        has_connected_display: card == "card0",
    };

    // 1. Shell-injection env keys (`SHELLOPTS`/`BASHOPTS`/`PS4`) and ASCII control chars rejected.
    let wrap_profile = AppLaunchProfile {
        gamemode: true,
        mangohud: true,
        force_wayland: false,
        custom_env: BTreeMap::from([
            ("DXVK_HUD".to_string(), "fps".to_string()),
            ("SHELLOPTS".to_string(), "xtrace".to_string()),
            ("BASHOPTS".to_string(), "xtrace".to_string()),
            ("PS4".to_string(), "xtrace".to_string()),
            ("BELL".to_string(), "a\x07b".to_string()),
            ("ESC".to_string(), "\x1b[31mred".to_string()),
        ]),
    };
    let run_wrap = |app: &DesktopAppEntry| {
        build_app_launch_spec_with_gpus_and_profile(
            app, GpuLaunchMode::Auto, Some(&path_str), false, &[], &wrap_profile,
        )
    };
    let app = mk_app("good.desktop", vec!["/usr/games/cyber", "-dx12"]);
    assert_eq!(
        run_wrap(&app).unwrap().custom_env_overrides,
        vec![("DXVK_HUD".to_string(), "fps".to_string())]
    );

    // 2. Empty/whitespace, leading-`-`, and embedded-NUL argv rejected with `InvalidExec`.
    for bad_argv in [vec![], vec![""], vec!["   "], vec!["--help"], vec!["/bin/app", "a\0b"]] {
        let bad = mk_app("bad.desktop", bad_argv);
        assert!(matches!(run_wrap(&bad), Err(AppsStoreError::InvalidExec(id)) if id == "bad.desktop"));
    }
    let dash = mk_app("dash.desktop", vec!["--help"]);
    assert!(matches!(
        build_app_launch_spec_with_gpus(&dash, GpuLaunchMode::Auto, None, false, &[]),
        Err(AppsStoreError::InvalidExec(id)) if id == "dash.desktop"
    ));

    // 3. Pre-wrapped `gamemoderun mangohud ...` is not double-wrapped with `mangohud`.
    let pre = mk_app("pre.desktop", vec!["gamemoderun", "mangohud", "/usr/games/cyber", "-dx12"]);
    let pre_spec = run_wrap(&pre).unwrap();
    assert_eq!(pre_spec.program, "gamemoderun");
    assert_eq!(pre_spec.args, vec!["mangohud", "/usr/games/cyber", "-dx12"]);

    // 4. `normalize_pci_id_4hex` strips at most one `0x`/`0X` prefix (rejects `0x0x...`).
    let igpu = mk_gpu("card0", "0000:00:02.0", "8086", "7d67", "i915");
    let one = vec![igpu.clone(), mk_gpu("card1", "0000:0a:00.0", "0x8086", "0Xe20b", "xe")];
    let ok = build_app_launch_spec_with_gpus(&app, GpuLaunchMode::Dgpu, None, false, &one).unwrap();
    assert_eq!(
        ok.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_0a_00_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "8086:e20b".to_string()),
        ]
    );
    for (vid, did) in [("0x0x8086", "0xe20b"), ("0x8086", "0x0xe20b"), ("0x0x8086", "0x0xe20b")] {
        let dbl = vec![igpu.clone(), mk_gpu("card1", "0000:0a:00.0", vid, did, "xe")];
        let no_vk = build_app_launch_spec_with_gpus(&app, GpuLaunchMode::Dgpu, None, false, &dbl).unwrap();
        assert_eq!(no_vk.env_overrides, vec![("DRI_PRIME", "pci-0000_0a_00_0".to_string())]);
    }
}
