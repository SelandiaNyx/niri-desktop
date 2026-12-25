//! Unit tests for `launch_spec`: GTK4 non-Tokio process spawning, `sched_setaffinity()` CPU
//! core pinning, `systemd-run --user --scope` wrapping/fallback, multi-vendor DRM GPU offload
//! topologies (Intel iGPU/Arc, AMD Ryzen APU/Radeon dGPU, NVIDIA proprietary/Nouveau, single/dual),
//! and `AppLaunchProfile` (`gamemoderun`/`mangohud`/Wayland/validated `custom_env`) composition.
//!
//! - **What this file owns**: Tests exercising `launch_desktop_app*` and `build_app_launch_spec*`.
//! - **Explicitly does NOT own**: `.desktop` scanning (`scanner_and_state.rs`) or Omni-Ray math
//!   evaluation (`omniray_and_colors.rs`).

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
    let out_file = tmp.path().join("cpus_allowed.txt");

    let entry = DesktopAppEntry {
        desktop_id: "test-affinity.desktop".into(),
        desktop_path: PathBuf::from("/usr/share/applications/test-affinity.desktop"),
        name_en: "Affinity Probe".into(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: format!(
            "/bin/sh -c \"grep Cpus_allowed_list /proc/self/status > {}\"",
            out_file.display()
        ),
        exec_argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            format!(
                "grep Cpus_allowed_list /proc/self/status > '{}'",
                out_file.display()
            ),
        ],
        working_dir: None,
        terminal: false,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    };

    let pid = launch_desktop_app_with_affinity(&entry, GpuLaunchMode::Auto, Some(&[0]))
        .expect("launch with CPU 0 affinity");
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
        allowed, "0",
        "expected child Cpus_allowed_list to be pinned to CPU 0, got: {content:?}"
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

    // Make `systemd-run` executable -> uses `--user --scope --slice=app.slice --quiet --collect --`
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
fn gpu_offload_env_handles_all_multi_vendor_and_single_gpu_topologies() {
    let tmp_dir = TempTestDir::new("niridesk-gpu-offload");
    let tmp = tmp_dir.path();

    // Realistic AMD Ryzen APU sysfs on non-`00` PCI bus (`0000:c4:00.0`) behind `0000:00:08.1`
    // with 4 GiB UMA carveout + `0x1022` SoC sibling function.
    let nbio_dir = tmp.join("devices/pci0000:00/0000:00:08.1");
    let amd_apu_dev = nbio_dir.join("0000:c4:00.0");
    let amd_soc_sib = nbio_dir.join("0000:c4:00.2");
    fs::create_dir_all(&amd_apu_dev).unwrap();
    fs::create_dir_all(&amd_soc_sib).unwrap();
    fs::write(nbio_dir.join("vendor"), "0x1022\n").unwrap();
    fs::write(nbio_dir.join("class"), "0x060400\n").unwrap();
    fs::write(amd_apu_dev.join("vendor"), "0x1002\n").unwrap();
    fs::write(
        amd_apu_dev.join("mem_info_vram_total"),
        format!("{}\n", 4_u64 * 1024 * 1024 * 1024),
    )
    .unwrap();
    fs::write(
        amd_apu_dev.join("mem_info_gtt_total"),
        format!("{}\n", 16_u64 * 1024 * 1024 * 1024),
    )
    .unwrap();
    fs::write(amd_soc_sib.join("vendor"), "0x1022\n").unwrap();

    // Realistic AMD discrete Radeon RX sysfs (`0000:0a:00.0`) with Navi switch + `pcie_bw`
    let navi_sw = tmp.join("devices/pci0000:00/0000:00:01.1/0000:01:00.0/0000:02:00.0");
    let amd_dgpu_dev = navi_sw.join("0000:0a:00.0");
    fs::create_dir_all(&amd_dgpu_dev).unwrap();
    fs::write(navi_sw.join("vendor"), "0x1002\n").unwrap();
    fs::write(navi_sw.join("class"), "0x060400\n").unwrap();
    fs::write(amd_dgpu_dev.join("mem_info_vram_vendor"), "hynix\n").unwrap();
    fs::write(amd_dgpu_dev.join("pcie_bw"), "0 0 512\n").unwrap();

    let mk_gpu = |card: &str, dev_dir: PathBuf, bdf: &str, vid: &str, did: &str, drv: &str| {
        GpuDeviceInfo {
            card_name: card.into(),
            sysfs_card_path: tmp.join(card),
            sysfs_device_path: dev_dir,
            render_node: None,
            pci_bdf: bdf.into(),
            vendor_id: vid.into(),
            device_id: did.into(),
            driver: drv.into(),
            model_name: format!("{vid}:{did}"),
            has_connected_display: card == "card0",
        }
    };

    let intel_igpu = mk_gpu(
        "card0",
        tmp.join("missing/intel_igpu"),
        "0000:00:02.0",
        "8086",
        "7d67",
        "i915",
    );
    let intel_arc = mk_gpu(
        "card1",
        tmp.join("missing/intel_arc"),
        "0000:0a:00.0",
        "8086",
        "e20b",
        "xe",
    );
    let amd_igpu = mk_gpu(
        "card0",
        amd_apu_dev,
        "0000:c4:00.0",
        "1002",
        "15bf",
        "amdgpu",
    );
    let amd_dgpu = mk_gpu(
        "card1",
        amd_dgpu_dev,
        "0000:0a:00.0",
        "1002",
        "744c",
        "amdgpu",
    );
    let nvidia_prop = mk_gpu(
        "card1",
        tmp.join("missing/nvidia"),
        "0000:01:00.0",
        "10de",
        "2786",
        "nvidia",
    );
    let nvidia_nouveau = mk_gpu(
        "card1",
        tmp.join("missing/nouveau"),
        "0000:01:00.0",
        "10de",
        "2786",
        "nouveau",
    );

    let app_default = DesktopAppEntry {
        desktop_id: "vkcube.desktop".into(),
        desktop_path: PathBuf::from("/usr/share/applications/vkcube.desktop"),
        name_en: "VkCube".into(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: "vkcube".into(),
        exec_argv: vec!["vkcube".into()],
        working_dir: None,
        terminal: false,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    };
    let mut app_prefers_dgpu = app_default.clone();
    app_prefers_dgpu.prefers_dgpu = true;

    // 1. Intel iGPU + Intel Arc dGPU
    let intel_pair = vec![intel_igpu.clone(), intel_arc.clone()];
    let spec_dgpu = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Dgpu,
        None,
        false,
        &intel_pair,
    )
    .unwrap();
    assert_eq!(
        spec_dgpu.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_0a_00_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "8086:e20b".to_string()),
        ]
    );
    let spec_igpu = build_app_launch_spec_with_gpus(
        &app_prefers_dgpu,
        GpuLaunchMode::Igpu,
        None,
        false,
        &intel_pair,
    )
    .unwrap();
    assert_eq!(
        spec_igpu.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_00_02_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "8086:7d67".to_string()),
        ]
    );

    // 2. AMD Ryzen APU (4 GiB UMA on bus c4) + AMD Radeon dGPU
    let amd_pair = vec![amd_igpu.clone(), amd_dgpu.clone()];
    let spec_amd_dgpu = build_app_launch_spec_with_gpus(
        &app_prefers_dgpu,
        GpuLaunchMode::Auto,
        None,
        false,
        &amd_pair,
    )
    .unwrap();
    assert_eq!(
        spec_amd_dgpu.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_0a_00_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "1002:744c".to_string()),
        ]
    );
    let spec_amd_igpu = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Igpu,
        None,
        false,
        &amd_pair,
    )
    .unwrap();
    assert_eq!(
        spec_amd_igpu.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_c4_00_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "1002:15bf".to_string()),
        ]
    );

    // 3. Intel iGPU + NVIDIA proprietary dGPU (and nouveau Mesa dGPU)
    let intel_nv_pair = vec![intel_igpu.clone(), nvidia_prop.clone()];
    let spec_intel_nv = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Dgpu,
        None,
        false,
        &intel_nv_pair,
    )
    .unwrap();
    assert_eq!(
        spec_intel_nv.env_overrides,
        vec![
            ("__NV_PRIME_RENDER_OFFLOAD", "1".to_string()),
            ("__GLX_VENDOR_LIBRARY_NAME", "nvidia".to_string()),
            ("__VK_LAYER_NV_optimus", "NVIDIA_only".to_string()),
            ("DRI_PRIME", "1".to_string()),
        ]
    );
    assert_eq!(spec_intel_nv.env_removals, vec!["MESA_VK_DEVICE_SELECT"]);

    let spec_intel_nv_igpu = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Igpu,
        None,
        false,
        &intel_nv_pair,
    )
    .unwrap();
    assert_eq!(
        spec_intel_nv_igpu.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_00_02_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "8086:7d67".to_string()),
        ]
    );
    assert_eq!(
        spec_intel_nv_igpu.env_removals,
        vec![
            "__NV_PRIME_RENDER_OFFLOAD",
            "__GLX_VENDOR_LIBRARY_NAME",
            "__VK_LAYER_NV_optimus",
        ]
    );

    let intel_nouveau_pair = vec![intel_igpu.clone(), nvidia_nouveau];
    let spec_nouveau = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Dgpu,
        None,
        false,
        &intel_nouveau_pair,
    )
    .unwrap();
    assert_eq!(
        spec_nouveau.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_01_00_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "10de:2786".to_string()),
        ]
    );

    // 4. AMD Ryzen APU + NVIDIA proprietary dGPU
    let amd_nv_pair = vec![amd_igpu.clone(), nvidia_prop.clone()];
    let spec_amd_nv_dgpu = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Dgpu,
        None,
        false,
        &amd_nv_pair,
    )
    .unwrap();
    assert_eq!(
        spec_amd_nv_dgpu.env_overrides,
        vec![
            ("__NV_PRIME_RENDER_OFFLOAD", "1".to_string()),
            ("__GLX_VENDOR_LIBRARY_NAME", "nvidia".to_string()),
            ("__VK_LAYER_NV_optimus", "NVIDIA_only".to_string()),
            ("DRI_PRIME", "1".to_string()),
        ]
    );
    let spec_amd_nv_igpu = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Igpu,
        None,
        false,
        &amd_nv_pair,
    )
    .unwrap();
    assert_eq!(
        spec_amd_nv_igpu.env_overrides,
        vec![
            ("DRI_PRIME", "pci-0000_c4_00_0".to_string()),
            ("MESA_VK_DEVICE_SELECT", "1002:15bf".to_string()),
        ]
    );

    // 5. Single-GPU and zero-GPU systems must never force an invalid PCI address or `DRI_PRIME=1`
    for single in [
        vec![intel_igpu],
        vec![amd_igpu],
        vec![amd_dgpu.clone()],
        vec![nvidia_prop],
        Vec::new(),
    ] {
        for mode in [GpuLaunchMode::Auto, GpuLaunchMode::Igpu, GpuLaunchMode::Dgpu] {
            let s = build_app_launch_spec_with_gpus(&app_prefers_dgpu, mode, None, false, &single)
                .unwrap();
            assert!(
                s.env_overrides.is_empty(),
                "single/empty GPU topology must not force offload overrides: {:?} -> {:?}",
                single,
                s.env_overrides
            );
        }
    }

    // 6. Dual identical discrete GPUs: `DRI_PRIME=pci-...` still targets exact slot,
    //    `MESA_VK_DEVICE_SELECT` is omitted (non-unique vendor:device), and `Igpu` degrades cleanly.
    let mut amd_dgpu_2 = amd_dgpu.clone();
    amd_dgpu_2.card_name = "card2".into();
    amd_dgpu_2.pci_bdf = "0000:05:00.0".into();
    let identical_dual = vec![amd_dgpu, amd_dgpu_2];
    let spec_dup_dgpu = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Dgpu,
        None,
        false,
        &identical_dual,
    )
    .unwrap();
    assert_eq!(
        spec_dup_dgpu.env_overrides,
        vec![("DRI_PRIME", "pci-0000_0a_00_0".to_string())]
    );
    let spec_no_igpu = build_app_launch_spec_with_gpus(
        &app_default,
        GpuLaunchMode::Igpu,
        None,
        false,
        &identical_dual,
    )
    .unwrap();
    assert!(spec_no_igpu.env_overrides.is_empty());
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
