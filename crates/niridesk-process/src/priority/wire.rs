//! Scheduler wire protocol. Exactly one bounded task-version digest is
//! appended to the numeric request. An old helper rejects this version
//! before any write. The helper never accepts owner IDs or paths as input.

use super::{AUTH_TIMEOUT_MS, PriorityRequest, ProcessTarget, TargetError, VERSION, number};
use std::{fmt::Write, fs, os::unix::fs::MetadataExt, path::Path};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Wire {
    pub(super) request: PriorityRequest,
    pub(super) issued: u64,
    pub(super) version: [u8; 32],
}

impl Wire {
    pub(super) fn encode(&self) -> Vec<String> {
        let t = self.request.target;
        let mut digest = String::with_capacity(64);
        for value in self.version {
            // Writing ASCII to a String is infallible.
            let _ = write!(&mut digest, "{value:02x}");
        }
        vec![
            VERSION.into(),
            t.pid.to_string(),
            t.start_ticks.to_string(),
            t.exe_device.to_string(),
            t.exe_inode.to_string(),
            t.pidfs_id.to_string(),
            self.request.nice.to_string(),
            self.issued.to_string(),
            digest,
        ]
    }

    pub(super) fn decode(args: &[String], uid: u32, now: u64) -> Result<Self, TargetError> {
        let [v, pid, start, dev, ino, key, nice, issued, checksum] = args else {
            return Err(TargetError::Invalid);
        };
        if v != VERSION
            || uid == 0
            || uid == u32::MAX
            || checksum.len() != 64
            || !checksum
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(TargetError::Invalid);
        }
        let issued = number::<u64>(issued)?;
        if now
            .checked_sub(issued)
            .is_none_or(|age| age >= AUTH_TIMEOUT_MS)
        {
            return Err(TargetError::Changed);
        }
        let mut version = [0; 32];
        for (i, byte) in version.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&checksum[i * 2..i * 2 + 2], 16)
                .map_err(|_| TargetError::Invalid)?;
        }
        let target = ProcessTarget {
            pid: number(pid)?,
            uid,
            start_ticks: number(start)?,
            exe_device: number(dev)?,
            exe_inode: number(ino)?,
            pidfs_id: number(key)?,
        };
        Ok(Self {
            request: PriorityRequest::new(target, number(nice)?)?,
            issued,
            version,
        })
    }
}

/// Check the running executable, not argv[0]. An untrusted copy cannot
/// be made eligible by naming a trusted helper in the command line. This
/// repeats Studio's preflight after the potentially long Polkit prompt.
pub(super) fn verify_installation() -> Result<(), TargetError> {
    let exe = Path::new("/proc/self/exe");
    let path = fs::read_link(exe)?;
    if path != Path::new("/usr/bin/niridesk-scheduler")
        && path != Path::new("/usr/local/bin/niridesk-scheduler")
    {
        return Err(TargetError::Protected);
    }
    for directory in path.ancestors().skip(1) {
        let meta = directory.symlink_metadata()?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(TargetError::Protected);
        }
    }
    let file = fs::File::open(exe)?;
    let actual = file.metadata()?;
    let installed = path.symlink_metadata()?;
    if !installed.is_file()
        || actual.dev() != installed.dev()
        || actual.ino() != installed.ino()
        || actual.nlink() != 1
        || actual.uid() != 0
        || actual.gid() != 0
        || actual.mode() & 0o7777 != 0o755
        || !matches!(
            rustix::fs::fgetxattr_query(&file, "security.capability"),
            Err(rustix::io::Errno::NODATA | rustix::io::Errno::OPNOTSUPP)
        )
    {
        return Err(TargetError::Protected);
    }
    Ok(())
}
