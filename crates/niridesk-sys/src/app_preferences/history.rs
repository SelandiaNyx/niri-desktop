//! Bounded, one-step per-application undo and redo. The snapshot contains one
//! record and its separators. It cannot name a path or replace the whole file.
//! Check the exact post-edit record even if the parsed value is unchanged.

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

use super::codec::{MAX_APPS, strict_value};
use crate::json_document::Object;
use super::{AppPreference, PreferenceError as Error, PreferenceKind, UndoStatus};
use crate::managed_file::Image;

const VERSION: u8 = 1;
pub(super) const LIMIT: usize = 5 * 1024 * 1024;

fn fingerprint(text: &str) -> String {
    let mut hex = String::with_capacity(64);
    for byte in digest(&SHA256, text.as_bytes()).as_ref() {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

pub(super) fn filename(id: &str) -> String {
    format!("{}.json", fingerprint(id))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    offset: usize,
    prefix: String,
    suffix: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    version: u8,
    id: String,
    kind: PreferenceKind,
    absent: bool,
    before: Option<String>,
    after_hash: Option<String>,
    file_hash: Option<String>,
    layout: Option<Layout>,
    redo: bool,
}

pub(super) fn json(image: &Option<Image>) -> &str {
    image.as_ref().map_or("{}\n", |i| i.text.as_str())
}

impl Change {
    pub fn create(
        kind: PreferenceKind,
        id: &str,
        from: &Option<Image>,
        to: &Option<Image>,
        redo: bool,
    ) -> Result<Self, Error> {
        let before = Object::parse(json(from), MAX_APPS)?;
        let after = Object::parse(json(to), MAX_APPS)?;
        let layout = if after.get(id).is_none() {
            before
                .removed_layout(id)
                .map(|(offset, prefix, suffix)| Layout {
                    offset,
                    prefix: prefix.into(),
                    suffix: suffix.into(),
                })
        } else {
            None
        };
        Ok(Self {
            version: VERSION,
            id: id.to_owned(),
            kind,
            absent: from.is_none(),
            before: before.get(id).map(str::to_owned),
            after_hash: after.get(id).map(fingerprint),
            file_hash: to.as_ref().map(|i| fingerprint(&i.text)),
            layout,
            redo,
        })
    }

    pub fn image(&self) -> Result<Image, Error> {
        let text = serde_json::to_string(self)?;
        if text.len() > LIMIT {
            return Err(Error::TooLarge);
        }
        Ok(Image { text, mode: 0o600 })
    }

    pub fn status(&self) -> UndoStatus {
        if self.redo {
            UndoStatus::Redo
        } else {
            UndoStatus::Undo
        }
    }

    pub fn checked(
        kind: PreferenceKind,
        id: &str,
        current: &Option<Image>,
        backup: &Option<Image>,
    ) -> Result<Self, Error> {
        let saved = backup.as_ref().ok_or(Error::NoUndo)?;
        if saved.mode != 0o600 {
            return Err(Error::Storage);
        }
        let change: Self = serde_json::from_str(&saved.text)?;
        if change.version != VERSION
            || change.kind != kind
            || change.id != id
            || (change.absent && change.before.is_some())
            || change
                .before
                .as_ref()
                .is_some_and(|s| s.len() > kind.limit())
        {
            return Err(Error::Malformed);
        }
        let now = Object::parse(json(current), MAX_APPS)?;
        if now.get(id).map(fingerprint) != change.after_hash
            || (change.file_hash.is_some() && current.is_none())
        {
            return Err(Error::Conflict);
        }
        // Refuse malformed snapshots, including disallowed launch environment settings.
        strict_value(kind, change.before.as_deref())?;
        Ok(change)
    }

    pub fn restore(
        &self,
        current: &Option<Image>,
    ) -> Result<(Option<String>, AppPreference), Error> {
        let raw = json(current);
        let value = strict_value(self.kind, self.before.as_deref())?;
        let unchanged = self.file_hash == current.as_ref().map(|i| fingerprint(&i.text));
        if unchanged && let (Some(slot), Some(previous)) = (&self.layout, &self.before) {
            // An exact inverse of a removed member must produce a valid object
            // whose deletion yields the same bytes. Never trust a saved offset
            // or permit a forged separator to edit the neighboring application.
            if !raw.is_char_boundary(slot.offset) {
                return Err(Error::Malformed);
            }
            let mut restored = raw.to_owned();
            restored.insert_str(
                slot.offset,
                &format!("{}{previous}{}", slot.prefix, slot.suffix),
            );
            let check = Object::parse(&restored, MAX_APPS)?;
            if check.get(&self.id) != Some(previous.as_str()) || check.set(&self.id, None)? != raw {
                return Err(Error::Malformed);
            }
            return Ok((Some(restored), value));
        }
        // Other applications may have changed. Reinsert by ID, never by an old offset.
        let updated = Object::parse(raw, MAX_APPS)?.set(&self.id, self.before.as_deref())?;
        if unchanged && self.absent && updated == "{}\n" {
            return Ok((None, value));
        }
        Ok((Some(updated), value))
    }
}
