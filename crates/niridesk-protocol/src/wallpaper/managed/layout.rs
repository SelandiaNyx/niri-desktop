//! Optional managed layout capability. A client observes exact physical targets
//! on the same connection generation before preparing the whole layout. Older
//! renderers reject the new actions and still understand single-source Prepare.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::super::{LoadRequest, MediaKind};

/// A connector name alone is not an identity. Bind it to the wl_registry
/// global owned by the pinned daemon and the configured surface geometry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedOutput {
    pub global: u32,
    pub name: String,
    pub logical: [u32; 2],
    pub physical: [u32; 2],
    pub scale_120: u32,
}

impl ManagedOutput {
    pub fn concrete_name(name: &str) -> bool {
        !name.is_empty()
            && name.trim() == name
            && name != "*"
            && !name.eq_ignore_ascii_case("all")
            && !name.chars().any(char::is_control)
    }

    /// Canonical order makes a duplicate, an alias, or a missing connector
    /// a hard mismatch rather than an implicit wildcard.
    pub fn valid_layout<'a>(outputs: impl IntoIterator<Item = &'a Self>) -> bool {
        let mut seen = BTreeSet::new();
        let mut last = None;
        for output in outputs {
            if !Self::concrete_name(&output.name)
                || last.is_some_and(|name| name >= output.name.as_str())
                || output.global == 0
                || !seen.insert(output.global)
                || output.logical.contains(&0)
                || output.physical.contains(&0)
                || output.scale_120 == 0
            {
                return false;
            }
            last = Some(output.name.as_str());
        }
        last.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedAssignment {
    pub target: ManagedOutput,
    pub kind: MediaKind,
    pub load: LoadRequest,
}

impl ManagedAssignment {
    /// All targets are explicit. A preview or EOF playlist transition cannot
    /// substitute one output behind the initiating session's back.
    pub fn valid_batch(entries: &[Self]) -> bool {
        ManagedOutput::valid_layout(entries.iter().map(|entry| &entry.target))
            && entries.iter().all(|entry| {
                let load = &entry.load;
                load.output.as_ref() == Some(&entry.target.name)
                    && load.path.starts_with('/')
                    && !load.path.chars().any(char::is_control)
                    && load.fallback_image.is_none()
                    && load.finite_playback == Some(false)
                    && load.paused.is_some()
                    && load.muted.is_some()
            })
    }
}
