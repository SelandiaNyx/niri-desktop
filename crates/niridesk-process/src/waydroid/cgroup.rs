//! Pin a root-owned, direct LXC payload on cgroup2. Only cpuset.cpus on
//! that exact directory may be written. Never search user slices by name, enable
//! controllers, follow links, touch lxc.monitor, or rewrite LXC/systemd files.
//! The parent and payload handles survive renames without following a replacement.

use super::{Error, MAX_MEMBERS, Mask, Scope};
use rustix::fs::{Mode, OFlags, fstatfs, openat};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
};

// linux/magic.h. A directory of convincing plain files is not a control group.
const CGROUP2: u64 = 0x6367_7270;
const CANDIDATES: [&str; 3] = [
    "/lxc.payload.waydroid",
    "/system.slice/lxc.payload.waydroid",
    "/system.slice/waydroid-container.service/lxc.payload.waydroid",
];

pub(super) struct Group {
    pub name: &'static str,
    pub inode: u64,
    payload: File,
    parent: File,
}

fn trusted(file: &File, dir: bool) -> Result<u64, Error> {
    let meta = file.metadata().map_err(|_| Error::Denied)?;
    if !((dir && meta.is_dir()) || (!dir && meta.is_file()))
        || meta.uid() != 0
        || meta.mode() & 0o022 != 0
        || fstatfs(file).map_err(|_| Error::Controller)?.f_type as u64 != CGROUP2
    {
        return Err(Error::Unverified);
    }
    Ok(meta.ino())
}

fn field(dir: &File, name: &str, access: OFlags) -> Result<File, Error> {
    let file = File::from(
        openat(
            dir,
            name,
            access | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|_| Error::Controller)?,
    );
    trusted(&file, false)?;
    Ok(file)
}

// Kernfs file sizes aren't content lengths. Bound actual bytes from the same
// checked fd. Avoid retaining any guest strings in the public error type.
fn read(dir: &File, name: &str) -> Result<String, Error> {
    const MAX: u64 = 64 * 1024;
    let mut text = String::new();
    field(dir, name, OFlags::RDONLY)?
        .take(MAX + 1)
        .read_to_string(&mut text)
        .map_err(|_| Error::Denied)?;
    if text.len() as u64 > MAX {
        return Err(Error::Unsupported);
    }
    Ok(text)
}

fn parse_members(text: &str) -> Result<Vec<i32>, Error> {
    let mut pids = Vec::new();
    for line in text.lines() {
        if pids.len() >= MAX_MEMBERS {
            return Err(Error::Unsupported);
        }
        let id = crate::priority::number::<i32>(line).map_err(|_| Error::Unverified)?;
        if id <= 1 {
            return Err(Error::Unverified);
        }
        pids.push(id);
    }
    if pids.is_empty() {
        return Err(Error::Offline);
    }
    // cgroup.procs can contain duplicates if a task moved during enumeration.
    // Collapse them here and revalidate each actual /proc/.../cgroup later.
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}

fn scope_from(
    parent: &str,
    configured: &str,
    effective: &str,
    partition: &str,
    allows_inheritance: bool,
) -> Result<Scope, Error> {
    if partition.trim() != "member" {
        return Err(Error::Controller);
    }
    let parent = Mask::parse(parent.trim())?;
    let configured = if configured.trim().is_empty() {
        None
    } else {
        Some(Mask::parse(configured.trim())?)
    };
    let effective = Mask::parse(effective.trim())?;
    // Even a successful write may be silently clipped or fall back to all CPUs
    // after hotplug. A non-round-trippable original policy cannot be rolled back.
    if configured.as_ref().unwrap_or(&parent) != &effective {
        return Err(Error::Restricted);
    }
    Mask::select(&effective.0, &parent.0)?;
    Ok(Scope {
        parent,
        configured,
        effective,
        allows_inheritance,
    })
}

impl Group {
    pub fn discover() -> Result<Self, Error> {
        let root = File::open("/sys/fs/cgroup").map_err(|_| Error::Controller)?;
        trusted(&root, true).map_err(|_| Error::Controller)?;
        let mut found = None;
        'candidate: for name in CANDIDATES {
            let mut parent = root.try_clone().map_err(|_| Error::Denied)?;
            let mut parts = name.trim_start_matches('/').split('/').peekable();
            while let Some(segment) = parts.next() {
                let path = openat(
                    &parent,
                    segment,
                    OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY,
                    Mode::empty(),
                );
                let payload = match path {
                    Ok(fd) => File::from(fd),
                    Err(rustix::io::Errno::NOENT) => continue 'candidate,
                    Err(_) => return Err(Error::Unverified),
                };
                let inode = trusted(&payload, true)?;
                if parts.peek().is_none() {
                    if found.is_some() {
                        return Err(Error::Unverified);
                    }
                    found = Some(Self {
                        name,
                        inode,
                        parent,
                        payload,
                    });
                    continue 'candidate;
                }
                parent = payload;
            }
        }
        found.ok_or(Error::Offline)
    }

    pub fn lock(&self) -> Result<(), Error> {
        self.payload.try_lock().map_err(|_| Error::Busy)
    }

    pub fn members(&self) -> Result<Vec<i32>, Error> {
        // A parent mask also changes all descendants. Refuse delegated/nested
        // payloads, whose contents aren't proven by this group's procs list.
        if read(&self.payload, "cgroup.type")?.trim() != "domain"
            || !read(&self.payload, "cgroup.stat")?
                .lines()
                .any(|l| l == "nr_descendants 0")
        {
            return Err(Error::Controller);
        }
        parse_members(&read(&self.payload, "cgroup.procs")?)
    }

    pub fn scope(&self) -> Result<Scope, Error> {
        scope_from(
            &read(&self.parent, "cpuset.cpus.effective")?,
            &read(&self.payload, "cpuset.cpus")?,
            &read(&self.payload, "cpuset.cpus.effective")?,
            &read(&self.payload, "cpuset.cpus.partition")?,
            niridesk_fs::cpuset::allows_populated_reset(&self.payload),
        )
    }

    pub fn configured(&self) -> Result<Option<Mask>, Error> {
        let value = read(&self.payload, "cpuset.cpus")?;
        if value.trim().is_empty() {
            Ok(None)
        } else {
            Mask::parse(value.trim()).map(Some)
        }
    }

    pub fn write(&self, desired: &Option<Mask>) -> Result<(), Error> {
        let mut output = field(&self.payload, "cpuset.cpus", OFlags::WRONLY)?;
        let mut line = desired.as_ref().map(Mask::text).unwrap_or_default();
        // One complete kernfs write. A newline resets an inherited value.
        // Retrying only a suffix after a short write would be a different policy.
        line.push('\n');
        if output.write(line.as_bytes()).map_err(|_| Error::Denied)? != line.len() {
            return Err(Error::Incomplete);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_files_do_not_establish_cgroup_authority() {
        let dir = niridesk_fs::sockets::SocketWorkspace::new().unwrap();
        assert_eq!(
            trusted(&File::open(dir.path()).unwrap(), true),
            Err(Error::Unverified)
        );
    }

    #[test]
    fn malformed_or_empty_members_fail_closed() {
        assert_eq!(parse_members("9\n4\n9\n").unwrap(), [4, 9]);
        assert_eq!(parse_members(""), Err(Error::Offline));
        for s in ["1\n", "0\n", "4\n-7\n", "23,44\n", "42\n \n"] {
            assert_eq!(parse_members(s), Err(Error::Unverified));
        }
        assert_eq!(
            parse_members(&"55\n".repeat(MAX_MEMBERS + 1)),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn missing_controller_partitions_and_clipped_initial_state_are_read_only() {
        let none = scope_from("0-3\n", "\n", "0-3\n", "member\n", false).unwrap();
        assert_eq!(none.configured, None);
        assert!(!none.allows_inheritance);
        for (parent, current, effective, partition) in [
            ("", "", "", "member"),
            ("0-3", "", "", "member"),
            ("0-3", "2", "2", "root"),
            ("0-3", "2-7", "2-3", "member"),
            ("0-3", "", "0-2", "member"),
            ("0-3", "9", "9", "member"),
            ("0-3", "3", "3", ""),
        ] {
            assert!(scope_from(parent, current, effective, partition, true).is_err());
        }
    }
}
