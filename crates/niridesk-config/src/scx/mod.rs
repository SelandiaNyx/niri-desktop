//! Only the scheduler name in an existing local sched_ext policy can
//! change. Never provide arguments, write vendor files, launch schedulers,
//! or change unit activation. Service and Loader are separate policies.

mod document;
mod source;
mod unit;

use crate::SystemTarget;
pub use document::{inspect, render, validate_change};
pub use source::{Context, read_public};
pub use unit::vendor_loader;
pub const LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    Service,
    Loader,
    Legacy,
}

impl Backend {
    pub fn from_target(target: SystemTarget) -> Option<Self> {
        match target {
            SystemTarget::ScxService => Some(Self::Service),
            SystemTarget::ScxLoader => Some(Self::Loader),
            SystemTarget::ScxLoaderLegacy => Some(Self::Legacy),
            _ => None,
        }
    }

    pub fn target(self) -> SystemTarget {
        match self {
            Self::Service => SystemTarget::ScxService,
            Self::Loader => SystemTarget::ScxLoader,
            Self::Legacy => SystemTarget::ScxLoaderLegacy,
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::Service => "scx.service",
            Self::Loader | Self::Legacy => "scx_loader.service",
        }
    }
}

// Intersection of reviewed packaged binaries and built-in Loader names.
// scx_eevdf is itself a BPF scheduler. It does not detach sched_ext.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scheduler {
    Cosmos,
    Cake,
    Eevdf,
    Lavd,
    Bpfland,
    Rusty,
    Flash,
}

impl Scheduler {
    pub const ALL: [Self; 7] = [
        Self::Cosmos,
        Self::Cake,
        Self::Eevdf,
        Self::Lavd,
        Self::Bpfland,
        Self::Rusty,
        Self::Flash,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Cosmos => "scx_cosmos",
            Self::Cake => "scx_cake",
            Self::Eevdf => "scx_eevdf",
            Self::Lavd => "scx_lavd",
            Self::Bpfland => "scx_bpfland",
            Self::Rusty => "scx_rusty",
            Self::Flash => "scx_flash",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.name() == name)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Private,
    Format,
    InvalidChange,
    MultipleFiles,
    Unit,
    Program,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sched_ext policy: {self:?}")
    }
}

impl std::error::Error for Issue {}

#[cfg(test)]
mod tests;
