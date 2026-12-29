//! One-shot policy updates for a single plugged-in USB device. Names and
//! model IDs are descriptive only. The reviewed instance and one policy
//! attribute are bound by the kernel snapshot. No udev, USB control
//! transfers, ACPI toggles, global power settings or device identifiers
//! such as serial numbers enter this protocol.

pub mod kernel;
mod protocol;
pub use protocol::{Field, Key, LIMIT, Reading, Request, VERSION, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Runtime {
    Active,
    Suspended,
    Transition,
    Unsupported,
    Failed,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Block {
    Unsupported,
    Unverified,
    ReadOnly,
}

/// Deliberately not deserializable. Only a complete capture can offer
/// an action. A missing, empty or malformed setting is never "off".
#[derive(Debug, Clone)]
pub struct Device {
    pub key: Key,
    pub product: String,
    pub manufacturer: String,
    pub ids: Option<(u16, u16)>,
    pub value: Option<Value>,
    pub runtime: Runtime,
    pub delay_ms: Option<i32>,
    pub action: Result<Reading, Block>,
}

#[derive(Debug)]
pub struct Inventory {
    pub devices: Vec<Device>,
    pub partial: bool,
}

#[cfg(test)]
mod tests;
