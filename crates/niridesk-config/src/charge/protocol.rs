//! Machine-only charge-v1 requests. A save can only select an explicit
//! preset. A past, possibly non-preset value is accepted solely by the
//! helper as part of a verified undo or compensation on the same instance.

use crate::proof::{self, Operation};

pub const VERSION: &str = "charge-v1";
pub const LIMIT: usize = 3;
pub const PRESETS: [u8; 3] = [60, 80, 100];
const PREFIX: &str = "charge.end.";

pub fn percentage(raw: &str) -> Option<u8> {
    let n = raw.parse::<u8>().ok()?;
    (n <= 100 && n.to_string() == raw).then_some(n)
}

/// The power_supply name is only a lookup key. Never use it to infer the
/// type of a battery or build a filesystem path under caller control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    pub fn new(name: &str) -> Option<Self> {
        (!name.is_empty()
            && name.len() <= 64
            && name.as_bytes().first()?.is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            && !name.contains("..")
            && !name.ends_with('.'))
        .then(|| Self(name.into()))
    }
    pub fn name(&self) -> &str {
        &self.0
    }
    pub fn scope(&self) -> String {
        format!("{PREFIX}{}", self.name())
    }
}

/// A revision binds the battery, the relevant threshold pair and driver
/// mode, independently of capacity and transient charging activity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reading {
    key: Key,
    identity: String,
    start: Option<u8>,
    end: u8,
}

impl Reading {
    pub fn from_identity(key: Key, identity: String, start: Option<u8>, end: u8) -> Option<Self> {
        // A reported zero may have special firmware semantics. Show it,
        // but never depend on being able to restore it with a numeric write.
        (proof::is_token(&identity)
            && (1..=100).contains(&end)
            && start.is_none_or(|lower| lower < end))
        .then_some(Self {
            key,
            identity,
            start,
            end,
        })
    }
    pub fn key(&self) -> &Key {
        &self.key
    }
    pub fn end(&self) -> u8 {
        self.end
    }
    pub fn version(&self) -> String {
        proof::content(
            &self.key.scope(),
            Some(&format!("{}:{:?}:{}", self.identity, self.start, self.end)),
        )
    }
    pub fn change(&self, end: u8, op: Operation) -> Option<Self> {
        if end == self.end || (op == Operation::Save && !PRESETS.contains(&end)) {
            return None;
        }
        Self::from_identity(self.key.clone(), self.identity.clone(), self.start, end)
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
            key: Key::new(scope.strip_prefix(PREFIX)?)?,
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
