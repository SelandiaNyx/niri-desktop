//! Unit tests for `cpu_gpu_affinity` symlink rejection, app ID sanitization, cpulist bounds,
//! and bounded virtual-file reading.

use std::fs;

use super::*;

#[test]
fn gpu_and_cpu_affinity_loaders_reject_symlinks() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-affinity-symlink-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&tmp).expect("create temp dir");

    let real_gpu = tmp.join("real_gpu.json");
    fs::write(
        &real_gpu,
        r#"{"steam.desktop":{"mode":"dgpu","updated_at_ms":1}}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(&real_gpu, tmp.join("gpu_app_prefs.json")).unwrap();
    assert!(load_gpu_app_routing_prefs(&tmp).is_empty());

    let real_cpu = tmp.join("real_cpu.json");
    fs::write(
        &real_cpu,
        r#"{"steam.desktop":{"cpus":[0,1],"updated_at_ms":1}}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(&real_cpu, tmp.join("cpu_affinity_prefs.json")).unwrap();
    assert!(load_cpu_affinity_prefs(&tmp).is_empty());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cpulist_bounds_prevent_overflow_and_unbounded_expansion() {
    assert!(parse_linux_cpulist("0-999999999").is_empty());
    assert!(parse_linux_cpulist("10-2").is_empty());
    assert_eq!(
        parse_linux_cpulist(&format!("{}-{}", u32::MAX, u32::MAX)),
        vec![u32::MAX]
    );
    assert_eq!(format_linux_cpulist(&[u32::MAX, u32::MAX, 2, 0, 1]), format!("0-2,{}", u32::MAX));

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
fn prefs_sanitize_app_ids_reject_symlink_writes_and_virtual_reader_follows_symlinks() {
    use crate::apps_and_store::GpuLaunchMode;

    let tmp = crate::fs_safe::private_runtime_or_temp_dir("affinity-hardening-test").unwrap();
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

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
        assert!(set_gpu_app_routing_pref(&tmp, bad_id, GpuLaunchMode::Dgpu).is_err());
        assert!(set_cpu_affinity_pref(&tmp, bad_id, Some(&[0])).is_err());
    }

    let real_gpu = tmp.join("real_gpu.json");
    let orig_gpu = r#"{"steam.desktop":{"mode":"igpu","updated_at_ms":1}}"#;
    fs::write(&real_gpu, orig_gpu).unwrap();
    std::os::unix::fs::symlink(&real_gpu, tmp.join("gpu_app_prefs.json")).unwrap();
    assert!(set_gpu_app_routing_pref(&tmp, "steam.desktop", GpuLaunchMode::Dgpu).is_err());
    assert_eq!(fs::read_to_string(&real_gpu).unwrap(), orig_gpu);

    let real_cpu = tmp.join("real_cpu.json");
    let orig_cpu = r#"{"steam.desktop":{"cpus":[0],"updated_at_ms":1}}"#;
    fs::write(&real_cpu, orig_cpu).unwrap();
    std::os::unix::fs::symlink(&real_cpu, tmp.join("cpu_affinity_prefs.json")).unwrap();
    assert!(set_cpu_affinity_pref(&tmp, "steam.desktop", Some(&[1, 2])).is_err());
    assert_eq!(fs::read_to_string(&real_cpu).unwrap(), orig_cpu);

    // Replace symlinks with tampered regular JSON files: loaders filter bad keys & oversize CPUs.
    let _ = fs::remove_file(tmp.join("gpu_app_prefs.json"));
    let _ = fs::remove_file(tmp.join("cpu_affinity_prefs.json"));
    fs::write(
        tmp.join("gpu_app_prefs.json"),
        r#"{"../bad":{"mode":"dgpu"},"ok.desktop":{"mode":"dgpu"}}"#,
    )
    .unwrap();
    let gpu_loaded = load_gpu_app_routing_prefs(&tmp);
    assert_eq!(gpu_loaded.len(), 1);
    assert_eq!(gpu_loaded.get("ok.desktop"), Some(&GpuLaunchMode::Dgpu));

    let too_big = libc::CPU_SETSIZE as u32;
    fs::write(
        tmp.join("cpu_affinity_prefs.json"),
        format!(
            r#"{{"bad/id":{{"cpus":[0],"updated_at_ms":1}},"mixed.desktop":{{"cpus":[2,{too_big}],"updated_at_ms":1}},"only_bad.desktop":{{"cpus":[{too_big}],"updated_at_ms":1}}}}"#
        ),
    )
    .unwrap();
    let cpu_loaded = load_cpu_affinity_prefs(&tmp);
    assert_eq!(cpu_loaded.len(), 1);
    assert_eq!(cpu_loaded.get("mixed.desktop"), Some(&vec![2]));

    // Virtual reader must follow sysfs-style symlinks and still enforce byte ceiling.
    let attr_target = tmp.join("attr_real");
    let attr_link = tmp.join("attr_link");
    fs::write(&attr_target, "0-7\n").unwrap();
    std::os::unix::fs::symlink(&attr_target, &attr_link).unwrap();
    assert_eq!(read_virtual_file_bounded(&attr_link, 16).unwrap(), "0-7\n");
    assert!(read_virtual_file_bounded(&attr_link, 2).is_err());

    let _ = fs::remove_dir_all(&tmp);
}
