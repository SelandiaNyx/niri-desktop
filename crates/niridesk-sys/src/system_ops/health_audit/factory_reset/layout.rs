//! Desktop layout reset and its one-step recovery. Keep compatibility
//! with prior complete generated documents only when a full native replay
//! succeeds. A new receipt contains just changed fields or their spans.
//! A receipt never provides commands, include paths or output rules.

use super::{FactoryStatus as Status, LIMIT, invalid, prepare::show};
use crate::{DesktopSettingsKdl, system_ops::kdl_and_prefs::leaf::factory};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io;

// Preserve the outer journal so a corrupt layout receipt cannot prevent
// reviewing other preferences. Older readers fail closed on this prefix:
// it cannot round-trip as a generated desktop document.
const PREFIX: &str = "layout-fields-v2\n";

#[derive(Serialize, Deserialize)]
enum Receipt {
    Generated(Map<String, Value>),
    Fields(Vec<factory::Splice>),
}

pub(super) struct Projection {
    pub next: String,
    pub diff: String,
    pub backup: String,
}

pub(super) fn legacy(record: &str) -> bool {
    !record.starts_with(PREFIX)
}

fn generated(text: &str) -> Option<DesktopSettingsKdl> {
    if !factory::managed(text) {
        return None;
    }
    let original = DesktopSettingsKdl::parse_kdl(text);
    (original.render_kdl().ok()? == text).then_some(original)
}

fn native(
    mut original: DesktopSettingsKdl,
    undo: bool,
    diff: &mut String,
) -> io::Result<(String, Receipt)> {
    // Remove startup arguments before even constructing a JSON value.
    // They stay in memory only to render the current candidate in place.
    let commands = std::mem::take(&mut original.startup_commands);
    let mut default = DesktopSettingsKdl::default();
    let before = serde_json::to_value(original)?;
    let after = serde_json::to_value(&default)?;
    let mut changed = Map::new();
    for (key, old) in before.as_object().ok_or_else(invalid)? {
        if old == &after[key] {
            continue;
        }
        if key == "startup_commands" {
            return Err(invalid());
        }
        changed.insert(key.clone(), old.clone());
        show(undo, diff, key, &old.to_string(), &after[key].to_string());
    }
    default.startup_commands = commands;
    let next = default.render_kdl().map_err(|_| invalid())?;
    Ok((next, Receipt::Generated(changed)))
}

fn project(text: &str, undo: bool) -> io::Result<Projection> {
    let mut diff = String::new();
    let (next, receipt) = if let Some(original) = generated(text) {
        native(original, undo, &mut diff)?
    } else {
        let reset = factory::project(text).map_err(|_| invalid())?;
        for (key, old, new) in reset.fields {
            show(undo, &mut diff, key, &old, &new);
        }
        (reset.proposal, Receipt::Fields(reset.edits))
    };
    let backup = format!("{PREFIX}{}", serde_json::to_string(&receipt)?);
    if backup.len() > LIMIT || next.len() > LIMIT {
        return Err(invalid());
    }
    Ok(Projection { next, diff, backup })
}

fn recover(current: &str, record: &str) -> io::Result<String> {
    let Some(payload) = record.strip_prefix(PREFIX) else {
        // A pre-migration snapshot is never a source of arbitrary text,
        // even when the new parser happens to support part of that text.
        generated(record).ok_or_else(invalid)?;
        return Ok(record.to_owned());
    };
    match serde_json::from_str(payload)? {
        Receipt::Fields(edits) => factory::restore(current, &edits).map_err(|_| invalid()),
        Receipt::Generated(fields) => {
            let mut desktop = generated(current).ok_or_else(invalid)?;
            let commands = std::mem::take(&mut desktop.startup_commands);
            let mut data = serde_json::to_value(desktop)?;
            for (key, value) in fields {
                if key == "startup_commands" {
                    return Err(invalid());
                }
                *data.get_mut(key).ok_or_else(invalid)? = value;
            }
            let mut previous: DesktopSettingsKdl = serde_json::from_value(data)?;
            previous.startup_commands = commands;
            previous.render_kdl().map_err(|_| invalid())
        }
    }
}

pub(super) fn prepare(current: &str, record: Option<&str>) -> Result<Projection, Status> {
    let Some(record) = record else {
        let reset = project(current, false).map_err(|_| Status::Protected)?;
        if reset.next == current {
            return Err(Status::Current);
        }
        if reset.diff.is_empty() {
            return Err(Status::Protected);
        }
        // Ensure the sparse receipt is sufficient before publishing a
        // single byte. Undo performs the independent forward check below.
        if recover(&reset.next, &reset.backup).as_deref().ok() != Some(current) {
            return Err(Status::Protected);
        }
        return Ok(reset);
    };
    let prior = recover(current, record).map_err(|_| Status::Superseded)?;
    if prior.len() > LIMIT || prior == current {
        return Err(Status::Superseded);
    }
    // Regenerate the entire forward plan. Byte equality of the resulting
    // document protects even adjacent, opaque instructions. Exact equality
    // of the inverse additionally rejects forged offsets or hidden values.
    let mut replay = project(&prior, true).map_err(|_| Status::Superseded)?;
    if replay.next != current
        || replay.diff.is_empty()
        || !legacy(record) && replay.backup != record
    {
        return Err(Status::Superseded);
    }
    replay.next = prior;
    Ok(replay)
}
