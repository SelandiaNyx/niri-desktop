//! Payload-free names for latency reports. Classify before the clock starts.
//! A request can contain clipboard bytes, window labels or filesystem paths.
//! Never derive this name from Debug, serialized requests or daemon replies.

use niridesk_ipc::{DaemonRequest, MonkeyAction, OsdPayload, ShellSurface};

pub(super) fn operation(req: &DaemonRequest) -> &'static str {
    use DaemonRequest::*;
    match req {
        Surface { surface, .. } => match surface {
            ShellSurface::Launcher => "Surface.Launcher",
            ShellSurface::Clipboard => "Surface.Clipboard",
            ShellSurface::QuickDeck => "Surface.QuickDeck",
            ShellSurface::DynamicIsland => "Surface.DynamicIsland",
            ShellSurface::AiDrawer => "Surface.AiDrawer",
            ShellSurface::Studio(_) => "Surface.Studio",
            ShellSurface::Notifications => "Surface.Notifications",
            ShellSurface::PowerMenu => "Surface.PowerMenu",
            ShellSurface::Osd(_) => "Surface.Osd",
        },
        MonkeyProbe(action) => match action {
            MonkeyAction::InspectTree => "InspectTree",
            MonkeyAction::RapidSurfaceToggle { .. } => "RapidSurfaceToggle",
            MonkeyAction::SyntheticKey { .. } => "SyntheticKey",
            MonkeyAction::SyntheticPointer { .. } => "SyntheticPointer",
            MonkeyAction::NotificationFlood { .. } => "NotificationFlood",
            MonkeyAction::ClipboardInject { .. } => "ClipboardInject",
            MonkeyAction::ThemeCycleStep { .. } => "ThemeCycleStep",
            MonkeyAction::KeyboardFocus => "KeyboardFocus",
            MonkeyAction::ProbeSession => "ProbeSession",
            MonkeyAction::HealthMetrics => "HealthMetrics",
        },
        Osd(payload) => match payload {
            OsdPayload::Volume { .. } => "Osd.Volume",
            OsdPayload::Brightness { .. } => "Osd.Brightness",
            OsdPayload::MicMute { .. } => "Osd.MicMute",
            OsdPayload::Custom { .. } => "Osd.Custom",
            _ => "Osd",
        },
        Launcher => "Launcher",
        Clipboard => "Clipboard",
        ClipboardClear => "ClipboardClear",
        QuickDeck => "QuickDeck",
        AiDrawer => "AiDrawer",
        Studio(_) => "Studio",
        Notifications => "Notifications",
        NotificationsClear => "NotificationsClear",
        DoNotDisturbToggle => "DoNotDisturbToggle",
        PowerMenu => "PowerMenu",
        BarToggle => "BarToggle",
        SetDockEdge { .. } => "SetDockEdge",
        SetRailStyle { .. } => "SetRailStyle",
        SetLocale { .. } => "SetLocale",
        PerfSet { .. } => "PerfSet",
        IdleToggle => "IdleToggle",
        ReloadTheme { .. } => "ReloadTheme",
        SetNightLight { .. } => "SetNightLight",
        ReloadRailLayout => "ReloadRailLayout",
        Ping => "Ping",
        GetStateSnapshot => "GetStateSnapshot",
        OpenStudioCard { .. } => "OpenStudioCard",
        LauncherCommands => "LauncherCommands",
        LauncherWindows => "LauncherWindows",
        ThemeToggle => "ThemeToggle",
        NightLightToggle => "NightLightToggle",
        DesktopMode { .. } => "DesktopMode",
        CastClearTarget => "CastClearTarget",
        ToggleOverview => "ToggleOverview",
        _ => "Other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monkey::LatencyTracker;
    use std::time::Duration;

    #[test]
    fn summary_tracks_first_maximum_across_merges_without_payloads() {
        let request = DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
            mime_type: "sensitive-format".into(),
            payload: b"sensitive data".to_vec(),
        });
        let mut latency = LatencyTracker::default();
        latency.record_us(2);
        let mut worker = LatencyTracker::default();
        worker.record_us(4);
        worker.record_named(operation(&request), Duration::from_micros(55));
        worker.record_named("another", Duration::from_micros(55));
        latency.extend_from(&worker);
        latency.extend_from(&LatencyTracker::default());
        let report = latency.summarize();
        assert_eq!(report.count, 4);
        assert_eq!(report.max_us, 55);
        assert_eq!(report.peak_operation.as_deref(), Some("ClipboardInject"));
        assert_eq!(report.peak_index, Some(2));
        assert!(
            !serde_json::to_string(&report)
                .unwrap()
                .contains("sensitive")
        );
        latency.record_us(56);
        assert_eq!(latency.summarize().peak_operation, None);
        assert_eq!(latency.summarize().peak_index, Some(4));
    }
}
