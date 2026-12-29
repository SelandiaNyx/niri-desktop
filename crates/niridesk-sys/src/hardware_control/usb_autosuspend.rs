//! USB controls for one current connection, shared by the power and
//! wakeup cards. The legacy 66/67 rules are display hints only. Never
//! rewrite rules, activate udev, touch siblings, or change autosuspend
//! delays. Unavailable state and a disabled setting are distinct.

mod current;
mod legacy;
pub(crate) use legacy::acpi as acpi_legacy;

use crate::{polkit, system_ops::SystemOpsError};
pub use current::Action;
pub use legacy::Legacy;
use niridesk_config::usb::{self, Block};
pub use niridesk_config::usb::{Field, Runtime, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Unavailable,
    Unsupported,
    Unsafe,
    ReadOnly,
    NoSession,
    NoHelper,
    NoUndo,
    Changed,
    Cancelled,
    Denied,
    Unconfirmed,
}

#[derive(Clone)]
pub struct Peripheral {
    pub id: String,
    pub ids: Option<(u16, u16)>,
    pub product: String,
    pub manufacturer: String,
    pub value: Option<Value>,
    pub runtime: Runtime,
    pub delay_ms: Option<i32>,
    pub legacy: Legacy,
    pub action: Result<Action, Issue>,
}

pub struct Report {
    pub devices: Vec<Peripheral>,
    pub partial: bool,
    pub legacy: Legacy,
}

/// Explicit worker request. Whole-scan errors do not masquerade as an
/// empty bus. Missing attributes remain visible as read-only devices.
pub fn inspect(field: Field) -> Result<Report, Issue> {
    let inventory = usb::kernel::scan(field).map_err(|_| Issue::Unavailable)?;
    let prior = legacy::Rules::load(field);
    let session = super::journal::Session::open(super::journal::Kind::Usb);
    let helper = polkit::config_helper_available();
    let devices = inventory
        .devices
        .into_iter()
        .map(|d| {
            let action = d
                .action
                .map_err(|reason| match reason {
                    Block::ReadOnly => Issue::ReadOnly,
                    Block::Unsupported => Issue::Unsupported,
                    Block::Unverified => Issue::Unsafe,
                })
                .and_then(|reading| {
                    if !helper {
                        return Err(Issue::NoHelper);
                    }
                    let session = session.as_ref().map_err(|_| Issue::NoSession)?;
                    Action::load(reading, session.clone())
                });
            Peripheral {
                id: d.key.id().to_owned(),
                ids: d.ids,
                product: d.product,
                manufacturer: d.manufacturer,
                value: d.value,
                runtime: d.runtime,
                delay_ms: d.delay_ms,
                legacy: prior.for_model(d.ids),
                action,
            }
        })
        .collect();
    Ok(Report {
        devices,
        partial: inventory.partial,
        legacy: prior.summary(),
    })
}

/// Legacy read-only battery inventory accepts optional "0x". This
/// convenience parser is never used for authorization or rule matching.
pub fn validate_usb_hex_id(id: &str, _field_name: &str) -> Result<String, SystemOpsError> {
    let trimmed = id.trim();
    let clean = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if clean.len() != 4 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(SystemOpsError::Validation("invalid USB ID".into()));
    }
    Ok(clean.to_ascii_lowercase())
}
