//! Resolve kernel class links by parent topology before reading any charge
//! property. Mirrors the supply module's passive HID/Bluetooth exclusions.
//! The privileged path additionally forbids arbitrary redirects, mount
//! crossings and ambiguous, unscoped sources with no known system parent.

use super::Class;
use crate::sysfs::{DIR, DIRECT, denied};
use rustix::fs::{Mode, OFlags, openat2, readlinkat};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, ErrorKind},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path},
};

pub(super) struct Supply {
    pub dir: File,
    pub scope: Option<String>,
    pub present: Option<String>,
}

impl Class {
    pub(super) fn supply(&self, name: &OsStr) -> io::Result<Option<Supply>> {
        let link = readlinkat(&self.entries, name, Vec::new())?;
        let tail = link
            .to_bytes()
            .strip_prefix(b"../../devices/")
            .ok_or_else(denied)?;
        let tail = Path::new(OsStr::from_bytes(tail));
        if tail.components().count() > 32
            || !tail.components().all(|c| matches!(c, Component::Normal(_)))
            || tail.file_name() != Some(name)
            || tail.parent().and_then(Path::file_name) != Some(OsStr::new("power_supply"))
        {
            return Err(denied());
        }
        let target = Path::new("devices").join(tail);
        let open = |path: &Path| -> io::Result<File> {
            let file = File::from(openat2(
                &self.kernel.sys,
                path,
                DIR | OFlags::PATH,
                Mode::empty(),
                DIRECT,
            )?);
            let meta = file.metadata()?;
            if meta.uid() != self.kernel.uid || meta.mode() & 0o022 != 0 {
                return Err(denied());
            }
            Ok(file)
        };
        let dir = open(&target)?;
        // Do not read e.g. charge_type or capacity on a wireless input.
        // Bus names come from kernel links, not device names or vendor IDs.
        let mut system_parent = false;
        for path in target
            .ancestors()
            .skip(2)
            .take_while(|p| *p != Path::new("devices"))
        {
            let parent = open(path)?;
            let bus = match readlinkat(&parent, "subsystem", Vec::new()) {
                Ok(value) => value,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(e) => return Err(e.into()),
            };
            let bus = Path::new(OsStr::from_bytes(bus.to_bytes()))
                .file_name()
                .ok_or_else(denied)?;
            match bus.as_bytes() {
                b"hid" | b"bluetooth" | b"usb" | b"usb-serial" | b"input" => return Ok(None),
                b"acpi" | b"platform" | b"i2c" | b"spi" | b"smbus" => system_parent = true,
                _ => (),
            }
        }
        let kind = self.optional(&dir, "type")?.ok_or_else(denied)?;
        if kind.is_empty() || kind.chars().any(char::is_control) {
            return Err(denied());
        }
        if kind != "Battery" {
            return Ok(None);
        }
        let scope = self.optional(&dir, "scope")?;
        match scope.as_deref() {
            Some("Device") => return Ok(None),
            Some("System") => (),
            None if system_parent => (),
            _ => return Err(denied()),
        }
        let present = self.optional(&dir, "present")?;
        match present.as_deref() {
            Some("0") => return Ok(None),
            Some("1") | None => (),
            _ => return Err(denied()),
        }
        Ok(Some(Supply {
            dir,
            scope,
            present,
        }))
    }

    /// Some drivers export neither charge_type nor charge_types. Treat
    /// an access error on an existing file as uncertainty, not absence.
    pub(super) fn attribute(&self, dir: &File, leaf: &'static str) -> io::Result<Option<File>> {
        match self.kernel.node(dir, leaf, false) {
            Ok(file) => Ok(Some(file)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn optional(&self, dir: &File, leaf: &'static str) -> io::Result<Option<String>> {
        self.attribute(dir, leaf)?
            .as_ref()
            .map(crate::sysfs::bytes)
            .transpose()
    }
}
