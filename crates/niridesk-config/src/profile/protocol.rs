//! Closed profile-v1 wire format. Only a canonical kernel slot number,
//! digests and a one-use receipt id cross argv. A save supplies one
//! verified choice on the existing bounded pipe. An undo supplies none.

use crate::proof::{self, Operation};

pub const VERSION: &str = "profile-v1";
pub const LIMIT: usize = 64;
const PREFIX: &str = "platform.profile.";
const DEVICE: &str = "platform-profile-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key(u32);

impl Key {
    pub fn new(name: &str) -> Option<Self> {
        Self::number(name.strip_prefix(DEVICE)?)
    }
    fn number(raw: &str) -> Option<Self> {
        let id = raw.parse::<u32>().ok()?;
        (id <= i32::MAX as u32 && id.to_string() == raw).then_some(Self(id))
    }
    pub fn name(self) -> String {
        format!("{DEVICE}{}", self.0)
    }
    pub fn scope(self) -> String {
        format!("{PREFIX}{}", self.0)
    }
}

// The kernel may add modes. Never derive a preset by position or a fixed
// release-specific list. The syntax filter does not grant permission;
// both endpoints must also be in this controller's actual choices.
pub(super) fn token(raw: &str) -> bool {
    raw.len() <= LIMIT
        && raw
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub fn selectable(raw: &str) -> bool {
    token(raw) && !raw.eq_ignore_ascii_case("custom")
}

pub(super) fn choices(raw: &str) -> Option<Vec<String>> {
    let mut out = Vec::<String>::new();
    for name in raw.split(' ') {
        if !token(name) || out.len() >= 32 || out.iter().any(|v| v == name) {
            return None;
        }
        out.push(name.to_owned());
    }
    Some(out)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reading {
    key: Key,
    identity: String,
    choices: Vec<String>,
    current: String,
}

impl Reading {
    pub fn from_identity(key: Key, identity: String, list: &str, current: &str) -> Option<Self> {
        let choices = choices(list)?;
        if !proof::is_token(&identity)
            || !selectable(current)
            || !choices.iter().any(|name| name == current)
            || !choices
                .iter()
                .any(|name| name != current && selectable(name))
        {
            return None;
        }
        Some(Self {
            key,
            identity,
            choices,
            current: current.into(),
        })
    }
    pub fn key(&self) -> Key {
        self.key
    }
    pub fn current(&self) -> &str {
        &self.current
    }
    pub fn version(&self) -> String {
        proof::content(
            &self.key.scope(),
            Some(&format!(
                "{}:{}:{}",
                self.identity,
                self.choices.join(" "),
                self.current
            )),
        )
    }
    pub fn change(&self, target: &str) -> Option<Self> {
        if target == self.current
            || !selectable(target)
            || !self.choices.iter().any(|v| v == target)
        {
            return None;
        }
        let mut next = self.clone();
        next.current = target.into();
        Some(next)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub key: Key,
    pub operation: Operation,
    pub base: String,
    pub desired: String,
    pub nonce: String,
}

impl Request {
    pub fn arguments(&self) -> [String; 6] {
        let op = match self.operation {
            Operation::Save => "save",
            Operation::Undo => "undo",
        };
        [
            VERSION.into(),
            op.into(),
            self.key.scope(),
            self.base.clone(),
            self.desired.clone(),
            self.nonce.clone(),
        ]
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let [version, operation, scope, base, desired, nonce] = args else {
            return None;
        };
        if version != VERSION
            || base == desired
            || ![base, desired, nonce].iter().all(|v| proof::is_token(v))
        {
            return None;
        }
        Some(Self {
            key: Key::number(scope.strip_prefix(PREFIX)?)?,
            operation: match operation.as_str() {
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
