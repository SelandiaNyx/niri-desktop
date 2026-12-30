//! A reversible, opt-in schedule for local Niri configuration archives only.
//! Reuse the preference journal and patch individual JSON keys. A bad schedule
//! cannot reset power timers, Snapper policies, manual backups or the desktop.

use super::{Document, File, fields};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, ErrorKind},
    path::Path,
};

pub(super) const FIELDS: &[&str] = &[
    "frequency",
    "hour",
    "minute",
    "weekday",
    "keep",
    "max_days",
    "changes_only",
];

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotFrequency {
    #[default]
    Disabled,
    Hourly,
    Daily,
    Weekly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapshotSchedule {
    pub frequency: SnapshotFrequency,
    pub hour: u8,
    pub minute: u8,
    /// ISO weekday, Monday is 1.
    pub weekday: u8,
    pub keep: u16,
    /// Zero disables only the age limit. Count remains bounded.
    pub max_days: u16,
    pub changes_only: bool,
}

impl Default for SnapshotSchedule {
    fn default() -> Self {
        Self {
            frequency: SnapshotFrequency::Disabled,
            hour: 12,
            minute: 0,
            weekday: 1,
            keep: 14,
            max_days: 30,
            changes_only: true,
        }
    }
}

impl SnapshotSchedule {
    pub const MAX_COUNT: u16 = 90;
    pub const MAX_DAYS: u16 = 3650;
    pub fn enabled(self) -> bool {
        self.frequency != SnapshotFrequency::Disabled
    }
    pub fn valid(self) -> bool {
        self.hour < 24
            && self.minute < 60
            && (1..=7).contains(&self.weekday)
            && (1..=Self::MAX_COUNT).contains(&self.keep)
            && self.max_days <= Self::MAX_DAYS
    }
}

pub(super) fn decode(text: &str) -> io::Result<SnapshotSchedule> {
    let policy: SnapshotSchedule =
        serde_json::from_str(text).map_err(|_| ErrorKind::InvalidData)?;
    if !policy.valid() {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(policy)
}

#[derive(Clone)]
pub struct SnapshotScheduleDocument {
    doc: Document,
    values: SnapshotSchedule,
    undo: Option<SnapshotSchedule>,
}

impl SnapshotScheduleDocument {
    pub const FILENAME: &'static str = "snapshot-schedule.json";
    pub fn open_in(root: &Path) -> io::Result<Self> {
        Self::from_doc(Document::open_in(root, File::Snapshots)?)
    }

    fn from_doc(doc: Document) -> io::Result<Self> {
        let read = |text: &str| decode(&fields::known(File::Snapshots, text)?);
        let values = read(doc.raw())?;
        let undo = doc
            .undo_preview()
            .filter(|_| doc.undo_changes_only(FIELDS))
            .and_then(|text| read(text).ok());
        Ok(Self { doc, values, undo })
    }

    pub fn values(&self) -> SnapshotSchedule {
        self.values
    }
    pub fn undo_preview(&self) -> Option<SnapshotSchedule> {
        self.undo
    }
    pub(crate) fn ensure_current(&self, root: &Path) -> io::Result<()> {
        if root != self.doc.root {
            return Err(ErrorKind::AlreadyExists.into());
        }
        self.doc.check_current()
    }
    // A freshly enabled or restored schedule starts at the next slot. Never
    // treat hours before the user gave consent as missed work.
    pub(crate) fn enabled_after(&self) -> Option<i64> {
        self.doc.snapshot.as_ref().map(|image| image.stamp.ctime.0)
    }

    pub fn save(&self, values: SnapshotSchedule) -> io::Result<Self> {
        if !values.valid() {
            return Err(ErrorKind::InvalidInput.into());
        }
        if values == self.values {
            self.doc.check_current()?;
            return Ok(self.clone());
        }
        let raw = serde_json::to_value(values)?;
        let changes = FIELDS
            .iter()
            .map(|&key| (key, raw[key].to_string()))
            .collect::<Vec<_>>();
        Self::from_doc(self.doc.patch(&changes)?)
    }

    pub fn undo(&self) -> io::Result<Self> {
        self.undo.ok_or(ErrorKind::NotFound)?;
        Self::from_doc(self.doc.undo()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::fs;

    #[test]
    fn schedule_only_updates_reviewed_fields_and_exact_undo() {
        let root = SocketWorkspace::new().unwrap();
        let path = root.join(SnapshotScheduleDocument::FILENAME);
        let old = "{\"other\":[1.200,999999999999999999999999], \"minute\":31}\n";
        fs::write(&path, old).unwrap();
        let doc = SnapshotScheduleDocument::open_in(&root).unwrap();
        let plan = SnapshotSchedule {
            frequency: SnapshotFrequency::Weekly,
            weekday: 7,
            keep: 4,
            ..doc.values()
        };
        let next = doc.save(plan).unwrap();
        assert_eq!(next.values().minute, 31);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("[1.200,999999999999999999999999]")
        );
        assert_eq!(next.undo_preview(), Some(doc.values()));
        assert!(doc.save(plan).is_err());
        assert_eq!(next.undo().unwrap().values(), doc.values());
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
    }

    #[test]
    fn untrusted_schedule_is_inert_and_first_save_can_be_removed() {
        let root = SocketWorkspace::new().unwrap();
        let path = root.join(SnapshotScheduleDocument::FILENAME);
        let doc = SnapshotScheduleDocument::open_in(&root).unwrap();
        assert!(!doc.values().enabled());
        assert!(!path.exists());
        let mut plan = doc.values();
        plan.keep = 0;
        assert!(doc.save(plan).is_err());
        plan.keep = 90;
        plan.frequency = SnapshotFrequency::Hourly;
        let saved = doc.save(plan).unwrap();
        assert!(saved.enabled_after().is_some());
        saved.undo().unwrap();
        assert!(!path.exists());
        for bad in [
            r#"{"hour":24}"#,
            r#"{"minute":60}"#,
            r#"{"weekday":0}"#,
            r#"{"keep":91}"#,
            r#"{"max_days":3651}"#,
            r#"{"frequency":"soon"}"#,
            r#"{"keep":1,"k\u0065ep":2}"#,
        ] {
            fs::write(&path, bad).unwrap();
            assert!(SnapshotScheduleDocument::open_in(&root).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
    }
}
