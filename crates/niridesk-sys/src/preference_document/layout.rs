//! Worker-only editor for rail-layout.json. Every mutation belongs to the
//! reviewed byte snapshot. Clock, visibility and ordering changes never
//! serialize the capsule list. Each capsule edit replaces only its changed settings.
//! Does not resolve files, execute probes, or change the output preference.

use super::{Document, File};
use crate::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_DECLARATIVE_CAPSULES, RailLayoutConfig,
    is_valid_systemd_unit, is_valid_thermal_zone_query,
    json_document::{Array, Object},
};
use std::{
    io::{self, ErrorKind},
    path::{Component, Path},
};

pub(super) const FIELDS: &[&str] = &[
    "clock_format",
    "show_lunar_in_clock",
    "show_workspaces",
    "show_running_apps",
    "show_media_capsule",
    "show_activity_dots",
    "show_tray",
    "show_wireless_battery",
    "show_perf_button",
    "show_ai_button",
    "end_controls_order",
    "capsules",
];

// These checks match the runtime's syntactic bounds. Presence of a device,
// socket, unit or file is *not* required for editing an unrelated switch.
// Runtime probes recheck their own file roots, access and hardware limits.
fn valid_probe(capsule: &DeclarativeStatusCapsule) -> bool {
    match &capsule.probe {
        DeclarativeProbeKind::SystemdUnit { unit, .. } => is_valid_systemd_unit(unit),
        DeclarativeProbeKind::LocalTcpPort { port } => *port != 0,
        DeclarativeProbeKind::SysfsThermal { zone_name, .. } => {
            is_valid_thermal_zone_query(zone_name)
        }
        DeclarativeProbeKind::FileText { path, .. } => {
            let target = Path::new(path);
            path.len() <= 256
                && !crate::passkey::has_control_or_bidi(path)
                && target.is_absolute()
                && !target.components().any(|part| part == Component::ParentDir)
        }
    }
}

fn valid(value: &RailLayoutConfig) -> bool {
    value.capsules.len() <= MAX_DECLARATIVE_CAPSULES
        && value == &value.sanitized()
        && value.capsules.iter().all(valid_probe)
}

pub(super) fn decode(text: &str) -> io::Result<RailLayoutConfig> {
    if text.len() > 128 * 1024 {
        return Err(ErrorKind::FileTooLarge.into());
    }
    let config: RailLayoutConfig =
        serde_json::from_str(text).map_err(|_| ErrorKind::InvalidData)?;
    if !valid(&config) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(config)
}

// Stable IDs identify retained records. Do not rebuild records from the
// schema, which would discard fields introduced by another editor. Deletions
// run backwards so earlier byte indices are still valid. Existing capsules
// keep their identity and probe parameters. New entries require a new ID.
fn capsules(
    text: &str,
    before: &[DeclarativeStatusCapsule],
    desired: &[DeclarativeStatusCapsule],
) -> io::Result<String> {
    let mut raw = Object::parse(text, 4096)?
        .get("capsules")
        .unwrap_or("[]")
        .to_owned();
    let mut retained = Vec::new();
    for (i, old) in before.iter().enumerate().rev() {
        let list = Array::parse(&raw, MAX_DECLARATIVE_CAPSULES)?;
        let Some(next) = desired.iter().find(|item| item.id == old.id) else {
            raw = list.set(i, None)?;
            continue;
        };
        retained.push(&old.id);
        if next != old {
            let allowed = DeclarativeStatusCapsule {
                enabled: next.enabled,
                interval_secs: next.interval_secs,
                hide_when_inactive: next.hide_when_inactive,
                ..old.clone()
            };
            if &allowed != next {
                return Err(ErrorKind::InvalidInput.into());
            }
            let mut updated = list.get(i).ok_or(ErrorKind::InvalidData)?.to_owned();
            for (key, changed, value) in [
                (
                    "enabled",
                    old.enabled != next.enabled,
                    next.enabled.to_string(),
                ),
                (
                    "interval_secs",
                    old.interval_secs != next.interval_secs,
                    next.interval_secs.to_string(),
                ),
                (
                    "hide_when_inactive",
                    old.hide_when_inactive != next.hide_when_inactive,
                    next.hide_when_inactive.to_string(),
                ),
            ] {
                if changed {
                    updated = Object::parse(&updated, 4096)?.set(key, Some(&value))?;
                }
            }
            raw = list.set(i, Some(&updated))?;
        }
    }
    retained.reverse();
    for (index, next) in desired.iter().enumerate() {
        if let Some(id) = retained.get(index) {
            if *id != &next.id {
                return Err(ErrorKind::InvalidInput.into());
            }
        } else {
            raw = Array::parse(&raw, MAX_DECLARATIVE_CAPSULES)?
                .set(index, Some(&serde_json::to_string(next)?))?;
        }
    }
    Ok(raw)
}

fn changes(
    raw: &str,
    before: &RailLayoutConfig,
    desired: &RailLayoutConfig,
) -> io::Result<Vec<(&'static str, String)>> {
    if !valid(desired) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut edits = Vec::new();
    macro_rules! compare {
        ($($field:ident),*) => { $(
            if before.$field != desired.$field {
                edits.push((stringify!($field),serde_json::to_string(&desired.$field)?));
            }
        )* };
    }
    compare!(
        clock_format,
        show_lunar_in_clock,
        show_workspaces,
        show_running_apps,
        show_media_capsule,
        show_activity_dots,
        show_tray,
        show_wireless_battery,
        show_perf_button,
        show_ai_button,
        end_controls_order
    );
    if before.capsules != desired.capsules {
        edits.push((
            "capsules",
            capsules(raw, &before.capsules, &desired.capsules)?,
        ));
    }
    Ok(edits)
}

#[derive(Clone)]
pub struct RailLayoutDocument {
    current: Document,
    value: RailLayoutConfig,
    undo: Option<RailLayoutConfig>,
}

impl RailLayoutDocument {
    pub fn open_in(root: &Path) -> io::Result<Self> {
        Self::open(Document::open_in(root, File::RailLayout)?)
    }

    fn open(current: Document) -> io::Result<Self> {
        let value = decode(current.raw())?;
        // In addition to the file receipt, replay the exact allowed capsule
        // operation. A rewrite of a retained record is not an eligible undo.
        let undo = current.undo_preview().and_then(|source| {
            let original = decode(source).ok()?;
            let edits = changes(source, &original, &value).ok()?;
            let replay = super::fields::render(File::RailLayout, source, &edits).ok()?;
            (replay == current.raw()).then_some(original)
        });
        Ok(Self {
            current,
            value,
            undo,
        })
    }

    pub fn value(&self) -> &RailLayoutConfig {
        &self.value
    }
    pub fn revision(&self) -> [u8; 32] {
        self.current.revision()
    }
    pub fn check_current(&self) -> io::Result<()> {
        self.current.check_current()
    }
    pub fn undo_preview(&self) -> Option<&RailLayoutConfig> {
        self.undo.as_ref()
    }
    pub fn set(&self, next: &RailLayoutConfig) -> io::Result<Self> {
        let edits = changes(self.current.raw(), &self.value, next)?;
        Self::open(self.current.patch(&edits)?)
    }
    pub fn undo(&self) -> io::Result<Self> {
        self.undo_preview().ok_or(ErrorKind::NotFound)?;
        Self::open(self.current.undo()?)
    }
}

#[cfg(test)]
mod tests;
