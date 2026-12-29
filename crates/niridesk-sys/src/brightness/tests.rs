//! Synthetic sysfs and deterministic DDC tests. No real display, adapter,
//! logind, CLI, environment mutation, active user session or system bus.

mod controller;
mod discovery;
mod transport;

use super::{discovery::Tree, types::*};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, symlink},
    path::PathBuf,
};

struct Fixture {
    root: PathBuf,
    tree: Tree,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "nd-panel-{}",
            niridesk_config::proof::new_nonce().unwrap()
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let tree = Tree {
            sys: root.join("sys"),
            dev: root.join("dev"),
            simulated: true,
        };
        for rel in ["class/backlight", "class/drm", "bus/i2c/devices", "devices"] {
            fs::create_dir_all(tree.sys.join(rel)).unwrap();
        }
        fs::create_dir_all(&tree.dev).unwrap();
        Self { root, tree }
    }

    fn panel(&self, name: &str, raw: u64, max: u64) -> PathBuf {
        let dir = self.tree.sys.join("devices").join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("brightness"), format!("{raw}\n")).unwrap();
        fs::write(dir.join("max_brightness"), format!("{max}\n")).unwrap();
        symlink(&dir, self.tree.sys.join("class/backlight").join(name)).unwrap();
        dir
    }

    fn display(&self, name: &str, bus: u8, serial: u8) -> PathBuf {
        let sys = &self.tree.sys;
        let card = name.split_once('-').unwrap().0;
        let dir = sys.join("devices").join(name);
        fs::create_dir(&dir).unwrap();
        fs::create_dir_all(sys.join("class/drm").join(card).join("device/power")).unwrap();
        fs::write(sys.join("class/drm").join(card).join("device/power/runtime_status"), "active\n").unwrap();
        symlink(&dir, sys.join("class/drm").join(name)).unwrap();
        fs::write(dir.join("status"), "connected\n").unwrap();
        fs::write(dir.join("enabled"), "enabled\n").unwrap();
        fs::write(dir.join("edid"), edid(serial)).unwrap();
        let adapter = sys.join("devices").join(format!("i2c-{bus}"));
        if !adapter.exists() {
            fs::create_dir(&adapter).unwrap();
            symlink(
                &adapter,
                sys.join("bus/i2c/devices").join(format!("i2c-{bus}")),
            )
            .unwrap();
            fs::write(self.tree.dev.join(format!("i2c-{bus}")), []).unwrap();
        }
        symlink(&adapter, dir.join("ddc")).unwrap();
        dir
    }

    fn scan(&self) -> BrightnessInventory {
        BrightnessInventory::scan(&self.tree)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn edid(serial: u8) -> [u8; 128] {
    let mut bytes = [0u8; 128];
    bytes[1..7].fill(255);
    bytes[12] = serial;
    bytes[127] = 6u8.wrapping_sub(serial);
    bytes
}

#[test]
fn round_trip_scaling_preserves_limits_and_exact_raw_undo() {
    for max in [1, 2, 3, 10, 50, 100, 255, 1000, 65535, u64::MAX] {
        let current = Level::checked(max / 2, max).unwrap();
        let mut prior = 0;
        for percent in 0..=u8::MAX {
            let scaled = current.for_percent(percent);
            assert!((1..=max).contains(&scaled.raw));
            assert!(scaled.raw >= prior);
            assert!(scaled.percent() <= 100);
            prior = scaled.raw;
        }
        assert_eq!(current.for_percent(255).raw, max);
        assert!(current.step(i16::MIN).raw <= current.raw);
        assert_eq!(current.step(i16::MAX).raw, max);
    }
    assert!(Level::checked(100, 0).is_err());
    assert!(Level::checked(101, 100).is_err());
    let coarse = Level::checked(5, 10).unwrap();
    assert_eq!(coarse.step(-1).raw, 4);
    assert_eq!(coarse.step(1).raw, 6);
    assert_eq!(coarse.step(0), coarse);
}
