//! Worker-only read, patch and undo of the rail's output choice in
//! rail-placement.json. This does not edit module order or touch a live
//! renderer. Keep a disconnected monitor exactly as selected until edited.

use super::{Document, File};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, ErrorKind},
    path::Path,
};

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RailPlacement {
    /// The first available output in the Stage registry. Stable across focus changes.
    #[default]
    Primary,
    Focused,
    All,
    Output(String),
}

impl RailPlacement {
    /// Match Stage's exact connector limit. A truncated or normalized string
    /// may select a different output, so reject it instead of repairing it.
    pub fn valid_connector(name: &str) -> bool {
        !name.is_empty()
            && name.chars().count() <= 64
            && name.trim() == name
            && !name.contains("  ")
            && !name.chars().any(|c| {
                c.is_control()
                    || (c.is_whitespace() && c != ' ')
                    || crate::text_sanitize::is_bidi_or_invisible_format(c)
            })
    }

    fn validate(&self) -> io::Result<()> {
        if matches!(self,Self::Output(name) if !Self::valid_connector(name)) {
            return Err(ErrorKind::InvalidInput.into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    placement: RailPlacement,
}

pub(super) fn decode(text: &str) -> io::Result<RailPlacement> {
    let settings: Settings = serde_json::from_str(text).map_err(|_| ErrorKind::InvalidData)?;
    settings
        .placement
        .validate()
        .map_err(|_| ErrorKind::InvalidData)?;
    Ok(settings.placement)
}

#[derive(Clone)]
pub struct RailPlacementDocument {
    current: Document,
    value: RailPlacement,
    undo: Option<RailPlacement>,
}

impl RailPlacementDocument {
    pub fn open_in(root: &Path) -> io::Result<Self> {
        Self::open(Document::open_in(root, File::RailPlacement)?)
    }

    fn open(current: Document) -> io::Result<Self> {
        let value = decode(current.raw())?;
        let undo = current
            .undo_preview()
            .filter(|_| current.undo_changes_only(&["placement"]))
            .and_then(|text| decode(text).ok());
        Ok(Self {
            current,
            value,
            undo,
        })
    }

    pub fn value(&self) -> &RailPlacement {
        &self.value
    }
    pub fn revision(&self) -> [u8; 32] {
        self.current.revision()
    }
    pub fn check_current(&self) -> io::Result<()> {
        self.current.check_current()
    }
    pub fn undo_preview(&self) -> Option<&RailPlacement> {
        self.undo.as_ref()
    }

    pub fn set(&self, next: RailPlacement) -> io::Result<Self> {
        next.validate()?;
        if self.value == next {
            self.check_current()?;
            return Ok(self.clone());
        }
        Self::open(
            self.current
                .patch(&[("placement", serde_json::to_string(&next)?)])?,
        )
    }

    pub fn undo(&self) -> io::Result<Self> {
        self.undo.as_ref().ok_or(ErrorKind::NotFound)?;
        Self::open(self.current.undo()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::fs;

    #[test]
    fn first_save_is_local_and_undo_restores_absence() {
        let dir = SocketWorkspace::new().unwrap();
        let root = dir.path();
        let path = root.join("rail-placement.json");
        let layout = root.join("rail-layout.json");
        fs::write(&layout, "user modules").unwrap();
        let original = RailPlacementDocument::open_in(root).unwrap();
        assert_eq!(original.value(), &RailPlacement::Primary);
        assert!(!path.exists());
        let next = original.set(RailPlacement::Focused).unwrap();
        assert_ne!(next.revision(), original.revision());
        assert_eq!(next.undo_preview(), Some(&RailPlacement::Primary));
        assert!(original.set(RailPlacement::All).is_err());
        assert!(original.set(RailPlacement::Primary).is_err());
        let fresh = RailPlacementDocument::open_in(root).unwrap();
        assert_eq!(fresh.undo().unwrap().value(), &RailPlacement::Primary);
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(&layout).unwrap(), "user modules");
        assert!(next.undo().is_err());
    }

    #[test]
    fn disconnected_target_remains_exact_and_future_fields_survive() {
        let dir = SocketWorkspace::new().unwrap();
        let root = dir.path();
        let file = root.join("rail-placement.json");
        let bytes = b"{ \"future\" : [123456789012345678901234567890], \"placement\":\"all\" }\n";
        fs::write(&file, bytes).unwrap();
        let doc = RailPlacementDocument::open_in(root).unwrap();
        let choice = RailPlacement::Output("Virtual Panel Z".to_string());
        let next = doc.set(choice.clone()).unwrap();
        assert_eq!(next.value(), &choice);
        assert!(
            fs::read_to_string(&file)
                .unwrap()
                .contains("\"future\" : [123456789012345678901234567890]")
        );
        assert_eq!(next.set(choice).unwrap().revision(), next.revision());
        assert_eq!(next.undo().unwrap().value(), &RailPlacement::All);
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }

    #[test]
    fn never_normalize_into_another_connector_or_replace_an_unknown_policy() {
        let dir = SocketWorkspace::new().unwrap();
        let file = dir.path().join("rail-placement.json");
        let doc = RailPlacementDocument::open_in(dir.path()).unwrap();
        for connector in [
            "",
            "A ",
            " B",
            "a  b",
            "a\nb",
            "a\u{202e}b",
            "\u{200d}",
            "\u{a0}B",
            &"x".repeat(65),
        ] {
            assert!(
                doc.set(RailPlacement::Output(connector.to_owned()))
                    .is_err()
            );
        }
        assert!(RailPlacement::valid_connector(&"屏".repeat(64)));
        assert!(!file.exists());
        for invalid in [
            r#"{"placement":"unknown"}"#,
            r#"{"placement":"primary","plac\u0065ment":"all"}"#,
            r#"{"placement":{"output":" A"}}"#,
            r#"{"placement":null}"#,
        ] {
            fs::write(&file, invalid).unwrap();
            assert!(RailPlacementDocument::open_in(dir.path()).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), invalid);
        }
    }
}
