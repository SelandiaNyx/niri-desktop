//! Focused unit tests for `dbus_services::power_logind` (policy serde, game matcher edge cases,
//! and side-effect-free `PerfOrchestrator` guards).

use niridesk_ipc::PerfMode;

use super::{PerfOrchestrator, PerfPolicyConfig, PerfTransitionOutcome, matches_gaming_window};
use crate::audio::AudioController;
use crate::niri::{NiriWindow, NiriWindowLayout};

fn mk_window(app_id: Option<&str>, title: Option<&str>) -> NiriWindow {
    NiriWindow {
        id: 1,
        title: title.map(ToOwned::to_owned),
        app_id: app_id.map(ToOwned::to_owned),
        pid: Some(42),
        workspace_id: Some(1),
        is_focused: true,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    }
}

#[test]
fn perf_policy_and_outcome_roundtrip_json() {
    let policy = PerfPolicyConfig::default();
    assert_eq!(policy.work_mode, PerfMode::Balanced);
    assert!(policy.auto_dynamic);
    assert!(policy.gaming_vrr);
    assert!(policy.gaming_low_latency_audio);
    assert!(policy.gaming_auto_dnd);
    assert!(policy.gaming_mute_wallpaper);
    assert!(policy.gaming_pause_wallpaper);
    assert!(policy.custom_game_app_ids.is_empty());

    let encoded = serde_json::to_string(&policy).expect("serialize PerfPolicyConfig");
    let decoded: PerfPolicyConfig =
        serde_json::from_str(&encoded).expect("deserialize PerfPolicyConfig");
    assert_eq!(decoded, policy);

    let outcome = PerfTransitionOutcome {
        mode: PerfMode::Gaming,
        auto_triggered: true,
        ppd_profile: "performance".to_string(),
        pipewire_force_quantum: Some(512),
        vrr_touched_outputs: vec!["DP-1".to_string()],
        recommended_dnd: Some(true),
        pause_wallpaper: true,
        mute_wallpaper: true,
    };
    let out_json = serde_json::to_string(&outcome).expect("serialize PerfTransitionOutcome");
    let out_decoded: PerfTransitionOutcome =
        serde_json::from_str(&out_json).expect("deserialize PerfTransitionOutcome");
    assert_eq!(out_decoded, outcome);
}

#[test]
fn gaming_window_matcher_handles_empty_exclusions_custom_and_titles() {
    assert!(!matches_gaming_window(&mk_window(None, None), &[]));
    assert!(!matches_gaming_window(&mk_window(Some("   "), Some("\t")), &[]));

    // Exclusions take precedence even when a matching custom rule is configured.
    let force_custom = vec!["steam".to_string(), "wallpaper".to_string()];
    assert!(!matches_gaming_window(
        &mk_window(Some("steam"), Some("Steam")),
        &force_custom
    ));
    assert!(!matches_gaming_window(
        &mk_window(Some("steam_app_431960"), Some("Wallpaper Engine")),
        &force_custom
    ));
    assert!(!matches_gaming_window(
        &mk_window(Some("linux-wallpaperengine"), Some("bg")),
        &force_custom
    ));
    assert!(!matches_gaming_window(
        &mk_window(Some("niridesk-wallpaperd"), Some("bg")),
        &force_custom
    ));
    assert!(!matches_gaming_window(
        &mk_window(Some("niridesk-wallpaper"), Some("bg")),
        &force_custom
    ));
    assert!(!matches_gaming_window(
        &mk_window(Some("mpvpaper"), Some("bg")),
        &force_custom
    ));

    // Empty custom rules must not match arbitrary windows.
    let empty_rules = vec![String::new()];
    assert!(!matches_gaming_window(
        &mk_window(Some("firefox"), Some("Docs")),
        &empty_rules
    ));

    // Case-insensitive custom substring match.
    let custom = vec!["MyIndieGame".to_string()];
    assert!(matches_gaming_window(
        &mk_window(Some("org.example.myindiegame"), Some("Play")),
        &custom
    ));

    // Built-in patterns and CJK title fallbacks.
    assert!(matches_gaming_window(
        &mk_window(Some("gamescope"), None),
        &[]
    ));
    assert!(matches_gaming_window(
        &mk_window(Some("PrismLauncher"), None),
        &[]
    ));
    assert!(matches_gaming_window(
        &mk_window(None, Some("鸣潮")),
        &[]
    ));
    assert!(matches_gaming_window(
        &mk_window(Some("other"), Some("异环")),
        &[]
    ));
    assert!(matches_gaming_window(
        &mk_window(Some("other"), Some("蓝色星原")),
        &[]
    ));
}

#[tokio::test]
async fn perf_orchestrator_accessors_and_noop_focus_events() {
    let policy = PerfPolicyConfig {
        work_mode: PerfMode::Eco,
        auto_dynamic: true,
        ..PerfPolicyConfig::default()
    };
    let mut orch = PerfOrchestrator::new(None, None, AudioController::new(false), policy);
    assert_eq!(orch.current_mode(), PerfMode::Eco);
    assert!(orch.is_auto_enabled());

    assert!(orch.on_focused_window_changed(None).await.is_none());
    assert!(
        orch.on_focused_window_changed(Some(&mk_window(Some("firefox"), Some("Browser"))))
            .await
            .is_none()
    );
    assert_eq!(orch.current_mode(), PerfMode::Eco);

    orch.set_auto_enabled(false);
    assert!(!orch.is_auto_enabled());
    assert!(
        orch.on_focused_window_changed(Some(&mk_window(Some("cs2"), Some("CS2"))))
            .await
            .is_none()
    );
    assert_eq!(orch.current_mode(), PerfMode::Eco);
}

#[test]
fn logind_session_id_and_ppd_profile_validators_reject_unsafe_inputs() {
    use super::logind::is_valid_logind_session_id;
    use super::power_profiles::is_valid_ppd_profile;

    assert!(is_valid_logind_session_id("c2"));
    assert!(is_valid_logind_session_id("12"));
    for bad in ["", "c2\nfoo", "c2 bar", "c2\u{202E}x", &"s".repeat(129)] {
        assert!(!is_valid_logind_session_id(bad), "sid={bad:?}");
    }

    assert!(is_valid_ppd_profile("power-saver"));
    assert!(is_valid_ppd_profile("balanced"));
    assert!(is_valid_ppd_profile("performance"));
    for bad in ["", "balanced\n", "eco mode", "bal\u{2066}anced", &"p".repeat(65)] {
        assert!(!is_valid_ppd_profile(bad), "profile={bad:?}");
    }
}
