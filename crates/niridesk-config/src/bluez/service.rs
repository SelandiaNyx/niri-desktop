//! Only the installed system vendor unit and its single, argument-free,
//! regular root-owned daemon are eligible. Never load or start a unit.
//! The unprivileged caller also checks the running manager's view over
//! D-Bus. The file helper links no D-Bus client and rechecks these proofs.

use super::runtime;
use crate::{SystemTarget, proof};
use niridesk_fs::transaction::{Directory, Snapshot, Stamp};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub const UNIT: &str = "bluetooth.service";
pub const VENDOR: &str = "/usr/lib/systemd/system/bluetooth.service";
const VENDOR_DIR: &str = "usr/lib/systemd/system";
const UNIT_LIMIT: usize = 16 * 1024;
const COMMANDS: &[&str] = &[
    "/usr/lib/bluetooth/bluetoothd",
    "/usr/libexec/bluetooth/bluetoothd",
    "/usr/lib/bluez/bluetoothd",
];

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

/// The stable version includes both installation objects, not the PID.
/// A daemon restart must not consume the user's undo. Within one commit
/// compare the whole observation, including the PID, before and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub pid: Option<u32>,
    pub command: &'static str,
    pub installation: String,
}

impl Service {
    pub fn current(config: &Stamp) -> io::Result<Self> {
        let vendor = vendor(Path::new("/"), 0, 0)?;
        let pid = runtime::observe(&vendor, config)?;
        Ok(Self {
            pid,
            command: vendor.command,
            installation: vendor.installation,
        })
    }

    pub fn version(&self, file: &Snapshot) -> String {
        proof::version(&self.installation, Some(file))
    }
}

pub(super) struct Vendor {
    pub command: &'static str,
    pub executable: (u64, u64),
    installation: String,
}

fn checked_dir(root: &Path, rel: &str, uid: u32) -> io::Result<Directory> {
    let mut dir = Directory::open(root, uid)?;
    for part in Path::new(rel).iter() {
        dir = dir.child(part, false, false)?;
    }
    Ok(dir)
}

const SEARCH_DIRS: &[&str] = &[
    "etc/systemd/system.control",
    "run/systemd/system.control",
    "run/systemd/transient",
    "run/systemd/generator.early",
    "etc/systemd/system",
    "etc/systemd/system.attached",
    "run/systemd/system",
    "run/systemd/system.attached",
    "run/systemd/generator",
    "usr/local/lib/systemd/system",
    VENDOR_DIR,
    "run/systemd/generator.late",
];

/// The manager may have a private SYSTEMD_UNIT_PATH. Never assume
/// GetUnit's NoSuchUnit proves the packaged service would be selected.
pub fn standard_search(dirs: &[String]) -> bool {
    dirs.iter().any(|s| s == "/usr/lib/systemd/system")
        && dirs.len() <= SEARCH_DIRS.len()
        && dirs.iter().all(|dir| {
            dir.strip_prefix('/')
                .is_some_and(|d| SEARCH_DIRS.contains(&d))
        })
}

fn overrides(root: &Path, uid: u32) -> io::Result<()> {
    // systemd.unit(5), system lookup paths. A service alias or a global,
    // alias-prefix or per-service drop-in can change the actual command
    // even if the packaged unit itself has not changed.
    for &rel in SEARCH_DIRS {
        let dir = match checked_dir(root, rel, uid) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let parent = root.join(rel);
        for name in [
            UNIT,
            "dbus-org.bluez.service",
            "bluetooth.service.d",
            "dbus-org.bluez.service.d",
            "dbus-.service.d",
            "service.d",
        ] {
            if rel == VENDOR_DIR && name == UNIT {
                continue;
            }
            let path = parent.join(name);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if meta.uid() != uid {
                return Err(denied());
            }
            if name.ends_with(".d")
                && meta.is_dir()
                && meta.mode() & 0o022 == 0
                && fs::read_dir(&path)?.next().is_none()
            {
                continue;
            }
            if name == "dbus-org.bluez.service" && meta.is_symlink() {
                let target = fs::read_link(&path)?;
                if target == Path::new(VENDOR)
                    || (rel == VENDOR_DIR && target == Path::new(UNIT))
                    || (matches!(rel, "etc/systemd/system" | "run/systemd/system")
                        && target == Path::new("../../../usr/lib/systemd/system/bluetooth.service"))
                {
                    continue;
                }
            }
            return Err(denied());
        }
        dir.verify()?;
    }
    Ok(())
}

fn command(text: &str) -> Option<&'static str> {
    // Match known BlueZ unit semantics, not arbitrary systemd syntax.
    // Never reinterpret escapes, templates, shell syntax or fallback ExecStart.
    if text.contains(['\\', '\0', '\r']) {
        return None;
    }
    let mut groups = std::collections::BTreeSet::new();
    let mut service = false;
    let mut ty = false;
    let mut name = false;
    let mut cmd = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with('[') {
            if !matches!(line, "[Unit]" | "[Service]" | "[Install]") || !groups.insert(line) {
                return None;
            }
            service = line == "[Service]";
            continue;
        }
        let (key, value) = line.split_once('=')?;
        if !service {
            if !matches!(
                key,
                "Description"
                    | "Documentation"
                    | "ConditionPathIsDirectory"
                    | "After"
                    | "Before"
                    | "Wants"
                    | "Requires"
                    | "WantedBy"
                    | "Alias"
            ) || (key == "Alias" && value != "dbus-org.bluez.service")
            {
                return None;
            }
            continue;
        }
        match key {
            "Type" if !ty && value == "dbus" => ty = true,
            "BusName" if !name && value == "org.bluez" => name = true,
            "ExecStart" if cmd.is_none() => cmd = Some(*COMMANDS.iter().find(|&&p| p == value)?),
            "ConfigurationDirectory" | "StateDirectory" if value == "bluetooth" => (),
            "NotifyAccess"
            | "WatchdogSec"
            | "Restart"
            | "RestartSec"
            | "CapabilityBoundingSet"
            | "LimitNPROC"
            | "ProtectHome"
            | "ProtectSystem"
            | "PrivateTmp"
            | "ProtectKernelTunables"
            | "ProtectControlGroups"
            | "StateDirectoryMode"
            | "ConfigurationDirectoryMode"
            | "MemoryDenyWriteExecute"
            | "NoNewPrivileges"
            | "RestrictRealtime" => (),
            _ => return None,
        }
    }
    (ty && name && groups.contains("[Unit]")).then_some(cmd?)
}

fn vendor(root: &Path, uid: u32, gid: u32) -> io::Result<Vendor> {
    let usr = checked_dir(root, "usr", uid)?;
    let rel = Path::new("lib/systemd/system/bluetooth.service");
    let stamp = usr.public_stamp(rel, gid, UNIT_LIMIT)?;
    let parent = checked_dir(root, VENDOR_DIR, uid)?;
    let unit = parent.read(UNIT.as_ref(), UNIT_LIMIT)?.ok_or_else(denied)?;
    if unit.stamp != stamp {
        return Err(denied());
    }
    let command =
        command(std::str::from_utf8(&unit.data).map_err(|_| denied())?).ok_or_else(denied)?;
    let relative = Path::new(command.strip_prefix("/usr/").ok_or_else(denied)?);
    let subdir = relative
        .parent()
        .and_then(Path::to_str)
        .ok_or_else(denied)?;
    let program_dir = checked_dir(&root.join("usr"), subdir, uid)?;
    let usr_fd = openat2(
        CWD,
        root.join("usr"),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let open = |flags| {
        openat2(
            &usr_fd,
            relative,
            flags | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
    };
    // Confirm a regular file before opening it for I/O. Even a fixed path
    // could be replaced with a device node or a FIFO on a broken machine.
    let meta = File::from(open(OFlags::PATH)?).metadata()?;
    if !meta.is_file()
        || meta.uid() != uid
        || meta.gid() != gid
        || meta.nlink() != 1
        || meta.mode() & 0o7777 != 0o755
    {
        return Err(denied());
    }
    let mut file = File::from(open(OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY)?);
    let actual = file.metadata()?;
    if (
        actual.dev(),
        actual.ino(),
        actual.ctime(),
        actual.ctime_nsec(),
    ) != (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
    {
        return Err(denied());
    }
    let mut elf = [0; 20];
    file.read_exact(&mut elf)?;
    if !elf.starts_with(b"\x7FELF\x02\x01\x01") || !matches!(elf[16..20], [2 | 3, 0, 62, 0]) {
        return Err(denied());
    }
    overrides(root, uid)?;
    program_dir.verify()?;
    parent.verify()?;
    usr.verify()?;
    if usr.public_stamp(rel, gid, UNIT_LIMIT)? != stamp {
        return Err(denied());
    }
    let identity = format!(
        "{}:{}:{}:{}:{}",
        proof::version(SystemTarget::BluezExperimental.id(), Some(&unit)),
        meta.dev(),
        meta.ino(),
        meta.ctime(),
        meta.ctime_nsec()
    );
    Ok(Vendor {
        command,
        executable: (meta.dev(), meta.ino()),
        installation: identity,
    })
}

#[cfg(test)]
mod tests;
