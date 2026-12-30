//! Synthetic sysfs netdev fixtures only. Never touch a host interface.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use std::fs::{create_dir, write};
use std::os::unix::fs::symlink;

fn interface(root: &Path, name: &str, index: u32, oper: &str, flags: &str) {
    let dir = root.join(name);
    create_dir(&dir).unwrap();
    write(
        dir.join("uevent"),
        format!("DEVTYPE=wireguard\nINTERFACE={name}\nIFINDEX={index}\n"),
    )
    .unwrap();
    write(dir.join("operstate"), oper).unwrap();
    write(dir.join("flags"), flags).unwrap();
}

#[test]
fn netdev_flags_are_not_a_handshake_and_generic_tuns_do_not_count() {
    let root = SocketWorkspace::new().unwrap();
    interface(&root, "wg-b", 21, "down", "0xd1");
    interface(&root, "work", 37, "unknown", "0xd1");
    interface(&root, "wg-z", 93, "unknown", "0x90");
    interface(&root, "wg-x", 89, "unknown", "bogus");
    for (name, kind) in [
        ("wg0", "tun"),
        ("docker0", "bridge"),
        ("wireguard", "wireless"),
    ] {
        let path = root.join(name);
        create_dir(&path).unwrap();
        write(
            path.join("uevent"),
            format!("INTERFACE={name}\nDEVTYPE={kind}\n"),
        )
        .unwrap();
    }
    create_dir(root.join("lo")).unwrap();
    let counters = root.join("work/statistics");
    create_dir(&counters).unwrap();
    write(counters.join("rx_bytes"), "0\n").unwrap();
    write(counters.join("tx_bytes"), u64::MAX.to_string()).unwrap();
    let list = probe_wireguard_sysfs_in(&root).unwrap();
    assert_eq!(
        list.iter()
            .map(|i| (i.interface.as_str(), i.operstate.as_str()))
            .collect::<Vec<_>>(),
        [
            ("wg-b", "down"),
            ("wg-x", "unknown"),
            ("wg-z", "down"),
            ("work", "up")
        ]
    );
    assert_eq!(list[3].traffic, Some((0, u64::MAX)));
    assert!(list[..3].iter().all(|i| i.traffic.is_none()));
    let encoded = serde_json::to_string(&list).unwrap();
    for forbidden in [
        "key",
        "peer",
        "endpoint",
        "handshake",
        "port",
        "allowed_ips",
    ] {
        assert!(!encoded.contains(forbidden));
    }
}

#[test]
fn unknown_is_distinct_from_no_interfaces() {
    let root = SocketWorkspace::new().unwrap();
    assert!(probe_wireguard_sysfs_in(&root).unwrap().is_empty());
    assert!(probe_wireguard_sysfs_in(&root.join("missing")).is_err());
    create_dir(root.join("wg-a")).unwrap();
    assert!(probe_wireguard_sysfs_in(&root).is_err());
    let attr = root.join("wg-a/uevent");
    for value in [
        "INTERFACE=wg-b\nDEVTYPE=wireguard\nIFINDEX=2",
        "INTERFACE=wg-a\nDEVTYPE=wireguard\nIFINDEX=0",
        "INTERFACE=wg-a\nDEVTYPE=wireguard\nIFINDEX=2\nIFINDEX=3",
        "INTERFACE=wg-a\nDEVTYPE=tun\nDEVTYPE=wireguard\nIFINDEX=2",
    ] {
        write(&attr, value).unwrap();
        assert!(probe_wireguard_sysfs_in(&root).is_err());
    }
    write(&attr, "x".repeat(16385)).unwrap();
    assert!(probe_wireguard_sysfs_in(&root).is_err());
    std::fs::remove_file(&attr).unwrap();
    symlink("unexpected", &attr).unwrap();
    assert!(probe_wireguard_sysfs_in(&root).is_err());
}

#[test]
fn duplicate_index_and_unsafe_names_are_rejected() {
    let root = SocketWorkspace::new().unwrap();
    interface(&root, "one", 5, "up", "0xd1");
    interface(&root, "two", 5, "up", "0xd1");
    assert!(probe_wireguard_sysfs_in(&root).is_err());
    for name in ["a\u{202E}b", "wg\x07", "-wg", "foo:alias"] {
        let root = SocketWorkspace::new().unwrap();
        interface(&root, name, 1, "up", "0xd1");
        assert!(probe_wireguard_sysfs_in(&root).is_err());
    }
}
