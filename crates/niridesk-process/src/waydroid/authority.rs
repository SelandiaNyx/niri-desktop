//! Additional checks inside the installed scheduler only. Verify an independent
//! PID namespace and the standard Waydroid rootfs, plus the session's bind-mounted
//! Wayland socket and caller UID. Android's package registry is supporting evidence
//! for a guest UID only. Never trust it for host paths, host UIDs or commands.

use super::{Error, Snapshot, Target};
use rustix::fs::{Mode, OFlags, openat};
use std::{
    fs::{self, File, Metadata},
    io::Read,
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt},
    },
    path::Path,
};

const ROOTFS: &str = "/var/lib/waydroid/rootfs";
const LIST_LIMIT: u64 = 2 * 1024 * 1024;
const ANDROID_SYSTEM_UID: u32 = 1000;

fn initial_mapping(text: &str) -> bool {
    // /proc/PID/{uid,gid}_map in the initial user namespace maps every
    // representable ID except (uid_t)-1 to itself. A private root mapping must
    // never be enough to declare a user-owned imitation "root-owned".
    text.split_ascii_whitespace().eq(["0", "0", "4294967295"])
}

pub(super) fn verify_host() -> Result<(), Error> {
    for path in ["/proc/self/uid_map", "/proc/self/gid_map"] {
        let contents =
            crate::identity::read_proc(Path::new(path)).map_err(|_| Error::Unverified)?;
        if !initial_mapping(&contents) {
            return Err(Error::Unverified);
        }
    }
    Ok(())
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn namespace(pid: i32) -> Result<Metadata, Error> {
    fs::metadata(format!("/proc/{pid}/ns/pid")).map_err(|_| Error::Unverified)
}

/// Open one fixed component at a time. O_PATH lets us reject a guest symlink,
/// special node or FIFO without opening the device, blocking, or running a hook.
fn child(parent: &File, name: &str, dir: bool) -> Result<File, Error> {
    let mut flags = OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    if dir {
        flags |= OFlags::DIRECTORY;
    }
    let fd = openat(parent, name, flags, Mode::empty()).map_err(|_| Error::Unverified)?;
    Ok(File::from(fd))
}

fn trusted_root(pid: i32) -> Result<File, Error> {
    let mut path = File::open("/").map_err(|_| Error::Unverified)?;
    for name in ROOTFS.trim_start_matches('/').split('/') {
        path = child(&path, name, true)?;
        let m = path.metadata().map_err(|_| Error::Unverified)?;
        if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(Error::Unverified);
        }
    }
    // /proc/<init>/root is deliberately a kernel magic link to the guest mount
    // view. Open it once, then descend only via pinned, no-follow components.
    let root = File::open(format!("/proc/{pid}/root")).map_err(|_| Error::Unverified)?;
    if !same(
        &root.metadata().map_err(|_| Error::Unverified)?,
        &path.metadata().map_err(|_| Error::Unverified)?,
    ) {
        return Err(Error::Unverified);
    }
    Ok(root)
}

fn socket_owner(root: &File, caller: u32) -> Result<(), Error> {
    let run = child(root, "run", true)?;
    let runtime = child(&run, "xdg", true)?;
    let socket = child(&runtime, "wayland-0", false)?
        .metadata()
        .map_err(|_| Error::Unverified)?;
    if caller == 0 || !socket.file_type().is_socket() || socket.uid() != caller {
        return Err(Error::Unverified);
    }
    Ok(())
}

fn matches_package(text: &str, package: &str, uid: u32) -> Result<(), Error> {
    let mut found = false;
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        // packages.list: package, appId, debuggable, dataDir, ... . Deliberately
        // ignore dataDir and all additional text rather than traversing it.
        let name = words.next().ok_or(Error::Unverified)?;
        let id = words
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or(Error::Unverified)?;
        if !matches!(words.next(), Some("0" | "1")) || words.next().is_none() {
            return Err(Error::Unverified);
        }
        if name == package || id == uid {
            // Shared UID packages can set indistinguishable process names.
            // Reject ambiguity instead of affecting an unselected application.
            if found || name != package || id != uid {
                return Err(Error::Unverified);
            }
            found = true;
        }
    }
    if !found {
        return Err(Error::Unverified);
    }
    Ok(())
}

fn package_owner(root: &File, package: &str, uid: u32) -> Result<(), Error> {
    let data = child(root, "data", true)?;
    let system = child(&data, "system", true)?;
    let fd = child(&system, "packages.list", false)?;
    let meta = fd.metadata().map_err(|_| Error::Unverified)?;
    if !meta.is_file()
        || meta.uid() != ANDROID_SYSTEM_UID
        || meta.mode() & 0o022 != 0
        || meta.len() > LIST_LIMIT
        || meta.nlink() != 1
    {
        return Err(Error::Unverified);
    }
    // Reopen exactly the verified O_PATH descriptor. The guest cannot swap a
    // directory or redirect a second path resolution between the check and read.
    let file =
        File::open(format!("/proc/self/fd/{}", fd.as_raw_fd())).map_err(|_| Error::Denied)?;
    let mut list = String::new();
    file.take(LIST_LIMIT + 1)
        .read_to_string(&mut list)
        .map_err(|_| Error::Denied)?;
    if list.len() as u64 > LIST_LIMIT {
        return Err(Error::Unsupported);
    }
    matches_package(&list, package, uid)
}

pub(super) fn verify(
    caller: u32,
    init: i32,
    members: &[i32],
    current: &Snapshot,
) -> Result<(), Error> {
    let ns = namespace(init)?;
    let host = fs::metadata("/proc/self/ns/pid").map_err(|_| Error::Unverified)?;
    if same(&ns, &host) {
        return Err(Error::Unverified);
    }
    for &pid in members {
        if !same(&ns, &namespace(pid)?) {
            return Err(Error::Unverified);
        }
    }
    for task in &current.tasks {
        if !same(&ns, &namespace(task.host)?) {
            return Err(Error::Unverified);
        }
    }

    let root = trusted_root(init)?;
    // Waydroid mounts the Wayland socket into a fresh tmpfs. Require an
    // actual mountpoint, not a socket planted in an Android image.
    let mounts = niridesk_fs::read_string_bounded_strict(
        Path::new(&format!("/proc/{init}/mountinfo")),
        1024 * 1024,
        true,
    )
    .map_err(|_| Error::Unverified)?;
    if !mounts
        .lines()
        .any(|l| l.split_ascii_whitespace().nth(4) == Some("/run/xdg/wayland-0"))
    {
        return Err(Error::Unverified);
    }
    socket_owner(&root, caller)?;
    if let Target::Package(package) = &current.target {
        package_owner(&root, package, current.uid)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_root_is_not_host_root() {
        assert!(initial_mapping("         0          0 4294967295\n"));
        for forged in [
            "",
            "0 0 1",
            "0 1234 1",
            "0 0 4294967295\n1 0 1",
            "0 100000 65536",
        ] {
            assert!(!initial_mapping(forged));
        }
    }

    #[test]
    fn exact_registry_mapping_rejects_shared_uids_and_broken_records() {
        let package = "org.Example.game";
        let entry = "org.Example.game 10123 0 /ignored platform 1006\n";
        assert_eq!(matches_package(entry, package, 10123), Ok(()));
        for bad in [
            "",
            "org.example.game 10123 0 /ignored",
            "org.Example.game 10124 0 /ignored",
            "org.Example.game 10123",
            "org.Example.game 10123 X /ignored",
        ] {
            assert_eq!(matches_package(bad, package, 10123), Err(Error::Unverified));
        }
        for duplicate in [
            entry,
            "org.Other 10123 1 /unused\n",
            "org.Example.game 10124 0 /unused\n",
        ] {
            assert_eq!(
                matches_package(&format!("{entry}{duplicate}"), package, 10123),
                Err(Error::Unverified)
            );
        }
    }

    #[test]
    fn refuse_ordinary_files_symlinked_guest_directories_and_socket_owner_mismatch() {
        let fixture = niridesk_fs::sockets::SocketWorkspace::new().unwrap();
        let folder = fixture.path().join("run/xdg");
        fs::create_dir_all(&folder).unwrap();
        let root = File::open(fixture.path()).unwrap();
        let uid = niridesk_fs::real_uid();
        let socket = folder.join("wayland-0");
        fs::write(&socket, b"ordinary file").unwrap();
        assert_eq!(socket_owner(&root, uid), Err(Error::Unverified));
        fs::remove_file(&socket).unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        if uid != 0 {
            assert!(socket_owner(&root, uid).is_ok());
        }
        assert_eq!(
            socket_owner(&root, uid.saturating_add(1)),
            Err(Error::Unverified)
        );
        std::os::unix::fs::symlink("run", fixture.path().join("data")).unwrap();
        assert!(child(&root, "data", true).is_err());
    }
}
