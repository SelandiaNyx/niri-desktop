//! Round-trip private gaming presets and affinity preferences. All PCI IDs,
//! processor samples and app names are synthetic. No host settings are read.
use super::super::*;
use crate::system_ops::create_unique_stage_dir;
use std::fs;

#[test]
fn mangohud_four_presets_roundtrip_and_preserve_custom_overrides() {
    let tmp = create_unique_stage_dir("mangohud-test").unwrap();
    let conf_path = tmp.0.join("MangoHud/MangoHud.conf");
    fs::create_dir_all(conf_path.parent().unwrap()).unwrap();

    // Seed a legacy unmanaged Horizontal config with custom fps_limit & hotkey overrides
    let legacy = "\
# Managed by NiriDesk Control Center (Display Style Only)
horizontal
horizontal_stretch=0
fps
frametime=1
gpu_stats
pci_dev=0000:0a:00.0
position=top-right
fps_limit=158
toggle_hud=Shift_R+F12
";
    fs::write(&conf_path, legacy).unwrap();

    let probed = probe_mangohud_status_at(&conf_path);
    assert!(probed.config_exists);
    assert_eq!(probed.active_preset, MangoHudPreset::Horizontal);
    assert_eq!(probed.position, MangoHudPosition::TopRight);
    assert_eq!(probed.pci_dev.as_deref(), Some("0000:0a:00.0"));

    // Switch through all 4 presets and verify roundtrip detection + preserved overrides
    for (preset, pos, expected_tokens) in [
        (
            MangoHudPreset::Minimal,
            MangoHudPosition::TopLeft,
            &["preset=minimal", "fps_only", "cpu_stats=0", "gpu_stats=0"][..],
        ),
        (
            MangoHudPreset::Horizontal,
            MangoHudPosition::TopRight,
            &["preset=horizontal", "horizontal", "gpu_core_clock", "vram"][..],
        ),
        (
            MangoHudPreset::Detailed,
            MangoHudPosition::BottomLeft,
            &[
                "preset=detailed",
                "frame_timing",
                "fps_metrics=avg,0.01",
                "vulkan_driver",
            ][..],
        ),
        (
            MangoHudPreset::Full,
            MangoHudPosition::BottomRight,
            &[
                "preset=full",
                "full",
                "core_load",
                "histogram",
                "procmem",
                "io_read",
            ][..],
        ),
    ] {
        let applied = apply_mangohud_preset_at(&conf_path, preset, pos, None).unwrap();
        assert_eq!(applied.active_preset, preset);
        assert_eq!(applied.position, pos);
        assert_eq!(applied.pci_dev.as_deref(), Some("0000:0a:00.0"));

        let raw = fs::read_to_string(&conf_path).unwrap();
        for tok in expected_tokens {
            assert!(raw.contains(tok), "missing '{tok}' in {preset:?}:\n{raw}");
        }
        assert!(raw.contains("pci_dev=0000:0a:00.0"));
        assert!(raw.contains("fps_limit=158"));
        assert!(raw.contains("toggle_hud=Shift_R+F12"));

        let re_probed = probe_mangohud_status_at(&conf_path);
        assert_eq!(re_probed.active_preset, preset);
        assert_eq!(re_probed.position, pos);
        assert_eq!(re_probed.pci_dev.as_deref(), Some("0000:0a:00.0"));
    }
}

#[test]
fn cpu_topology_classifies_p_e_and_hyperthreads_across_architectures() {
    assert_eq!(
        parse_linux_cpulist("0-3,8,10-12"),
        vec![0, 1, 2, 3, 8, 10, 11, 12]
    );
    assert_eq!(
        format_linux_cpulist(&[0, 1, 2, 3, 8, 10, 11, 12]),
        "0-3,8,10-12"
    );

    // 1. Arrow Lake (8 P-Cores + 16 E-Cores, no HT)
    let mut arrow_samples = Vec::new();
    for id in 0..8 {
        arrow_samples.push(RawCpuTopologySample {
            cpu_id: id,
            physical_core_id: id * 4,
            thread_siblings: vec![id],
            max_freq_khz: Some(5_600_000),
            online: true,
        });
    }
    for id in 8..24 {
        arrow_samples.push(RawCpuTopologySample {
            cpu_id: id,
            physical_core_id: id,
            thread_siblings: vec![id],
            max_freq_khz: Some(5_000_000),
            online: true,
        });
    }
    let arrow = classify_cpu_topology_entries(
        "Intel Core Ultra 7 270K Plus".into(),
        arrow_samples,
        &(0..8).collect::<Vec<_>>(),
        &(8..24).collect::<Vec<_>>(),
    );
    assert!(arrow.is_hybrid);
    assert!(!arrow.has_smt);
    assert_eq!(arrow.p_core_ids, (0..8).collect::<Vec<_>>());
    assert_eq!(arrow.e_core_ids, (8..24).collect::<Vec<_>>());
    assert!(arrow.ht_thread_ids.is_empty());

    // 2. Raptor Lake (4P/8T with P-core Hyper-Threading + 4E)
    let mut raptor_samples = Vec::new();
    for p in 0..4_u32 {
        let primary = p * 2;
        let ht = primary + 1;
        raptor_samples.push(RawCpuTopologySample {
            cpu_id: primary,
            physical_core_id: p,
            thread_siblings: vec![primary, ht],
            max_freq_khz: Some(5_800_000),
            online: true,
        });
        raptor_samples.push(RawCpuTopologySample {
            cpu_id: ht,
            physical_core_id: p,
            thread_siblings: vec![primary, ht],
            max_freq_khz: Some(5_800_000),
            online: true,
        });
    }
    for e in 8..12_u32 {
        raptor_samples.push(RawCpuTopologySample {
            cpu_id: e,
            physical_core_id: e,
            thread_siblings: vec![e],
            max_freq_khz: Some(4_300_000),
            online: true,
        });
    }
    let raptor = classify_cpu_topology_entries(
        "Intel Core i7-14700K".into(),
        raptor_samples,
        &(0..8).collect::<Vec<_>>(),
        &(8..12).collect::<Vec<_>>(),
    );
    assert!(raptor.is_hybrid);
    assert!(raptor.has_smt);
    assert_eq!(raptor.p_core_ids, vec![0, 2, 4, 6]);
    assert_eq!(raptor.ht_thread_ids, vec![1, 3, 5, 7]);
    assert_eq!(raptor.e_core_ids, vec![8, 9, 10, 11]);
    assert_eq!(raptor.physical_core_ids(), vec![0, 2, 4, 6, 8, 9, 10, 11]);
    assert_eq!(raptor.p_cores_with_ht_ids(), vec![0, 1, 2, 3, 4, 5, 6, 7]);

    // 3. Homogeneous SMT CPU (e.g. Ryzen 4C/8T)
    let mut ryzen_samples = Vec::new();
    for c in 0..4_u32 {
        ryzen_samples.push(RawCpuTopologySample {
            cpu_id: c,
            physical_core_id: c,
            thread_siblings: vec![c, c + 4],
            max_freq_khz: Some(5_050_000),
            online: true,
        });
        ryzen_samples.push(RawCpuTopologySample {
            cpu_id: c + 4,
            physical_core_id: c,
            thread_siblings: vec![c, c + 4],
            max_freq_khz: Some(5_050_000),
            online: true,
        });
    }
    let ryzen = classify_cpu_topology_entries("AMD Ryzen".into(), ryzen_samples, &[], &[]);
    assert!(!ryzen.is_hybrid);
    assert!(ryzen.has_smt);
    assert_eq!(ryzen.p_core_ids, vec![0, 1, 2, 3]);
    assert!(ryzen.e_core_ids.is_empty());
    assert_eq!(ryzen.ht_thread_ids, vec![4, 5, 6, 7]);

    // 4. Affinity preferences round trip independently of the current CPU layout.
    let tmp = create_unique_stage_dir("cpu-aff").unwrap();
    set_cpu_affinity_pref(&tmp.0, "steam.desktop", Some(&[0, 1, 2, 3])).unwrap();
    let loaded = load_cpu_affinity_prefs(&tmp.0);
    assert_eq!(loaded.get("steam.desktop"), Some(&vec![0, 1, 2, 3]));
    set_cpu_affinity_pref(&tmp.0, "steam.desktop", None).unwrap();
    assert!(!load_cpu_affinity_prefs(&tmp.0).contains_key("steam.desktop"));
}
