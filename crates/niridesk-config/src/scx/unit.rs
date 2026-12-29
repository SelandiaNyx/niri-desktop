//! Offline compatibility evidence for scx.service and scx_loader.service.
//! Check fixed vendor paths, known execution shapes and Loader properties.
//! No D-Bus activation, --version, shell invocation or unit modification.

use super::{
    Backend, Issue,
    source::{invalid, optional, public_file},
};
use crate::{
    proof,
    unit_paths::{SEARCH_DIRS, VENDOR_DIR, checked_dir, checked_elf},
};
use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

const INTERFACE: &str = "share/dbus-1/interfaces/org.scx.Loader.xml";
const DEFAULTS: &str = "share/scx_loader/config.toml";
// scx-scheds 1.1.5: the packaged command deliberately permits overrides.
// Recognize this literal as data only. The file is not a live-state claim.
const START: &str = "/bin/bash -c 'exec ${SCX_SCHEDULER_OVERRIDE:-$SCX_SCHEDULER} ${SCX_FLAGS_OVERRIDE:-$SCX_FLAGS} '";

fn compatible(text: &str, backend: Backend) -> bool {
    let service = backend == Backend::Service;
    let mut section = "";
    let mut groups = std::collections::BTreeSet::new();
    let mut keys = std::collections::BTreeSet::new();
    if text.contains(['\\', '\r', '\0']) {
        return false;
    }
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with('[') {
            if !matches!(line, "[Unit]" | "[Service]" | "[Install]") || !groups.insert(line) {
                return false;
            }
            section = line;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        if !keys.insert(key) && !matches!(key, "SocketBindDeny" | "SystemCallFilter") {
            return false;
        }
        match (section, key) {
            ("[Unit]", "Description" | "StartLimitIntervalSec" | "StartLimitBurst") => {}
            ("[Unit]", "ConditionPathIsDirectory") if value == "/sys/kernel/sched_ext" => {}
            ("[Install]", "WantedBy") if value == "multi-user.target" => {}
            ("[Service]", "Type") if value == if service { "simple" } else { "dbus" } => {}
            ("[Service]", "ExecStart")
                if value
                    == if service {
                        START
                    } else {
                        "/usr/bin/scx_loader"
                    } => {}
            ("[Service]", "EnvironmentFile") if service && value == "/etc/default/scx" => {}
            ("[Service]", "BusName") if !service && value == "org.scx.Loader" => {}
            ("[Service]", "Restart") if service && value == "on-failure" => {}
            ("[Service]", "StandardError") if service && value == "journal" => {}
            (
                "[Service]",
                "KillSignal"
                | "ProtectSystem"
                | "PrivateTmp"
                | "PrivateMounts"
                | "ProtectKernelModules"
                | "ProtectKernelLogs"
                | "ProtectControlGroups"
                | "LockPersonality"
                | "RestrictRealtime"
                | "ProtectClock"
                | "MemoryDenyWriteExecute"
                | "RestrictAddressFamilies"
                | "SocketBindDeny"
                | "CapabilityBoundingSet"
                | "SystemCallFilter",
            ) if !service => {}
            _ => return false,
        }
    }
    groups.contains("[Unit]")
        && keys.contains("Type")
        && keys.contains("ExecStart")
        && keys.contains(if service {
            "EnvironmentFile"
        } else {
            "BusName"
        })
}

fn overrides(root: &Path, uid: u32, backend: Backend) -> io::Result<()> {
    let unit = backend.unit();
    let dropin = format!("{unit}.d");
    for &rel in SEARCH_DIRS {
        let Some(dir) = optional(checked_dir(root, rel, uid))? else {
            continue;
        };
        for name in [unit, dropin.as_str(), "service.d"] {
            if rel == VENDOR_DIR && name == unit {
                continue;
            }
            let path = root.join(rel).join(name);
            if let Some(meta) = optional(fs::symlink_metadata(&path))? {
                if name.ends_with(".d")
                    && meta.is_dir()
                    && meta.uid() == uid
                    && meta.mode() & 0o022 == 0
                    && fs::read_dir(&path)?.next().is_none()
                {
                    continue;
                }
                return Err(invalid(Issue::Unit));
            }
        }
        dir.verify()?;
    }
    Ok(())
}

pub(super) fn binary(root: &Path, uid: u32, gid: u32, name: &str) -> io::Result<String> {
    let meta = checked_elf(root, uid, gid, &format!("/usr/bin/{name}"))?;
    Ok(format!(
        "{name}:{}:{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.ctime(),
        meta.ctime_nsec()
    ))
}

fn evidence(root: &Path, uid: u32, gid: u32, backend: Backend) -> io::Result<String> {
    let usr = checked_dir(root, "usr", uid)?;
    let unit = backend.unit();
    let file = public_file(
        &usr,
        gid,
        Path::new("lib/systemd/system").join(unit).as_path(),
    )?;
    if !std::str::from_utf8(&file.data).is_ok_and(|text| compatible(text, backend)) {
        return Err(invalid(Issue::Unit));
    }
    overrides(root, uid, backend)?;
    let mut signature = proof::version(unit, Some(&file));
    if backend == Backend::Service {
        // Standard Arch layout. Never traverse /bin itself; check its
        // destination and the fixed /usr/bin ELF independently.
        let link = root.join("bin");
        let meta = fs::symlink_metadata(&link)?;
        if !meta.is_symlink()
            || meta.uid() != uid
            || !matches!(fs::read_link(&link)?.to_str(), Some("usr/bin" | "/usr/bin"))
        {
            return Err(invalid(Issue::Unit));
        }
        signature.push_str(&binary(root, uid, gid, "bash")?);
    } else {
        signature.push_str(&binary(root, uid, gid, "scx_loader")?);
        // Distinguish the Loader schema with default_sched support from
        // incompatible legacy packages without claiming an exact version.
        let xml = public_file(&usr, gid, Path::new(INTERFACE))?;
        let text = std::str::from_utf8(&xml.data).map_err(|_| invalid(Issue::Unit))?;
        for item in [
            r#"<interface name="org.scx.Loader">"#,
            r#"<property name="DefaultScheduler" type="s" access="read"/>"#,
            r#"<property name="DefaultMode" type="u" access="read"/>"#,
            r#"<property name="SupportedSchedulers" type="as" access="read"/>"#,
        ] {
            if text.lines().filter(|line| line.trim() == item).count() != 1 {
                return Err(invalid(Issue::Unit));
            }
        }
        signature.push_str(&proof::version(INTERFACE, Some(&xml)));
    }
    usr.verify()?;
    Ok(signature)
}

pub(super) fn installation(
    root: &Path,
    uid: u32,
    gid: u32,
    backend: Backend,
) -> io::Result<String> {
    evidence(root, uid, gid, backend).map_err(|_| invalid(Issue::Unit))
}

/// Distinguish an installed vendor-only Loader from an absent local file.
/// The defaults themselves are never opened or offered as an editable copy.
pub fn vendor_loader(root: &Path, uid: u32, gid: u32) -> bool {
    let Ok(usr) = checked_dir(root, "usr", uid) else {
        return false;
    };
    [DEFAULTS, "share/scx_loader.toml"]
        .into_iter()
        .any(|name| usr.public_stamp(Path::new(name), gid, super::LIMIT).is_ok())
        && installation(root, uid, gid, Backend::Loader).is_ok()
}
