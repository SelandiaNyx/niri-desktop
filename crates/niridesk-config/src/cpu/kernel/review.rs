//! Convert a complete topology into independent, reversible controls.
//! A choice is useful only when the prior value is also selectable.
//! Frequency samples are volatile and never serve as a version number.

use super::{
    Gate,
    scan::{Attribute, Field, Policy as Row, State},
};
use crate::{
    cpu::{Block, Control, Inventory, Key, Policy, Reading, protocol},
    proof,
};

fn number(text: &str) -> Option<u8> {
    let n: u8 = text.parse().ok()?;
    (n.to_string() == text).then_some(n)
}

fn percent(attr: &Attribute) -> Option<u8> {
    number(&attr.value).filter(|v| *v <= 100)
}

impl Field {
    fn display(&self) -> Option<String> {
        let raw = self.attr.value.as_str();
        match self.key {
            Key::Governor(_) if protocol::token(raw) => Some(raw.into()),
            Key::Preference(_) if protocol::token(raw) || number(raw).is_some() => Some(raw.into()),
            Key::Preference(_)
                if raw
                    .strip_prefix("dynamic(profile:")
                    .and_then(|s| s.strip_suffix(')'))
                    .is_some_and(protocol::token) =>
            {
                Some("dynamic".into())
            }
            _ if self.key.enabled(raw).is_some() => Some(raw.into()),
            _ => None,
        }
    }

    fn choices(&self) -> Vec<String> {
        match self.key {
            Key::Governor(_) | Key::Preference(_) => self
                .list
                .as_ref()
                .and_then(|a| protocol::options(&a.value))
                .unwrap_or_default(),
            _ => vec!["0".into(), "1".into()],
        }
    }
}

impl State {
    fn guard(&self, field: &Field, policy: Option<&Row>) -> Result<(), Block> {
        if self.partial || self.sleep[0].is_none() || self.policies.is_empty() {
            return Err(Block::Unverified);
        }
        if !field.attr.writable {
            return Err(Block::ReadOnly);
        }
        if let Some(policy) = policy {
            let driver = policy.driver.value.as_str();
            match field.key {
                Key::Governor(_) => {
                    // Intel HWP performance forces EPP/EPB to zero and
                    // powersave restores private driver state. AMD active
                    // mode may also replace dynamic EPP. A single governor
                    // write cannot prove or undo those hidden transitions.
                    if policy.preference.is_some() || crate::cpu::active_scaling(driver) {
                        return Err(Block::CoupledPreference);
                    }
                }
                Key::Preference(_) => {
                    let governor = policy.governor.attr.value.as_str();
                    if governor == "performance" {
                        return Err(Block::PerformanceLock);
                    }
                    if governor != "powersave" {
                        return Err(Block::Unverified);
                    }
                    if field.display().as_deref() == Some("dynamic") {
                        return Err(Block::DynamicPreference);
                    }
                }
                Key::Boost(_) => {
                    for gate in &self.globals {
                        if gate.key != Key::GlobalBoost {
                            return Err(Block::ConflictingBoost);
                        }
                        if gate.attr.value != "1" {
                            return Err(Block::BoostGate);
                        }
                    }
                }
                _ => return Err(Block::Unverified),
            }
        } else {
            // The CPUFreq master switch rewrites all local boost flags,
            // potentially destroying a mixed configuration. It is not an
            // alternative path around a missing or disabled local control.
            if self.globals.len() != 1 || self.policies.iter().any(|p| p.boost.is_some()) {
                return Err(Block::ConflictingBoost);
            }
            if !self.offline.is_empty() || self.present != self.online {
                return Err(Block::Unverified);
            }
            if field.key == Key::NoTurbo {
                if self
                    .policies
                    .iter()
                    .any(|p| !matches!(p.driver.value.as_str(), "intel_pstate" | "intel_cpufreq"))
                {
                    return Err(Block::ConflictingBoost);
                }
                // store_no_turbo may clamp global.min_perf_pct without
                // restoring it. show_turbo_pct uses the share of turbo
                // bins. With minimum ratio m >= 1 and maximum M <= T,
                // (M-m+1)/(T-m+1) <= M/T. Use a conservative one-point
                // margin for fixed-point rounding. Per-policy limits can
                // omit the global floor, in which case there is no such knob.
                let pct = self
                    .turbo_pct
                    .as_ref()
                    .and_then(percent)
                    .filter(|p| (1..100).contains(p))
                    .ok_or(Block::Unverified)?;
                if self
                    .floor
                    .as_ref()
                    .is_some_and(|floor| percent(floor).is_none_or(|min| min >= 100 - pct))
                {
                    return Err(Block::MinimumLimit);
                }
            }
        }
        Ok(())
    }

    pub fn candidate(&self) -> bool {
        self.policies
            .iter()
            .any(|p| p.fields().any(|f| self.guard(f, Some(p)).is_ok()))
            || self.globals.iter().any(|f| self.guard(f, None).is_ok())
    }

    /// Bind membership, policy identity, sleep and manager state once. The
    /// selected policy additionally binds all its coupled settings. A change
    /// elsewhere need not erase this policy's independent undo history.
    fn topology(&self, gate: &Gate) -> String {
        let rows = self
            .policies
            .iter()
            .map(|p| (p.id, p.dir, &p.driver, &p.online, &p.related))
            .collect::<Vec<_>>();
        let context = (
            self.cpu,
            self.freq,
            self.intel,
            self.sleep,
            &self.online,
            &self.present,
            &self.offline,
            rows,
            &self.floor,
            &self.turbo_pct,
            gate,
        );
        proof::content("cpu-topology-v1", Some(&format!("{context:?}")))
    }

    fn control(&self, field: &Field, row: Option<&Row>, gate: &Gate, topology: &str) -> Control {
        let key = field.key;
        let choices = field.choices();
        let current = field.display();
        let action = (|| {
            self.guard(field, row)?;
            let value = current.as_deref().ok_or(Block::Unverified)?;
            if !key.selectable(value) || !choices.iter().any(|v| v == value) {
                return Err(Block::NoRestore);
            }
            if !choices.iter().any(|v| v != value && key.selectable(v)) {
                return Err(Block::NoAlternative);
            }
            let manager = gate.as_ref().map_err(|e| Block::Policy(*e))?;
            if !proof::is_token(manager) {
                return Err(Block::Unverified);
            }
            // The target value itself lives in Reading::version. Exclude
            // exactly that one string so we can predict the next revision
            // without assuming any other driver value will also change.
            let siblings = row
                .map(std::slice::from_ref)
                .unwrap_or(&self.policies)
                .iter()
                .flat_map(Row::fields)
                .chain(&self.globals)
                .filter(|f| f.key != key)
                .collect::<Vec<_>>();
            let stamp = (topology, field.attr.node, &field.list, siblings);
            let id = proof::content(&key.scope(), Some(&format!("{stamp:?}")));
            Reading::from_identity(key, id, &choices, value).ok_or(Block::NoRestore)
        })();
        Control {
            key,
            current,
            choices,
            action,
        }
    }

    pub fn inventory(&self, gate: &Gate) -> Inventory {
        let topology = self.topology(gate);
        let policies = self
            .policies
            .iter()
            .map(|row| {
                let show = |field| self.control(field, Some(row), gate, &topology);
                Policy {
                    id: row.id,
                    driver: row.driver.value.clone(),
                    online: row.online.clone(),
                    related: row.related.clone(),
                    governor: show(&row.governor),
                    preference: row.preference.as_ref().map(show),
                    boost: row.boost.as_ref().map(show),
                }
            })
            .collect();
        Inventory {
            policies,
            global: self
                .globals
                .iter()
                .map(|f| self.control(f, None, gate, &topology))
                .collect(),
            partial: self.partial,
            online: self.online.clone(),
            present: self.present.clone(),
            offline_policies: self
                .offline
                .iter()
                .map(|(id, _, related)| (*id, related.clone()))
                .collect(),
        }
    }
}
