//! Unit tests for `niridesk_sys::hardware`.

use super::cpu_mem_net::*;
use super::gpu_discover::*;
use super::gpu_telemetry::*;
use super::monitor::*;
use super::types::*;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

    use std::thread;
    use std::time::Duration;

    #[test]
    fn live_host_cpu_ram_nvme_and_arc_b580_xe_telemetry_work_zero_spawn() {
        let mut monitor = HardwareMonitor::new();
        thread::sleep(Duration::from_millis(25));
        let snap = monitor.sample().expect("sample live hardware telemetry");

        // CPU checks (generic across physical hosts and cpufreq-less VMs/containers)
        assert!(snap.cpu.usage_percent >= 0.0 && snap.cpu.usage_percent <= 100.0);
        assert!(!snap.cpu.per_core_percent.is_empty());
        let host_has_cpufreq = Path::new("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
            .is_file()
            || Path::new("/sys/devices/system/cpu/cpu0/cpufreq/scaling_max_freq").is_file();
        if host_has_cpufreq {
            assert!(snap.cpu.max_freq_mhz > 0);
        }
        assert!(
            snap.cpu
                .package_temp_c
                .is_none_or(|t| t > 5.0 && t < 115.0)
        );

        // RAM & root disk statvfs
        assert!(snap.memory.total_bytes > 1_000_000_000);
        assert!(snap.memory.used_bytes > 0);
        assert!(!snap.disks.is_empty());
        assert!(snap.disks[0].total_bytes > 1_000_000_000);

        // Generic `xe` GPU invariants (works on Xe iGPUs, Arc A380, B580, etc. — no SKU-specific floors).
        if let Some(xe_gpu) = snap.gpus.iter().find(|g| g.info.driver == "xe")
            && !xe_gpu.runtime_suspended
        {
            assert!(
                xe_gpu.vram_total_bytes > 0,
                "expected active xe GPU to report usable VRAM > 0 via DRM_IOCTL_XE_DEVICE_QUERY"
            );
            assert!(
                xe_gpu.vram_used_bytes <= xe_gpu.vram_total_bytes,
                "unexpected xe VRAM used bytes: {} > {}",
                xe_gpu.vram_used_bytes,
                xe_gpu.vram_total_bytes
            );
            assert!(xe_gpu.max_freq_mhz > 0);
            assert!(xe_gpu.busy_percent >= 0.0 && xe_gpu.busy_percent <= 100.0);
            assert!(xe_gpu.pkg_temp_c.is_none_or(|t| t > 5.0 && t < 115.0));
            assert!(xe_gpu.power_watts.is_none_or(|w| (0.0..600.0).contains(&w)));
        }
    }

    #[test]
    fn xe_sysfs_fdinfo_and_proc_meminfo_edge_cases_work() {
        let tmp = std::env::temp_dir().join(format!("niridesk-hw-edge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let freq_dir = tmp.join("tile0/gt0/freq0");
        let hwmon_dir = tmp.join("hwmon/hwmon9");
        fs::create_dir_all(&freq_dir).unwrap();
        fs::create_dir_all(&hwmon_dir).unwrap();

        fs::write(freq_dir.join("act_freq"), "2650\n").unwrap();
        fs::write(freq_dir.join("cur_freq"), "2400\n").unwrap();
        fs::write(freq_dir.join("rp0_freq"), "2850\n").unwrap();
        fs::write(freq_dir.join("power_profile"), "base  [compute]  power_saving\n").unwrap();

        // Populate valid pkg/vram temps + corrupt/bogus temp sensors
        fs::write(hwmon_dir.join("temp1_label"), "pkg\n").unwrap();
        fs::write(hwmon_dir.join("temp1_input"), "54000\n").unwrap();
        fs::write(hwmon_dir.join("temp2_label"), "vram\n").unwrap();
        fs::write(hwmon_dir.join("temp2_input"), "62000\n").unwrap();
        fs::write(hwmon_dir.join("temp3_label"), "bogus\n").unwrap();
        fs::write(hwmon_dir.join("temp3_input"), "999999999\n").unwrap();
        fs::write(hwmon_dir.join("fan1_input"), "1350\n").unwrap();

        let gpu = GpuDeviceInfo {
            card_name: "card1".into(),
            driver: "xe".into(),
            pci_bdf: "0000:0a:00.0".into(),
            vendor_id: "0x8086".into(),
            device_id: "0xe20b".into(),
            model_name: "Intel Arc B580".into(),
            has_connected_display: true,
            sysfs_device_path: tmp.clone(),
            sysfs_card_path: tmp.clone(),
            render_node: None,
        };
        let (act, cur, max, profile) = read_gpu_clocks_and_profile(&gpu);
        assert_eq!((act, cur, max), (2650, 2400, 2850));
        assert_eq!(profile.as_deref(), Some("compute"));

        let (pkg_t, vram_t) = read_gpu_hwmon_temps(&hwmon_dir);
        assert_eq!(pkg_t, Some(54.0));
        assert_eq!(vram_t, Some(62.0));
        assert_eq!(read_gpu_max_fan_rpm(&hwmon_dir), Some(1350));

        // `/proc/<pid>/fdinfo` wraparound + engine clamping
        let mut pdevs = HashSet::new();
        pdevs.insert("0000:0a:00.0".to_string());
        let mut prev_map = HashMap::new();
        let mut cur_map = HashMap::new();
        parse_single_drm_fdinfo(
            "drm-driver:\txe\ndrm-pdev:\t0000:0a:00.0\ndrm-client-id:\t7\ndrm-cycles-rcs:\t1000\ndrm-total-cycles-rcs:\t2000\n",
            &pdevs,
            &mut prev_map,
        );
        parse_single_drm_fdinfo(
            "drm-driver:\txe\ndrm-pdev:\t0000:0a:00.0\ndrm-client-id:\t7\ndrm-cycles-rcs:\t5000\ndrm-total-cycles-rcs:\t3000\n",
            &pdevs,
            &mut cur_map,
        );
        let util = compute_fdinfo_engine_utilization(&prev_map["0000:0a:00.0"], &cur_map["0000:0a:00.0"]);
        assert_eq!(util.render_3d_percent, 100.0);

        // AMD `amdgpu` `drm-engine-*` ns delta, `pp_dpm_sclk` max clock, and `nvidia-smi` CSV fallback parser
        let mut amd_prev = HashMap::new();
        let mut amd_cur = HashMap::new();
        parse_single_drm_fdinfo(
            "drm-driver:\tamdgpu\ndrm-pdev:\t0000:0a:00.0\ndrm-client-id:\t9\ndrm-engine-gfx:\t100000000 ns\ndrm-engine-dec:\t0 ns\n",
            &pdevs,
            &mut amd_prev,
        );
        parse_single_drm_fdinfo(
            "drm-driver:\tamdgpu\ndrm-pdev:\t0000:0a:00.0\ndrm-client-id:\t9\ndrm-engine-gfx:\t600000000 ns\ndrm-engine-dec:\t250000000 ns\n",
            &pdevs,
            &mut amd_cur,
        );
        let t0 = Instant::now();
        let t1 = t0 + std::time::Duration::from_secs(1);
        let p_snap = amd_prev.get_mut("0000:0a:00.0").unwrap();
        p_snap.sample_at = Some(t0);
        let c_snap = amd_cur.get_mut("0000:0a:00.0").unwrap();
        c_snap.sample_at = Some(t1);
        let amd_util = compute_fdinfo_engine_utilization(p_snap, c_snap);
        assert!((amd_util.render_3d_percent - 50.0).abs() < 0.1);
        assert!((amd_util.video_decode_percent - 25.0).abs() < 0.1);

        assert_eq!(
            parse_amdgpu_pp_dpm_sclk("0: 500Mhz\n1: 1850Mhz *\n2: 2650Mhz\n"),
            (1850, 2650)
        );
        let nv = parse_nvidia_smi_csv_line("42, 8192, 2048, 1800, 2520, 115.5, 220.0, 58").unwrap();
        assert_eq!(nv.busy_percent, 42.0);
        assert_eq!(nv.vram_total_bytes, 8192 * 1024 * 1024);
        assert_eq!(nv.vram_used_bytes, 2048 * 1024 * 1024);
        assert_eq!((nv.cur_freq_mhz, nv.max_freq_mhz), (1800, 2520));
        assert_eq!(nv.power_watts, Some(115.5));
        assert_eq!(nv.power_cap_watts, Some(220.0));
        assert_eq!(nv.temp_c, Some(58.0));
        let nv_na = parse_nvidia_smi_csv_line("0, 4096, 100, [N/A], [N/A], [N/A], [Not Supported], 40").unwrap();
        assert_eq!((nv_na.cur_freq_mhz, nv_na.power_watts, nv_na.power_cap_watts), (0, None, None));

        // `/proc/meminfo` edge cases: empty, MemAvailable > MemTotal, u64 saturation
        let empty_mem = parse_meminfo_str("");
        assert_eq!(empty_mem.total_bytes, 0);
        assert_eq!(empty_mem.usage_percent, 0.0);

        let clamped_mem = parse_meminfo_str(
            "MemTotal: 1000 kB\nMemAvailable: 2000 kB\nSwapTotal: 18446744073709551615 kB\nSwapFree: 0 kB\n",
        );
        assert_eq!(clamped_mem.used_bytes, 0);
        assert_eq!(clamped_mem.swap_total_bytes, u64::MAX);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn live_host_arc_b580_xe_hwmon_and_i915_sysfs_layout_match_parser() {
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-hw-live-xe-i915-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);

        // Exact captured Intel Arc B580 (`xe`, 0x8086:0xe20b) sysfs hierarchy on linux-zen
        let xe_dev = tmp.join("card0/device");
        let xe_freq = xe_dev.join("tile0/gt0/freq0");
        let xe_hwmon = xe_dev.join("hwmon/hwmon5");
        fs::create_dir_all(&xe_freq).unwrap();
        fs::create_dir_all(&xe_hwmon).unwrap();

        fs::write(xe_freq.join("act_freq"), "0\n").unwrap();
        fs::write(xe_freq.join("cur_freq"), "1200\n").unwrap();
        fs::write(xe_freq.join("rp0_freq"), "2850\n").unwrap();
        fs::write(xe_freq.join("power_profile"), "[base]    power_saving\n").unwrap();
        fs::write(xe_hwmon.join("name"), "xe\n").unwrap();
        fs::write(xe_hwmon.join("power1_cap"), "190000000\n").unwrap();
        fs::write(xe_hwmon.join("fan1_input"), "0\n").unwrap();
        fs::write(xe_hwmon.join("fan2_input"), "0\n").unwrap();
        fs::write(xe_hwmon.join("temp2_label"), "pkg\n").unwrap();
        fs::write(xe_hwmon.join("temp2_input"), "36000\n").unwrap();
        fs::write(xe_hwmon.join("temp3_label"), "vram\n").unwrap();
        fs::write(xe_hwmon.join("temp3_input"), "38000\n").unwrap();
        fs::write(xe_hwmon.join("temp4_label"), "mctrl\n").unwrap();
        fs::write(xe_hwmon.join("temp4_input"), "37000\n").unwrap();
        fs::write(xe_hwmon.join("temp5_label"), "pcie\n").unwrap();
        fs::write(xe_hwmon.join("temp5_input"), "40000\n").unwrap();
        fs::write(xe_hwmon.join("temp17_label"), "vram_ch_11\n").unwrap();
        fs::write(xe_hwmon.join("temp17_input"), "36000\n").unwrap();

        let xe_gpu = GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: tmp.join("card0"),
            sysfs_device_path: xe_dev,
            render_node: None,
            pci_bdf: "0000:0a:00.0".into(),
            vendor_id: "8086".into(),
            device_id: "e20b".into(),
            driver: "xe".into(),
            model_name: identify_gpu_model("8086", "e20b", "xe"),
            has_connected_display: true,
        };
        assert_eq!(xe_gpu.model_name, "Intel Arc B580");
        let (act, cur, max, profile) = read_gpu_clocks_and_profile(&xe_gpu);
        assert_eq!((act, cur, max), (0, 1200, 2850));
        assert_eq!(profile.as_deref(), Some("base"));
        let (pkg_c, vram_c) = read_gpu_hwmon_temps(&xe_hwmon);
        assert_eq!(pkg_c, Some(36.0));
        assert_eq!(vram_c, Some(38.0));
        assert_eq!(read_gpu_max_fan_rpm(&xe_hwmon), Some(0));

        // Exact captured Arrow Lake iGPU (`i915`, 0x8086:0x7d67) sysfs hierarchy
        let i915_card = tmp.join("card1");
        let i915_gt = i915_card.join("gt/gt0");
        fs::create_dir_all(&i915_gt).unwrap();
        fs::write(i915_gt.join("rps_act_freq_mhz"), "0\n").unwrap();
        fs::write(i915_gt.join("rps_cur_freq_mhz"), "550\n").unwrap();
        fs::write(i915_gt.join("rps_RP0_freq_mhz"), "2000\n").unwrap();
        let i915_gpu = GpuDeviceInfo {
            card_name: "card1".into(),
            sysfs_card_path: i915_card,
            sysfs_device_path: tmp.join("card1/device"),
            render_node: None,
            pci_bdf: "0000:00:02.0".into(),
            vendor_id: "8086".into(),
            device_id: "7d67".into(),
            driver: "i915".into(),
            model_name: identify_gpu_model("8086", "7d67", "i915"),
            has_connected_display: false,
        };
        assert_eq!(i915_gpu.model_name, "Intel Arrow Lake Graphics");
        assert_eq!(read_gpu_clocks_and_profile(&i915_gpu), (0, 550, 2000, None));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gpu_classifier_handles_amd_apu_non00_bus_large_uma_intel_xe_and_dgpu_variants() {
        let tmp = std::env::temp_dir().join(format!("niridesk-gpu-classify-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        // 1. Modern AMD Ryzen APU on non-00 bus (`0000:c4:00.0`) behind `0000:00:08.1` with 8 GiB UMA
        //    and an unknown future PCI device ID (`9999`), paired with `0x1022` SoC siblings.
        let nbio_bridge = tmp.join("devices/pci0000:00/0000:00:08.1");
        let apu_dev = nbio_bridge.join("0000:c4:00.0");
        let psp_sib = nbio_bridge.join("0000:c4:00.2");
        fs::create_dir_all(&apu_dev).unwrap();
        fs::create_dir_all(&psp_sib).unwrap();
        fs::write(nbio_bridge.join("vendor"), "0x1022\n").unwrap();
        fs::write(nbio_bridge.join("class"), "0x060400\n").unwrap();
        fs::write(apu_dev.join("vendor"), "0x1002\n").unwrap();
        fs::write(apu_dev.join("device"), "0x9999\n").unwrap();
        fs::write(
            apu_dev.join("mem_info_vram_total"),
            format!("{}\n", 8_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(
            apu_dev.join("mem_info_gtt_total"),
            format!("{}\n", 16_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(psp_sib.join("vendor"), "0x1022\n").unwrap();

        let apu_info = GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: tmp.join("card0"),
            sysfs_device_path: apu_dev,
            render_node: None,
            pci_bdf: "0000:c4:00.0".into(),
            vendor_id: "1002".into(),
            device_id: "9999".into(),
            driver: "amdgpu".into(),
            model_name: "AMD Radeon (9999)".into(),
            has_connected_display: true,
        };
        assert_eq!(classify_gpu_kind(&apu_info), GpuKind::Integrated);

        // 2. AMD Radeon RX 7900 XTX dGPU (24 GiB VRAM <= 32 GiB GTT on 64 GiB RAM desktop)
        //    must STILL classify as Discrete thanks to Navi PCIe switch + `pcie_bw` / `vram_vendor`.
        let navi_sw = tmp.join("devices/pci0000:00/0000:00:01.1/0000:01:00.0/0000:02:00.0");
        let rx_dev = navi_sw.join("0000:0a:00.0");
        fs::create_dir_all(&rx_dev).unwrap();
        fs::write(navi_sw.join("vendor"), "0x1002\n").unwrap();
        fs::write(navi_sw.join("class"), "0x060400\n").unwrap();
        fs::write(
            rx_dev.join("mem_info_vram_total"),
            format!("{}\n", 24_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(
            rx_dev.join("mem_info_gtt_total"),
            format!("{}\n", 32_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(rx_dev.join("mem_info_vram_vendor"), "samsung\n").unwrap();
        fs::write(rx_dev.join("pcie_bw"), "0 0 512\n").unwrap();
        let rx_info = GpuDeviceInfo {
            card_name: "card1".into(),
            sysfs_card_path: tmp.join("card1"),
            sysfs_device_path: rx_dev,
            render_node: None,
            pci_bdf: "0000:0a:00.0".into(),
            vendor_id: "1002".into(),
            device_id: "744c".into(),
            driver: "amdgpu".into(),
            model_name: "AMD Radeon (744c)".into(),
            has_connected_display: false,
        };
        assert_eq!(classify_gpu_kind(&rx_info), GpuKind::Discrete);

        // 3. Intel Lunar Lake iGPU using `xe` on `0000:00:02.0` vs Intel Arc B580 dGPU using `xe` on `0000:03:00.0`
        let lnl_igpu = GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: tmp.join("missing0"),
            sysfs_device_path: tmp.join("missing0/device"),
            render_node: None,
            pci_bdf: "0000:00:02.0".into(),
            vendor_id: "8086".into(),
            device_id: "64a0".into(),
            driver: "xe".into(),
            model_name: "Intel Arc Xe (64a0)".into(),
            has_connected_display: true,
        };
        assert_eq!(classify_gpu_kind(&lnl_igpu), GpuKind::Integrated);

        let arc_dgpu = GpuDeviceInfo {
            pci_bdf: "0000:0a:00.0".into(),
            device_id: "e20b".into(),
            model_name: "Intel Arc B580".into(),
            ..lnl_igpu
        };
        assert_eq!(classify_gpu_kind(&arc_dgpu), GpuKind::Discrete);

        // 4. NVIDIA proprietary & nouveau dGPUs
        let nv_dgpu = GpuDeviceInfo {
            card_name: "card1".into(),
            sysfs_card_path: tmp.join("missing1"),
            sysfs_device_path: tmp.join("missing1/device"),
            render_node: None,
            pci_bdf: "0000:01:00.0".into(),
            vendor_id: "10de".into(),
            device_id: "2786".into(),
            driver: "nvidia".into(),
            model_name: "NVIDIA GPU (2786)".into(),
            has_connected_display: false,
        };
        assert_eq!(classify_gpu_kind(&nv_dgpu), GpuKind::Discrete);

        assert_eq!(
            format_dri_prime_pci_tag("0000:c4:00.0").as_deref(),
            Some("pci-0000_c4_00_0")
        );
        assert_eq!(format_dri_prime_pci_tag("card0"), None);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sanitizers_temp_bounds_and_non_finite_guards_hold() {
        let all_bidi = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
        let dirty = format!("  NVMe\t\tModel{all_bidi}\x07\x1b[X]  ");
        assert_eq!(sanitize_display_name(&dirty), "NVMe Model[X]");
        assert_eq!(
            identify_gpu_model("1234\u{202E}", "abcd\x07", "drm"),
            "DRM GPU (1234:abcd)"
        );

        assert_eq!(millidegrees_to_celsius(45_500), Some(45.5));
        assert_eq!(millidegrees_to_celsius(-50_000), Some(-50.0));
        assert_eq!(millidegrees_to_celsius(250_000), Some(250.0));
        assert_eq!(millidegrees_to_celsius(250_001), None);
        assert_eq!(millidegrees_to_celsius(-50_001), None);
        assert_eq!(millidegrees_to_celsius(i64::MAX), None);
        assert_eq!(millidegrees_to_celsius(i64::MIN), None);

        let eng = GpuEngineUtilization {
            render_3d_percent: f32::NAN,
            video_decode_percent: f32::INFINITY,
            video_enhance_percent: f32::NEG_INFINITY,
            copy_percent: 12.5,
            compute_percent: -5.0,
        };
        assert_eq!(eng.max_busy_percent(), 12.5);

        let snap = SystemTelemetrySnapshot {
            cpu: CpuTelemetry {
                usage_percent: 0.0,
                per_core_percent: Vec::new(),
                cur_freq_mhz: 0,
                min_freq_mhz: 0,
                max_freq_mhz: 0,
                scaling_driver: String::new(),
                scaling_governor: String::new(),
                epp: None,
                available_epp: Vec::new(),
                package_temp_c: None,
            },
            memory: MemoryTelemetry {
                total_bytes: 0,
                available_bytes: 0,
                used_bytes: 0,
                usage_percent: 0.0,
                swap_total_bytes: 0,
                swap_free_bytes: 0,
                swap_used_bytes: 0,
                swap_usage_percent: 0.0,
            },
            disks: Vec::new(),
            nvme_temps: vec![
                ThermalSensor {
                    subsystem: "spd5118".into(),
                    label: "DIMM0".into(),
                    temp_c: f32::NAN,
                },
                ThermalSensor {
                    subsystem: "jc42".into(),
                    label: "DIMM1".into(),
                    temp_c: 41.0,
                },
            ],
            gpus: Vec::new(),
            network: NetworkTelemetry::default(),
        };
        assert_eq!(snap.memory_temp_c(), Some(41.0));
    }

    #[test]
    fn gpu_text_parsers_handle_malformed_empty_and_boundary_inputs() {
        // `pp_dpm_sclk` edge cases: empty, whitespace, missing active marker, malformed lines.
        assert_eq!(parse_amdgpu_pp_dpm_sclk(""), (0, 0));
        assert_eq!(parse_amdgpu_pp_dpm_sclk("   \n\t\n"), (0, 0));
        assert_eq!(parse_amdgpu_pp_dpm_sclk("0: 500Mhz\n1: 2400Mhz\n"), (0, 2400));
        assert_eq!(parse_amdgpu_pp_dpm_sclk("bad line\n0: notamhz\n1: 1200MHz *\n"), (1200, 1200));

        // `nvidia-smi` CSV edge cases: empty, truncated, garbage fields.
        assert!(parse_nvidia_smi_csv_line("").is_none());
        assert!(parse_nvidia_smi_csv_line("10, 2048, 512").is_none());
        // NOTE: `parse_nvidia_smi_csv_line` accepts 8 non-numeric fields and defaults them to 0/None
        // rather than returning `None`.
        let garbage = parse_nvidia_smi_csv_line("not,a,valid,csv,line,at,all,here")
            .expect("8-field CSV currently parses with zeroed defaults");
        assert_eq!(garbage.busy_percent, 0.0);
        assert_eq!(garbage.vram_total_bytes, 0);
        assert_eq!(garbage.vram_used_bytes, 0);
        assert_eq!(garbage.power_watts, None);
        assert_eq!(garbage.power_cap_watts, None);
        assert_eq!(garbage.temp_c, None);

        // `format_dri_prime_pci_tag` edge cases.
        assert_eq!(format_dri_prime_pci_tag(""), None);
        assert_eq!(format_dri_prime_pci_tag("0000:0a:00.0").as_deref(), Some("pci-0000_0a_00_0"));
        assert_eq!(format_dri_prime_pci_tag("0000:0A:00.0").as_deref(), Some("pci-0000_0a_00_0"));
        assert_eq!(format_dri_prime_pci_tag("invalid/path"), None);
    }

    #[test]
    fn meminfo_and_display_name_sanitizer_handle_controls_and_unicode() {
        // `/proc/meminfo` with missing MemAvailable, zero MemTotal, and non-numeric values.
        let zero_total = parse_meminfo_str("MemTotal: 0 kB\nMemAvailable: 0 kB\n");
        assert_eq!(zero_total.total_bytes, 0);
        assert_eq!(zero_total.usage_percent, 0.0);

        let noisy_mem = parse_meminfo_str(
            "MemTotal:\t4096 kB\nMemAvailable:   1024 kB\nSwapTotal: bogus kB\nSwapFree: 50 kB\n",
        );
        assert_eq!(noisy_mem.total_bytes, 4096 * 1024);
        assert_eq!(noisy_mem.available_bytes, 1024 * 1024);
        assert_eq!(noisy_mem.used_bytes, 3072 * 1024);
        assert_eq!(noisy_mem.swap_total_bytes, 0);

        // `sanitize_display_name` strips C0/DEL/C1 controls while preserving CJK/emoji and collapsing spaces.
        assert_eq!(sanitize_display_name("   \t\r\n  "), "");
        let mut raw = String::from("GPU ");
        for b in (0x00u8..=0x1F).chain(std::iter::once(0x7F)).chain(0x80u8..=0x9F) {
            raw.push(char::from(b));
        }
        raw.push_str("  显卡🚀");
        let cleaned = sanitize_display_name(&raw);
        assert!(!cleaned.chars().any(|c| c.is_control()));
        assert!(cleaned.starts_with("GPU "));
        assert!(cleaned.ends_with("显卡🚀"));
    }
