//! Typed display requests cross a private socket to the short-lived preview
//! process. No request can specify an executable, config path or arbitrary KDL.
//! Preserve the compositor's original mode list to reject stale UI selections.

use serde::{Deserialize, Serialize};

use super::OutputTransform;
use crate::niri::{NiriOutput, OutputIdentityMode};

pub(super) const MAX_OUTPUTS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RefreshPolicy {
    Off,
    Always,
    OnDemand,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayTarget {
    pub mode_index: usize,
    pub scale: f64,
    pub transform: OutputTransform,
    pub position: (i32, i32),
    pub refresh: RefreshPolicy,
    pub identity: OutputIdentityMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayEdit {
    pub observed: NiriOutput,
    pub target: DisplayTarget,
}

impl DisplayTarget {
    /// Read-only observation. A disabled output, unknown transform or missing
    /// mode is never silently mapped to a primary mode or a normal transform.
    pub fn observed(output: &NiriOutput) -> Option<Self> {
        let logical = output.logical.as_ref().filter(|l| l.has_valid_geometry())?;
        let mode_index = output.current_mode?;
        let mode = output.modes.get(mode_index)?;
        if mode.width == 0 || mode.height == 0 || mode.refresh_rate == 0 {
            return None;
        }
        Some(Self {
            mode_index,
            scale: logical.scale,
            transform: OutputTransform::parse(&logical.transform)?,
            position: (logical.x, logical.y),
            // Outputs reports instantaneous VRR, not the stored policy.
            // An explicit on-demand rule can override this when loading KDL.
            refresh: if output.vrr_enabled {
                RefreshPolicy::Always
            } else {
                RefreshPolicy::Off
            },
            identity: OutputIdentityMode::AutoEdid,
        })
    }
}

/// Loaded with the monitor list. Comparing the revision at preview and
/// again at commit prevents a stale form from overwriting manual edits.
#[derive(Debug, Clone)]
pub struct DisplayContext {
    pub revision: [u8; 32],
    pub targets: std::collections::HashMap<String, DisplayTarget>,
    pub can_undo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PreviewRequest {
    Apply {
        edits: Vec<DisplayEdit>,
        revision: [u8; 32],
    },
    // This private message is exchanged only with the current executable.
    // Like Apply it carries the exact revision loaded by the visible form.
    Undo {
        revision: [u8; 32],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayError {
    /// No usable compositor client, or the one observed at startup went away.
    Unavailable,
    Busy,
    Changed,
    Invalid,
    Unsupported,
    Configuration,
    Conflict,
    Storage,
    NoUndo,
    Rejected,
    Unverified,
    /// Never present a normal cancellation message if recovery was partial.
    RecoveryIncomplete,
    GuardLost,
    /// A different controller changed a verified trial before it was saved.
    ExternalLayout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviewOutcome {
    Saved,
    Undone,
    Reverted,
}

pub(super) type Checked<T> = Result<T, DisplayError>;
