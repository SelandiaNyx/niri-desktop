//! 3-state EDID anti-swap monitor identity selector for Niri outputs.
//!
//! Resolves a stable `output` match key using: (1) unique non-placeholder serial,
//! (2) unique make+model, or (3) physical connector fallback.
//! Does NOT perform socket I/O or write `display-settings.kdl`.

use serde::{Deserialize, Serialize};

use super::models::NiriOutput;

/// Strategy for writing persistent `output "<selector>"` blocks in `conf/display-settings.kdl`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputIdentityMode {
    /// Prefer EDID `make model serial` (or `make model` when serial is placeholder and model is unique).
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
        "unknown" | "none" | "n/a" | "na" | "null" | "0x0" | "default" | "serial" | "123456789" | "1234567890"
    )
}

impl NiriOutput {
    /// Resolve the safest persistent KDL `output "<selector>"` identifier across `peers`:
    /// 1. Unique non-placeholder `serial` -> `"<make> <model> <serial>"`
    /// 2. Placeholder/missing `serial` with unique `(make, model)` -> `"<make> <model>"`
    /// 3. Duplicate `(make, model)` without unique serial (or missing EDID) -> connector `name`
    pub fn resolve_kdl_selector(
        &self,
        peers: &[&NiriOutput],
        preferred: OutputIdentityMode,
    ) -> OutputSelectorResolution {
        if preferred == OutputIdentityMode::Connector {
            return OutputSelectorResolution {
                selector: self.name.clone(),
                uses_edid: false,
                fallback_reason: None,
            };
        }

        let make = self.make.trim();
        let model = self.model.trim();
        if make.is_empty() && model.is_empty() {
            return OutputSelectorResolution {
                selector: self.name.clone(),
                uses_edid: false,
                fallback_reason: Some(EdidFallbackReason::MissingEdid),
            };
        }

        let make_model = match (make.is_empty(), model.is_empty()) {
            (false, false) => format!("{make} {model}"),
            (false, true) => make.to_string(),
            (true, false) => model.to_string(),
            (true, true) => unreachable!(),
        };

        let norm_mm = (make.to_ascii_lowercase(), model.to_ascii_lowercase());
        if !is_placeholder_edid_serial(self.serial.as_deref()) {
            let serial = self.serial.as_deref().unwrap_or_default().trim();
            let norm_serial = serial.to_ascii_lowercase();
            let collides = peers.iter().any(|p| {
                p.name != self.name
                    && (p.make.trim().to_ascii_lowercase(), p.model.trim().to_ascii_lowercase())
                        == norm_mm
                    && p.serial
                        .as_deref()
                        .map(|s| s.trim().to_ascii_lowercase())
                        .as_deref()
                        == Some(norm_serial.as_str())
            });
            if !collides {
                return OutputSelectorResolution {
                    selector: format!("{make_model} {serial}"),
                    uses_edid: true,
                    fallback_reason: None,
                };
            }
            return OutputSelectorResolution {
                selector: self.name.clone(),
                uses_edid: false,
                fallback_reason: Some(EdidFallbackReason::DuplicateModelWithoutSerial),
            };
        }

        let has_duplicate_model = peers.iter().any(|p| {
            p.name != self.name
                && (p.make.trim().to_ascii_lowercase(), p.model.trim().to_ascii_lowercase())
                    == norm_mm
        });
        if has_duplicate_model {
            OutputSelectorResolution {
                selector: self.name.clone(),
                uses_edid: false,
                fallback_reason: Some(EdidFallbackReason::DuplicateModelWithoutSerial),
            }
        } else {
            OutputSelectorResolution {
                selector: make_model,
                uses_edid: true,
                fallback_reason: Some(EdidFallbackReason::PlaceholderSerial),
            }
        }
    }
}

