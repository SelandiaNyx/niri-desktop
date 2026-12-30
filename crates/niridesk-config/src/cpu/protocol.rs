//! CPU-v1 is six bounded arguments and one advertised choice on a private
//! pipe. The key names are not paths. Global boost and inverse no_turbo
//! deliberately have different identities, polarity and undo receipts.

use crate::proof::{self, Operation};

pub const VERSION: &str = "cpu-v1";
pub const LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Key {
    Governor(u32),
    Preference(u32),
    Boost(u32),
    GlobalBoost,
    NoTurbo,
}

pub(super) fn index(name: &str) -> Option<u32> {
    let id = name.parse::<u32>().ok()?;
    (id <= i32::MAX as u32 && id.to_string() == name).then_some(id)
}

impl Key {
    pub fn scope(self) -> String {
        match self {
            Self::Governor(id) => format!("cpu.governor.{id}"),
            Self::Preference(id) => format!("cpu.preference.{id}"),
            Self::Boost(id) => format!("cpu.boost.{id}"),
            Self::GlobalBoost => "cpu.global-boost".into(),
            Self::NoTurbo => "cpu.no-turbo".into(),
        }
    }

    fn parse(scope: &str) -> Option<Self> {
        match scope {
            "cpu.no-turbo" => Some(Self::NoTurbo),
            "cpu.global-boost" => Some(Self::GlobalBoost),
            _ => {
                let (kind, id) = scope.rsplit_once('.')?;
                let id = index(id)?;
                match kind {
                    "cpu.governor" => Some(Self::Governor(id)),
                    "cpu.preference" => Some(Self::Preference(id)),
                    "cpu.boost" => Some(Self::Boost(id)),
                    _ => None,
                }
            }
        }
    }

    pub fn policy(self) -> Option<u32> {
        match self {
            Self::Governor(id) | Self::Preference(id) | Self::Boost(id) => Some(id),
            Self::GlobalBoost | Self::NoTurbo => None,
        }
    }

    /// These are kernel permissions to boost. They do not measure clock
    /// speed, thermal headroom or whether firmware actually grants a boost.
    pub fn enabled(self, raw: &str) -> Option<bool> {
        let on = match raw {
            "1" => true,
            "0" => false,
            _ => return None,
        };
        match self {
            Self::NoTurbo => Some(!on),
            Self::GlobalBoost | Self::Boost(_) => Some(on),
            _ => None,
        }
    }

    pub(super) fn attribute(self) -> &'static str {
        match self {
            Self::Governor(_) => "scaling_governor",
            Self::Preference(_) => "energy_performance_preference",
            Self::Boost(_) | Self::GlobalBoost => "boost",
            Self::NoTurbo => "no_turbo",
        }
    }

    /// A displayed token is not necessarily safe to restore. The userspace
    /// governor needs a separate frequency writer. Raw and dynamic EPP
    /// states do not have a reversible advertised named setting. Asking
    /// for the driver default can read back a different name or a number
    /// (e.g. intel_pstate), so it cannot identify a reversible preset.
    pub fn selectable(self, raw: &str) -> bool {
        match self {
            // A vendor governor may also own secondary controls. Only
            // propose standard CPUFreq governors and require the kernel
            // to advertise both the selected and the original choice.
            Self::Governor(_) => matches!(
                raw,
                "performance" | "powersave" | "schedutil" | "ondemand" | "conservative"
            ),
            Self::Preference(_) => matches!(
                raw,
                "performance" | "balance_performance" | "balance_power" | "power"
            ),
            _ => self.enabled(raw).is_some(),
        }
    }
}

pub(super) fn token(raw: &str) -> bool {
    raw.len() <= LIMIT
        && raw.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && raw
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
}

pub(super) fn options(raw: &str) -> Option<Vec<String>> {
    // CPUFreq emits a trailing space on some kernels. No other whitespace,
    // repeated option or prefix match should broaden the offered set.
    let mut out = Vec::new();
    for item in raw.trim_end_matches(' ').split(' ') {
        if !token(item) || out.len() >= 64 || out.iter().any(|s| s == item) {
            return None;
        }
        out.push(item.to_owned());
    }
    Some(out)
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Reading {
    key: Key,
    identity: String,
    choices: Vec<String>,
    current: String,
}

impl Reading {
    /// This is a proposal, never authority. The administrator reconstructs
    /// the identity, the previous value and both choices from the kernel.
    pub fn from_identity(
        key: Key,
        identity: String,
        choices: &[String],
        current: &str,
    ) -> Option<Self> {
        if !proof::is_token(&identity)
            || Key::parse(&key.scope()) != Some(key)
            || !key.selectable(current)
            || !choices.iter().any(|item| item == current)
            || !choices
                .iter()
                .any(|item| item != current && key.selectable(item))
        {
            return None;
        }
        Some(Self {
            key,
            identity,
            choices: choices.to_vec(),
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
                "{}/{:?}/{}",
                self.identity, self.choices, self.current
            )),
        )
    }

    pub fn change(&self, value: &str) -> Option<Self> {
        if value == self.current
            || !self.key.selectable(value)
            || !self.choices.iter().any(|option| option == value)
        {
            return None;
        }
        let mut next = self.clone();
        next.current = value.into();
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
            key: Key::parse(scope)?,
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
