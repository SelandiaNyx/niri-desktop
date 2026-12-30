//! Tie one storage action to the same kernel disk, partition and device
//! node before and after a request. Never open a block device to discover
//! its identity. A missing disk sequence disables actions, not inventory.

use crate::fs_safe::read_string_bounded_strict;
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceNode {
    inode: (u64, u64),
    number: u64,
}

fn block(path: &Path) -> Option<DeviceNode> {
    let m = fs::symlink_metadata(path).ok()?;
    m.file_type().is_block_device().then_some(DeviceNode {
        inode: (m.dev(), m.ino()),
        number: m.rdev(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockIdentity {
    name: String,
    sysfs: PathBuf,
    inode: (u64, u64),
    sequence: u64,
    node: DeviceNode,
    sectors: u64,
    partition: bool,
}

fn attr(dir: &Path, key: &str) -> Option<String> {
    read_string_bounded_strict(&dir.join(key), 128, true)
        .ok()
        .map(|s| s.trim().to_owned())
}

pub(crate) fn name_allowed(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

impl BlockIdentity {
    pub(crate) fn capture(name: &str) -> Option<Self> {
        Self::from_roots(Path::new("/sys"), Path::new("/dev"), name, block)
    }

    fn from_roots(
        sys: &Path,
        dev: &Path,
        name: &str,
        node: impl Fn(&Path) -> Option<DeviceNode>,
    ) -> Option<Self> {
        if !name_allowed(name) {
            return None;
        }
        let class = sys.join("class/block").join(name);
        let path = fs::canonicalize(&class).ok()?;
        if !path.starts_with(sys.join("devices")) || path.file_name()? != name {
            return None;
        }
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_dir() {
            return None;
        }
        let partition = path.join("partition").try_exists().ok()?;
        let disk = if partition { path.parent()? } else { &path };
        let sequence: u64 = attr(disk, "diskseq")?.parse().ok()?;
        let sectors = attr(&path, "size")?.parse().ok()?;
        let node = node(&dev.join(name))?;
        // A name alone can immediately be reused after hot-unplug.
        // dev_t also recycles, so check both the kernel's disk sequence
        // and the inode of the sysfs object from the original selection.
        let expected = format!("{}:{}", libc::major(node.number), libc::minor(node.number));
        if sequence == 0
            || sectors == 0
            || attr(&path, "dev")? != expected
            || fs::canonicalize(class).ok()? != path
            || attr(disk, "diskseq")?.parse::<u64>().ok()? != sequence
        {
            return None;
        }
        Some(Self {
            name: name.into(),
            sysfs: path,
            inode: (meta.dev(), meta.ino()),
            sequence,
            node,
            sectors,
            partition,
        })
    }

    pub(crate) fn current(&self) -> bool {
        Self::capture(&self.name).as_ref() == Some(self)
    }

    pub(crate) fn is_disk(&self) -> bool {
        !self.partition
    }

    pub(super) fn matches_disk_path(&self, path: &str) -> bool {
        self.is_disk() && path.strip_prefix("/dev/") == Some(&self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::create_unique_stage_dir;
    use std::os::unix::fs::symlink;

    #[test]
    fn disk_sequence_partition_node_and_device_number_must_all_agree() {
        let stage = create_unique_stage_dir("block-pin").unwrap();
        let root = &stage.0;
        let class = root.join("class/block");
        let disk = root.join("devices/drive");
        let part = disk.join("drive1");
        fs::create_dir_all(&class).unwrap();
        fs::create_dir_all(&part).unwrap();
        symlink(&part, class.join("drive1")).unwrap();
        fs::write(part.join("dev"), "8:1\n").unwrap();
        fs::write(part.join("partition"), "1").unwrap();
        fs::write(part.join("size"), "4096").unwrap();
        fs::write(root.join("drive1"), "not a device").unwrap();
        let capture = |inode| {
            BlockIdentity::from_roots(root, root, "drive1", |_| {
                Some(DeviceNode {
                    inode: (1, inode),
                    number: libc::makedev(8, 1),
                })
            })
        };
        assert!(capture(2).is_none());
        fs::write(disk.join("diskseq"), "55").unwrap();
        let pin = capture(2).unwrap();
        assert!(!pin.is_disk());
        assert_ne!(capture(3).as_ref(), Some(&pin));
        fs::write(disk.join("diskseq"), "56").unwrap();
        assert_ne!(capture(2).as_ref(), Some(&pin));
        fs::write(part.join("dev"), "8:2").unwrap();
        assert!(capture(2).is_none());
        assert!(BlockIdentity::from_roots(root, root, "drive1", block).is_none());
        for bad in ["", "..", "a/b", "a\u{202e}b", "a\nb"] {
            assert!(!name_allowed(bad));
        }
    }
}
