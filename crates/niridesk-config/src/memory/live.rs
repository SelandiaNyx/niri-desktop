//! Canonical before/after images for the volatile kernel knobs. Include
//! the inode, advertised choices and cache denominator in the proof so an
//! authorization cannot be replayed against a different interpretation.
//! No file paths or shell text cross the privileged protocol.

use super::{Edit, Field, Group, field::decimal};
use crate::proof::{self, Operation};
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind};

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;

pub const VERSION: &str = "live-v1";
pub const LIMIT: usize = 4096;

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    field: Field,
    dev: u64,
    ino: u64,
    value: String,
    choices: Vec<String>,
    denominator: Option<u32>,
}

impl Reading {
    /// A numeric value outside Studio's bounds is still useful to show.
    /// Don't offer a change that the helper couldn't legally undo.
    pub fn parse(
        field: Field,
        device: (u64, u64),
        raw: &str,
        denominator: Option<u32>,
    ) -> io::Result<Self> {
        if (field != Field::CachePressure && denominator.is_some())
            || denominator == Some(0)
            || raw.len() > LIMIT
            || !raw.is_ascii()
        {
            return Err(invalid());
        }
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let (value, choices) = if field.bounds().is_some() {
            decimal(line).ok_or_else(invalid)?;
            (line.to_owned(), Vec::new())
        } else {
            let mut selected = None;
            let mut choices = Vec::new();
            for token in line.split(' ') {
                let value = if let Some(s) = token.strip_prefix('[') {
                    let s = s.strip_suffix(']').ok_or_else(invalid)?;
                    if selected.replace(s).is_some() {
                        return Err(invalid());
                    }
                    s
                } else {
                    token
                };
                if !field.accepts(value) || choices.iter().any(|v| v == value) {
                    return Err(invalid());
                }
                choices.push(value.to_owned());
            }
            (selected.ok_or_else(invalid)?.to_owned(), choices)
        };
        Ok(Self {
            field,
            dev: device.0,
            ino: device.1,
            value,
            choices,
            denominator,
        })
    }

    pub fn field(&self) -> Field {
        self.field
    }
    pub fn identity(&self) -> (u64, u64) {
        (self.dev, self.ino)
    }
    pub fn value(&self) -> &str {
        &self.value
    }
    pub fn choices(&self) -> &[String] {
        &self.choices
    }
    pub fn denominator(&self) -> Option<u32> {
        self.denominator
    }
    pub fn supports(&self, value: &str) -> bool {
        self.field.accepts(value)
            && (self.field.bounds().is_some() || self.choices.iter().any(|v| v == value))
    }
    pub fn reversible(&self) -> bool {
        self.supports(&self.value)
    }

    pub fn replacing(&self, value: &str) -> io::Result<Self> {
        if !self.reversible() || !self.supports(value) {
            return Err(invalid());
        }
        Ok(Self {
            value: value.to_owned(),
            ..self.clone()
        })
    }

    fn validate(&self) -> io::Result<()> {
        let body = if self.field.bounds().is_some() {
            self.value.clone()
        } else {
            self.choices
                .iter()
                .map(|v| {
                    if v == &self.value {
                        format!("[{v}]")
                    } else {
                        v.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        if self != &Self::parse(self.field, self.identity(), &body, self.denominator)? {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    group: Group,
    readings: Vec<Reading>,
}

impl Image {
    /// Missing or unparseable nodes stay unavailable. Other supported
    /// controls in the same group remain independently usable.
    pub fn capture(group: Group, mut read: impl FnMut(Field) -> io::Result<Reading>) -> Self {
        let readings = group
            .fields()
            .iter()
            .copied()
            .filter_map(|field| read(field).ok().filter(|r| r.field == field))
            .collect();
        Self { group, readings }
    }

    pub fn group(&self) -> Group {
        self.group
    }
    pub fn get(&self, field: Field) -> Option<&Reading> {
        self.readings.iter().find(|r| r.field == field)
    }

    pub fn encode(&self) -> io::Result<String> {
        let text = serde_json::to_string(&self.readings).map_err(|_| invalid())?;
        if self.readings.is_empty() || text.len() > LIMIT {
            return Err(invalid());
        }
        Ok(text)
    }

    pub fn decode(group: Group, text: &str) -> io::Result<Self> {
        if text.len() > LIMIT {
            return Err(invalid());
        }
        let readings: Vec<Reading> = serde_json::from_str(text).map_err(|_| invalid())?;
        let mut prior = None;
        for r in &readings {
            if r.field.group() != group || prior.is_some_and(|field| field >= r.field) {
                return Err(invalid());
            }
            r.validate()?;
            prior = Some(r.field);
        }
        let image = Self { group, readings };
        if text != image.encode()? {
            return Err(invalid());
        }
        Ok(image)
    }

    pub fn version(&self) -> io::Result<String> {
        Ok(proof::content(self.group.scope(), Some(&self.encode()?)))
    }

    pub fn edited(&self, edit: &Edit) -> io::Result<Self> {
        if self.group != edit.group() {
            return Err(invalid());
        }
        let mut result = self.clone();
        for (field, value) in edit.changes() {
            result.replace(field, value)?;
        }
        Ok(result)
    }

    pub fn replace(&mut self, field: Field, value: &str) -> io::Result<()> {
        let r = self
            .readings
            .iter_mut()
            .find(|r| r.field == field)
            .ok_or_else(invalid)?;
        *r = r.replacing(value)?;
        Ok(())
    }

    /// Reconstruct the proposed image from a fresh observation. Any change
    /// to the supported set, metadata or other parameters fails comparison.
    pub fn changed_fields(&self, other: &Self) -> io::Result<Vec<Field>> {
        let mut checked = self.clone();
        let mut changed = Vec::new();
        for proposed in &other.readings {
            let field = proposed.field;
            if self.get(field).ok_or_else(invalid)?.value != proposed.value {
                checked.replace(field, &proposed.value)?;
                changed.push(field);
            }
        }
        if changed.is_empty() || &checked != other {
            return Err(invalid());
        }
        Ok(changed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveRequest {
    pub group: Group,
    pub operation: Operation,
    pub base: String,
    pub desired: String,
    pub nonce: String,
}

impl LiveRequest {
    pub fn arguments(&self) -> [String; 6] {
        let op = match self.operation {
            Operation::Save => "save",
            Operation::Undo => "undo",
        };
        [
            VERSION.into(),
            op.into(),
            self.group.scope().into(),
            self.base.clone(),
            self.desired.clone(),
            self.nonce.clone(),
        ]
    }
    pub fn parse(args: &[String]) -> Option<Self> {
        let [v, op, scope, base, desired, nonce] = args else {
            return None;
        };
        if v != VERSION
            || base == desired
            || ![base, desired, nonce].iter().all(|s| proof::is_token(s))
        {
            return None;
        }
        Some(Self {
            group: Group::ALL.into_iter().find(|g| g.scope() == scope)?,
            operation: match op.as_str() {
                "save" => Operation::Save,
                "undo" => Operation::Undo,
                _ => return None,
            },
            base: base.clone(),
            desired: desired.clone(),
            nonce: nonce.clone(),
        })
    }
}
