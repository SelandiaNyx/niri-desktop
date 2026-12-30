//! One reversible receipt per wallpaper file. The shared history layer has
//! a 512 KiB inline limit, so its original text is a small versioned manifest.
//! At most two private, alternating slots hold the full 4 MiB preimage. Failed
//! saves cannot displace the active backup. No paths come from the manifest.

use super::{EMPTY, LIMIT, View, canonical, conflict, fields::Edits, invalid, parse, text};
use crate::fs_safe::transaction::{Directory, Snapshot};
use niridesk_config::{history::Receipt, proof};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ffi::OsStr, io};

const SLOT_LIMIT: usize = LIMIT + 80;
// Forgetting an old stamp can only disable an old undo. Users with many
// separate output/scene properties still have a fixed history budget.
const MAX_WRITERS: usize = 256;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    second: bool,
    version: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u8,
    archive: Option<Archive>,
    reversible: bool,
    export: bool,
    writers: BTreeMap<String, String>,
}

pub(super) struct Record {
    pub(super) receipt: Receipt,
    info: Manifest,
    pub(super) before: Option<String>,
}

fn slot_name(second: bool) -> &'static OsStr {
    OsStr::new(if second { "second" } else { "first" })
}

fn data<'a>(snapshot: &'a Snapshot, scope: &str) -> io::Result<&'a str> {
    let raw = text(&snapshot.data)?;
    let (id, body) = raw
        .strip_prefix("WP1 ")
        .and_then(|s| s.split_once('\n'))
        .ok_or_else(invalid)?;
    if snapshot.stamp.mode != 0o600 || id != proof::content(scope, Some(body)) {
        return Err(invalid());
    }
    parse(body.as_bytes())?;
    Ok(body)
}

impl Archive {
    fn read(&self, slots: &Directory, scope: &str) -> io::Result<String> {
        let file = slots
            .read(slot_name(self.second), SLOT_LIMIT)?
            .ok_or_else(invalid)?;
        if proof::version(scope, Some(&file)) != self.version {
            return Err(conflict());
        }
        Ok(data(&file, scope)?.to_owned())
    }

    fn save(slots: &Directory, second: bool, scope: &str, raw: &str) -> io::Result<Self> {
        let lock = slots.lock()?;
        let name = slot_name(second);
        let old = slots.read(name, SLOT_LIMIT)?;
        if let Some(file) = &old {
            // Do not overwrite a handwritten or foreign private file.
            data(file, scope)?;
        }
        let content = format!("WP1 {}\n{raw}", proof::content(scope, Some(raw)));
        let image = lock.replace(
            name,
            SLOT_LIMIT,
            old.as_ref(),
            Some((content.as_bytes(), 0o600)),
            |_| Ok(()),
        )?;
        if image
            .as_ref()
            .is_none_or(|file| file.data != content.as_bytes())
        {
            return Err(invalid());
        }
        Ok(Self {
            second,
            version: proof::version(scope, image.as_ref()),
        })
    }
}

impl Record {
    pub(super) fn open(
        view: &View,
        journal: &Directory,
        receipt: Receipt,
        scope: &str,
    ) -> io::Result<Self> {
        let info: Manifest =
            serde_json::from_str(receipt.original().ok_or_else(invalid)?).map_err(|_| invalid())?;
        if info.schema != 1
            || info.writers.is_empty()
            || info.writers.len() > MAX_WRITERS
            || info
                .writers
                .iter()
                .any(|(k, v)| !proof::is_token(k) || !proof::is_token(v))
            || (info.export && info.archive.is_some())
        {
            return Err(invalid());
        }
        let before = info
            .archive
            .as_ref()
            .map(|archive| archive.read(&journal.child(OsStr::new("images"), false, true)?, scope))
            .transpose()?;
        let record = Self {
            receipt,
            info,
            before,
        };
        if record.reversible() {
            // Even a well-formed receipt cannot authorize restoring arbitrary
            // JSON. Rebuild the exact forward bytes from the approved fields.
            let edits = record.edits(view)?;
            record.authorizes(&record, &edits)?;
        }
        Ok(record)
    }

    pub(super) fn edits(&self, view: &View) -> io::Result<Edits> {
        if self.info.export {
            if canonical(&view.values)? != view.raw()? {
                return Err(invalid());
            }
            return Ok(Edits::creation());
        }
        let old = self.before.as_deref().unwrap_or(EMPTY);
        let edits = Edits::between(&parse(old.as_bytes())?, &view.values)?;
        if edits.is_empty() || edits.render(old, old)? != view.raw()? {
            return Err(invalid());
        }
        Ok(edits)
    }

    pub(super) fn same_receipt(&self, other: &Self) -> bool {
        self.receipt == other.receipt && self.before == other.before
    }

    pub(super) fn reversible(&self) -> bool {
        self.info.reversible
    }

    pub(super) fn authorizes(&self, current: &Self, edits: &Edits) -> io::Result<()> {
        if let Some((_, dependency)) = edits.queue_stamps()
            && self.info.writers.get(&dependency) != current.info.writers.get(&dependency)
        {
            return Err(conflict());
        }
        if edits.tags()?.iter().any(|key| {
            current.info.writers.get(key).map(String::as_str) != Some(self.receipt.nonce())
        }) {
            return Err(conflict());
        }
        Ok(())
    }
}

// In addition to exact old leaf bytes, use known last-writer evidence to
// detect a field changed and then changed back. A manual change has no valid
// receipt. It can only be merged by comparing the original touched bytes.
pub(super) fn check_merge(old: &View, live: &View, edits: &Edits) -> io::Result<()> {
    if let Some(active) = &live.record {
        let mut check = edits.tags()?;
        if let Some((_, dependency)) = edits.queue_stamps() {
            check.push(dependency);
        }
        for key in check {
            let initial = old.record.as_ref().and_then(|r| r.info.writers.get(&key));
            if initial != active.info.writers.get(&key) {
                return Err(conflict());
            }
        }
    }
    Ok(())
}

pub(super) struct Pending {
    info: Manifest,
    pub(super) raw: String,
}

impl Pending {
    pub(super) fn prepare(
        live: &View,
        journal: &Directory,
        scope: &str,
        edits: &Edits,
        nonce: &str,
        reversing: bool,
    ) -> io::Result<Self> {
        let prior = live.record.as_ref().map(|r| &r.info);
        let mut writers = prior.map(|p| p.writers.clone()).unwrap_or_default();
        let mut tags = edits.tags()?;
        if let Some((epoch, _)) = edits.queue_stamps() {
            tags.push(epoch);
        }
        if writers.len() + tags.len() > MAX_WRITERS {
            writers.clear();
        }
        for key in tags {
            writers.insert(key, nonce.to_owned());
        }
        let archive = if live.image.is_some() {
            let second = prior
                .and_then(|p| p.archive.as_ref())
                .is_some_and(|a| !a.second);
            let slots = journal.child(OsStr::new("images"), true, true)?;
            Some(Archive::save(&slots, second, scope, live.raw()?)?)
        } else {
            None
        };
        let info = Manifest {
            schema: 1,
            archive,
            reversible: !reversing,
            export: edits.is_export(),
            writers,
        };
        let raw = serde_json::to_string(&info).map_err(|_| invalid())?;
        Ok(Self { info, raw })
    }

    pub(super) fn verify(&self, journal: &Directory, scope: &str, view: &View) -> io::Result<()> {
        journal.verify()?;
        if let Some(archive) = &self.info.archive {
            let slots = journal.child(OsStr::new("images"), false, true)?;
            if archive.read(&slots, scope)? != view.raw()? {
                return Err(conflict());
            }
        }
        Ok(())
    }
}
