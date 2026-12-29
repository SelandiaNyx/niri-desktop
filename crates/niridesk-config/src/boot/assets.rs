//! Bounded verification of the actual files used for boot. A FAT filename,
//! coarse timestamp and size cannot exclude a same-name replacement. Read
//! only headers in passive views, then hash the file set on explicit review,
//! after authorization and during readback. No file bytes leave this module.

use super::{
    Checked, Image, Issue,
    platform::{Facts, stamp, trusted},
};
use Issue::{Changed, Entries as Bad};
use rustix::fs::{Mode, OFlags, open};
use std::{
    fs::{File, Metadata},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const PREFIX: usize = 4096;
const FILE_LIMIT: u64 = 512 * 1024 * 1024;
const TOTAL_LIMIT: u64 = 1024 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Asset {
    path: PathBuf,
    stamp: String,
    size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Kernel,
    Loader,
    Initrd,
    Utility,
}

fn acquire(path: &Path) -> Checked<(File, Metadata)> {
    let parent = path.parent().ok_or(Bad)?;
    let directory = trusted(parent)?;
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| Bad)?;
    let file = File::from(fd);
    let m = file.metadata().map_err(|_| Bad)?;
    if !m.is_file()
        || m.dev() != directory.dev()
        || m.uid() != 0
        || m.mode() & 0o022 != 0
        || m.nlink() != 1
        || m.len() == 0
        || m.len() > FILE_LIMIT
    {
        return Err(Bad);
    }
    Ok((file, m))
}

fn executable(data: &[u8], kernel: bool) -> bool {
    // Require an x86-64 PE application, and a Linux boot header for
    // type #1 Linux entries. Never present this as a Secure Boot check.
    if !data.starts_with(b"MZ") || data.len() < 0x206 {
        return false;
    }
    let Ok(raw) = data[60..64].try_into() else {
        return false;
    };
    let Some(pe) = data.get(u32::from_le_bytes(raw) as usize..) else {
        return false;
    };
    pe.len() >= 94
        && pe.starts_with(b"PE\0\0\x64\x86")
        && pe[24..26] == [0x0b, 2]
        && pe[92..94] == [10, 0]
        && (!kernel || (data[510..512] == [0x55, 0xaa] && &data[514..518] == b"HdrS"))
}

impl Asset {
    pub(super) fn inspect(
        path: &Path,
        kind: Kind,
        device: u64,
        facts: &mut Facts,
    ) -> Checked<Self> {
        let (mut file, m) = acquire(path)?;
        if kind != Kind::Utility && m.dev() != device {
            return Err(Bad);
        }
        let mut header = [0u8; PREFIX];
        let n = (m.len() as usize).min(PREFIX);
        file.read_exact(&mut header[..n]).map_err(|_| Changed)?;
        let head = &header[..n];
        match kind {
            Kind::Loader | Kind::Kernel if !executable(head, kind == Kind::Kernel) => {
                return Err(Bad);
            }
            Kind::Utility
                if m.mode() & 0o111 == 0
                    || m.mode() & 0o6000 != 0
                    || !head.starts_with(b"\x7fELF") =>
            {
                return Err(Issue::Unavailable);
            }
            _ => {}
        }
        let stamp = stamp(&m);
        facts.record(path, &stamp, head);
        Ok(Self {
            path: path.to_owned(),
            stamp,
            size: m.len(),
        })
    }
}

impl Image {
    /// Intended for a worker thread only, after an explicit review request.
    /// The name, volume, file identity, size and bytes must all agree.
    pub fn seal(&self) -> Checked<String> {
        let mut facts = Facts::new();
        let mut buf = vec![0u8; 128 * 1024];
        let mut remaining = TOTAL_LIMIT;
        for asset in &self.assets {
            remaining = remaining.checked_sub(asset.size).ok_or(Bad)?;
            let (mut file, m) = acquire(&asset.path)?;
            if stamp(&m) != asset.stamp {
                return Err(Changed);
            }
            facts.record(&asset.path, &asset.stamp, &[]);
            let mut left = asset.size;
            while left > 0 {
                let n = buf.len().min(left as usize);
                file.read_exact(&mut buf[..n]).map_err(|_| Changed)?;
                facts.extend(&buf[..n]);
                left -= n as u64;
            }
            let latest = asset.path.symlink_metadata().map_err(|_| Changed)?;
            if !latest.is_file()
                || stamp(&latest) != asset.stamp
                || stamp(&file.metadata().map_err(|_| Changed)?) != asset.stamp
            {
                return Err(Changed);
            }
        }
        Ok(facts.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_or_wrong_architecture_pe_files_are_not_selectable() {
        let mut data = [0u8; 4096];
        assert!(!executable(b"MZ", false));
        data[..2].copy_from_slice(b"MZ");
        data[60] = 128;
        data[128..134].copy_from_slice(b"PE\0\0\x64\x86");
        data[152..154].copy_from_slice(&[11, 2]);
        data[220] = 10;
        assert!(executable(&data, false));
        assert!(!executable(&data, true));
        data[510..512].copy_from_slice(&[0x55, 0xaa]);
        data[514..518].copy_from_slice(b"HdrS");
        assert!(executable(&data, true));
        data[133] = 0;
        assert!(!executable(&data, true));
        data[60..64].fill(0xff);
        assert!(!executable(&data, false));
    }
}
