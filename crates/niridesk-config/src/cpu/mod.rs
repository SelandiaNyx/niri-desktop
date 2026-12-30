//! One CPUFreq policy, or a distinctly global acceleration control. Only
//! explicit choices from a stable kernel observation can cross the helper
//! boundary. No per-CPU aliases, CPU model checks, boot rules or bulk writes.

pub mod kernel;
mod protocol;
pub use protocol::{Key, LIMIT, Reading, Request, VERSION};

/// These drivers replace the generic governor's behavior. In particular,
/// an EPP endpoint alone does not prove that powersave is dynamic scaling:
/// a passive driver may expose EPP alongside ordinary CPUFreq governors.
pub fn active_scaling(driver: &str) -> bool {
    matches!(driver, "intel_pstate" | "amd-pstate-epp" | "amd_pstate_epp")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Unverified,
    ReadOnly,
    NoAlternative,
    NoRestore,
    CoupledPreference,
    PerformanceLock,
    DynamicPreference,
    ConflictingBoost,
    BoostGate,
    MinimumLimit,
    Policy(crate::power_policy::Issue),
}

#[derive(Clone)]
pub struct Control {
    pub key: Key,
    pub current: Option<String>,
    pub choices: Vec<String>,
    pub action: Result<Reading, Block>,
}

#[derive(Clone)]
pub struct Policy {
    pub id: u32,
    pub driver: String,
    /// Logical processors affected by a write right now, not policy numbers.
    pub online: Vec<u32>,
    /// Also includes offline processors sharing the hardware interface.
    pub related: Vec<u32>,
    pub governor: Control,
    pub preference: Option<Control>,
    pub boost: Option<Control>,
}

#[derive(Clone)]
pub struct Inventory {
    pub policies: Vec<Policy>,
    pub global: Vec<Control>,
    pub partial: bool,
    /// Read these independently of policy discovery. An incomplete or
    /// fully offline group must not disappear from the global scope.
    pub online: Vec<u32>,
    pub present: Vec<u32>,
    pub offline_policies: Vec<(u32, Vec<u32>)>,
}

impl Inventory {
    pub fn controls(&self) -> impl Iterator<Item = &Control> {
        self.policies
            .iter()
            .flat_map(|policy| {
                std::iter::once(&policy.governor)
                    .chain(policy.preference.iter())
                    .chain(policy.boost.iter())
            })
            .chain(&self.global)
    }
}
