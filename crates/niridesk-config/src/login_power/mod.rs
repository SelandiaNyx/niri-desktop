//! Per-key logind configuration contract. Only normal power-key and lid
//! actions belong to this transaction. Long press, docked and external
//! power are independent observations. No service reload, D-Bus or ACPI.

mod document;
mod layers;
pub use document::{inspect, render, validate_change};
pub use layers::{Context, read_public};

pub const PATH: &str = "/etc/systemd/logind.conf.d/50-niridesk-power.conf";
pub const LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Power,
    LongPress,
    Lid,
    External,
    Docked,
}

impl Key {
    pub const ALL: [Self; 5] = [
        Self::Power,
        Self::LongPress,
        Self::Lid,
        Self::External,
        Self::Docked,
    ];
    pub const EDITABLE: [Self; 2] = [Self::Power, Self::Lid];

    pub fn name(self) -> &'static str {
        match self {
            Self::Power => "HandlePowerKey",
            Self::LongPress => "HandlePowerKeyLongPress",
            Self::Lid => "HandleLidSwitch",
            Self::External => "HandleLidSwitchExternalPower",
            Self::Docked => "HandleLidSwitchDocked",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Ignore,
    Poweroff,
    Suspend,
    Hibernate,
    Lock,
    // Recognized for display only. Do not grant an inverse that could
    // install any of these through a user-crafted authorization request.
    Reboot,
    Halt,
    Kexec,
    HybridSleep,
    SuspendThenHibernate,
    Sleep,
    FactoryReset,
    SecureAttentionKey,
}

impl Action {
    pub const EDITABLE: [Self; 5] = [
        Self::Suspend,
        Self::Hibernate,
        Self::Lock,
        Self::Poweroff,
        Self::Ignore,
    ];

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "ignore" => Self::Ignore,
            "poweroff" => Self::Poweroff,
            "suspend" => Self::Suspend,
            "hibernate" => Self::Hibernate,
            "lock" => Self::Lock,
            "reboot" => Self::Reboot,
            "halt" => Self::Halt,
            "kexec" => Self::Kexec,
            "hybrid-sleep" => Self::HybridSleep,
            "suspend-then-hibernate" => Self::SuspendThenHibernate,
            "sleep" => Self::Sleep,
            "factory-reset" => Self::FactoryReset,
            "secure-attention-key" => Self::SecureAttentionKey,
            _ => return None,
        })
    }

    pub fn value(self) -> &'static str {
        match self {
            Self::Ignore => "ignore",
            Self::Poweroff => "poweroff",
            Self::Suspend => "suspend",
            Self::Hibernate => "hibernate",
            Self::Lock => "lock",
            Self::Reboot => "reboot",
            Self::Halt => "halt",
            Self::Kexec => "kexec",
            Self::HybridSleep => "hybrid-sleep",
            Self::SuspendThenHibernate => "suspend-then-hibernate",
            Self::Sleep => "sleep",
            Self::FactoryReset => "factory-reset",
            Self::SecureAttentionKey => "secure-attention-key",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Settings([Option<Action>; 5]);

impl Settings {
    pub fn get(self, key: Key) -> Option<Action> {
        self.0[key as usize]
    }

    fn overlay(&mut self, next: Self) {
        for key in Key::ALL {
            if let Some(action) = next.get(key) {
                self.0[key as usize] = Some(action);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Private,
    Ambiguous,
    Unsupported,
    Overridden,
    InvalidChange,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "login policy: {self:?}")
    }
}
impl std::error::Error for Issue {}

#[cfg(test)]
mod tests;
