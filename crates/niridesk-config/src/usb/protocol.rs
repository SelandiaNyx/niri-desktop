//! Narrow usb-v1 wire grammar shared by Studio and niridesk-admin. The
//! request contains no filesystem path or variable command. A caller can
//! only propose the opposite of one exact, currently observed policy.
//! The administrator reopens the actual hardware independently.

use crate::proof::{self, Operation};

pub const VERSION: &str = "usb-v1";
pub const LIMIT: usize = "disabled".len();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Control,
    Wakeup,
}

impl Field {
    pub(super) fn path(self) -> &'static str {
        match self {
            Self::Control => "power/control",
            Self::Wakeup => "power/wakeup",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::Control => "usb.control.",
            Self::Wakeup => "usb.wakeup.",
        }
    }

    pub fn parse(self, raw: &str) -> Option<Value> {
        match (self, raw) {
            (Self::Control, "auto") => Some(Value::Auto),
            (Self::Control, "on") => Some(Value::On),
            (Self::Wakeup, "enabled") => Some(Value::Enabled),
            (Self::Wakeup, "disabled") => Some(Value::Disabled),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    Auto,
    On,
    Enabled,
    Disabled,
}

impl Value {
    pub fn text(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::Auto => Self::On,
            Self::On => Self::Auto,
            Self::Enabled => Self::Disabled,
            Self::Disabled => Self::Enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    id: String,
    field: Field,
}

fn positive(s: &str, max: u16) -> bool {
    !s.starts_with('0')
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u16>().is_ok_and(|n| (1..=max).contains(&n))
}

impl Key {
    // Exclude usbN root hubs, interface nodes, signed or zero-padded
    // numbers, path traversal, globbing and non-canonical port chains.
    pub fn new(id: &str, field: Field) -> Option<Self> {
        if id.len() > 48 {
            return None;
        }
        let (bus, ports) = id.split_once('-')?;
        if !positive(bus, u16::MAX)
            || ports.split('.').count() > 7
            || !ports.split('.').all(|p| positive(p, 255))
        {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            field,
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn field(&self) -> Field {
        self.field
    }
    pub fn scope(&self) -> String {
        format!("{}{}", self.field.prefix(), self.id)
    }
    fn decode(scope: &str) -> Option<Self> {
        [Field::Control, Field::Wakeup]
            .into_iter()
            .find_map(|field| Self::new(scope.strip_prefix(field.prefix())?, field))
    }
}

/// An immutable revision, not an open handle or a permission. The
/// fingerprint excludes the fast-changing runtime status and binds the
/// selected device, attribute inode and policy context instead.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reading {
    key: Key,
    fingerprint: String,
    value: Value,
}

impl Reading {
    pub fn from_identity(key: Key, fingerprint: String, value: Value) -> Option<Self> {
        if !proof::is_token(&fingerprint) || key.field().parse(value.text()) != Some(value) {
            return None;
        }
        Some(Self {
            key,
            fingerprint,
            value,
        })
    }

    pub fn key(&self) -> &Key {
        &self.key
    }
    pub fn value(&self) -> Value {
        self.value
    }
    pub fn version(&self) -> String {
        proof::content(
            &self.key.scope(),
            Some(&format!("{}:{}", self.fingerprint, self.value.text())),
        )
    }
    pub fn opposite(&self) -> Self {
        Self {
            value: self.value.opposite(),
            ..self.clone()
        }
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
            || ![base, desired, nonce].iter().all(|s| proof::is_token(s))
        {
            return None;
        }
        Some(Self {
            key: Key::decode(scope)?,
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
