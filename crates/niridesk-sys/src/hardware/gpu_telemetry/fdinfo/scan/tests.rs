//! Simulated procfs and power fixtures. Only a mock device number match
//! admits synthetic descriptors. Never inspect a real PID or hardware node.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use std::os::unix::fs::symlink;

fn device(base: &Path, id: &str, card: &str) -> GpuDeviceInfo {
    let dev = base.join(id);
    fs::create_dir_all(dev.join("power")).unwrap();
    fs::write(dev.join("power/runtime_status"), "active\n").unwrap();
    fs::write(dev.join("power/control"), "on\n").unwrap();
    GpuDeviceInfo {
        sysfs_card_path: base.join(card),
        sysfs_device_path: dev,
        card_name: card.into(),
        render_node: None,
        pci_bdf: id.into(),
        driver: "fixture".into(),
        device_id: String::new(),
        vendor_id: String::new(),
        model_name: String::new(),
        has_connected_display: false,
    }
}

fn link(root: &Path, number: &str, gpu: &GpuDeviceInfo) -> PathBuf {
    fs::create_dir_all(root.join("32/fd")).unwrap();
    fs::create_dir_all(root.join("32/fdinfo")).unwrap();
    symlink(
        Path::new("/dev/dri").join(&gpu.card_name),
        root.join("32/fd").join(number),
    )
    .unwrap();
    let file = root.join("32/fdinfo").join(number);
    fs::write(
        &file,
        format!(
            "drm-pdev: {}\ndrm-client-id: 7\ndrm-engine-gfx: 12 ns\n",
            gpu.pci_bdf
        ),
    )
    .unwrap();
    file
}

#[test]
fn all_global_limits_drop_partial_snapshots_even_after_a_valid_record() {
    let base = SocketWorkspace::new().unwrap();
    let root = base.join("proc");
    let cards = [device(&base, "0005:4f:12.0", "card19")];
    let record = link(&root, "1", &cards[0]);
    link(&root, "2", &cards[0]);
    let read = |limit| scan(&root, &cards, limit, |_, _, _| true);
    assert_eq!(read(LIMITS).unwrap()[&cards[0].pci_bdf].clients.len(), 1);
    for limit in [
        Limits {
            entries: 0,
            ..LIMITS
        },
        Limits {
            per_process: 1,
            ..LIMITS
        },
        Limits {
            descriptors: 1,
            ..LIMITS
        },
        Limits {
            counters: 1,
            ..LIMITS
        },
        Limits {
            bytes: fs::metadata(record).unwrap().len() as usize,
            ..LIMITS
        },
    ] {
        assert!(read(limit).is_none());
    }
}

#[test]
fn device_mismatch_power_transition_or_oversize_rejects_only_affected_card() {
    let base = SocketWorkspace::new().unwrap();
    let root = base.join("proc");
    let cards = [
        device(&base, "0002:13:07.2", "card19"),
        device(&base, "0003:12:07.2", "card20"),
    ];
    link(&root, "41", &cards[0]);
    link(&root, "42", &cards[1]);
    let file = link(&root, "43", &cards[1]);
    let read = || scan(&root, &cards, LIMITS, |_, _, _| true).unwrap();
    assert_eq!(read().len(), 2);
    assert!(
        scan(&root, &cards, LIMITS, matches_device)
            .unwrap()
            .is_empty()
    );
    let survivors = scan(&root, &cards, LIMITS, |_, _, gpu| {
        if gpu == &cards[1] {
            fs::write(
                gpu.sysfs_device_path.join("power/runtime_status"),
                "suspended",
            )
            .unwrap();
        }
        true
    })
    .unwrap();
    assert_eq!(survivors.len(), 1);
    assert!(survivors.contains_key(&cards[0].pci_bdf));
    fs::write(
        cards[1].sysfs_device_path.join("power/runtime_status"),
        "active",
    )
    .unwrap();
    fs::write(&file, vec![b' '; MAX_FDINFO_BYTES + 1]).unwrap();
    assert_eq!(read().len(), 1);
    fs::write(&file, fs::read(root.join("32/fdinfo/41")).unwrap()).unwrap();
    assert_eq!(read().len(), 1);
    fs::remove_file(&file).unwrap();
    symlink(root.join("32/fdinfo/42"), &file).unwrap();
    assert_eq!(read().len(), 1);
}

#[test]
fn shunned_devices_do_not_even_need_a_process_directory() {
    let base = SocketWorkspace::new().unwrap();
    let gpu = device(&base, "0003:00:12.0", "card47");
    fs::write(gpu.sysfs_device_path.join("power/control"), "auto").unwrap();
    let absent = base.join("absent");
    assert!(
        scan(&absent, &[gpu], LIMITS, |_, _, _| panic!("sleeping"))
            .unwrap()
            .is_empty()
    );
    assert!(
        scan(&absent, &[], LIMITS, |_, _, _| panic!("empty"))
            .unwrap()
            .is_empty()
    );
}
