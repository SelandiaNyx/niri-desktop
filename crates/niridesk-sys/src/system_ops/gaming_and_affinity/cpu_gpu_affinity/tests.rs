//! Unit tests for `cpu_gpu_affinity` symlink rejection, app ID sanitization, cpulist bounds,
//! Rule-1 hybrid/homogeneous CPU topology classification, `cpu_set_t` guards, and bounded
//! virtual-file reading.

use crate::apps_and_store::GpuLaunchMode;
use crate::system_ops::SystemOpsError;
use crate::system_ops::create_unique_stage_dir;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

type CpuSamples = Vec<RawCpuTopologySample>;
type CpuSetResult = Result<libc::cpu_set_t, SystemOpsError>;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn detect_sparse_sysfs_and_unavailable_devices_without_host_state() {
    let tmp = create_unique_stage_dir("cpu-probe").unwrap();
    let devices = tmp.0.join("devices");
    let cpuinfo = tmp.0.join("cpuinfo");
    let detect = || super::topology::detect_in(&devices, &cpuinfo);
    let missing = detect();
    assert!(missing.all_online_ids.is_empty());
    assert!(missing.physical_core_ids().is_empty());

    fs::write(&cpuinfo, "model name : Fixture chip\n").unwrap();
    for (id, siblings) in [(2, "2,8"), (8, "2,8"), (13, "13"), (16, "16"), (21, "21")] {
        let dir = devices.join(format!("system/cpu/cpu{id}/topology"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("thread_siblings_list"), siblings).unwrap();
    }
    fs::write(devices.join("system/cpu/cpu16/online"), "0\n").unwrap();
    for (pmu, ids) in [
        ("cpu_core", "2,8"),
        ("cpu_atom", "13,16"),
        ("cpu_lowpower", "21"),
    ] {
        fs::create_dir(devices.join(pmu)).unwrap();
        fs::write(devices.join(pmu).join("cpus"), ids).unwrap();
    }
    let found = detect();
    assert_eq!(found.model_name, "Fixture chip");
    assert_eq!(found.all_online_ids, [2, 8, 13, 21]);
    assert_eq!(found.p_core_ids, [2]);
    assert_eq!(found.e_core_ids, [13, 21]);
    assert_eq!(found.ht_thread_ids, [8]);
    assert!(found.is_hybrid && found.has_smt);
}

fn sample(
    cpu_id: u32,
    physical_core_id: u32,
    sibs: &[u32],
    max_freq_khz: Option<u32>,
    online: bool,
) -> RawCpuTopologySample {
    RawCpuTopologySample {
        cpu_id,
        physical_core_id,
        thread_siblings: sibs.to_vec(),
        max_freq_khz,
        online,
    }
}

fn cpu_set_contains(mask: &libc::cpu_set_t, cpu: usize) -> bool {
    assert!(cpu < libc::CPU_SETSIZE as usize);
    // SAFETY: `mask` is an initialized `libc::cpu_set_t` and `cpu` is bounds-checked above.
    unsafe { libc::CPU_ISSET(cpu, mask) }
}

#[test]
fn const_cpuset_and_topology_type_invariants() {
    const { assert!(libc::CPU_SETSIZE > 0) };
    const { assert!(libc::CPU_SETSIZE >= 64) };
    const { assert!(std::mem::size_of::<libc::cpu_set_t>() * 8 >= libc::CPU_SETSIZE as usize) };
    const { assert!(std::mem::align_of::<libc::cpu_set_t>() >= 1) };
    const { assert!(std::mem::size_of::<CpuCoreClass>() == 1) };
    const { assert!(u32::MAX > libc::CPU_SETSIZE as u32) };
}

#[test]
fn gpu_and_cpu_affinity_loaders_reject_symlinks() {
    let stage = create_unique_stage_dir("affinity-symlink").unwrap();
    let tmp = stage.0.as_path();

    let real_gpu = tmp.join("real_gpu.json");
    fs::write(
        &real_gpu,
        r#"{"steam.desktop":{"mode":"dgpu","updated_at_ms":1}}"#,
    )
    .expect("write real gpu prefs");
    symlink(&real_gpu, tmp.join("gpu_app_prefs.json")).expect("symlink gpu prefs");
    assert!(load_gpu_app_routing_prefs(tmp).is_empty());

    let real_cpu = tmp.join("real_cpu.json");
    fs::write(
        &real_cpu,
        r#"{"steam.desktop":{"cpus":[0,1],"updated_at_ms":1}}"#,
    )
    .expect("write real cpu prefs");
    symlink(&real_cpu, tmp.join("cpu_affinity_prefs.json")).expect("symlink cpu prefs");
    assert!(load_cpu_affinity_prefs(tmp).is_empty());
}

#[test]
fn cpulist_bounds_prevent_overflow_and_unbounded_expansion() {
    assert!(parse_linux_cpulist("0-999999999").is_empty());
    assert!(parse_linux_cpulist("0-4097").is_empty());
    assert!(parse_linux_cpulist("10-2").is_empty());
    assert_eq!(
        parse_linux_cpulist(&format!("{}-{}", u32::MAX, u32::MAX)),
        vec![u32::MAX]
    );
    assert_eq!(
        format_linux_cpulist(&[u32::MAX, u32::MAX, 2, 0, 1]),
        format!("0-2,{}", u32::MAX)
    );

    let repeated = "0-4096,0-4096,0-4096,0-4096";
    let parsed = parse_linux_cpulist(repeated);
    assert_eq!(parsed.len(), 4097);
    assert_eq!(parsed.first(), Some(&0));
    assert_eq!(parsed.last(), Some(&4096));

    let wide = "0-4095,4096-8191,8192-12287";
    let capped = parse_linux_cpulist(wide);
    assert_eq!(capped.len(), 8192);
    assert_eq!(capped.last(), Some(&8191));
}

#[test]
fn cpulist_format_parse_roundtrip_and_malformed_tokens() {
    for empty in [
        "", "   ", ", , ,", "-", "1-", "-3", "abc", "1-x", "x-2", "1-2-3",
    ] {
        assert!(
            parse_linux_cpulist(empty).is_empty(),
            "expected empty for {empty:?}"
        );
    }
    assert_eq!(
        parse_linux_cpulist(" 6 , 0-2, 4, 2, 5-6 , bad "),
        vec![0, 1, 2, 4, 5, 6]
    );
    assert_eq!(format_linux_cpulist(&[]), "");
    assert_eq!(format_linux_cpulist(&[7]), "7");
    assert_eq!(
        format_linux_cpulist(&[u32::MAX - 1, u32::MAX, u32::MAX]),
        format!("{}-{}", u32::MAX - 1, u32::MAX)
    );

    let raw = [15, 0, 3, 2, 1, 8, 9, 12, 12, 14, 15];
    let formatted = format_linux_cpulist(&raw);
    assert_eq!(formatted, "0-3,8-9,12,14-15");
    assert_eq!(
        parse_linux_cpulist(&formatted),
        vec![0, 1, 2, 3, 8, 9, 12, 14, 15]
    );
}

#[test]
fn prefs_sanitize_app_ids_reject_symlink_writes_and_virtual_reader_follows_symlinks() {
    let stage = create_unique_stage_dir("affinity-hardening").unwrap();
    let tmp = stage.0.as_path();

    let long_id = format!("{}.desktop", "a".repeat(260));
    for bad_id in [
        "",
        "   ",
        "../evil.desktop",
        "a/b.desktop",
        "a\\b.desktop",
        "bad\0id.desktop",
        "bad\nid.desktop",
        "bad\u{202E}id.desktop",
        "bad\u{061C}id.desktop",
        long_id.as_str(),
    ] {
        assert!(set_gpu_app_routing_pref(tmp, bad_id, GpuLaunchMode::Dgpu).is_err());
        assert!(set_cpu_affinity_pref(tmp, bad_id, Some(&[0])).is_err());
    }

    let real_gpu = tmp.join("real_gpu.json");
    let orig_gpu = r#"{"steam.desktop":{"mode":"igpu","updated_at_ms":1}}"#;
    fs::write(&real_gpu, orig_gpu).expect("write real gpu");
    symlink(&real_gpu, tmp.join("gpu_app_prefs.json")).expect("link gpu");
    assert!(set_gpu_app_routing_pref(tmp, "steam.desktop", GpuLaunchMode::Dgpu).is_err());
    assert_eq!(
        fs::read_to_string(&real_gpu).expect("read real gpu"),
        orig_gpu
    );

    let real_cpu = tmp.join("real_cpu.json");
    let orig_cpu = r#"{"steam.desktop":{"cpus":[0],"updated_at_ms":1}}"#;
    fs::write(&real_cpu, orig_cpu).expect("write real cpu");
    symlink(&real_cpu, tmp.join("cpu_affinity_prefs.json")).expect("link cpu");
    assert!(set_cpu_affinity_pref(tmp, "steam.desktop", Some(&[1, 2])).is_err());
    assert_eq!(
        fs::read_to_string(&real_cpu).expect("read real cpu"),
        orig_cpu
    );

    // Replace symlinks with tampered regular JSON files: loaders filter bad keys & oversize CPUs.
    let _ = fs::remove_file(tmp.join("gpu_app_prefs.json"));
    let _ = fs::remove_file(tmp.join("cpu_affinity_prefs.json"));
    fs::write(
        tmp.join("gpu_app_prefs.json"),
        r#"{"../bad":{"mode":"dgpu"},"ok.desktop":{"mode":"dgpu"}}"#,
    )
    .expect("write tampered gpu");
    let gpu_loaded = load_gpu_app_routing_prefs(tmp);
    assert_eq!(gpu_loaded.len(), 1);
    assert_eq!(gpu_loaded.get("ok.desktop"), Some(&GpuLaunchMode::Dgpu));

    let too_big = libc::CPU_SETSIZE as u32;
    fs::write(
        tmp.join("cpu_affinity_prefs.json"),
        format!(
            r#"{{"bad/id":{{"cpus":[0],"updated_at_ms":1}},"mixed.desktop":{{"cpus":[2,{too_big}],"updated_at_ms":1}},"only_bad.desktop":{{"cpus":[{too_big}],"updated_at_ms":1}}}}"#
        ),
    )
    .expect("write tampered cpu");
    let cpu_loaded = load_cpu_affinity_prefs(tmp);
    assert_eq!(cpu_loaded.len(), 1);
    assert_eq!(cpu_loaded.get("mixed.desktop"), Some(&vec![2]));

    // Virtual reader must follow sysfs-style symlinks and still enforce byte ceiling.
    let attr_target = tmp.join("attr_real");
    let attr_link = tmp.join("attr_link");
    fs::write(&attr_target, "0-7\n").expect("write attr target");
    symlink(&attr_target, &attr_link).expect("link attr");
    assert_eq!(
        read_virtual_file_bounded(&attr_link, 16).expect("read link"),
        "0-7\n"
    );
    assert!(read_virtual_file_bounded(&attr_link, 2).is_err());
}

#[test]
fn prefs_reject_all_17_bidi_c0_c1_unicode_ws_and_roundtrip_0600() {
    let stage = create_unique_stage_dir("affinity-bidi").unwrap();
    let tmp = stage.0.as_path();

    for ch in ALL_17_BIDI_CHARS {
        let id = format!("app{ch}name.desktop");
        assert!(set_gpu_app_routing_pref(tmp, &id, GpuLaunchMode::Dgpu).is_err());
        assert!(set_cpu_affinity_pref(tmp, &id, Some(&[0])).is_err());
    }
    for code in (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80..=0x9F)
    {
        let ch = char::from_u32(code).expect("valid scalar");
        let id = format!("app{ch}.desktop");
        assert!(set_gpu_app_routing_pref(tmp, &id, GpuLaunchMode::Igpu).is_err());
        assert!(set_cpu_affinity_pref(tmp, &id, Some(&[0])).is_err());
    }
    for bad in ["\u{00A0}\u{2003}\u{3000}", "..", "a..b.desktop"] {
        assert!(set_gpu_app_routing_pref(tmp, bad, GpuLaunchMode::Dgpu).is_err());
        assert!(set_cpu_affinity_pref(tmp, bad, Some(&[0])).is_err());
    }

    // Exact 256-byte UTF-8 boundary succeeds; 257 bytes fails.
    let ok_256 = "a".repeat(256);
    let bad_257 = "a".repeat(257);
    assert!(set_gpu_app_routing_pref(tmp, &ok_256, GpuLaunchMode::Dgpu).is_ok());
    assert!(set_gpu_app_routing_pref(tmp, &bad_257, GpuLaunchMode::Dgpu).is_err());
    assert!(set_gpu_app_routing_pref(tmp, &ok_256, GpuLaunchMode::Auto).is_ok());
    assert!(load_gpu_app_routing_prefs(tmp).is_empty());

    // CPU affinity write normalizes order/dups, rejects mixed out-of-range, persists 0o600.
    let too_big = libc::CPU_SETSIZE as u32;
    assert!(set_cpu_affinity_pref(tmp, "bad.desktop", Some(&[0, too_big])).is_err());
    set_cpu_affinity_pref(tmp, "game.desktop", Some(&[3, 1, 3, 0])).expect("save cpu pref");
    let cpu_mode = fs::metadata(tmp.join("cpu_affinity_prefs.json"))
        .expect("stat cpu prefs")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(cpu_mode, 0o600);
    assert_eq!(
        load_cpu_affinity_prefs(tmp).get("game.desktop"),
        Some(&vec![0, 1, 3])
    );
    set_cpu_affinity_pref(tmp, "game.desktop", Some(&[])).expect("empty clears pref");
    assert!(load_cpu_affinity_prefs(tmp).is_empty());
    set_cpu_affinity_pref(tmp, "game.desktop", Some(&[2])).expect("re-insert");
    set_cpu_affinity_pref(tmp, "game.desktop", None).expect("none clears pref");
    assert!(load_cpu_affinity_prefs(tmp).is_empty());

    // Legacy bare-string GPU mode formats and malformed JSON fallback.
    fs::write(
        tmp.join("gpu_app_prefs.json"),
        r#"{"a":"igpu","b":"integrated","c":"discrete","d":"arc","e":"xe","f":"unknown"}"#,
    )
    .expect("write legacy gpu");
    let legacy = load_gpu_app_routing_prefs(tmp);
    assert_eq!(legacy.get("a"), Some(&GpuLaunchMode::Igpu));
    assert_eq!(legacy.get("b"), Some(&GpuLaunchMode::Igpu));
    assert_eq!(legacy.get("c"), Some(&GpuLaunchMode::Dgpu));
    assert_eq!(legacy.get("d"), Some(&GpuLaunchMode::Dgpu));
    assert_eq!(legacy.get("e"), Some(&GpuLaunchMode::Dgpu));
    assert_eq!(legacy.get("f"), Some(&GpuLaunchMode::Auto));

    fs::write(tmp.join("gpu_app_prefs.json"), "{not-json").expect("write broken json");
    assert!(load_gpu_app_routing_prefs(tmp).is_empty());
}

#[test]
fn topology_classifies_intel_hybrid_p_e_lpe_with_and_without_ht() {
    // Unsorted hybrid samples: P0(0,1), P1(2,3 offline HT), E2(4), E3(5 offline), LP-E4(6).
    let samples: CpuSamples = vec![
        sample(6, 4, &[6], Some(2_500_000), true),
        sample(4, 2, &[4], Some(3_800_000), true),
        sample(1, 0, &[1, 0], Some(5_200_000), true),
        sample(5, 3, &[5], Some(3_800_000), false),
        sample(3, 1, &[2, 3], Some(5_200_000), false),
        sample(2, 1, &[2, 3], Some(5_200_000), true),
        sample(0, 0, &[0, 1], Some(5_200_000), true),
    ];
    let topo =
        classify_cpu_topology_entries("Hybrid Test".into(), samples, &[0, 1, 2, 3], &[4, 5, 6]);
    assert!(topo.is_hybrid);
    assert!(topo.has_smt);
    assert_eq!(topo.p_core_ids, vec![0, 2]);
    assert_eq!(topo.e_core_ids, vec![4, 6]);
    assert_eq!(topo.ht_thread_ids, vec![1]);
    assert_eq!(topo.all_online_ids, vec![0, 1, 2, 4, 6]);
    assert_eq!(topo.physical_core_ids(), vec![0, 2, 4, 6]);
    assert_eq!(topo.p_cores_with_ht_ids(), vec![0, 1, 2]);

    // Hybrid without Hyper-Threading (e.g., modern P/E/LP-E mobile layout).
    let no_ht = vec![
        sample(0, 0, &[0], Some(5_000_000), true),
        sample(1, 1, &[1], Some(3_700_000), true),
        sample(2, 2, &[2], Some(2_400_000), true),
    ];
    let topo_no_ht = classify_cpu_topology_entries("Hybrid No-HT".into(), no_ht, &[0], &[1, 2]);
    assert!(topo_no_ht.is_hybrid);
    assert!(!topo_no_ht.has_smt);
    assert_eq!(topo_no_ht.p_core_ids, vec![0]);
    assert_eq!(topo_no_ht.e_core_ids, vec![1, 2]);
    assert!(topo_no_ht.ht_thread_ids.is_empty());
    assert_eq!(topo_no_ht.p_cores_with_ht_ids(), vec![0]);
}

#[test]
fn topology_classifies_homogeneous_smt_non_smt_and_empty_cpus() {
    // AMD/Intel homogeneous 4C/8T with no PMU masks.
    let smt_samples = vec![
        sample(0, 0, &[0, 4], Some(4_900_000), true),
        sample(1, 1, &[1, 5], Some(4_900_000), true),
        sample(2, 2, &[2, 6], Some(4_900_000), true),
        sample(3, 3, &[3, 7], Some(4_900_000), true),
        sample(4, 0, &[4, 0], Some(4_900_000), true),
        sample(5, 1, &[5, 1], Some(4_900_000), true),
        sample(6, 2, &[6, 2], Some(4_900_000), true),
        sample(7, 3, &[7, 3], Some(4_900_000), true),
    ];
    let smt = classify_cpu_topology_entries("Homogeneous SMT".into(), smt_samples, &[], &[]);
    assert!(!smt.is_hybrid);
    assert!(smt.has_smt);
    assert_eq!(smt.p_core_ids, vec![0, 1, 2, 3]);
    assert!(smt.e_core_ids.is_empty());
    assert_eq!(smt.ht_thread_ids, vec![4, 5, 6, 7]);
    assert_eq!(smt.physical_core_ids(), vec![0, 1, 2, 3]);
    assert_eq!(smt.p_cores_with_ht_ids(), vec![0, 1, 2, 3, 4, 5, 6, 7]);

    // Homogeneous non-SMT with missing thread_siblings and missing cpufreq (VM / generic kernel).
    let flat_samples = vec![
        sample(0, 0, &[], None, true),
        sample(1, 1, &[], None, true),
        sample(2, 2, &[], None, true),
    ];
    let flat = classify_cpu_topology_entries("VM Generic".into(), flat_samples, &[], &[]);
    assert!(!flat.is_hybrid);
    assert!(!flat.has_smt);
    assert_eq!(flat.p_core_ids, vec![0, 1, 2]);
    assert!(flat.e_core_ids.is_empty());
    assert!(flat.ht_thread_ids.is_empty());
    assert_eq!(flat.physical_core_ids(), vec![0, 1, 2]);

    let empty = classify_cpu_topology_entries("Empty".into(), Vec::new(), &[], &[]);
    assert!(!empty.is_hybrid);
    assert!(!empty.has_smt);
    assert!(empty.all_online_ids.is_empty());
}

#[test]
fn topology_frequency_fallback_thresholds_and_pmu_e_only_behavior() {
    // 199_999 kHz spread stays homogeneous; exact 200_000 kHz spread triggers cutoff = hi - 150_000.
    let below = vec![
        sample(0, 0, &[0], Some(4_000_000), true),
        sample(1, 1, &[1], Some(3_800_001), true),
    ];
    let below_topo = classify_cpu_topology_entries("Below".into(), below, &[], &[]);
    assert!(!below_topo.is_hybrid);

    let exact = vec![
        sample(0, 0, &[0], Some(4_000_000), true),
        sample(1, 1, &[1], Some(3_850_000), true), // == cutoff -> Performance
        sample(2, 2, &[2], Some(3_849_999), true), // < cutoff -> Efficiency
        sample(3, 3, &[3], Some(3_800_000), true), // min == hi - 200_000 -> Efficiency
    ];
    let exact_topo = classify_cpu_topology_entries("Exact".into(), exact, &[], &[]);
    assert!(exact_topo.is_hybrid);
    assert_eq!(exact_topo.p_core_ids, vec![0, 1]);
    assert_eq!(exact_topo.e_core_ids, vec![2, 3]);

    // An offline slow core must not falsely mark homogeneous online cores as hybrid.
    let offline_slow = vec![
        sample(0, 0, &[0], Some(4_500_000), true),
        sample(1, 1, &[1], Some(4_500_000), true),
        sample(2, 2, &[2], Some(2_000_000), false),
    ];
    assert!(!classify_cpu_topology_entries("Offline".into(), offline_slow, &[], &[]).is_hybrid);

    // PMU E-only (no `pmu_p`) propagates `primary_sib` efficiency to SMT siblings consistently.
    let e_only = vec![
        sample(0, 0, &[0], Some(4_500_000), true),
        sample(1, 1, &[1, 2], Some(3_200_000), true),
        sample(2, 1, &[1, 2], Some(3_200_000), true),
    ];
    let e_only_topo = classify_cpu_topology_entries("E-Only".into(), e_only, &[], &[1]);
    assert!(e_only_topo.is_hybrid);
    assert_eq!(e_only_topo.p_core_ids, vec![0]);
    assert_eq!(e_only_topo.e_core_ids, vec![1]);
    assert_eq!(e_only_topo.ht_thread_ids, vec![2]);
    assert_eq!(e_only_topo.cpus[2].class, CpuCoreClass::HyperThread);
    assert!(e_only_topo.cpus[2].parent_is_efficiency);
}

#[test]
fn build_libc_cpu_set_and_pid_guards() {
    let empty_res: CpuSetResult = build_libc_cpu_set(&[]);
    assert!(matches!(empty_res, Err(SystemOpsError::Validation(_))));

    let max_valid = (libc::CPU_SETSIZE - 1) as u32;
    let oob = libc::CPU_SETSIZE as u32;
    assert!(matches!(
        build_libc_cpu_set(&[oob, u32::MAX]),
        Err(SystemOpsError::Validation(_))
    ));

    let mask = build_libc_cpu_set(&[0, 3, 3, max_valid, oob, u32::MAX]).expect("valid mask");
    assert!(cpu_set_contains(&mask, 0));
    assert!(cpu_set_contains(&mask, 3));
    assert!(cpu_set_contains(&mask, max_valid as usize));
    assert!(!cpu_set_contains(&mask, 1));
    assert!(!cpu_set_contains(&mask, 2));

    for sys_pid in [-1, 0, 1] {
        assert!(matches!(
            apply_cpu_affinity_to_pid(sys_pid, &[0]),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }
    assert!(matches!(
        apply_cpu_affinity_to_pid(i32::MAX, &[0]),
        Err(SystemOpsError::Validation(_))
    ));
    assert_eq!(
        apply_cpu_affinity_to_pids(&[-1, 0, 1, i32::MAX], &[0]),
        (0, 0)
    );
}

#[test]
fn virtual_reader_enforces_regular_file_utf8_and_exact_byte_ceiling() {
    let stage = create_unique_stage_dir("virtual-reader").unwrap();
    let tmp = stage.0.as_path();

    let empty = tmp.join("empty");
    fs::write(&empty, "").expect("write empty");
    assert_eq!(read_virtual_file_bounded(&empty, 0).expect("empty ok"), "");

    let one = tmp.join("one");
    fs::write(&one, "x").expect("write one");
    assert!(read_virtual_file_bounded(&one, 0).is_err());
    assert_eq!(read_virtual_file_bounded(&one, 1).expect("exact ok"), "x");

    let exact = tmp.join("exact");
    fs::write(&exact, "0-3\n").expect("write exact");
    assert_eq!(
        read_virtual_file_bounded(&exact, 4).expect("exact len"),
        "0-3\n"
    );
    assert!(read_virtual_file_bounded(&exact, 3).is_err());

    let bad_utf8 = tmp.join("bad_utf8");
    fs::write(&bad_utf8, [0xFF, 0xFE, 0xFD]).expect("write invalid utf8");
    assert!(read_virtual_file_bounded(&bad_utf8, 16).is_err());

    let sub = tmp.join("subdir");
    fs::create_dir(&sub).expect("create subdir");
    assert_eq!(
        read_virtual_file_bounded(&sub, 16)
            .expect_err("dir rejected")
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );

    let l1 = tmp.join("link1");
    let l2 = tmp.join("link2");
    symlink(&exact, &l1).expect("link1");
    symlink(&l1, &l2).expect("link2");
    assert_eq!(
        read_virtual_file_bounded(&l2, 4).expect("chained link"),
        "0-3\n"
    );
    assert!(read_virtual_file_bounded(&l2, 2).is_err());
}
