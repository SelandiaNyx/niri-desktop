//! Join the PipeWire graph with optional batch counters. Node names persist
//! across unplug/replug, and numeric ids can be reused. A sample and a
//! write review require the same server and the same node/device serials.
//! Only the configured name belongs in the persistent WirePlumber rule.

use super::{UsbAudioSinkGuardInfo, parse_render::checked_nodes};
use crate::audio::endpoint::PipeWireServer;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(PartialEq, Eq)]
struct Object {
    id: u32,
    serial: u64,
}

#[derive(PartialEq, Eq)]
struct Pair {
    node: Object,
    card: Object,
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Observation {
    pub(super) sinks: Vec<UsbAudioSinkGuardInfo>,
    pub(super) server: Option<PipeWireServer>,
    stamps: BTreeMap<String, Pair>,
}

fn unsigned(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let digits = value.as_str()?;
        digits
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| digits.parse().ok())?
    })
}

fn identify(item: &Value) -> Option<Object> {
    let id = u32::try_from(unsigned(item.get("id")?)?).ok()?;
    let serial = unsigned(item.pointer("/info/props/object.serial")?)?;
    (id > 0 && id < u32::MAX && serial > 0).then_some(Object { id, serial })
}

fn verify_pair(item: &Value, nodes: &BTreeMap<u32, &Value>) -> Option<Pair> {
    let node = identify(item)?;
    let device = u32::try_from(unsigned(item.pointer("/info/props/device.id")?)?).ok()?;
    let parent = *nodes.get(&device)?;
    if parent.get("type")?.as_str()? != "PipeWire:Interface:Device"
        || parent.pointer("/info/props/device.bus")?.as_str()? != "usb"
    {
        return None;
    }
    Some(Pair {
        node,
        card: identify(parent)?,
    })
}

impl Observation {
    pub(super) fn parse(input: &str, server: Option<PipeWireServer>) -> Option<Self> {
        let items: Vec<Value> = serde_json::from_str(input).ok()?;
        let mut sinks = checked_nodes(&items)?;
        let mut index = BTreeMap::new();
        let mut names = BTreeMap::new();
        for item in &items {
            if let Some(id) = item
                .get("id")
                .and_then(unsigned)
                .and_then(|id| u32::try_from(id).ok())
                && index.insert(id, item).is_some()
            {
                return None;
            }
            if let Some(name) = item
                .pointer("/info/props/node.name")
                .and_then(Value::as_str)
            {
                names.insert(name, item);
            }
        }
        // A stale or virtual node must not suppress other verified outputs.
        let mut stamps = BTreeMap::new();
        sinks.retain(|sink| {
            let Some(pair) = names
                .get(sink.node_name.as_str())
                .and_then(|item| verify_pair(item, &index))
            else {
                return false;
            };
            stamps.insert(sink.node_name.clone(), pair);
            true
        });
        Some(Self {
            sinks,
            server,
            stamps,
        })
    }

    pub(super) fn underbuffered(mut self) -> Self {
        self.sinks
            .retain(UsbAudioSinkGuardInfo::needs_headroom_guard);
        self.stamps
            .retain(|name, _| self.sinks.iter().any(|s| &s.node_name == name));
        self
    }

    pub(super) fn measure(&mut self, top: &str) -> Option<u64> {
        let rows = latest(top);
        if self.sinks.is_empty() {
            return None;
        }
        for sink in &mut self.sinks {
            sink.xrun_errors = self.stamps.get(&sink.node_name).and_then(|pair| {
                let sample = rows.get(&pair.node.id)?.as_ref()?;
                (sample.0 == sink.node_name).then_some(sample.1)
            });
        }
        self.sinks
            .iter()
            .try_fold(0_u64, |sum, s| Some(sum.saturating_add(s.xrun_errors?)))
    }
}

// pw-top's first frame may be empty. Missing, sleeping, truncated or
// duplicated rows in the final frame say nothing about the error count.
fn latest(input: &str) -> BTreeMap<u32, Option<(&str, u64)>> {
    const HEADER: &str = "S ID QUANT RATE WAIT BUSY W/Q B/Q ERR FORMAT NAME";
    let mut rows = BTreeMap::new();
    let mut header = false;
    for line in input.lines() {
        let mut fields = line.split_ascii_whitespace();
        let (Some(state), Some(id)) = (fields.next(), fields.next()) else {
            continue;
        };
        if (state, id) == ("S", "ID") {
            header = line
                .split_ascii_whitespace()
                .eq(HEADER.split_ascii_whitespace());
            rows.clear();
            continue;
        }
        let Ok(id) = id.parse::<u32>() else { continue };
        if !header {
            continue;
        }
        let row = (|| {
            if !matches!(state, "R" | "T" | "t") {
                return None;
            }
            let count = fields.nth(6)?.parse::<u32>().ok()?;
            Some((fields.next_back()?, u64::from(count)))
        })();
        rows.entry(id).and_modify(|v| *v = None).or_insert(row);
    }
    rows
}

#[cfg(test)]
mod tests;
