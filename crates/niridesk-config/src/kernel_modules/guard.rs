//! Differential safety checks for module policies. A privileged writer
//! supplies its own fresh /proc/modules and peer file, never caller claims.
//! Only newly introduced names require runtime information. This keeps
//! removal and reversal of a first creation possible if procfs disappears.

use super::{ModulePolicy, names::key, validate_name};
use std::collections::{HashMap, HashSet};

pub const MAX_PROC_MODULES_BYTES: usize = 512 * 1024;
pub const MAX_PARSED_MODULES: usize = 4096;

impl ModulePolicy {
    pub fn peer(self) -> Self {
        match self {
            Self::Load => Self::Blacklist,
            Self::Blacklist => Self::Load,
        }
    }

    /// Includes names newly restored by undo. Moving lines or switching
    /// from a hyphen to an underscore does not create a new target.
    pub fn additions(
        self,
        before: Option<&str>,
        after: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let old = self.entries(before.unwrap_or_default())?;
        let mut new = self.entries(after.unwrap_or_default())?;
        let keys: HashSet<_> = old.iter().map(|name| key(name)).collect();
        new.retain(|name| !keys.contains(&key(name)));
        Ok(new)
    }
}

/// A request for both policies on one module has conflicting meanings.
/// None for the peer means the file is absent, not a permission failure.
pub fn validate_peer(
    policy: ModulePolicy,
    before: Option<&str>,
    after: Option<&str>,
    peer_text: Option<&str>,
) -> Result<(), String> {
    let added = policy.additions(before, after)?;
    if added.is_empty() {
        return Ok(());
    }
    let peer = policy.peer().entries(peer_text.unwrap_or_default())?;
    let occupied: HashSet<_> = peer.iter().map(|name| key(name)).collect();
    if added.iter().any(|name| occupied.contains(&key(name))) {
        return Err("module already present in the other boot policy".into());
    }
    Ok(())
}

/// A reusable parsed safety view. Never sanitize or truncate a name to
/// derive an actionable key. A collapsed or ambiguous row fails closed.
#[derive(Debug)]
pub struct LiveModules {
    busy: HashMap<String, bool>,
}

impl LiveModules {
    pub fn parse(text: &str) -> Result<Self, String> {
        const INVALID: &str = "invalid or incomplete /proc/modules";
        if text.is_empty() || text.len() > MAX_PROC_MODULES_BYTES || !text.ends_with('\n') {
            return Err(INVALID.into());
        }
        let mut busy = HashMap::new();
        for line in text.lines() {
            // Linux kernel/module/procfs.c emits name, byte size, usage
            // count, holders, state, address and optional taint flags.
            // CONFIG_MODULE_UNLOAD=n prints "- -" for unknown usage.
            let mut fields = line.split_ascii_whitespace();
            let name = fields.next().ok_or(INVALID)?;
            validate_name(name)?;
            let _size = fields
                .next()
                .ok_or(INVALID)?
                .parse::<u64>()
                .map_err(|_| INVALID)?;
            let count = fields.next().ok_or(INVALID)?;
            let holders = fields.next().ok_or(INVALID)?;
            let state = fields.next().ok_or(INVALID)?;
            let address = fields
                .next()
                .and_then(|s| s.strip_prefix("0x"))
                .ok_or(INVALID)?;
            if (count != "-" && count.parse::<i64>().is_err())
                || !matches!(state, "Live" | "Loading" | "Unloading")
                || address.is_empty()
                || !address.bytes().all(|b| b.is_ascii_hexdigit())
                || line.bytes().any(|b| b.is_ascii_control() && b != b'\t')
                || busy.len() >= MAX_PARSED_MODULES
            {
                return Err(INVALID.into());
            }
            // A nonempty holder column also covers [permanent], which
            // should be protected even with a reported count of zero.
            let in_use = count != "0" || holders != "-" || state != "Live";
            if busy.insert(key(name), in_use).is_some() {
                return Err(INVALID.into());
            }
        }
        Ok(Self { busy })
    }

    /// Modules absent from a complete listing can be configured for a
    /// future boot. This check does not assert that a module is installed.
    pub fn in_use(&self, name: &str) -> bool {
        self.busy.get(&key(name)).copied().unwrap_or_default()
    }
}

/// Call for every blacklist save or undo, in addition to the syntax check.
pub fn validate_live(
    before: Option<&str>,
    after: Option<&str>,
    proc_modules: Option<&str>,
) -> Result<(), String> {
    let added = ModulePolicy::Blacklist.additions(before, after)?;
    if added.is_empty() {
        return Ok(());
    }
    let live = LiveModules::parse(proc_modules.ok_or("cannot verify live kernel modules")?)?;
    if added.iter().any(|name| live.in_use(name)) {
        return Err("cannot blacklist an in-use or changing module".into());
    }
    Ok(())
}
