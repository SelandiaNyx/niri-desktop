//! Read-only recognition of the old single-row boot template. A validated
//! statement is a warning about future writes, never evidence of a current
//! threshold. Ignore comments and never reveal arbitrary source text.

use super::super::journal::read_legacy;
use crate::fs_safe::transaction::Directory;
use niridesk_config::charge::{Key, percentage};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Legacy {
    None,
    Rule { name: String, end: u8 },
    Unknown,
}

pub(super) fn inspect() -> Legacy {
    let path = "tmpfiles.d/98-niridesk-battery-threshold.conf";
    let text = Directory::open(Path::new("/etc"), 0).and_then(|etc| read_legacy(&etc, 0, path));
    match text {
        Ok(None) => Legacy::None,
        Ok(Some(text)) => parse(&text),
        Err(_) => Legacy::Unknown,
    }
}

pub(super) fn parse(text: &str) -> Legacy {
    let mut lines = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
    let Some(line) = lines.next() else {
        return Legacy::None;
    };
    if lines.next().is_some() {
        return Legacy::Unknown;
    }
    let Some((tail, value)) = line
        .strip_prefix("w- /sys/class/power_supply/")
        .and_then(|v| v.split_once(" - - - - "))
    else {
        return Legacy::Unknown;
    };
    let Some((slot, attr)) = tail.split_once('/') else {
        return Legacy::Unknown;
    };
    let Some(key) = Key::new(slot) else {
        return Legacy::Unknown;
    };
    let Some(end) = percentage(value).filter(|v| *v >= 50) else {
        return Legacy::Unknown;
    };
    if !matches!(
        attr,
        "charge_control_end_threshold" | "charge_stop_threshold"
    ) {
        return Legacy::Unknown;
    }
    Legacy::Rule {
        name: key.name().into(),
        end,
    }
}
