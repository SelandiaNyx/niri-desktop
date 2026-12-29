//! Explicit review of charge ceilings. A system battery's current endpoint
//! and a historical tmpfiles entry are independent facts. No write creates,
//! modifies or runs a boot rule. Firmware may remember a live change.

mod change;
mod legacy;
#[cfg(test)]
mod tests;

use super::journal::{Kind, Session};
use crate::polkit;
pub use change::{Action, Selection};
pub use legacy::Legacy;
use niridesk_config::charge::kernel;
pub use niridesk_config::charge::{Block, Mode, PRESETS};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Unavailable,
    Blocked(Block),
    NoHelper,
    NoSession,
    InvalidSelection,
    Changed,
    Cancelled,
    Denied,
    Unconfirmed,
}

#[derive(Clone)]
pub struct Battery {
    pub name: String,
    pub capacity: Option<u8>,
    pub end: Option<u8>,
    pub start: Option<u8>,
    pub mode: Mode,
    pub action: Result<Action, Issue>,
}

pub struct Devices {
    pub items: Vec<Battery>,
    pub partial: bool,
}

pub struct Report {
    pub devices: Result<Devices, Issue>,
    pub legacy: Legacy,
}

pub fn inspect() -> Report {
    let devices = kernel::scan()
        .map_err(|_| Issue::Unavailable)
        .map(|inventory| {
            let helper = polkit::config_helper_available();
            let session = Session::open(Kind::Charge);
            let items = inventory
                .devices
                .into_iter()
                .map(|battery| {
                    let action = battery.action.map_err(Issue::Blocked).and_then(|current| {
                        if !helper {
                            return Err(Issue::NoHelper);
                        }
                        Action::load(
                            current,
                            session.as_ref().map_err(|_| Issue::NoSession)?.clone(),
                        )
                    });
                    Battery {
                        name: battery.key.name().to_string(),
                        capacity: battery.capacity,
                        end: battery.end,
                        start: battery.start,
                        mode: battery.mode,
                        action,
                    }
                })
                .collect();
            Devices {
                items,
                partial: inventory.partial,
            }
        });
    Report {
        devices,
        legacy: legacy::inspect(),
    }
}
