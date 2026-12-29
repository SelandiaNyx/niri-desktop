//! Current laptop charge ceilings. Only a single, positively identified
//! system battery with an unambiguous control mode can receive a reviewed
//! update. No tmpfiles replay, charger-mode switch, start threshold edit,
//! discrete vendor method, battery serial or aggregate writes.

pub mod kernel;
mod protocol;
pub use protocol::{Key, LIMIT, PRESETS, Reading, Request, VERSION, percentage};

/// Read-only causes remain distinct so the operator can see which part
/// was verified. None of these conditions results in a synthetic setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Unsupported,
    LegacyOnly,
    Multiple,
    ReadOnly,
    Unverified,
    OtherMode,
    Inconsistent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Custom,
    Other,
    Unreported,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Battery {
    pub key: Key,
    pub capacity: Option<u8>,
    pub end: Option<u8>,
    pub start: Option<u8>,
    pub mode: Mode,
    pub action: Result<Reading, Block>,
}

pub struct Inventory {
    pub devices: Vec<Battery>,
    pub partial: bool,
}

#[cfg(test)]
mod tests;
