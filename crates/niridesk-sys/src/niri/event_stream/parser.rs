//! Forward-compatible JSON line decoder for Niri `"EventStream"` frames.
//!
//! Decodes each newline-delimited JSON event emitted by `niri-ipc 26.4.0` into `NiriEvent`.
//! Unknown variants, non-object/multi-key envelopes, and known variants with incompatible
//! future payloads downgrade cleanly to `NiriEvent::Unknown(val)` so the stream never stalls.
//! Only syntactically invalid JSON returns `Err(serde_json::Error)`.
//! Does NOT own socket framing/EOF buffering (`socket_rpc.rs`) or state transitions (`state.rs`).

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::super::models::{
    NiriCast, NiriKeyboardLayouts, NiriTimestamp, NiriWindow, NiriWindowLayout, NiriWorkspace,
};
use super::events::NiriEvent;

/// Decode a single variant payload, preserving the raw JSON value on schema mismatch.
fn decode_payload<T, F>(payload: Value, raw: Value, map: F) -> NiriEvent
where
    T: DeserializeOwned,
    F: FnOnce(T) -> NiriEvent,
{
    serde_json::from_value::<T>(payload)
        .map(map)
        .unwrap_or_else(|_| NiriEvent::Unknown(raw))
}

/// Parse a single newline-delimited JSON event line from Niri `"EventStream"`.
/// Unknown variants never fail deserialization; they map cleanly to `NiriEvent::Unknown`.
pub fn parse_niri_event(line: &str) -> Result<NiriEvent, serde_json::Error> {
    let val: Value = serde_json::from_str(line)?;
    if let Some(s) = val.as_str() {
        if s == "OutputsChanged" {
            return Ok(NiriEvent::OutputsChanged);
        }
        return Ok(NiriEvent::Unknown(val));
    }

    let Some(obj) = val.as_object() else {
        return Ok(NiriEvent::Unknown(val));
    };
    if obj.len() != 1 {
        return Ok(NiriEvent::Unknown(val));
    }
    let Some((variant, payload)) = obj.iter().next() else {
        return Ok(NiriEvent::Unknown(val));
    };

    let parsed = match variant.as_str() {
        "WorkspacesChanged" => {
            #[derive(Deserialize)]
            struct P {
                workspaces: Vec<NiriWorkspace>,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::WorkspacesChanged {
                workspaces: p.workspaces,
            })
        }
        "WorkspaceActivated" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
                focused: bool,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::WorkspaceActivated {
                id: p.id,
                focused: p.focused,
            })
        }
        "WorkspaceActiveWindowChanged" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: u64,
                active_window_id: Option<u64>,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| {
                NiriEvent::WorkspaceActiveWindowChanged {
                    workspace_id: p.workspace_id,
                    active_window_id: p.active_window_id,
                }
            })
        }
        "WorkspaceUrgencyChanged" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
                urgent: bool,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| {
                NiriEvent::WorkspaceUrgencyChanged {
                    id: p.id,
                    urgent: p.urgent,
                }
            })
        }
        "WindowsChanged" => {
            #[derive(Deserialize)]
            struct P {
                windows: Vec<NiriWindow>,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::WindowsChanged {
                windows: p.windows,
            })
        }
        "WindowOpenedOrChanged" => {
            #[derive(Deserialize)]
            struct P {
                window: NiriWindow,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::WindowOpenedOrChanged {
                window: p.window,
            })
        }
        "WindowClosed" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::WindowClosed {
                id: p.id,
            })
        }
        "WindowFocusChanged" => {
            #[derive(Deserialize)]
            struct P {
                id: Option<u64>,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::WindowFocusChanged {
                id: p.id,
            })
        }
        "WindowFocusTimestampChanged" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
                focus_timestamp: Option<NiriTimestamp>,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| {
                NiriEvent::WindowFocusTimestampChanged {
                    id: p.id,
                    focus_timestamp: p.focus_timestamp,
                }
            })
        }
        "WindowUrgencyChanged" => {
            #[derive(Deserialize)]
            struct P {
                id: u64,
                urgent: bool,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::WindowUrgencyChanged {
                id: p.id,
                urgent: p.urgent,
            })
        }
        "WindowLayoutsChanged" => {
            #[derive(Deserialize)]
            struct P {
                changes: Vec<(u64, NiriWindowLayout)>,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::WindowLayoutsChanged {
                changes: p.changes,
            })
        }
        "KeyboardLayoutsChanged" => {
            #[derive(Deserialize)]
            struct P {
                keyboard_layouts: NiriKeyboardLayouts,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| {
                NiriEvent::KeyboardLayoutsChanged {
                    keyboard_layouts: p.keyboard_layouts,
                }
            })
        }
        "KeyboardLayoutSwitched" => {
            #[derive(Deserialize)]
            struct P {
                idx: u8,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::KeyboardLayoutSwitched {
                idx: p.idx,
            })
        }
        "OverviewOpenedOrClosed" => {
            #[derive(Deserialize)]
            struct P {
                is_open: bool,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| {
                NiriEvent::OverviewOpenedOrClosed { is_open: p.is_open }
            })
        }
        "OutputsChanged" => match payload.as_object() {
            Some(map)
                if map.is_empty()
                    || (map.len() == 1 && map.get("outputs").is_some_and(Value::is_object)) =>
            {
                NiriEvent::OutputsChanged
            }
            _ => NiriEvent::Unknown(val),
        },
        "ConfigLoaded" => {
            #[derive(Deserialize)]
            struct P {
                failed: bool,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::ConfigLoaded {
                failed: p.failed,
            })
        }
        "ScreenshotCaptured" => {
            #[derive(Deserialize)]
            struct P {
                path: Option<String>,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::ScreenshotCaptured {
                path: p.path,
            })
        }
        "CastsChanged" => {
            #[derive(Deserialize)]
            struct P {
                casts: Vec<NiriCast>,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::CastsChanged {
                casts: p.casts,
            })
        }
        "CastStartedOrChanged" => {
            #[derive(Deserialize)]
            struct P {
                cast: NiriCast,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::CastStartedOrChanged {
                cast: p.cast,
            })
        }
        // Wire contract asymmetry: `CastStopped` carries `stream_id`, NOT `session_id`.
        "CastStopped" => {
            #[derive(Deserialize)]
            struct P {
                stream_id: u64,
            }
            decode_payload::<P, _>(payload.clone(), val, |p| NiriEvent::CastStopped {
                stream_id: p.stream_id,
            })
        }
        _ => NiriEvent::Unknown(val),
    };

    Ok(parsed)
}
