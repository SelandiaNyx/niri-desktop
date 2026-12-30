//! Compare Studio's observed outputs with a fresh Niri reply before issuing
//! any commands. A step owns its inverse. No Off/On, automatic modes or
//! replacement modelines are synthesized for unrelated outputs.

use std::collections::{HashMap, HashSet};

use crate::niri::{NiriOutput, NiriOutputAction as Action};

use super::model::{
    Checked, DisplayEdit, DisplayError as Error, DisplayTarget, MAX_OUTPUTS, RefreshPolicy,
};

pub(super) type Outputs = HashMap<String, NiriOutput>;
pub(super) type Targets = HashMap<String, DisplayTarget>;

#[derive(Debug)]
pub(super) struct Step {
    pub name: String,
    pub apply: Action,
    pub restore: Action,
}

#[derive(Debug)]
pub(super) struct Plan {
    pub outputs: Outputs,
    pub before: Targets,
    pub after: Targets,
    pub steps: Vec<Step>,
}

fn valid_connector(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name.trim() == name
        && !name
            .chars()
            .any(|c| c.is_control() || crate::niri::is_bidi_or_format_char(c))
}

impl Plan {
    pub fn new(outputs: Outputs, before: Targets, edits: Vec<DisplayEdit>) -> Checked<Self> {
        if outputs.is_empty()
            || outputs.len() > MAX_OUTPUTS
            || edits.is_empty()
            || edits.len() != before.len()
            || edits.len() > MAX_OUTPUTS
        {
            return Err(Error::Changed);
        }
        let mut names = HashSet::new();
        let peers: Vec<_> = outputs.values().collect();
        for (name, output) in &outputs {
            if name != &output.name
                || !valid_connector(name)
                || !names.insert(name.to_ascii_lowercase())
                || output.modes.len() > 1024
            {
                return Err(Error::Invalid);
            }
            // Niri compares connector and full identity case-insensitively.
            // Do not let a connector accidentally select someone else's EDID.
            if peers.iter().any(|peer| {
                peer.name != *name
                    && name.eq_ignore_ascii_case(&format!(
                        "{} {} {}",
                        peer.make,
                        peer.model,
                        peer.serial.as_deref().unwrap_or("Unknown")
                    ))
            }) {
                return Err(Error::Invalid);
            }
            if output.current_mode.is_some() != before.contains_key(name) {
                return Err(Error::Unsupported);
            }
        }

        let mut after = HashMap::new();
        let mut steps = Vec::new();
        for DisplayEdit {
            mut observed,
            target,
        } in edits
        {
            let name = &observed.name;
            let output = outputs.get(name).ok_or(Error::Changed)?;
            let current = *before.get(name).ok_or(Error::Changed)?;
            if current.refresh == RefreshPolicy::OnDemand {
                observed.vrr_enabled = output.vrr_enabled;
            }
            if observed != *output || after.insert(name.clone(), target).is_some() {
                return Err(Error::Changed);
            }
            validate_target(output, current, target)?;
            if current == target {
                continue;
            }
            let mut add = |apply: Action, restore: Action| {
                if apply != restore {
                    steps.push(Step {
                        name: name.clone(),
                        apply,
                        restore,
                    });
                }
            };
            let mode = |index: usize| {
                let m = &output.modes[index]; // both indices checked by validate_target
                Action::Mode {
                    width: m.width,
                    height: m.height,
                    refresh: Some(m.refresh_hz()),
                }
            };
            let rotation = |t: DisplayTarget| Action::Transform(t.transform.kdl().into());
            let position = |(x, y)| Action::Position { x, y };
            let vrr = |r| Action::Vrr {
                vrr: r != RefreshPolicy::Off,
                on_demand: r == RefreshPolicy::OnDemand,
            };
            add(mode(target.mode_index), mode(current.mode_index));
            add(Action::Scale(target.scale), Action::Scale(current.scale));
            add(rotation(target), rotation(current));
            add(position(target.position), position(current.position));
            add(vrr(target.refresh), vrr(current.refresh));
        }
        // Selector-only edits are legitimate. They change the saved KDL, not
        // the connector addressed by live IPC.
        if before == after {
            return Err(Error::Invalid);
        }
        Ok(Self {
            outputs,
            before,
            after,
            steps,
        })
    }

    pub fn topology_matches(&self, now: &Outputs) -> bool {
        self.outputs.len() == now.len()
            && self.outputs.iter().all(|(name, old)| {
                now.get(name).is_some_and(|new| {
                    same_device(old, new)
                        && old.modes == new.modes
                        && old.current_mode.is_some() == new.current_mode.is_some()
                })
            })
    }

    pub fn matches(&self, now: &Outputs, target: &Targets) -> bool {
        self.topology_matches(now)
            && target.iter().all(|(name, t)| {
                let Some(out) = now.get(name) else {
                    return false;
                };
                let Some(live) = DisplayTarget::observed(out) else {
                    return false;
                };
                let Some(reference) = self.outputs.get(name) else {
                    return false;
                };
                // Compare physical mode values, not just an index into a possibly
                // re-ordered connector list. Acknowledgement alone is insufficient.
                out.modes.get(live.mode_index) == reference.modes.get(t.mode_index)
                    && (live.scale - t.scale).abs() < 0.0001
                    && live.position == t.position
                    && live.transform == t.transform
                    && (t.refresh == RefreshPolicy::OnDemand || live.refresh == t.refresh)
            })
    }

    pub fn undo_edits(&self, actual: &Outputs) -> Checked<Vec<DisplayEdit>> {
        self.before
            .iter()
            .map(|(name, target)| {
                let observed = actual.get(name).ok_or(Error::Changed)?.clone();
                // Undo is intentionally scoped to the same connected hardware
                // and mode list. An unplug/replug requires a fresh user choice.
                if self
                    .outputs
                    .get(name)
                    .is_none_or(|old| old.modes != observed.modes)
                {
                    return Err(Error::Changed);
                }
                Ok(DisplayEdit {
                    observed,
                    target: *target,
                })
            })
            .collect()
    }
}

pub(super) fn same_device(a: &NiriOutput, b: &NiriOutput) -> bool {
    a.name == b.name
        && a.make == b.make
        && a.model == b.model
        && a.serial == b.serial
        && a.physical_size == b.physical_size
        && a.vrr_supported == b.vrr_supported
}

fn validate_target(
    output: &NiriOutput,
    current: DisplayTarget,
    target: DisplayTarget,
) -> Checked<()> {
    if !target.scale.is_finite()
        || target.scale <= 0.0
        || (target.scale != current.scale && !(0.5..=4.0).contains(&target.scale))
    {
        return Err(Error::Invalid);
    }
    let mode = output.modes.get(target.mode_index).ok_or(Error::Invalid)?;
    if output.modes.get(current.mode_index).is_none()
        || mode.width == 0
        || mode.height == 0
        || mode.refresh_rate == 0
    {
        return Err(Error::Invalid);
    }
    if (output.is_custom_mode && target.mode_index != current.mode_index)
        || (current.refresh != target.refresh && !output.vrr_supported)
    {
        return Err(Error::Unsupported);
    }
    // Large coordinates may overflow compositor layout arithmetic. Verify
    // both extents after applying orientation and fractional scaling.
    let (mut w, mut h) = (mode.width, mode.height);
    if target.transform.swaps_axes() {
        std::mem::swap(&mut w, &mut h);
    }
    for (p, len) in [(target.position.0, w), (target.position.1, h)] {
        let end = f64::from(p) + (f64::from(len) / target.scale).ceil();
        if end > f64::from(i32::MAX) || p == i32::MIN {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}
