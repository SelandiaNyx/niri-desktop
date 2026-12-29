//! Typed user preference for night-light.json. Only the enabled flag and
//! target Kelvin can be edited here. Preserve user schedules and extensions.
//! This worker-only API cannot alter a display or signal an active session.

use super::{Document, File};
use crate::apps_and_store::MigratedNightLightState as State;
use std::{
    io::{self, ErrorKind},
    path::Path,
};

#[derive(Clone)]
pub struct NightLightDocument {
    current: Document,
    values: State,
    undo: Option<State>,
}

fn decode(text: &str) -> io::Result<State> {
    serde_json::from_str(text).map_err(|_| ErrorKind::InvalidData.into())
}

fn previous(doc: &Document) -> Option<State> {
    let original = doc.undo_preview()?;
    // The underlying file also defines schedule keys. An older or replaced
    // receipt must never grant these controls authority to change a schedule.
    if !doc.undo_changes_only(&["enabled", "kelvin"]) {
        return None;
    }
    decode(original).ok()
}

impl NightLightDocument {
    pub fn open_in(root: &Path) -> io::Result<Self> {
        Self::decode(Document::open_in(root, File::NightLight)?)
    }

    fn decode(current: Document) -> io::Result<Self> {
        let values = decode(current.raw())?;
        let undo = previous(&current);
        Ok(Self {
            current,
            values,
            undo,
        })
    }

    pub fn values(&self) -> State {
        self.values
    }

    /// Exact revision used by a scene's readback, including replacement
    /// with identical bytes while the review sheet remained open.
    pub fn revision(&self) -> [u8; 32] {
        self.current.revision()
    }

    pub fn check_current(&self) -> io::Result<()> {
        self.current.check_current()
    }

    pub fn undo_preview(&self) -> Option<State> {
        self.undo
    }

    /// None means that this action does not control that setting. An
    /// already satisfied request still checks the original file revision.
    pub fn set(&self, enabled: Option<bool>, kelvin: Option<u16>) -> io::Result<Self> {
        let mut fields = Vec::new();
        if let Some(enabled) = enabled
            && enabled != self.values.enabled
        {
            fields.push(("enabled", enabled.to_string()));
        }
        if let Some(kelvin) = kelvin {
            if !(2500..=6500).contains(&kelvin) {
                return Err(ErrorKind::InvalidInput.into());
            }
            if kelvin != self.values.kelvin {
                fields.push(("kelvin", kelvin.to_string()));
            }
        }
        Self::decode(self.current.patch(&fields)?)
    }

    pub fn undo(&self) -> io::Result<Self> {
        self.undo.ok_or(ErrorKind::NotFound)?;
        Self::decode(self.current.undo()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::fs;

    #[test]
    fn a_switch_never_rewrites_kelvin_or_schedule_and_a_stale_sheet_cannot_revert_it() {
        let root = SocketWorkspace::new().unwrap();
        let path = root.join("night-light.json");
        let raw = "{ \"enabled\" : false, \"kelvin\": 3800,\"schedule\":true, \"start_hour\":17, \"extra\":[1,2] }\r\n";
        fs::write(&path, raw).unwrap();
        let sheet = NightLightDocument::open_in(&root).unwrap();
        let on = sheet.set(Some(true), None).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            raw.replace("false", "true")
        );
        assert_eq!(on.values().kelvin, 3800);
        assert_eq!(on.undo_preview(), Some(sheet.values()));
        assert_eq!(
            sheet.set(None, Some(5000)).err().unwrap().kind(),
            ErrorKind::AlreadyExists
        );
        assert!(on.set(Some(false), Some(1)).is_err());
        on.check_current().unwrap();
        assert_eq!(on.undo().unwrap().values(), sheet.values());
        assert_eq!(fs::read_to_string(path).unwrap(), raw);
    }

    #[test]
    fn rollback_never_expands_to_borrow_schedule_authority() {
        let root = SocketWorkspace::new().unwrap();
        Document::open_in(&root, File::NightLight)
            .unwrap()
            .patch(&[("end_hour", "9".into())])
            .unwrap();
        let doc = NightLightDocument::open_in(&root).unwrap();
        assert_eq!(doc.values().end_hour, 9);
        assert!(doc.undo_preview().is_none());
        assert!(doc.undo().is_err());
        assert_eq!(
            doc.set(None, Some(2600))
                .unwrap()
                .undo()
                .unwrap()
                .values()
                .end_hour,
            9
        );
    }
}
