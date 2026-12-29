//! On-demand battery, power-sensor and platform status. Each reader
//! can fail independently. Only a kernel-advertised, reversible choice
//! on one controller can be submitted to the typed helper. No global
//! tuning, boot rule installation or automatic service activation.

mod change;
mod telemetry;
#[cfg(test)]
mod tests;

use crate::{
    hardware_control::journal::{Kind, Session},
    polkit,
};
pub use change::{Action, Selection};
use niridesk_config::profile::kernel;
pub use niridesk_config::{
    power_policy::Issue as PolicyIssue,
    profile::{Block, Legacy, selectable},
};
pub use telemetry::{Battery, Diagnostics, Policies, Rail, Rule};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

pub struct Controller {
    pub name: String,
    pub slot: String,
    pub current: Option<String>,
    pub choices: Vec<String>,
    pub action: Result<Action, Issue>,
}

pub struct Controllers {
    pub devices: Vec<Controller>,
    pub partial: bool,
    pub legacy: Option<Legacy>,
}

pub struct Report {
    pub diagnostics: Diagnostics,
    pub controllers: Result<Controllers, Issue>,
}

fn controllers() -> Result<Controllers, Issue> {
    let inventory = kernel::scan().map_err(|_| Issue::Unavailable)?;
    let helper = polkit::config_helper_available();
    let session = Session::open(Kind::Platform);
    let devices = inventory
        .devices
        .into_iter()
        .map(|device| {
            let action = device.action.map_err(Issue::Blocked).and_then(|current| {
                if !helper {
                    return Err(Issue::NoHelper);
                }
                Action::load(
                    current,
                    session.as_ref().map_err(|_| Issue::NoSession)?.clone(),
                )
            });
            Controller {
                name: device.name,
                slot: device.key.name(),
                current: device.current,
                choices: device.choices,
                action,
            }
        })
        .collect();
    Ok(Controllers {
        devices,
        partial: inventory.partial,
        legacy: inventory.legacy,
    })
}

/// Only call from an explicitly requested background job. Reading
/// firmware and sensor values can briefly engage platform drivers.
pub fn inspect() -> Report {
    Report {
        diagnostics: telemetry::inspect(),
        controllers: controllers(),
    }
}
