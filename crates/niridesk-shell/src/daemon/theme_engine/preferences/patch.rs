//! Compare only fields the shell actually changed. Preserve other JSON values
//! verbatim, including nested extension objects and high precision numbers.
//! No filesystem access. Targets are a closed enum, never caller-supplied paths.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, ErrorKind};

use niridesk_sys::apps_and_store::state_store::MigratedNightLightState;
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile};
use serde::de::{DeserializeOwned, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use serde_json::value::{RawValue, to_raw_value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum File {
    Appearance,
    Language,
    NightLight,
}

impl File {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Appearance => "appearance.json",
            Self::Language => "language.json",
            Self::NightLight => "night-light.json",
        }
    }

    fn schema(self, source: &[u8]) -> io::Result<Value> {
        fn decode<T: DeserializeOwned + Serialize>(source: &[u8]) -> io::Result<Value> {
            let data = serde_json::from_slice::<T>(source)?;
            Ok(serde_json::to_value(data)?)
        }
        match self {
            Self::Appearance => decode::<AppearanceConfigFile>(source),
            Self::Language => decode::<LanguageConfigFile>(source),
            Self::NightLight => decode::<MigratedNightLightState>(source),
        }
    }
}

/// Reject ambiguous duplicate root keys instead of silently dropping one.
/// The typed decoder separately validates each known field and supplies
/// effective defaults when an old file omits a newly introduced setting.
struct Fields(BTreeMap<String, Box<RawValue>>);

pub(super) fn check_object(source: &[u8]) -> io::Result<()> {
    serde_json::from_slice::<Fields>(source)?;
    Ok(())
}

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Unique;
        impl<'de> Visitor<'de> for Unique {
            type Value = Fields;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unique JSON preference fields")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((k, v)) = map.next_entry::<String, Box<RawValue>>()? {
                    if fields.insert(k, v).is_some() {
                        return Err(serde::de::Error::custom("ambiguous preference fields"));
                    }
                }
                Ok(Fields(fields))
            }
        }
        d.deserialize_map(Unique)
    }
}

struct Change {
    before: Value,
    after: Value,
}

pub(in crate::daemon) struct Edits {
    pub(super) target: File,
    changes: BTreeMap<&'static str, Change>,
    invalid: bool,
}

impl Edits {
    pub(in crate::daemon) fn appearance() -> Self {
        Self::new(File::Appearance)
    }
    pub(in crate::daemon) fn language() -> Self {
        Self::new(File::Language)
    }
    pub(in crate::daemon) fn night_light() -> Self {
        Self::new(File::NightLight)
    }

    fn new(target: File) -> Self {
        Self {
            target,
            changes: BTreeMap::new(),
            invalid: false,
        }
    }

    pub(in crate::daemon) fn set<T: Serialize + PartialEq>(
        &mut self,
        name: &'static str,
        before: T,
        after: T,
    ) {
        if before == after {
            return;
        }
        if let (Ok(before), Ok(after)) = (serde_json::to_value(before), serde_json::to_value(after))
        {
            self.changes.insert(name, Change { before, after });
        } else {
            self.invalid = true;
        }
    }

    /// Capture the actual previous value before mutating the live projection.
    /// This avoids cloning every field (fonts, seeds, etc.) for a single toggle.
    pub(in crate::daemon) fn update<T: Serialize + PartialEq>(
        &mut self,
        name: &'static str,
        field: &mut T,
        after: T,
    ) {
        self.set(name, &*field, &after);
        *field = after;
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.invalid && self.changes.is_empty()
    }

    pub(super) fn can_merge(&self, later: &Self) -> bool {
        self.target == later.target
            && !self.invalid
            && !later.invalid
            && later.changes.iter().all(|(key, next)| {
                self.changes
                    .get(key)
                    .is_none_or(|prev| prev.after == next.before)
            })
    }

    pub(super) fn merge(&mut self, later: Self) {
        for (key, next) in later.changes {
            if let Some(prev) = self.changes.get_mut(key) {
                prev.after = next.after;
            } else {
                self.changes.insert(key, next);
            }
        }
    }

    /// Legacy combined ReloadTheme requests can also carry one locale
    /// change. Send this through the exact same typed writer as the CLI.
    pub(super) fn language_edit(
        &self,
    ) -> io::Result<(niridesk_ipc::UiLocale, niridesk_ipc::UiLocale)> {
        use niridesk_ipc::UiLocale;
        let change = self
            .changes
            .get("ui_language")
            .ok_or(ErrorKind::InvalidData)?;
        if self.invalid || self.changes.len() != 1 || self.target != File::Language {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok((
            UiLocale::from_code(change.before.as_str().ok_or(ErrorKind::InvalidData)?),
            UiLocale::try_from_code(change.after.as_str().ok_or(ErrorKind::InvalidData)?)
                .ok_or(ErrorKind::InvalidData)?,
        ))
    }

    pub(super) fn render(&self, source: &[u8]) -> io::Result<Option<Vec<u8>>> {
        if self.invalid {
            return Err(ErrorKind::InvalidData.into());
        }
        let Fields(mut fields) = serde_json::from_slice(source)?;
        let effective = self.target.schema(source)?;
        let mut changed = false;
        for (name, change) in &self.changes {
            let value = effective.get(*name).ok_or(ErrorKind::InvalidData)?;
            // Studio may have persisted this exact setting before sending
            // the IPC request. Leave bytes, permissions and history untouched.
            if value == &change.after {
                continue;
            }
            if value != &change.before {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "preference changed",
                ));
            }
            fields.insert((*name).to_owned(), to_raw_value(&change.after)?);
            changed = true;
        }
        if !changed {
            return Ok(None);
        }
        let mut bytes = serde_json::to_vec_pretty(&fields)?;
        bytes.push(b'\n');
        let staged = self.target.schema(&bytes)?;
        if self
            .changes
            .iter()
            .any(|(key, c)| staged.get(*key) != Some(&c.after))
        {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Some(bytes))
    }
}
