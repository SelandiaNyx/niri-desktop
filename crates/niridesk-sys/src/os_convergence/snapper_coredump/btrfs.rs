//! Corroborate Snapper's absolute system path with real subvolume roots.
//! A candidate must be a read-only Btrfs child snapshot of this exact live
//! volume. Both directories must contain the same non-executable, regular,
//! public managed file. No snapshots are mounted or modified by this module.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::fs_safe::transaction::{Directory, Snapshot};
use niridesk_config::SystemTarget;
use rustix::fs::{self, Mode, OFlags};

use super::{SnapperSnapshotRow, SnapshotIssue};

/// Linux UAPI linux/btrfs.h btrfs_ioctl_get_subvol_info_args. x86_64
/// alignment pads the four timestamps to 16 bytes each. We intentionally
/// ignore their contents. GET_SUBVOL_INFO returns *root item* flags, whose
/// read-only bit is 1 (not the value 2 from SUBVOL_GETFLAGS).
#[repr(C)]
#[derive(Clone, Copy)]
struct Subvolume {
    id: u64,
    name: [u8; 256],
    parent_id: u64,
    dir_id: u64,
    generation: u64,
    flags: u64,
    uuid: [u8; 16],
    parent_uuid: [u8; 16],
    received_uuid: [u8; 16],
    transactions: [u64; 4],
    timestamps: [[u64; 2]; 4],
    reserved: [u64; 8],
}

const _: () = assert!(std::mem::size_of::<Subvolume>() == 504);

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn volume(file: &File) -> io::Result<Subvolume> {
    if file.metadata()?.ino() != 256 || fs::fstatfs(file)?.f_type != libc::BTRFS_SUPER_MAGIC {
        return Err(denied());
    }
    // SAFETY: The struct is C-layout integers and byte arrays only. An
    // all-zero image is valid for each field, including UAPI reserved bytes.
    let mut info = unsafe { std::mem::zeroed::<Subvolume>() };
    // SAFETY: The owned fd stays live, the command is read-only (magic
    // 0x94, nr 60), and the kernel writes exactly the aligned UAPI structure.
    let rc = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            libc::_IOR::<Subvolume>(0x94, 60),
            &mut info,
        )
    };
    checked_reply(rc, info)
}

fn checked_reply(rc: libc::c_int, info: Subvolume) -> io::Result<Subvolume> {
    // Linux 6.18 fs/btrfs/ioctl.c can return btrfs_search_slot's positive
    // insertion point result even after copying a valid ROOT_BACKREF. Newer
    // kernels return zero. Only -1 sets errno. Require an actual subvolume
    // in either case, and still check both UUIDs and flags in child_of.
    match rc {
        -1 => Err(io::Error::last_os_error()),
        0 | 1 if info.id != 0 && info.uuid != [0; 16] => Ok(info),
        _ => Err(denied()),
    }
}

fn child_of(live: &Subvolume, source: &Subvolume) -> bool {
    live.id != 0
        && source.id != 0
        && live.id != source.id
        && source.parent_id != 0
        && live.uuid != [0; 16]
        && source.uuid != [0; 16]
        && source.uuid != live.uuid
        && source.parent_uuid == live.uuid
        && source.flags & 1 != 0
        && live.flags & 1 == 0
        && source.received_uuid == [0; 16]
}

/// An auxiliary row carries versions only. Keep the actual bytes out of
/// widget data, diagnostics and long-lived lists until the restore review.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Receipt {
    row: SnapperSnapshotRow,
    uuid: [u8; 16],
    parent: [u8; 16],
    generation: u64,
    source: String,
    live: String,
}

impl std::fmt::Debug for Receipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Checked")
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Evidence {
    source: Snapshot,
    live: Snapshot,
    uuid: [u8; 16],
    parent: [u8; 16],
    generation: u64,
}
impl Evidence {
    pub(super) fn receipt(&self, row: &SnapperSnapshotRow, target: SystemTarget) -> Receipt {
        use niridesk_config::proof::version;
        Receipt {
            row: row.clone(),
            uuid: self.uuid,
            parent: self.parent,
            generation: self.generation,
            source: version(target.path(), Some(&self.source)),
            live: version(target.path(), Some(&self.live)),
        }
    }
    pub(super) fn source(&self) -> &[u8] {
        &self.source.data
    }
    pub(super) fn live(&self) -> &[u8] {
        &self.live.data
    }
}

struct Root {
    dir: Directory,
    file: File,
    info: Subvolume,
}

impl Root {
    fn open(path: &Path) -> io::Result<Self> {
        let dir = Directory::open(path, 0)?;
        let file = File::from(fs::openat2(
            fs::CWD,
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
            Mode::empty(),
            fs::ResolveFlags::NO_SYMLINKS,
        )?);
        let meta = file.metadata()?;
        if dir.identity()? != (meta.dev(), meta.ino()) {
            return Err(denied());
        }
        let info = volume(&file)?;
        Ok(Self { dir, file, info })
    }
    fn verify(&self) -> io::Result<()> {
        self.dir.verify()?;
        let current = volume(&self.file)?;
        if self.info.id != current.id
            || self.info.uuid != current.uuid
            || self.info.flags != current.flags
            || (current.flags & 1 != 0 && self.info.generation != current.generation)
        {
            return Err(denied());
        }
        Ok(())
    }
}

fn read_at(
    root: &Directory,
    relative: &Path,
    limit: usize,
    expected_gid: u32,
) -> io::Result<Snapshot> {
    let name = relative.file_name().ok_or_else(denied)?;
    let mut dir = root.reopen()?;
    let dev = dir.identity()?.0;
    for part in relative.parent().ok_or_else(denied)?.components() {
        let std::path::Component::Normal(name) = part else {
            return Err(denied());
        };
        dir = dir.child(name, false, false)?;
        if dir.identity()?.0 != dev {
            return Err(denied());
        }
    }
    let file = dir.read(name, limit)?.ok_or_else(denied)?;
    if file.stamp.dev != dev || file.stamp.mode != 0o644 || file.stamp.gid != expected_gid {
        return Err(denied());
    }
    dir.verify()?;
    root.verify()?;
    Ok(file)
}

pub(super) fn relative(volume: &Path, target: SystemTarget) -> io::Result<&'static Path> {
    let path = Path::new(target.path())
        .strip_prefix(volume)
        .map_err(|_| denied())?;
    if path.file_name().is_none() || !path.is_relative() {
        return Err(denied());
    }
    Ok(path)
}

fn collect(row: &SnapperSnapshotRow, target: SystemTarget) -> io::Result<Evidence> {
    let mount = Path::new(&row.config.subvolume);
    let relative = relative(mount, target)?;
    let live = Root::open(mount)?;
    let id = row.id.to_string();
    let mut path = PathBuf::from(mount);
    let mut dir = live.dir.reopen()?;
    for part in [".snapshots", id.as_str(), "snapshot"] {
        dir = dir.child(part.as_ref(), false, false)?;
        path.push(part);
    }
    let archived = Root::open(&path)?;
    if dir.identity()? != archived.dir.identity()? || !child_of(&live.info, &archived.info) {
        return Err(denied());
    }
    let old = read_at(&live.dir, relative, target.limit(), 0)?;
    let proposed = read_at(&archived.dir, relative, target.limit(), 0)?;
    dir.verify()?;
    archived.verify()?;
    live.verify()?;
    Ok(Evidence {
        source: proposed,
        live: old,
        uuid: archived.info.uuid,
        parent: live.info.uuid,
        generation: archived.info.generation,
    })
}

pub(super) fn inspect(
    row: &SnapperSnapshotRow,
    target: SystemTarget,
) -> Result<Evidence, SnapshotIssue> {
    collect(row, target).map_err(|_| SnapshotIssue::UnverifiedSource)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(id: u8) -> Subvolume {
        Subvolume {
            id: id.into(),
            name: [0; 256],
            parent_id: 8,
            dir_id: 2,
            generation: 1,
            flags: 0,
            uuid: [id; 16],
            parent_uuid: [0; 16],
            received_uuid: [0; 16],
            transactions: [0; 4],
            timestamps: [[0; 2]; 4],
            reserved: [0; 8],
        }
    }
    #[test]
    fn accept_both_kernel_replies_only_with_a_subvolume_identity() {
        for rc in [0, 1] {
            let info = checked_reply(rc, fixture(42)).unwrap();
            assert_eq!(info.id, 42);
            assert!(checked_reply(rc, fixture(0)).is_err());
            assert!(
                checked_reply(
                    rc,
                    Subvolume {
                        uuid: [0; 16],
                        ..info
                    }
                )
                .is_err()
            );
        }
        for rc in [-1, -2, 2, 256] {
            assert!(checked_reply(rc, fixture(42)).is_err());
        }
    }

    #[test]
    fn read_only_copy_must_have_this_live_parent() {
        let live = fixture(1);
        let mut archived = fixture(2);
        archived.parent_uuid = live.uuid;
        assert!(!child_of(&live, &archived));
        archived.flags = 1;
        assert!(child_of(&live, &archived));
        archived.parent_uuid = [3; 16];
        assert!(!child_of(&live, &archived));
        archived.parent_uuid = live.uuid;
        archived.uuid = live.uuid;
        assert!(!child_of(&live, &archived));
    }
    #[test]
    fn symlinks_unreadable_files_and_unexpected_modes_cannot_supply_content() {
        use std::fs;
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = crate::fs_safe::private_runtime_or_temp_dir(&format!(
            "fake-snapshot-{}",
            niridesk_config::proof::new_nonce().unwrap()
        ))
        .unwrap();
        let owner = root.metadata().unwrap();
        let dir = Directory::open(&root, owner.uid()).unwrap();
        let fake = root.join("etc");
        fs::create_dir(&fake).unwrap();
        let path = fake.join("hosts");
        fs::write(&path, "fixture").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let read = |limit| read_at(&dir, Path::new("etc/hosts"), limit, owner.gid());
        assert_eq!(read(7).unwrap().data, b"fixture");
        assert!(read(6).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(read(7).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        fs::rename(&path, fake.join("actual")).unwrap();
        symlink("actual", &path).unwrap();
        assert!(read(7).is_err());
        fs::remove_file(&path).unwrap();
        fs::rename(fake.join("actual"), &path).unwrap();
        fs::rename(&fake, root.join("other")).unwrap();
        symlink("other", &fake).unwrap();
        assert!(read(7).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn subvolume_prefix_is_component_exact() {
        let target = SystemTarget::Hosts;
        assert_eq!(
            relative(Path::new("/"), target).unwrap(),
            Path::new("etc/hosts")
        );
        assert_eq!(
            relative(Path::new("/etc"), target).unwrap(),
            Path::new("hosts")
        );
        for path in ["/e", "/etc/hosts", "/home", "/var"] {
            assert!(relative(Path::new(path), target).is_err());
        }
    }
}
