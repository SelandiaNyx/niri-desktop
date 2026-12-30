//! Compare the ordered, active KDL nodes on either side of a raw edit.
//! Keep command arguments inside the reviewed worker state. Studio receives
//! only risk categories and never indexes or logs commands from other files.

use super::Warning;
use kdl::KdlNode;
use std::{io, path::Path};

#[derive(Default, PartialEq, Eq)]
pub(super) struct Effects {
    pub incomplete: bool,
    pub outputs: Vec<String>,
    commands: Vec<String>,
    includes: Vec<String>,
    locked: bool,
    startup: Vec<String>,
    environment: Vec<String>,
}

fn raw<'a>(node: &KdlNode, source: &'a str) -> io::Result<&'a str> {
    let pos = node.span().offset();
    source
        .get(pos..pos.saturating_add(node.span().len()))
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

/// Managed leaf callers already pin the surrounding graph and reject
/// includes. They must preserve any co-located output definitions too.
pub(super) fn leaf_outputs(source: &str) -> io::Result<Vec<&str>> {
    crate::niri::includes::parse(source)?
        .nodes()
        .iter()
        .filter(|node| node.name().value() == "output")
        .map(|node| raw(node, source))
        .collect()
}

impl Effects {
    pub fn record(
        &mut self,
        path: &Path,
        node: &KdlNode,
        text: &str,
        active: bool,
    ) -> io::Result<()> {
        let name = node.name().value();
        let key =
            || -> io::Result<String> { Ok(format!("{}\0{}", path.display(), raw(node, text)?)) };
        if name == "include" {
            self.includes.push(key()?);
            return Ok(());
        }
        // Environment changes can select a different executable for a
        // previously reviewed bare command without touching its binding.
        if name == "environment" {
            self.environment.push(key()?);
            return Ok(());
        }
        if matches!(name, "spawn-at-startup" | "spawn-sh-at-startup") {
            self.startup.push(key()?);
            return Ok(());
        }
        // Even a temporary publication can strand the user on a dark
        // screen. A raw edit has no independent display watchdog.
        if active && name == "output" {
            self.outputs.push(key()?);
        }
        let mut queue = vec![node];
        let mut command = false;
        while let Some(item) = queue.pop() {
            let action = item.name().value();
            let locked = item.entries().iter().any(|e| {
                e.name().is_some_and(|n| n.value() == "allow-when-locked")
                    && e.value().as_bool() != Some(false)
            });
            self.locked |= locked;
            command |= locked || matches!(action, "spawn" | "spawn-sh");
            if let Some(children) = item.children() {
                queue.extend(children.nodes())
            }
        }
        // An earlier binding can become effective when a later binding
        // disappears. Include *all* bindings and their chords in the
        // comparison when deciding whether locked actions could change.
        if command || matches!(name, "binds" | "recent-windows" | "switch-events") {
            self.commands.push(key()?);
        }
        Ok(())
    }

    pub fn warning(&self, old: &Self) -> Warning {
        let references =
            self.includes != old.includes || old.incomplete && !self.includes.is_empty();
        let commands = self.commands != old.commands || old.incomplete && !self.commands.is_empty();
        let environment = self.environment != old.environment;
        let startup = self.startup != old.startup
            || (old.incomplete || environment) && !self.startup.is_empty();
        Warning {
            references,
            actions: commands || environment,
            locked: (commands || environment) && self.locked,
            startup,
        }
    }
}
