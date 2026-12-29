//! Unit tests for `niridesk_sys::deep_kernel`.

use super::bootloader_snapper::*;
use super::cpu_power::*;
use super::pcie_rebar::*;
use crate::hardware::GpuDeviceInfo;
use std::fs;
use std::env;
use std::path::PathBuf;

    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("niridesk-dk-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn cpu_silicon_probe_and_intel_amd_turbo_polkit_args() {
        let tmp = unique_tmp_dir("cpu");
        let intel_cpu = tmp.join("intel_cpu");
        fs::create_dir_all(intel_cpu.join("cpu0/cpufreq")).unwrap();
        fs::create_dir_all(intel_cpu.join("cpu1/cpufreq")).unwrap();
        fs::create_dir_all(intel_cpu.join("intel_pstate")).unwrap();

        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_governor"), "powersave\n").unwrap();
        fs::write(
            intel_cpu.join("cpu0/cpufreq/scaling_available_governors"),
            "performance powersave\n",
        )
        .unwrap();
        fs::write(
            intel_cpu.join("cpu0/cpufreq/energy_performance_preference"),
            "balance_performance\n",
        )
        .unwrap();
        fs::write(
            intel_cpu.join("cpu0/cpufreq/energy_performance_available_preferences"),
            "default performance balance_performance balance_power power\n",
        )
        .unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_min_freq"), "800000\n").unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_max_freq"), "5500000\n").unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_cur_freq"), "3200000\n").unwrap();
        fs::write(intel_cpu.join("cpu1/cpufreq/scaling_min_freq"), "400000\n").unwrap();
        fs::write(intel_cpu.join("cpu1/cpufreq/scaling_max_freq"), "4600000\n").unwrap();
        fs::write(intel_cpu.join("cpu1/cpufreq/scaling_cur_freq"), "2400000\n").unwrap();
        for name in [
            "scaling_governor", "scaling_available_governors", "energy_performance_preference",
            "energy_performance_available_preferences",
        ] {
            fs::copy(intel_cpu.join("cpu0/cpufreq").join(name), intel_cpu.join("cpu1/cpufreq").join(name)).unwrap();
        }
        fs::write(intel_cpu.join("intel_pstate/no_turbo"), "0\n").unwrap();

        let intel_status = probe_cpu_silicon_in(&intel_cpu);
        assert_eq!(intel_status.governor, "powersave");
        assert_eq!(intel_status.available_governors, vec!["performance", "powersave"]);
        assert_eq!(intel_status.epp.as_deref(), Some("balance_performance"));
        assert_eq!(intel_status.min_mhz, 400);
        assert_eq!(intel_status.max_mhz, 5500);
        assert_eq!(intel_status.cur_avg_mhz, 2800);
        assert!(intel_status.turbo_supported);
        assert_eq!(intel_status.turbo_enabled, Some(true));
        assert_eq!(intel_status.turbo_backend, "intel_pstate");

        // Intel `no_turbo` polarity is inverted (`enabled=true` -> `"0"`, `enabled=false` -> `"1"`).
        let intel_on = build_cpu_turbo_polkit_args_for(&intel_cpu, true).unwrap();
        assert_eq!(intel_on[4], "0");
        assert_eq!(intel_on[5], "/sys/devices/system/cpu/intel_pstate/no_turbo");
        assert!(intel_on[2].contains("[ -L \"$2\" ]"));
        assert!(intel_on[2].contains("case \"$1\" in 0|1)"));
        let intel_off = build_cpu_turbo_polkit_args_for(&intel_cpu, false).unwrap();
        assert_eq!(intel_off[4], "1");

        // AMD/generic `cpufreq/boost` polarity (`enabled=true` -> `"1"`, `enabled=false` -> `"0"`).
        let amd_cpu = tmp.join("amd_cpu");
        fs::create_dir_all(amd_cpu.join("cpufreq/policy0")).unwrap();
        fs::write(amd_cpu.join("cpufreq/policy0/scaling_governor"), "schedutil\n").unwrap();
        fs::write(
            amd_cpu.join("cpufreq/policy0/scaling_available_governors"),
            "conservative ondemand userspace powersave performance schedutil\n",
        )
        .unwrap();
        fs::write(amd_cpu.join("cpufreq/boost"), "1\n").unwrap();
        let amd_status = probe_cpu_silicon_in(&amd_cpu);
        assert!(amd_status.turbo_supported);
        assert_eq!(amd_status.turbo_enabled, Some(true));
        assert_eq!(amd_status.turbo_backend, "cpufreq_boost");

        let amd_on = build_cpu_turbo_polkit_args_for(&amd_cpu, true).unwrap();
        assert_eq!(amd_on[4], "1");
        assert_eq!(amd_on[5], "/sys/devices/system/cpu/cpufreq/boost");
        let amd_off = build_cpu_turbo_polkit_args_for(&amd_cpu, false).unwrap();
        assert_eq!(amd_off[4], "0");

        // Governor and EPP strict validation rejects injection & non-allowlisted strings.
        assert!(
            build_cpu_governor_polkit_args("performance", &intel_status.available_governors).is_ok()
        );
        assert!(
            build_cpu_governor_polkit_args("powersave; rm -rf /", &intel_status.available_governors)
                .is_err()
        );
        assert!(
            build_cpu_governor_polkit_args("schedutil", &intel_status.available_governors).is_err()
        );
        assert!(
            build_cpu_epp_polkit_args("balance_performance", &intel_status.available_epps).is_ok()
        );

        // On `intel_pstate` active mode + `performance` governor, selecting a non-`performance` EPP
        // must automatically switch governor to `powersave` first to prevent kernel `-EBUSY`.
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_driver"), "intel_pstate\n").unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/scaling_governor"), "performance\n").unwrap();
        fs::write(intel_cpu.join("cpu0/cpufreq/energy_performance_preference"), "default\n")
            .unwrap();
        fs::write(intel_cpu.join("intel_pstate/status"), "active\n").unwrap();
        let locked_status = probe_cpu_silicon_in(&intel_cpu);
        assert!(locked_status.epp_locked_by_performance_governor);
        let (bp_args, switched_gov) =
            build_cpu_epp_polkit_args_for_status("balance_performance", &locked_status).unwrap();
        assert!(switched_gov);
        assert!(bp_args[2].contains("scaling_governor"));
        let (_, switched_perf) =
            build_cpu_epp_polkit_args_for_status("performance", &locked_status).unwrap();
        assert!(!switched_perf);

        assert!(build_cpu_epp_polkit_args("bad-epp", &intel_status.available_epps).is_err());
        let bidi_gov_err =
            build_cpu_governor_polkit_args("bad\u{202E}\x07gov", &intel_status.available_governors)
                .unwrap_err()
                .to_string();
        assert!(!bidi_gov_err.contains('\u{202E}') && !bidi_gov_err.contains('\x07'));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gpu_pcie_rebar_vulkan_and_vaapi_depth_inspector() {
        let tmp = unique_tmp_dir("gpu");
        let pci_root = tmp.join("pci");
        let dgpu_dir = pci_root.join("0000:0a:00.0");
        let igpu_dir = pci_root.join("0000:00:02.0");
        for dev in [&dgpu_dir, &igpu_dir] {
            fs::create_dir_all(dev.join("power")).unwrap();
            fs::write(dev.join("power/runtime_status"), "active\n").unwrap();
        }

        fs::write(dgpu_dir.join("current_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        fs::write(dgpu_dir.join("current_link_width"), "8\n").unwrap();
        fs::write(dgpu_dir.join("max_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        fs::write(dgpu_dir.join("max_link_width"), "8\n").unwrap();
        fs::write(
            dgpu_dir.join("resource"),
            "0x000000008c000000 0x000000008cffffff 0x0000000000140204\n\
             0x0000006000000000 0x00000063ffffffff 0x000000000014220c\n",
        )
        .unwrap();

        fs::write(igpu_dir.join("current_link_speed"), "Unknown\n").unwrap();
        fs::write(igpu_dir.join("current_link_width"), "0\n").unwrap();
        fs::write(igpu_dir.join("max_link_speed"), "Unknown\n").unwrap();
        fs::write(igpu_dir.join("max_link_width"), "255\n").unwrap();
        fs::write(
            igpu_dir.join("resource"),
            "0x0000006410000000 0x000000641fffffff 0x000000000014220c\n",
        )
        .unwrap();

        let vk_dir = tmp.join("vulkan");
        fs::create_dir_all(&vk_dir).unwrap();
        fs::write(
            vk_dir.join("intel_icd.json"),
            r#"{"ICD":{"api_version":"1.4.363","library_path":"/usr/lib/libvulkan_intel.so"}}"#,
        )
        .unwrap();
        fs::write(
            vk_dir.join("radeon_icd.json"),
            r#"{"ICD":{"api_version":"1.4.300","library_path":"libvulkan_radeon.so"}}"#,
        )
        .unwrap();

        let dri_dir = tmp.join("dri");
        fs::create_dir_all(&dri_dir).unwrap();
        fs::write(dri_dir.join("iHD_drv_video.so"), b"").unwrap();
        fs::write(dri_dir.join("radeonsi_drv_video.so"), b"").unwrap();

        let gpus = vec![
            GpuDeviceInfo {
                card_name: "card0".into(),
                sysfs_card_path: tmp.join("drm/card0"),
                sysfs_device_path: dgpu_dir.clone(),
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
                sysfs_card_path: tmp.join("drm/card1"),
                sysfs_device_path: igpu_dir.clone(),
                render_node: None,
                pci_bdf: "0000:00:02.0".into(),
                vendor_id: "1002".into(),
                device_id: "164e".into(),
                driver: "amdgpu".into(),
                model_name: "AMD Radeon Graphics".into(),
                has_connected_display: false,
            },
        ];
        fs::write(igpu_dir.join("mem_info_vram_total"), "536870912\n").unwrap();

        let depth = probe_gpu_hardware_depth_from(&gpus, &pci_root, &vk_dir, &dri_dir, false);
        assert_eq!(depth.len(), 2);
        fs::write(dgpu_dir.join("power/runtime_status"), "suspending").unwrap();
        fs::remove_file(igpu_dir.join("power/runtime_status")).unwrap();
        let idle = probe_gpu_hardware_depth_from(&gpus, &pci_root, &vk_dir, &dri_dir, false);
        assert!(idle.iter().all(|g| g.pcie_current_width.is_none() && g.pcie_max_width.is_none() && g.vram_total_bytes.is_none()));
        assert!(idle[0].rebar_likely_active);

        assert_eq!(depth[0].pcie_current_speed.as_deref(), Some("16.0 GT/s PCIe"));
        assert_eq!(depth[0].pcie_current_width, Some(8));
        assert!(depth[0].rebar_likely_active);
        assert_eq!(depth[0].vulkan_icds, vec!["libvulkan_intel.so (1.4.363)"]);
        assert_eq!(depth[0].vaapi_drivers, vec!["iHD_drv_video.so"]);

        assert_eq!(depth[1].pcie_current_speed, None);
        assert_eq!(depth[1].pcie_current_width, None);
        assert_eq!(depth[1].pcie_max_width, None);
        assert!(!depth[1].rebar_likely_active);
        assert_eq!(depth[1].vram_total_bytes, Some(536_870_912));
        assert_eq!(depth[1].vulkan_icds, vec!["libvulkan_radeon.so (1.4.300)"]);
        assert_eq!(depth[1].vaapi_drivers, vec!["radeonsi_drv_video.so"]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pci_rebar_rejects_double_prefix_and_sanitizes_icd_vaapi_names() {
        assert!(!parse_pci_resource_rebar(
            "0x0x0000000000000000 0x0x00000000ffffffff 0x0x000000000014220c\n"
        ));
        let tmp = unique_tmp_dir("gpu-bidi");
        let vk_dir = tmp.join("vulkan");
        let dri_dir = tmp.join("dri");
        fs::create_dir_all(&vk_dir).unwrap();
        fs::create_dir_all(&dri_dir).unwrap();
        fs::write(
            vk_dir.join("intel_icd.json"),
            "{\"ICD\":{\"api_version\":\"1.4\u{202E}\",\"library_path\":\"/usr/lib/libvulkan_intel\u{2066}.so\"}}",
        )
        .unwrap();
        fs::write(dri_dir.join("iHD\u{202E}_drv_video.so"), b"").unwrap();
        let icds = scan_vulkan_icds_in(&vk_dir);
        assert_eq!(icds, vec!["libvulkan_intel.so (1.4)"]);
        let drivers = scan_vaapi_drivers_in(&dri_dir);
        assert_eq!(drivers, vec!["iHD_drv_video.so"]);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn grub_systemd_boot_kernel_probe_and_snapper_validation() {
        let tmp = unique_tmp_dir("boot");

        // 1. GRUB fixture with restricted/unreadable `/boot` fallback via `/usr/lib/modules`
        let boot_unreadable = tmp.join("boot_missing");
        let etc_grub = tmp.join("grub");
        let modules = tmp.join("modules");
        let osrel = tmp.join("osrelease");
        let cmdline = tmp.join("cmdline");
        let snapper_cfgs = tmp.join("snapper_configs");
        fs::create_dir_all(modules.join("7.3.9-arch1-1")).unwrap();
        fs::create_dir_all(modules.join("6.18.68-2-lts")).unwrap();
        fs::create_dir_all(&snapper_cfgs).unwrap();
        fs::write(modules.join("7.3.9-arch1-1/pkgbase"), "linux\n").unwrap();
        fs::write(modules.join("6.18.68-2-lts/pkgbase"), "linux-lts\n").unwrap();
        fs::write(&osrel, "7.3.8-arch1-1\n").unwrap();
        fs::write(&cmdline, "quiet loglevel=3\n").unwrap();
        fs::write(snapper_cfgs.join("root"), "SUBVOLUME=\"/\"\n").unwrap();
        fs::write(snapper_cfgs.join("home"), "SUBVOLUME=\"/home\"\n").unwrap();
        fs::write(
            &etc_grub,
            "# GRUB config\nGRUB_DEFAULT=0\nGRUB_TIMEOUT=2\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n",
        )
        .unwrap();

        let grub_status = probe_boot_and_kernels_in(
            &BootProbePaths {
                boot_dir: &boot_unreadable,
                etc_default_grub: &etc_grub,
                modules_dir: &modules,
                osrelease_path: &osrel,
                cmdline_path: &cmdline,
                snapper_configs_dir: &snapper_cfgs,
                efi_loader_info_path: None,
            },
            true,
        );
        // Generator inputs are not effective menu settings. Never collect
        // kernel arguments, or infer the running release from a flavor.
        assert_eq!(grub_status.bootloader, BootloaderKind::Unknown);
        assert_eq!(grub_status.running_kernel, "7.3.8-arch1-1");
        assert!(grub_status.cmdline.is_empty());
        assert_eq!(grub_status.grub_default_entry, None);
        assert_eq!(grub_status.installed_kernels.len(), 2);
        assert!(
            grub_status
                .installed_kernels
                .iter()
                .all(|entry| !entry.is_running && !entry.is_default)
        );
        assert_eq!(grub_status.snapper_configs, vec!["root", "home"]);

        // 2. systemd-boot fixture
        let sd_boot = tmp.join("sd_boot");
        fs::create_dir_all(sd_boot.join("loader/entries")).unwrap();
        fs::write(sd_boot.join("loader/loader.conf"), "default arch-lts.conf\ntimeout 3\n")
            .unwrap();
        fs::write(
            sd_boot.join("loader/entries/arch.conf"),
            "title Arch Linux\nlinux /vmlinuz-linux\n",
        )
        .unwrap();
        fs::write(
            sd_boot.join("loader/entries/arch-lts.conf"),
            "title Arch Linux LTS\nlinux /vmlinuz-linux-lts\n",
        )
        .unwrap();
        let sd_status = probe_boot_and_kernels_in(
            &BootProbePaths {
                boot_dir: &sd_boot,
                etc_default_grub: &tmp.join("no_grub"),
                modules_dir: &modules,
                osrelease_path: &osrel,
                cmdline_path: &cmdline,
                snapper_configs_dir: &snapper_cfgs,
                efi_loader_info_path: None,
            },
            false,
        );
        assert_eq!(sd_status.bootloader, BootloaderKind::Unknown);
        assert_eq!(sd_status.installed_kernels.len(), 2);
        let lts_entry = sd_status
            .installed_kernels
            .iter()
            .find(|k| k.id == "arch-lts.conf")
            .unwrap();
        assert!(!lts_entry.is_default);
        assert!(!lts_entry.is_running);

        // Snapper validation
        let snap_args =
            build_snapper_create_polkit_args("root", "Before kernel experiment").unwrap();
        assert_eq!(
            snap_args,
            vec![
                "snapper",
                "-c",
                "root",
                "create",
                "--print-number",
                "--description",
                "Before kernel experiment",
            ]
        );
        assert!(build_snapper_create_polkit_args("../root", "desc").is_err());
        assert!(build_snapper_create_polkit_args("root", "bad\nline").is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sparse_policy_ids_and_vanishing_devices_need_no_cpu_zero_or_drm() {
        let tmp = unique_tmp_dir("sparse");
        assert!(probe_gpu_hardware_depth_from(&[], &tmp, &tmp, &tmp, false).is_empty());
        let absent = probe_cpu_silicon_in(&tmp);
        assert!(absent.available_governors.is_empty());
        assert!(!absent.turbo_supported);
        for (id, mhz) in [(37, 1200), (6, 1800)] {
            let dir = tmp.join(format!("cpufreq/policy{id}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("scaling_cur_freq"), (mhz * 1000).to_string()).unwrap();
            fs::write(dir.join("scaling_governor"), "schedutil\n").unwrap();
        }
        let status = probe_cpu_silicon_in(&tmp);
        assert_eq!(status.governor, "schedutil");
        assert_eq!(status.cur_avg_mhz, 1500);
        fs::remove_dir_all(tmp.join("cpufreq/policy6")).unwrap();
        assert_eq!(probe_cpu_silicon_in(&tmp).cur_avg_mhz, 1200);
        fs::remove_dir_all(tmp).unwrap();
    }
