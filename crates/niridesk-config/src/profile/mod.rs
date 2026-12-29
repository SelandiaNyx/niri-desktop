//! Per-controller platform profiles, never writes to the legacy global
//! ACPI interface. A selection comes only from a controller's visible
//! choices. Driver-specific and mixed 'custom' states cannot be restored
//! through the generic ABI and remain inspectable without a write path.

pub mod kernel;
mod protocol;
pub use protocol::{Key, LIMIT, Reading, Request, VERSION, selectable};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Block {
    Unverified,
    ReadOnly,
    NoAlternative,
    NoRestore,
    Policy(crate::power_policy::Issue),
}

pub struct Device {
    pub key: Key,
    pub name: String,
    pub current: Option<String>,
    pub choices: Vec<String>,
    pub action: Result<Reading, Block>,
}

pub struct Legacy {
    pub current: Option<String>,
    pub choices: Vec<String>,
}

pub struct Inventory {
    pub devices: Vec<Device>,
    pub partial: bool,
    pub legacy: Option<Legacy>,
}
