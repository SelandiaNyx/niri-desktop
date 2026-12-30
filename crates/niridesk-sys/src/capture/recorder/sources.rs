//! Read optional picker support from the exact installed helper. A portal
//! service or an older helper that only supports authorization is not enough.
//! A failed diagnostic must never disable independent direct output capture.

use super::{RecordTarget, ScreenRecorderController, sanitized_niridesk_capture_tokio_command};
use serde::Deserialize;
use std::time::Duration;

const LIMIT: usize = 8192;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Sources {
    portal_recording_available: bool,
    portal_window_available: bool,
    available_source_types: u32,
}

fn supported(bytes: &[u8]) -> Vec<RecordTarget> {
    let Ok(sources) = serde_json::from_slice::<Sources>(bytes) else {
        return vec![];
    };
    let mut targets = Vec::new();
    // ScreenCast.AvailableSourceTypes bits 0 and 1 denote monitors and
    // windows. A device exposing only a virtual monitor is unsupported.
    if bytes.len() <= LIMIT
        && sources.portal_recording_available
        && sources.available_source_types & 3 != 0
    {
        targets.push(RecordTarget::Portal);
        if sources.portal_window_available && sources.available_source_types & 2 != 0 {
            targets.push(RecordTarget::FocusedWindow);
        }
    }
    targets
}

impl ScreenRecorderController {
    /// Call only when the recording options are visible. This diagnostic
    /// never requests a stream or opens the interactive system picker.
    pub async fn picker_targets() -> Vec<RecordTarget> {
        let Ok(mut command) = sanitized_niridesk_capture_tokio_command() else {
            return vec![];
        };
        command.args(["record", "--check", "--json"]);
        let output = crate::polkit::run_command_output_bounded_async(
            command,
            Duration::from_millis(3500),
            LIMIT + 1,
            "recording source check",
        )
        .await;
        match output {
            Ok(result) if result.status.success() => supported(&result.stdout),
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_portal_service_or_an_old_helper_cannot_authorize_window_capture() {
        assert!(supported(br#"{"portal_screencast_available":true}"#).is_empty());
        assert!(supported(br#"{"portal_window_available":true}"#).is_empty());
        assert!(supported(br#"{"portal_recording_available":"true"}"#).is_empty());
        assert!(supported(br#"{"portal_recording_available":true}"#).is_empty());
        assert!(
            supported(br#"{"portal_recording_available":true,"available_source_types":4}"#)
                .is_empty()
        );
        assert_eq!(supported(br#"{"portal_recording_available":true,"portal_window_available":true,"available_source_types":1}"#), [RecordTarget::Portal]);
        let both = br#"{"portal_recording_available":true,"portal_window_available":true,"available_source_types":3}"#;
        assert_eq!(
            supported(both),
            [RecordTarget::Portal, RecordTarget::FocusedWindow]
        );
        let mut padded = both.to_vec();
        padded.resize(LIMIT + 1, b' ');
        assert!(supported(&padded).is_empty());
    }
}
