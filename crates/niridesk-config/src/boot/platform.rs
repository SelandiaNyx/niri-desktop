//! Linux evidence reader, with no configurable system roots. Each object
//! is bounded, regular and opened without following the final symlink.
//! The facts digest covers all boot inputs except the one EFI variable
//! whose prior bytes and file identity are versioned separately.

use super::{
    BOOTCTL, Checked, Image, Issue,
    assets::{Asset, Kind},
    firmware::{self, Variable, Variables},
    volume,
};
use niridesk_fs::{read_bytes_with_metadata_bounded_strict, read_string_bounded_strict};
use ring::digest::{Context, SHA256};
use rustix::fs::{StatVfsMountFlags, statfs, statvfs};
use std::{fs::Metadata, io::ErrorKind, os::unix::fs::MetadataExt, path::Path};

const EFI: &str = "/sys/firmware/efi/efivars";
const EFI_MAGIC: i64 = 0xde5e81e4;

pub(super) struct Facts(Context);
impl Facts {
    pub(super) fn new() -> Self {
        Self(Context::new(&SHA256))
    }
    pub(super) fn extend(&mut self, data: &[u8]) {
        self.0.update(&(data.len() as u64).to_le_bytes());
        self.0.update(data);
    }
    pub(super) fn record(&mut self, path: &Path, stamp: &str, data: &[u8]) {
        self.extend(path.as_os_str().as_encoded_bytes());
        self.extend(stamp.as_bytes());
        self.extend(data);
    }
    pub(super) fn finish(self) -> String {
        let bytes = self.0.finish();
        crate::proof::content("boot-facts-v1", Some(&format!("{:02x?}", bytes.as_ref())))
    }
}

pub(super) fn stamp(m: &Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.len(),
        m.gid(),
        m.mode(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    )
}

pub(super) fn trusted(path: &Path) -> Checked<Metadata> {
    if !path.is_absolute() {
        return Err(Issue::Volume);
    }
    let mut current = None;
    // Validate from root down. Never open a child through a writable parent.
    for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let m = dir.symlink_metadata().map_err(|_| Issue::Volume)?;
        if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(Issue::Volume);
        }
        current = Some(m);
    }
    current.ok_or(Issue::Volume)
}

pub(super) fn file(path: &Path, device: u64, cap: usize) -> Checked<Option<Variable>> {
    let (meta, bytes) = match read_bytes_with_metadata_bounded_strict(path, cap, true) {
        Ok(v) => v,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Issue::Unavailable),
    };
    if meta.dev() != device
        || meta.uid() != 0
        || meta.mode() & 0o022 != 0
        || meta.nlink() != 1
        || meta.len() != bytes.len() as u64
    {
        return Err(Issue::Volume);
    }
    let identity = stamp(&meta);
    let fresh = path.symlink_metadata().map_err(|_| Issue::Changed)?;
    if !fresh.is_file() || stamp(&fresh) != identity {
        return Err(Issue::Changed);
    }
    Ok(Some(Variable {
        bytes,
        stamp: identity,
    }))
}

struct FirmwareReader<'a> {
    device: u64,
    facts: &'a mut Facts,
}

impl Variables for FirmwareReader<'_> {
    fn read(&mut self, name: &str, guid: &str) -> Checked<Option<Variable>> {
        let path = Path::new(EFI).join(format!("{name}-{guid}"));
        let record = file(&path, self.device, 64 * 1024).map_err(|_| Issue::Firmware)?;
        if name != "LoaderEntryDefault"
            && let Some(data) = &record
        {
            self.facts.record(&path, &data.stamp, &data.bytes);
        }
        Ok(record)
    }
}

pub(super) fn observe() -> Checked<Image> {
    let mut facts = Facts::new();
    let path = Path::new(EFI);
    if matches!(Path::new("/sys/firmware/efi").symlink_metadata(),Err(e) if e.kind()==ErrorKind::NotFound)
    {
        return Err(Issue::NoEfi);
    }
    let root = trusted(path).map_err(|_| Issue::Firmware)?;
    if statfs(path).map_err(|_| Issue::Firmware)?.f_type != EFI_MAGIC
        || statvfs(path)
            .map_err(|_| Issue::Firmware)?
            .f_flag
            .contains(StatVfsMountFlags::RDONLY)
    {
        return Err(Issue::Firmware);
    }
    // The variable directory changes mtime on our own create/clear. Its
    // device and inode, unlike those timestamps, must remain unchanged.
    facts.extend(&root.dev().to_le_bytes());
    facts.extend(&root.ino().to_le_bytes());
    let firmware = firmware::read(&mut FirmwareReader {
        device: root.dev(),
        facts: &mut facts,
    })?;
    let id = read_string_bounded_strict(Path::new("/proc/sys/kernel/random/boot_id"), 128, true)
        .map_err(|_| Issue::Unavailable)?;
    if id.trim().len() != 36 {
        return Err(Issue::Unavailable);
    }
    facts.extend(id.as_bytes());
    let utility = Asset::inspect(Path::new(BOOTCTL), Kind::Utility, 0, &mut facts)
        .map_err(|_| Issue::Unavailable)?;
    volume::inventory(firmware, facts, utility)
}
