//! The old udev and ACPI files are deliberately read-only. Only exact
//! historical statements identify a model-wide preference. No commented
//! lines, partial matches or unrelated rules are counted. This says nothing
//! about whether udev loaded a file or which policy currently wins.

use super::Field;
use crate::fs_safe::transaction::Directory;
use std::{collections::BTreeSet, io, path::Path};

const CONTROL: &str = "udev/rules.d/66-niridesk-usb-no-autosuspend.rules";
const WAKEUP: &str = "udev/rules.d/67-niridesk-usb-wakeup.rules";
const ACPI: &str = "tmpfiles.d/98-niridesk-acpi-wakeup.conf";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Legacy {
    None,
    Present,
    Unknown,
}

#[cfg(test)]
use super::super::journal::LEGACY_LIMIT as LIMIT;
use super::super::journal::read_legacy as read;

fn file(path: &str) -> io::Result<Option<String>> {
    read(&Directory::open(Path::new("/etc"), 0)?, 0, path)
}

fn data(raw: &str) -> impl Iterator<Item = &str> {
    raw.lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
}

pub(crate) fn acpi() -> Legacy {
    match file(ACPI) {
        Ok(None) => Legacy::None,
        Ok(Some(raw)) => acpi_status(&raw),
        Err(_) => Legacy::Unknown,
    }
}

fn acpi_status(raw: &str) -> Legacy {
    let mut seen = false;
    for line in data(raw) {
        let Some(id) = line.strip_prefix("w- /proc/acpi/wakeup - - - - ") else {
            return Legacy::Unknown;
        };
        if !(2..=6).contains(&id.len())
            || !id
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return Legacy::Unknown;
        }
        seen = true;
    }
    if seen { Legacy::Present } else { Legacy::None }
}

pub(super) struct Rules(Option<BTreeSet<(u16, u16)>>);

impl Rules {
    pub(super) fn load(field: Field) -> Self {
        match file(match field {
            Field::Control => CONTROL,
            Field::Wakeup => WAKEUP,
        }) {
            Ok(None) => Self(Some(BTreeSet::new())),
            Ok(Some(text)) => Self::parse(field, &text),
            Err(_) => Self(None),
        }
    }

    fn parse(field: Field, raw: &str) -> Self {
        let mut pairs = BTreeSet::new();
        for line in data(raw) {
            let Some(ids) = pair(line, field) else {
                return Self(None);
            };
            pairs.insert(ids);
        }
        Self(Some(pairs))
    }

    pub(super) fn for_model(&self, ids: Option<(u16, u16)>) -> Legacy {
        match (&self.0, ids) {
            (Some(pairs), Some(pair)) if pairs.contains(&pair) => Legacy::Present,
            (Some(pairs), _) if pairs.is_empty() => Legacy::None,
            (Some(_), Some(_)) => Legacy::None,
            _ => Legacy::Unknown,
        }
    }

    pub(super) fn summary(&self) -> Legacy {
        match &self.0 {
            None => Legacy::Unknown,
            Some(pairs) if pairs.is_empty() => Legacy::None,
            Some(_) => Legacy::Present,
        }
    }
}

fn pair(line: &str, field: Field) -> Option<(u16, u16)> {
    let body =
        line.strip_prefix("ACTION==\"add|change\", SUBSYSTEM==\"usb\", ATTR{idVendor}==\"")?;
    let (v, rest) = body.split_once("\", ATTR{idProduct}==\"")?;
    let p = rest.strip_suffix(match field {
        Field::Control => "\", ATTR{power/control}=\"on\", ATTR{power/autosuspend}=\"-1\"",
        Field::Wakeup => "\", ATTR{power/wakeup}=\"disabled\"",
    })?;
    let id = |s: &str| {
        if s.len() != 4
            || !s
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return None;
        }
        u16::from_str_radix(s, 16).ok()
    };
    Some((id(v)?, id(p)?))
}

#[cfg(test)]
mod tests;
