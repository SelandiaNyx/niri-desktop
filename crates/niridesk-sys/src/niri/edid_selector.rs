//! 3-state EDID anti-swap monitor identity selector for Niri outputs.
//!
//! Resolves a stable `output` match key using: (1) unique non-placeholder serial,
//! (2) unique model with the exact reported placeholder, or (3) connector fallback.
//! Does NOT perform socket I/O or write `display-settings.kdl`.

use serde::{Deserialize, Serialize};

use super::models::NiriOutput;

/// Strategy for writing persistent `output "<selector>"` blocks in `conf/display-settings.kdl`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputIdentityMode {
    /// Prefer EDID `make model serial`.
    #[default]
    AutoEdid,
    /// Always match by DRM connector name (e.g. `DP-6`, `HDMI-A-1`).
    Connector,
}

/// Reason why `NiriOutput::resolve_kdl_selector` could not use a full `make model serial` EDID key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdidFallbackReason {
    MissingEdid,
    PlaceholderSerial,
    DuplicateModelWithoutSerial,
}

/// Result of resolving a persistent KDL monitor selector under the 3-state EDID anti-collision policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputSelectorResolution {
    pub selector: String,
    pub uses_edid: bool,
    pub fallback_reason: Option<EdidFallbackReason>,
}

/// Return `true` when an EDID serial string is absent or a common firmware placeholder
/// (empty, all zeros, all `F`s, all hyphens, `"Unknown"`, `"0x0"`, `"123456789"`, etc.).
pub fn is_placeholder_edid_serial(serial: Option<&str>) -> bool {
    let Some(raw) = serial else {
        return true;
    };
    let s = raw.trim();
    if s.is_empty() {
        return true;
    }
    if s.bytes().all(|b| b == b'0' || b == b'-' || b == b' ')
        || s.bytes().all(|b| b.eq_ignore_ascii_case(&b'f'))
    {
        return true;
    }
    matches!(
        s.to_ascii_lowercase().as_str(),
        "unknown"
            | "none"
            | "n/a"
            | "na"
            | "null"
            | "0x0"
            | "default"
            | "serial"
            | "123456789"
            | "1234567890"
    )
}

/// Niri 26.04 compares the entire "make model serial" string, using
/// "Unknown" only for a missing value. Omitting the last field or rewriting a
/// literal placeholder produces a valid KDL file which matches no monitor.
fn full_name(output: &NiriOutput) -> String {
    format!(
        "{} {} {}",
        output.make,
        output.model,
        output.serial.as_deref().unwrap_or("Unknown")
    )
}

fn usable(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 256
        && part.trim() == part
        && !part
            .chars()
            .any(|c| c.is_control() || super::is_bidi_or_format_char(c))
}

impl NiriOutput {
    pub fn resolve_kdl_selector(
        &self,
        peers: &[&NiriOutput],
        preferred: OutputIdentityMode,
    ) -> OutputSelectorResolution {
        let connector = |fallback_reason| OutputSelectorResolution {
            selector: self.name.clone(),
            uses_edid: false,
            fallback_reason,
        };
        if preferred == OutputIdentityMode::Connector {
            return connector(None);
        }

        let placeholder = is_placeholder_edid_serial(self.serial.as_deref());
        let selector = full_name(self);
        // A connector of another output can itself equal a three-part EDID.
        // Compare the joined text as well as individual fields: a space in
        // the make is indistinguishable from a space in the model on the wire.
        if peers.iter().any(|other| {
            if other.name == self.name {
                return false;
            }
            let same_model = self.make.trim().eq_ignore_ascii_case(other.make.trim())
                && self.model.trim().eq_ignore_ascii_case(other.model.trim());
            let same_serial = self
                .serial
                .as_deref()
                .unwrap_or("Unknown")
                .trim()
                .eq_ignore_ascii_case(other.serial.as_deref().unwrap_or("Unknown").trim());
            selector.eq_ignore_ascii_case(&other.name)
                || selector.eq_ignore_ascii_case(&full_name(other))
                || (same_model && (placeholder || same_serial))
        }) {
            return connector(Some(EdidFallbackReason::DuplicateModelWithoutSerial));
        }
        // Never trim or sanitize an identity into another output's key.
        if !usable(&self.make)
            || !usable(&self.model)
            || self.serial.as_deref().is_some_and(|s| !usable(s))
            || (placeholder
                && self.make.eq_ignore_ascii_case("unknown")
                && self.model.eq_ignore_ascii_case("unknown"))
        {
            return connector(Some(EdidFallbackReason::MissingEdid));
        }
        OutputSelectorResolution {
            selector,
            uses_edid: true,
            fallback_reason: placeholder.then_some(EdidFallbackReason::PlaceholderSerial),
        }
    }
}
