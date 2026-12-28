//! Niri IPC action and output-action enums with wire JSON serialization.
//!
//! Serializes `NiriAction` and `NiriOutputAction` into Niri `>= 26.04` JSON envelopes.
//! Does NOT open sockets or manage state snapshots.

use serde_json::{Value, json};

use super::models::{LayoutSwitchTarget, WorkspaceReference};
use super::NiriError;
use super::display::OutputTransform;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NiriAction {
    FocusWorkspace(WorkspaceReference),
    FocusWorkspaceUp,
    FocusWorkspaceDown,
    FocusWindow { id: u64 },
    CloseWindow { id: Option<u64> },
    FocusColumnLeft,
    FocusColumnRight,
    PowerOffMonitors,
    PowerOnMonitors,
    ToggleOverview,
    OpenOverview,
    CloseOverview,
    LoadConfigFile { path: Option<String> },
    DoScreenTransition { delay_ms: Option<u16> },
    SwitchLayout(LayoutSwitchTarget),
    Screenshot {
        show_pointer: bool,
        path: Option<String>,
    },
    ScreenshotScreen {
        write_to_disk: bool,
        show_pointer: bool,
        path: Option<String>,
    },
    ScreenshotWindow {
        id: Option<u64>,
        write_to_disk: bool,
        show_pointer: bool,
        path: Option<String>,
    },
    SetDynamicCastWindow {
        id: Option<u64>,
    },
    SetDynamicCastMonitor {
        output: Option<String>,
    },
    ClearDynamicCastTarget,
    StopCast {
        session_id: u64,
    },
    SetWorkspaceName {
        name: String,
        reference: Option<WorkspaceReference>,
    },
    UnsetWorkspaceName {
        reference: Option<WorkspaceReference>,
    },
    Spawn { command: Vec<String> },
}

pub(super) fn workspace_reference_to_wire(reference: &WorkspaceReference) -> Value {
    match reference {
        WorkspaceReference::Id(id) => json!({ "Id": id }),
        WorkspaceReference::Index(idx) => json!({ "Index": idx }),
        WorkspaceReference::Name(name) => json!({ "Name": name }),
    }
}

impl NiriAction {
    pub fn to_wire_json(&self) -> Value {
        let action_obj = match self {
            Self::FocusWorkspace(reference) => {
                json!({ "FocusWorkspace": { "reference": workspace_reference_to_wire(reference) } })
            }
            Self::FocusWorkspaceUp => json!({ "FocusWorkspaceUp": {} }),
            Self::FocusWorkspaceDown => json!({ "FocusWorkspaceDown": {} }),
            Self::FocusWindow { id } => json!({ "FocusWindow": { "id": id } }),
            Self::CloseWindow { id } => json!({ "CloseWindow": { "id": id } }),
            Self::FocusColumnLeft => json!({ "FocusColumnLeft": {} }),
            Self::FocusColumnRight => json!({ "FocusColumnRight": {} }),
            Self::PowerOffMonitors => json!({ "PowerOffMonitors": {} }),
            Self::PowerOnMonitors => json!({ "PowerOnMonitors": {} }),
            Self::ToggleOverview => json!({ "ToggleOverview": {} }),
            Self::OpenOverview => json!({ "OpenOverview": {} }),
            Self::CloseOverview => json!({ "CloseOverview": {} }),
            Self::LoadConfigFile { path } => json!({ "LoadConfigFile": { "path": path } }),
            Self::DoScreenTransition { delay_ms } => {
                json!({ "DoScreenTransition": { "delay_ms": delay_ms } })
            }
            Self::SwitchLayout(target) => {
                let layout = match target {
                    LayoutSwitchTarget::Next => json!("Next"),
                    LayoutSwitchTarget::Prev => json!("Prev"),
                    LayoutSwitchTarget::Index(idx) => json!({ "Index": idx }),
                };
                json!({ "SwitchLayout": { "layout": layout } })
            }
            Self::Screenshot { show_pointer, path } => {
                json!({ "Screenshot": { "show_pointer": show_pointer, "path": path } })
            }
            Self::ScreenshotScreen {
                write_to_disk,
                show_pointer,
                path,
            } => json!({
                "ScreenshotScreen": {
                    "write_to_disk": write_to_disk,
                    "show_pointer": show_pointer,
                    "path": path,
                }
            }),
            Self::ScreenshotWindow {
                id,
                write_to_disk,
                show_pointer,
                path,
            } => json!({
                "ScreenshotWindow": {
                    "id": id,
                    "write_to_disk": write_to_disk,
                    "show_pointer": show_pointer,
                    "path": path,
                }
            }),
            Self::SetDynamicCastWindow { id } => {
                json!({ "SetDynamicCastWindow": { "id": id } })
            }
            Self::SetDynamicCastMonitor { output } => {
                json!({ "SetDynamicCastMonitor": { "output": output } })
            }
            Self::ClearDynamicCastTarget => json!({ "ClearDynamicCastTarget": {} }),
            Self::StopCast { session_id } => {
                json!({ "StopCast": { "session_id": session_id } })
            }
            Self::SetWorkspaceName { name, reference } => {
                // Verified against Niri 26.04: field name is `workspace` (not `reference`).
                json!({
                    "SetWorkspaceName": {
                        "name": name,
                        "workspace": reference.as_ref().map(workspace_reference_to_wire),
                    }
                })
            }
            Self::UnsetWorkspaceName { reference } => {
                // Verified against Niri 26.04: field name is `reference`.
                json!({
                    "UnsetWorkspaceName": {
                        "reference": reference.as_ref().map(workspace_reference_to_wire),
                    }
                })
            }
            Self::Spawn { command } => json!({ "Spawn": { "command": command } }),
        };
        json!({ "Action": action_obj })
    }
}

/// Output runtime configuration commands matching Niri 26.04 `"Output"` wire requests.
#[derive(Debug, Clone, PartialEq)]
pub enum NiriOutputAction {
    Off,
    On,
    AutomaticMode,
    Mode {
        width: u16,
        height: u16,
        refresh: Option<f64>,
    },
    AutomaticScale,
    Scale(f64),
    Vrr {
        vrr: bool,
        on_demand: bool,
    },
    Transform(String),
    AutomaticPosition,
    Position {
        x: i32,
        y: i32,
    },
}

impl NiriOutputAction {
    /// Reject non-finite or non-positive geometry/scale/refresh values before IPC transmission.
    pub(super) fn validate(&self) -> Result<(), NiriError> {
        match self {
            Self::Mode {
                width,
                height,
                refresh,
            } => {
                if *width == 0 || *height == 0 {
                    return Err(NiriError::ValidationFailed(
                        "output mode width and height must be positive".into(),
                    ));
                }
                if let Some(hz) = refresh
                    && (!hz.is_finite() || *hz <= 0.0)
                {
                    return Err(NiriError::ValidationFailed(
                        "output mode refresh rate must be finite and positive".into(),
                    ));
                }
                Ok(())
            }
            Self::Transform(value) if OutputTransform::parse(value).is_none() => {
                Err(NiriError::ValidationFailed("unknown display transform".into()))
            }
            Self::Scale(scale) => {
                if !scale.is_finite() || *scale <= 0.0 {
                    return Err(NiriError::ValidationFailed(
                        "output scale must be finite and positive".into(),
                    ));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn to_wire_json(&self, output: &str) -> Value {
        let action = match self {
            Self::Off => json!("Off"),
            Self::On => json!("On"),
            Self::AutomaticMode => json!({ "Mode": { "mode": "Automatic" } }),
            Self::Mode {
                width,
                height,
                refresh,
            } => json!({
                "Mode": {
                    "mode": {
                        "Specific": {
                            "width": width,
                            "height": height,
                            "refresh": refresh.filter(|hz| hz.is_finite() && *hz > 0.0),
                        }
                    }
                }
            }),
            Self::AutomaticScale => json!({ "Scale": { "scale": "Automatic" } }),
            Self::Scale(scale) => {
                let scale_val = if scale.is_finite() && *scale > 0.0 {
                    json!(scale)
                } else {
                    Value::Null
                };
                json!({ "Scale": { "scale": { "Specific": scale_val } } })
            }
            Self::Vrr { vrr, on_demand } => {
                json!({ "Vrr": { "vrr": { "vrr": vrr, "on_demand": on_demand } } })
            }
            Self::Transform(transform) => json!({ "Transform": { "transform": OutputTransform::parse(transform) } }),
            Self::AutomaticPosition => json!({ "Position": { "position": "Automatic" } }),
            Self::Position { x, y } => {
                json!({ "Position": { "position": { "Specific": { "x": x, "y": y } } } })
            }
        };
        json!({
            "Output": {
                "output": output,
                "action": action,
            }
        })
    }
}

