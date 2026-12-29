//! Only the installed system vendor unit and its single, argument-free,
//! regular root-owned daemon are eligible. Never load or start a unit.
//! The unprivileged caller also checks the running manager's view over
//! D-Bus. The file helper links no D-Bus client and rechecks these proofs.

use super::runtime;
use crate::{
    SystemTarget, proof,
    unit_paths::{SEARCH_DIRS, VENDOR_DIR, checked_dir, checked_elf},
};
use niridesk_fs::transaction::{Snapshot, Stamp};
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub const UNIT: &str = "bluetooth.service";
pub const VENDOR: &str = "/usr/lib/systemd/system/bluetooth.service";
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
    let meta = checked_elf(root, uid, gid, command)?;
    overrides(root, uid)?;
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
