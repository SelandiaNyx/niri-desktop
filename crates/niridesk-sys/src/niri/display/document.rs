//! Read Niri's KDL v1 output rules with source spans. Never reformat the
//! document. The compositor still validates the complete candidate tree.
//! Display declarations are deliberately small, with bounded nesting even
//! for slash-dash comments that the parser would otherwise visit recursively.

use kdl::{KdlDocument, KdlNode};

use super::model::{Checked, DisplayError as Error, DisplayTarget, RefreshPolicy};
use super::plan::{Outputs, Targets};
use crate::niri::{NiriOutput, OutputIdentityMode};

pub(super) const MAX_BYTES: usize = 512 * 1024;
pub(super) const DISPLAY_FILE: &str = "conf/display-settings.kdl";
const LEGACY_HEADER: &str = "// Managed by NiriDesk Studio — validated via `niri validate -c`";

pub(super) fn parse(text: &str) -> Checked<KdlDocument> {
    // kdl v1's nom parser recurses into child nodes, slash-dashes, and
    // *each* slash or star inside a block comment. Bound all three before
    // calling it, even if that conservatively counts tokens in a string.
    if text.len() > MAX_BYTES || text.contains('\0') {
        return Err(Error::Configuration);
    }
    let blocks = text.matches('{').count();
    let omitted = text.matches("/-").count();
    let comment = text.contains("/*");
    if blocks > 128 || omitted > 32 || comment && text.matches(['/', '*']).count() > 256 {
        return Err(Error::Configuration);
    }
    let parse = || text.parse().map_err(|_| Error::Configuration);
    if blocks + omitted <= 4 && !comment {
        return parse();
    }
    // Worker stacks are small and nom expands considerably in debug builds.
    // Reserve a temporary larger stack for complex files only. A failed
    // thread spawn disables this editor instead of aborting the desktop.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn_scoped(scope, parse)
            .map_err(|_| Error::Configuration)?
            .join()
            .map_err(|_| Error::Configuration)?
    })
}

pub(super) fn check_root(text: &str) -> Checked<KdlDocument> {
    let root = parse(text)?;
    // Do not write a perfectly valid file ignored by this configuration.
    // Niri takes the first matching output. Earlier rules/includes may mask us.
    for node in root.nodes() {
        match node.name().value() {
            "include" if string(node) == Some(DISPLAY_FILE) => return Ok(root),
            "include" | "output" => break,
            _ => {}
        }
    }
    Err(Error::Configuration)
}

fn string(node: &KdlNode) -> Option<&str> {
    node.get(0)?.value().as_string()
}

pub(super) struct Rules<'a> {
    pub text: &'a str,
    doc: KdlDocument,
}

impl<'a> Rules<'a> {
    pub fn parse(text: &'a str) -> Checked<Self> {
        let doc = parse(text)?;
        if doc
            .nodes()
            .iter()
            .any(|node| node.name().value() == "include")
        {
            // It is unsafe to assume a relative include contains no higher
            // priority rules. Do not move includes between directories.
            return Err(Error::Configuration);
        }
        Ok(Self { text, doc })
    }

    /// Match both connector and full identity, including a previous deliberate
    /// connector pin. Migrate the former two-part spelling only in documents
    /// with the legacy writer's exact header and an unambiguous model.
    pub fn matching(
        &self,
        output: &NiriOutput,
        peers: &[&NiriOutput],
    ) -> Checked<Option<&KdlNode>> {
        let auto = output.resolve_kdl_selector(peers, OutputIdentityMode::AutoEdid);
        let full = format!(
            "{} {} {}",
            output.make,
            output.model,
            output.serial.as_deref().unwrap_or("Unknown")
        );
        let legacy = (self.text.lines().next() == Some(LEGACY_HEADER)
            && auto.uses_edid
            && auto.fallback_reason.is_some())
        .then(|| format!("{} {}", output.make, output.model));
        let mut found = None;
        for node in self
            .doc
            .nodes()
            .iter()
            .filter(|n| n.name().value() == "output")
        {
            let id = string(node).ok_or(Error::Configuration)?;
            if id.eq_ignore_ascii_case(&full)
                && !auto.uses_edid
                && peers.iter().any(|other| {
                    other.name != output.name
                        && id.eq_ignore_ascii_case(&format!(
                            "{} {} {}",
                            other.make,
                            other.model,
                            other.serial.as_deref().unwrap_or("Unknown")
                        ))
                })
            {
                // Changing the first matching shared rule would affect another monitor.
                return Err(Error::Conflict);
            }
            if id.eq_ignore_ascii_case(&output.name)
                || id.eq_ignore_ascii_case(&full)
                || legacy.as_ref().is_some_and(|s| id.eq_ignore_ascii_case(s))
            {
                if found.is_some() {
                    return Err(Error::Conflict);
                }
                found = Some(node);
            }
        }
        Ok(found)
    }

    pub fn targets(&self, outputs: &Outputs) -> Checked<Targets> {
        let peers: Vec<_> = outputs.values().collect();
        let mut targets = Targets::new();
        for output in &peers {
            if output.current_mode.is_none() {
                continue;
            }
            let mut target = DisplayTarget::observed(output).ok_or(Error::Unsupported)?;
            if let Some(node) = self.matching(output, &peers)? {
                if string(node).is_some_and(|name| name.eq_ignore_ascii_case(&output.name)) {
                    target.identity = OutputIdentityMode::Connector;
                }
                if output.vrr_supported
                    && let Some(vrr) = node
                        .children()
                        .and_then(|children| children.get("variable-refresh-rate"))
                    && vrr.get("on-demand").and_then(|e| e.value().as_bool()) == Some(true)
                {
                    target.refresh = RefreshPolicy::OnDemand;
                }
            }
            targets.insert(output.name.clone(), target);
        }
        Ok(targets)
    }
}
