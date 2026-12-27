//! Unit tests for multi-vendor DRM GPU offload routing across Intel (iGPU/Arc), AMD
//! (Ryzen APU/Radeon dGPU), NVIDIA (proprietary/Nouveau), single-GPU, zero-GPU, and dual
//! identical discrete-GPU topologies.
//!
//! - **What this file owns**: `gpu_offload_env_handles_all_multi_vendor_and_single_gpu_topologies`.
//! - **Explicitly does NOT own**: `systemd-run` / affinity / launch profile wrapping
//!   (`launch_spec.rs`) or `.desktop` scanning (`scanner_and_state.rs`).

use std::fs;
use std::path::PathBuf;

use crate::hardware::GpuDeviceInfo;

use super::TempTestDir;
use super::super::desktop_scanner::DesktopAppEntry;
use super::super::launch_spec::{GpuLaunchMode, build_app_launch_spec_with_gpus};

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
