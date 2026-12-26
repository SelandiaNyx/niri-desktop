//! Unit tests for `niridesk_sys::deep_kernel`.

use super::*;
use super::bootloader_snapper::*;
use super::cpu_power::*;
use super::pcie_rebar::*;
use super::scx_sched::*;
use crate::hardware::GpuDeviceInfo;
use crate::system_ops::write_staged_polkit_file;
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
    fn scx_choice_parsing_rendering_and_polkit_args() {
        assert_eq!(
            parse_scx_active_choice("lavd_1.1.5_x86_64_unknown_linux_gnu"),
            ScxSchedulerChoice::ScxLavd
        );
        assert_eq!(
            parse_scx_active_choice("bpfland_1.0.14"),
            ScxSchedulerChoice::ScxBpfland
        );
        assert_eq!(parse_scx_active_choice("rusty"), ScxSchedulerChoice::ScxRusty);
        assert_eq!(parse_scx_active_choice("flash_0.9"), ScxSchedulerChoice::ScxFlash);
        assert_eq!(parse_scx_active_choice(""), ScxSchedulerChoice::DefaultEevdf);

        for choice in ScxSchedulerChoice::ALL {
            assert!(!choice.slug().is_empty());
            assert_eq!(ScxSchedulerChoice::from_slug(choice.slug()), Some(choice));
            assert!(!choice.label(true).is_empty());
            assert!(!choice.label(false).is_empty());
            assert!(!choice.desc(true).is_empty());
            assert!(!choice.desc(false).is_empty());
        }

        let sample = "\
# Configuration for scx.service
SCX_SCHEDULER=scx_lavd
# Optional flags
SCX_FLAGS='-s 700 -S'
";
        let switched = render_etc_default_scx(sample, ScxSchedulerChoice::ScxBpfland);
        assert!(switched.contains("SCX_SCHEDULER=scx_bpfland\n"));
        assert!(switched.contains("SCX_FLAGS='-s 700 -S'\n"));
        assert!(switched.contains("# Optional flags\n"));

        let commented_input = "# SCX_SCHEDULER=scx_rusty\nSCX_FLAGS='--autopilot'\n";
        let uncommented = render_etc_default_scx(commented_input, ScxSchedulerChoice::ScxFlash);
        assert!(uncommented.contains("SCX_SCHEDULER=scx_flash\n"));
        assert!(uncommented.contains("SCX_FLAGS='--autopilot'\n"));

        let disabled = render_etc_default_scx(&switched, ScxSchedulerChoice::DefaultEevdf);
        assert!(disabled.contains("# SCX_SCHEDULER=scx_bpfland\n"));

        let tmp = unique_tmp_dir("scx");
        let scx_root = tmp.join("sched_ext");
        fs::create_dir_all(scx_root.join("root")).unwrap();
        fs::write(scx_root.join("state"), "enabled\n").unwrap();
        fs::write(scx_root.join("root/ops"), "lavd_1.1.5_x86_64_unknown_linux_gnu\n").unwrap();

        let bin_dir = tmp.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        for b in ["scx_lavd", "scx_flash"] {
            let p = bin_dir.join(b);
            fs::write(&p, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let status = probe_scx_runtime_in(&scx_root, &[&bin_dir], true);
        assert!(status.kernel_supported);
        assert_eq!(status.state, "enabled");
        assert_eq!(status.active_choice, ScxSchedulerChoice::ScxLavd);
        assert!(status.scx_service_enabled);
        assert!(status.installed_schedulers.contains(&ScxSchedulerChoice::DefaultEevdf));
        assert!(status.installed_schedulers.contains(&ScxSchedulerChoice::ScxLavd));
        assert!(status.installed_schedulers.contains(&ScxSchedulerChoice::ScxFlash));
        assert!(!status.installed_schedulers.contains(&ScxSchedulerChoice::ScxRusty));

        let eevdf_args =
            build_scx_switch_polkit_args(None, ScxSchedulerChoice::DefaultEevdf, "scx.service")
                .unwrap();
        assert_eq!(eevdf_args, vec!["systemctl", "disable", "--now", "scx.service"]);

        let staged = write_staged_polkit_file(switched.as_bytes()).unwrap();
        let lavd_args = build_scx_switch_polkit_args(
            Some(&staged.file_path),
            ScxSchedulerChoice::ScxBpfland,
            "scx.service",
        )
        .unwrap();
        assert_eq!(lavd_args[0], "/usr/bin/sh");
        assert!(lavd_args[2].contains("systemctl is-enabled --quiet \"$2\""));
        assert!(lavd_args[2].contains("systemctl disable \"$2\""));
        assert_eq!(lavd_args.last().map(String::as_str), Some("scx.service"));

        let _ = fs::remove_dir_all(&tmp);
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

        // `wait_for_scx_transition_in` verifies immediate match for both enabled and EEVDF states.
        let scx_sim = tmp.join("scx_wait");
        fs::create_dir_all(scx_sim.join("root")).unwrap();
        fs::write(scx_sim.join("state"), "enabled\n").unwrap();
        fs::write(scx_sim.join("root/ops"), "lavd_1.1.5_x86_64\n").unwrap();
        assert!(wait_for_scx_transition_in(
            &scx_sim,
            ScxSchedulerChoice::ScxLavd,
            Duration::from_millis(200),
        ));
        assert!(!wait_for_scx_transition_in(
            &scx_sim,
            ScxSchedulerChoice::ScxBpfland,
            Duration::from_millis(50),
        ));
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
        fs::create_dir_all(&dgpu_dir).unwrap();
        fs::create_dir_all(&igpu_dir).unwrap();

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
    fn grub_systemd_boot_kernel_probe_patch_and_snapper_validation() {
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
        assert_eq!(grub_status.bootloader, BootloaderKind::Grub);
        assert_eq!(grub_status.running_kernel, "7.3.8-arch1-1");
        assert_eq!(grub_status.cmdline, "quiet loglevel=3");
        assert_eq!(grub_status.grub_default_entry.as_deref(), Some("0"));
        assert_eq!(grub_status.installed_kernels.len(), 2);
        assert_eq!(grub_status.installed_kernels[0].id, "vmlinuz-linux");
        assert!(grub_status.installed_kernels[0].is_running);
        assert!(grub_status.installed_kernels[0].is_default);
        assert_eq!(grub_status.installed_kernels[1].id, "vmlinuz-linux-lts");
        assert!(!grub_status.installed_kernels[1].is_running);
        assert_eq!(grub_status.snapper_configs, vec!["root", "home"]);

        let patched = patch_grub_default_line(
            "# comment\nGRUB_DEFAULT=0\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n",
            "Advanced options for Arch Linux>Arch Linux, with Linux linux-lts",
        );
        assert!(patched.contains(
            "GRUB_DEFAULT=\"Advanced options for Arch Linux>Arch Linux, with Linux linux-lts\"\n"
        ));
        assert!(patched.contains("GRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n"));
        assert!(patched.contains("# comment\n"));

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
        assert_eq!(sd_status.bootloader, BootloaderKind::SystemdBoot);
        assert_eq!(sd_status.installed_kernels.len(), 2);
        let lts_entry = sd_status
            .installed_kernels
            .iter()
            .find(|k| k.id == "arch-lts.conf")
            .unwrap();
        assert!(lts_entry.is_default);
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
    fn probes_live_host_kernel_silicon_gpu_and_boot_readonly() {
        let scx = probe_scx_runtime();
        assert!(!scx.state.is_empty());
        assert!(scx.installed_schedulers.contains(&ScxSchedulerChoice::DefaultEevdf));

        let cpu = probe_cpu_silicon();
        assert!(!cpu.governor.is_empty());

        let gpus = probe_gpu_hardware_depth();
        for g in &gpus {
            assert!(!g.pci_bdf.is_empty());
        }

        let boot = probe_boot_and_kernels();
        assert!(!boot.running_kernel.is_empty());
    }
