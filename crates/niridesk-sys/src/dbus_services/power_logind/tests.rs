//! Focused pure-Rust unit tests for `dbus_services::power_logind`.
//!
//! ## What This Module Owns
//! - Compile-time invariants, canonical 17-character Unicode Bidi/invisible-format checks,
//!   exhaustive 65-code-point C0/DEL/C1 control and Unicode whitespace rejection matrices for
//!   `is_valid_logind_session_id` and `is_valid_ppd_profile`, UTF-8 byte-cap boundary checks,
//!   `PerfPolicyConfig` / `PerfTransitionOutcome` serde round-trips and malformed-JSON rejection,
//!   `matches_gaming_window` precedence & pattern matrices, and strictly side-effect-free
//!   `PerfOrchestrator` guards.
//!
//! ## What This Module Does NOT Own
//! - Live `systemd-logind`, `power-profiles-daemon`, Niri IPC, or PipeWire mutations
//!   (`AudioController::set_pipewire_force_quantum` shells out to `pw-metadata`, so tests never
//!   invoke `apply_mode` or trigger an auto-gaming transition).
//! - Zero hardcoded host paths, zero `env::set_var`, and zero GTK display requirements.

use niridesk_ipc::PerfMode;

use super::logind::is_valid_logind_session_id;
use super::power_profiles::is_valid_ppd_profile;
use super::{PerfOrchestrator, PerfPolicyConfig, PerfTransitionOutcome, matches_gaming_window};
use crate::audio::AudioController;
use crate::niri::{NiriWindow, NiriWindowLayout};

type GameMatchCase = (Option<&'static str>, Option<&'static str>, &'static [&'static str], bool);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` code points (excluding ASCII `' '`
/// and the 6 control whitespace code points `\t`, `\n`, `\x0B`, `\x0C`, `\r`, `\u{0085}`).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 6 control Unicode `White_Space` code points (5 C0 + 1 C1).
const CONTROL_WHITESPACE_6: [char; 6] = ['\t', '\n', '\x0B', '\x0C', '\r', '\u{0085}'];

const fn char_table_is_strictly_sorted(table: &[char]) -> bool {
    let mut i = 1;
    while i < table.len() {
        if table[i] as u32 <= table[i - 1] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

fn c0_del_c1_controls() -> Vec<char> {
    (0x00_u8..=0x1F)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F)
        .map(char::from)
        .collect()
}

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
fn compile_time_invariants_and_canonical_tables_hold() {
    const {
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(NON_CONTROL_UNICODE_WS_18.len() == 18);
        assert!(CONTROL_WHITESPACE_6.len() == 6);
        assert!(char_table_is_strictly_sorted(&ALL_17_BIDI_CHARS));
        assert!(char_table_is_strictly_sorted(&NON_CONTROL_UNICODE_WS_18));
        assert!(PerfMode::Gaming.pipewire_quantum() > 0);
        assert!(PerfMode::Performance.pipewire_quantum() > 0);
    }
    assert_eq!(c0_del_c1_controls().len(), 65);
    assert!(
        NON_CONTROL_UNICODE_WS_18
            .iter()
            .copied()
            .all(|c| c.is_whitespace() && !c.is_control())
    );
    assert!(
        CONTROL_WHITESPACE_6
            .iter()
            .copied()
            .all(|c| c.is_whitespace() && c.is_control())
    );
    assert!(
        ALL_17_BIDI_CHARS
            .iter()
            .copied()
            .all(|c| !c.is_whitespace() && !c.is_control())
    );
}

#[test]
fn perf_policy_and_outcome_roundtrip_and_reject_malformed_json() {
    let default_policy = PerfPolicyConfig::default();
    assert_eq!(default_policy.work_mode, PerfMode::Balanced);
    assert!(default_policy.auto_dynamic);
    assert!(default_policy.gaming_vrr);
    assert!(default_policy.gaming_low_latency_audio);
    assert!(default_policy.gaming_auto_dnd);
    assert!(default_policy.gaming_mute_wallpaper);
    assert!(default_policy.gaming_pause_wallpaper);
    assert!(default_policy.custom_game_app_ids.is_empty());

    for mode in [
        PerfMode::Eco,
        PerfMode::Balanced,
        PerfMode::Performance,
        PerfMode::Gaming,
    ] {
        let policy = PerfPolicyConfig {
            work_mode: mode,
            auto_dynamic: mode != PerfMode::Eco,
            gaming_vrr: false,
            gaming_low_latency_audio: false,
            gaming_auto_dnd: false,
            gaming_mute_wallpaper: false,
            gaming_pause_wallpaper: false,
            custom_game_app_ids: vec!["org.example.Game".into(), "鸣潮".into()],
        };
        let encoded = serde_json::to_string(&policy).expect("serialize PerfPolicyConfig");
        let decoded: PerfPolicyConfig =
            serde_json::from_str(&encoded).expect("deserialize PerfPolicyConfig");
        assert_eq!(decoded, policy);
    }

    for (dnd, quantum, outputs) in [
        (Some(true), Some(512), vec!["DP-1".to_string()]),
        (Some(false), Some(256), vec!["DP-1".into(), "HDMI-A-1".into()]),
        (None, None, Vec::new()),
    ] {
        let outcome = PerfTransitionOutcome {
            mode: PerfMode::Gaming,
            auto_triggered: true,
            ppd_profile: "performance".to_string(),
            pipewire_force_quantum: quantum,
            vrr_touched_outputs: outputs,
            recommended_dnd: dnd,
            pause_wallpaper: dnd == Some(true),
            mute_wallpaper: dnd == Some(true),
        };
        let out_json = serde_json::to_string(&outcome).expect("serialize PerfTransitionOutcome");
        let out_decoded: PerfTransitionOutcome =
            serde_json::from_str(&out_json).expect("deserialize PerfTransitionOutcome");
        assert_eq!(out_decoded, outcome);
    }

    for bad_json in [
        "",
        "{}",
        r#"{"work_mode":"Turbo"}"#,
        r#"{"work_mode":"Balanced","auto_dynamic":"yes"}"#,
        "{truncated",
    ] {
        assert!(
            serde_json::from_str::<PerfPolicyConfig>(bad_json).is_err(),
            "bad PerfPolicyConfig json={bad_json:?}"
        );
        assert!(
            serde_json::from_str::<PerfTransitionOutcome>(bad_json).is_err(),
            "bad PerfTransitionOutcome json={bad_json:?}"
        );
    }

    // Forward-compatibility: unknown extra field is ignored on PerfPolicyConfig.
    let with_extra = r#"{
        "work_mode":"eco",
        "auto_dynamic":false,
        "gaming_vrr":true,
        "gaming_low_latency_audio":true,
        "gaming_auto_dnd":true,
        "gaming_mute_wallpaper":false,
        "gaming_pause_wallpaper":false,
        "custom_game_app_ids":[],
        "future_field":123
    }"#;
    let parsed_extra: PerfPolicyConfig =
        serde_json::from_str(with_extra).expect("ignore unknown field");
    assert_eq!(parsed_extra.work_mode, PerfMode::Eco);
    assert!(!parsed_extra.auto_dynamic);

    // Numeric overflow / negative values for u32 `pipewire_force_quantum` must be rejected.
    for bad_quantum in ["-1", "4294967296", "18446744073709551615", r#""512""#] {
        let json = format!(
            r#"{{"mode":"gaming","auto_triggered":true,"ppd_profile":"performance","pipewire_force_quantum":{bad_quantum},"vrr_touched_outputs":[],"recommended_dnd":null,"pause_wallpaper":false,"mute_wallpaper":false}}"#
        );
        assert!(
            serde_json::from_str::<PerfTransitionOutcome>(&json).is_err(),
            "bad pipewire_force_quantum={bad_quantum}"
        );
    }

    // Boundary u32 values (0 and u32::MAX) round-trip cleanly.
    for q in [Some(0_u32), Some(u32::MAX), None] {
        let outcome = PerfTransitionOutcome {
            mode: PerfMode::Balanced,
            auto_triggered: false,
            ppd_profile: String::new(),
            pipewire_force_quantum: q,
            vrr_touched_outputs: Vec::new(),
            recommended_dnd: Some(false),
            pause_wallpaper: false,
            mute_wallpaper: false,
        };
        let encoded = serde_json::to_string(&outcome).expect("serialize boundary outcome");
        let decoded: PerfTransitionOutcome =
            serde_json::from_str(&encoded).expect("deserialize boundary outcome");
        assert_eq!(decoded, outcome);
    }
}

#[test]
fn gaming_window_matcher_matrix_covers_exclusions_custom_builtins_and_cjk() {
    let cases: &[GameMatchCase] = &[
        // Empty / whitespace-only windows
        (None, None, &[], false),
        (Some("   "), Some("\t\u{3000}"), &[], false),
        // Exclusions take precedence even over matching custom rules
        (Some("steam"), Some("Steam"), &["steam"], false),
        (Some("  STEAM  "), Some("Steam"), &["steam"], false),
        (Some("steam_app_431960"), Some("Wallpaper Engine"), &["steam_app_431960"], false),
        (Some("linux-wallpaperengine"), Some("bg"), &["wallpaper"], false),
        (Some("com.example.WallpaperEngine"), Some("bg"), &["wallpaper"], false),
        (Some("niridesk-wallpaperd"), Some("bg"), &["niridesk"], false),
        (Some("niridesk-wallpaper"), Some("bg"), &["niridesk"], false),
        (Some("mpvpaper"), Some("bg"), &["mpvpaper"], false),
        (Some("org.example.mpvpaper"), Some("bg"), &["mpvpaper"], false),
        // Exact exclusion for `niridesk-wallpaper` does not exclude unrelated prefixes
        (Some("niridesk-wallpaper-custom"), None, &["custom"], true),
        // Empty custom rules must not match arbitrary windows
        (Some("firefox"), Some("Docs"), &[""], false),
        // Case-insensitive custom substring match applies to `app_id` only (not `title`)
        (Some("org.example.myindiegame"), Some("Play"), &["MyIndieGame"], true),
        (Some("firefox"), Some("MyIndieGame Wiki"), &["MyIndieGame"], false),
        // Built-in patterns (case-insensitive)
        (Some("steam_app_730"), None, &[], true),
        (Some("STEAM_APP_1245620"), None, &[], true),
        (Some("steam_proton_experimental"), None, &[], true),
        (Some("gamescope"), None, &[], true),
        (Some("cs2"), None, &[], true),
        (Some("cs2-helper"), None, &[], false),
        (Some("dota2"), None, &[], true),
        (Some("Minecraft Launcher"), None, &[], true),
        (Some("PrismLauncher"), None, &[], true),
        (Some("AzurPromiliaClient"), None, &[], true),
        (Some("NTEGame.bin"), None, &[], true),
        (Some("Game-Client-Win64-Shipping"), None, &[], true),
        (Some("StarRail"), None, &[], true),
        (Some("GenshinImpact"), None, &[], true),
        (Some("ZenlessZoneZero"), None, &[], true),
        (Some("launcher.exe"), None, &[], true),
        (Some("Game.EXE"), None, &[], true),
        (Some("exe.launcher"), None, &[], false),
        // CJK title fallbacks (standalone and embedded)
        (None, Some("鸣潮"), &[], true),
        (Some("other"), Some("异环 - Beta"), &[], true),
        (Some("other"), Some("蓝色星原：旅谣"), &[], true),
        (Some("other"), Some("普通办公文档"), &[], false),
    ];

    for &(app_id, title, custom, expected) in cases {
        let custom_vec: Vec<String> = custom.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(
            matches_gaming_window(&mk_window(app_id, title), &custom_vec),
            expected,
            "app_id={app_id:?} title={title:?} custom={custom:?}"
        );
    }
}

#[tokio::test]
async fn perf_orchestrator_accessors_and_noop_focus_events() {
    for initial_mode in [
        PerfMode::Eco,
        PerfMode::Balanced,
        PerfMode::Performance,
        PerfMode::Gaming,
    ] {
        let policy = PerfPolicyConfig {
            work_mode: initial_mode,
            auto_dynamic: true,
            ..PerfPolicyConfig::default()
        };
        let mut orch = PerfOrchestrator::new(None, None, AudioController::new(false), policy);
        assert_eq!(orch.current_mode(), initial_mode);
        assert!(orch.is_auto_enabled());

        assert!(orch.on_focused_window_changed(None).await.is_none());
        assert!(
            orch.on_focused_window_changed(Some(&mk_window(Some("firefox"), Some("Browser"))))
                .await
                .is_none()
        );
        // Wallpaper Engine must remain a no-op even while `auto_dynamic` is enabled.
        assert!(
            orch.on_focused_window_changed(Some(&mk_window(
                Some("steam_app_431960"),
                Some("Wallpaper Engine")
            )))
            .await
            .is_none()
        );
        assert_eq!(orch.current_mode(), initial_mode);

        orch.set_auto_enabled(false);
        assert!(!orch.is_auto_enabled());
        assert!(
            orch.on_focused_window_changed(Some(&mk_window(Some("cs2"), Some("CS2"))))
                .await
                .is_none()
        );
        assert_eq!(orch.current_mode(), initial_mode);
    }
}

#[test]
fn logind_session_id_and_ppd_profile_validators_reject_bidi_controls_whitespace_and_over_cap() {
    // Valid baseline & exact byte-length boundaries
    assert!(is_valid_logind_session_id("c2"));
    assert!(is_valid_logind_session_id("12"));
    assert!(is_valid_logind_session_id("session-1_a.b"));
    assert!(is_valid_logind_session_id(&"s".repeat(128)));
    assert!(!is_valid_logind_session_id(&"s".repeat(129)));
    // Multibyte UTF-8: 43 CJK chars == 129 bytes > MAX_LOGIND_SESSION_ID_BYTES (128).
    assert!(is_valid_logind_session_id(&"会".repeat(42)));
    assert!(!is_valid_logind_session_id(&"会".repeat(43)));
    assert!(!is_valid_logind_session_id(""));

    assert!(is_valid_ppd_profile("power-saver"));
    assert!(is_valid_ppd_profile("balanced"));
    assert!(is_valid_ppd_profile("performance"));
    assert!(is_valid_ppd_profile(&"p".repeat(64)));
    assert!(!is_valid_ppd_profile(&"p".repeat(65)));
    // NOTE: `is_valid_ppd_profile` checks `profile.len()` (UTF-8 bytes) against
    // `MAX_PPD_PROFILE_CHARS` (64), so 22 CJK chars (66 bytes) are rejected even though chars <= 64.
    assert!(is_valid_ppd_profile(&"档".repeat(21)));
    assert!(!is_valid_ppd_profile(&"档".repeat(22)));
    assert!(!is_valid_ppd_profile(""));

    for ch in ALL_17_BIDI_CHARS {
        for sid in [format!("{ch}c2"), format!("c2{ch}x"), format!("c2{ch}")] {
            assert!(!is_valid_logind_session_id(&sid), "bidi sid={sid:?}");
        }
        for prof in [
            format!("{ch}balanced"),
            format!("bal{ch}anced"),
            format!("balanced{ch}"),
        ] {
            assert!(!is_valid_ppd_profile(&prof), "bidi profile={prof:?}");
        }
    }

    for ch in c0_del_c1_controls() {
        for sid in [format!("{ch}c2"), format!("c2{ch}x"), format!("c2{ch}")] {
            assert!(!is_valid_logind_session_id(&sid), "ctrl sid={sid:?}");
        }
        for prof in [
            format!("{ch}balanced"),
            format!("bal{ch}anced"),
            format!("balanced{ch}"),
        ] {
            assert!(!is_valid_ppd_profile(&prof), "ctrl profile={prof:?}");
        }
    }

    for ch in std::iter::once(' ')
        .chain(CONTROL_WHITESPACE_6)
        .chain(NON_CONTROL_UNICODE_WS_18)
    {
        for sid in [format!("{ch}c2"), format!("c2{ch}x"), format!("c2{ch}")] {
            assert!(!is_valid_logind_session_id(&sid), "ws sid={sid:?}");
        }
        for prof in [
            format!("{ch}balanced"),
            format!("bal{ch}anced"),
            format!("balanced{ch}"),
        ] {
            assert!(!is_valid_ppd_profile(&prof), "ws profile={prof:?}");
        }
    }
}

#[test]
fn logind_session_id_and_ppd_profile_multibyte_utf8_byte_boundaries() {
    // 2-byte UTF-8 (`é`): 64 chars == 128 bytes (valid), 65 chars == 130 bytes (rejected).
    assert!(is_valid_logind_session_id(&"é".repeat(64)));
    assert!(!is_valid_logind_session_id(&"é".repeat(65)));
    // 4-byte UTF-8 (`🦀`): 32 chars == 128 bytes (valid), 33 chars == 132 bytes (rejected).
    assert!(is_valid_logind_session_id(&"🦀".repeat(32)));
    assert!(!is_valid_logind_session_id(&"🦀".repeat(33)));

    // PPD profile uses `.len()` (UTF-8 bytes) against MAX_PPD_PROFILE_CHARS (64).
    assert!(is_valid_ppd_profile(&"é".repeat(32)));
    assert!(!is_valid_ppd_profile(&"é".repeat(33)));
    assert!(is_valid_ppd_profile(&"🦀".repeat(16)));
    assert!(!is_valid_ppd_profile(&"🦀".repeat(17)));

    // NOTE: Validators only reject empty, over-cap bytes, controls, whitespace, and 17 Bidi chars;
    // punctuation such as `/`, `..`, `:`, and `;` is accepted because values are passed as D-Bus
    // string parameters rather than shell/path fragments.
    assert!(is_valid_logind_session_id("../c2:0;a"));
    assert!(is_valid_ppd_profile("custom/profile:v1"));
}

#[test]
fn gaming_window_matcher_edge_cases_custom_whitespace_and_unicode_folding() {
    // Exclusion still wins over matching CJK game titles and custom rules.
    let cases: &[GameMatchCase] = &[
        (Some("steam_app_431960"), Some("鸣潮"), &["鸣潮"], false),
        (Some("  steam_app_431960\t\n"), Some("Wallpaper"), &[], false),
        (Some("  niridesk-wallpaper  "), Some("异环"), &[], false),
        // Exact exclusion for `steam_app_431960` does not catch `steam_app_4319600`.
        (Some("steam_app_4319600"), None, &[], true),
        // Prefix-only exclusion check for `steam` does not catch `steam-helper`.
        (Some("steam-helper"), None, &["steam-helper"], true),
        // Bare built-in affixes.
        (Some("steam_app_"), None, &[], true),
        (Some(".exe"), None, &[], true),
        (Some("foo-client-win64-shipping-bar"), None, &[], true),
        (Some("my-prismlauncher"), None, &[], true),
        (Some("foo.starrail.bar"), None, &[], true),
        // Non-ASCII case folding: `to_ascii_lowercase()` does NOT fold `Ü` -> `ü`.
        (Some("org.example.übergame"), None, &["ÜBERGAME"], false),
        (Some("org.example.übergame"), None, &["übergame"], true),
        // NOTE: Whitespace-only custom rules are NOT skipped because `matches_gaming_window`
        // only checks `!rule.is_empty()` without trimming, so `" "` matches any `app_id`
        // containing an internal space (e.g. `"Google Chrome"`).
        (Some("Google Chrome"), None, &[" "], true),
        (Some("firefox"), None, &[" "], false),
    ];

    for &(app_id, title, custom, expected) in cases {
        let custom_vec: Vec<String> = custom.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(
            matches_gaming_window(&mk_window(app_id, title), &custom_vec),
            expected,
            "edge app_id={app_id:?} title={title:?} custom={custom:?}"
        );
    }

    // Window layout/focus flags do not alter `matches_gaming_window` outcome.
    let mut win = mk_window(Some("cs2"), Some("Counter-Strike 2"));
    win.is_focused = false;
    win.is_floating = true;
    win.is_urgent = true;
    assert!(matches_gaming_window(&win, &[]));
}

#[tokio::test]
async fn perf_orchestrator_gaming_mode_short_circuits_and_toggle_cycle() {
    let policy = PerfPolicyConfig {
        work_mode: PerfMode::Gaming,
        auto_dynamic: true,
        ..PerfPolicyConfig::default()
    };
    let mut orch = PerfOrchestrator::new(None, None, AudioController::new(false), policy);
    assert_eq!(orch.current_mode(), PerfMode::Gaming);

    // Already in `Gaming`: focusing a matching game short-circuits without calling `apply_mode`
    // (strictly side-effect-free, zero `pw-metadata` spawn).
    assert!(
        orch.on_focused_window_changed(Some(&mk_window(Some("cs2"), Some("CS2"))))
            .await
            .is_none()
    );
    // Because `auto_game_active` is false (entered via initial `work_mode`), unfocusing also no-ops.
    assert!(orch.on_focused_window_changed(None).await.is_none());
    assert!(
        orch.on_focused_window_changed(Some(&mk_window(Some("firefox"), None)))
            .await
            .is_none()
    );
    assert_eq!(orch.current_mode(), PerfMode::Gaming);

    // Toggle `auto_dynamic` off -> custom rule mutation -> back on still preserves state.
    orch.set_auto_enabled(false);
    assert!(!orch.is_auto_enabled());
    orch.policy.custom_game_app_ids.push("org.example.custom".into());
    assert!(
        orch.on_focused_window_changed(Some(&mk_window(Some("org.example.custom"), None)))
            .await
            .is_none()
    );
    orch.set_auto_enabled(true);
    assert!(orch.is_auto_enabled());
    assert!(
        orch.on_focused_window_changed(Some(&mk_window(Some("org.example.custom"), None)))
            .await
            .is_none()
    );
    assert_eq!(orch.current_mode(), PerfMode::Gaming);
}
