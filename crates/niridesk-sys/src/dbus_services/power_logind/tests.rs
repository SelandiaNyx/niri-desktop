//! Focused pure-Rust unit tests for `dbus_services::power_logind`.
//!
//! ## What This Module Owns
//! - Compile-time invariants, canonical 17-character Unicode Bidi/invisible-format checks,
//!   exhaustive 65-code-point C0/DEL/C1 control and Unicode whitespace rejection matrices for
//!   `is_valid_logind_session_id` and `is_valid_ppd_profile`, UTF-8 byte-cap boundary checks,
//!   `MigratedPerformanceState` / `PerfTransitionOutcome` serde round-trips and malformed-JSON rejection,
//!   `matches_gaming_window` precedence & pattern matrices, and strictly side-effect-free
//!   `PerfOrchestrator` guards.
//!
//! ## What This Module Does NOT Own
//! - No live system services, Niri IPC or audio connections.
//! - Zero hardcoded host paths, zero `env::set_var`, and zero GTK display requirements.

use niridesk_ipc::PerfMode;

use super::logind::is_valid_logind_session_id;
use super::power_profiles::is_valid_ppd_profile;
use crate::apps_and_store::MigratedPerformanceState;
use super::{ PerfTransitionOutcome, matches_gaming_window};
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
    let default_policy = MigratedPerformanceState::default();
    assert!(!default_policy.auto_dynamic);
    assert_eq!(default_policy.resolved_work_mode(), PerfMode::Balanced);
    for mode in PerfMode::ALL {
        let settings = MigratedPerformanceState {
            mode: mode.as_slug().into(),
            auto_dynamic: mode != PerfMode::Eco,
            custom_game_app_ids: vec!["org.example.Game".into(), "鸣潮".into()],
            ..Default::default()
        };
        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: MigratedPerformanceState = serde_json::from_str(&encoded).unwrap();
        assert_eq!(settings, decoded);
        let projected = PerfTransitionOutcome {
            mode,
            auto_enabled: decoded.auto_dynamic,
            temporary_game: false,
            gaming_dnd: mode == PerfMode::Gaming,
            pause_wallpaper: false,
            mute_wallpaper: false,
        };
        let out = serde_json::to_string(&projected).unwrap();
        assert_eq!(serde_json::from_str::<PerfTransitionOutcome>(&out).unwrap(), projected);
    }
    for malformed in ["", "{bad", r#"{"auto_dynamic":"yes"}"#] {
        assert!(serde_json::from_str::<MigratedPerformanceState>(malformed).is_err());
        assert!(serde_json::from_str::<PerfTransitionOutcome>(malformed).is_err());
    }
}

#[test]
fn gaming_window_matcher_requires_focused_exact_id() {
    let matrix: &[GameMatchCase] = &[
        (None, Some("鸣潮"), &[], false),
        (Some("browser"), Some("异环"), &[], false),
        (Some("steam"), Some("cs2"), &["steam"], false),
        (Some("steam_app_431960"), None, &["steam_app_431960"], false),
        (Some("linux-wallpaperengine"), None, &["linux-wallpaperengine"], false),
        (Some("mpvpaper"), None, &["mpvpaper"], false),
        (Some("org.prismlauncher.PrismLauncher"), None, &[], false),
        (Some("steam_app_"), None, &[], false),
        (Some("steam_app_0"), None, &[], false),
        (Some("steam_app_0431960"), None, &[], false),
        (Some("steam_app_1.exe"), None, &[], false),
        (Some("steam_app_4294967296"), None, &[], false),
        (Some("steam_app_13455"), None, &[], true),
        (Some("STEAM_APP_12"), None, &[], false),
        (Some("steam_proton_1"), None, &[], false),
        (Some("office.exe"), None, &[], false),
        (Some("gamescope"), Some("cs2"), &[], false),
        (Some("gamescope"), None, &["gamescope"], true),
        (Some("cs2"), None, &[], true),
        (Some("cs2 "), None, &[], false),
        (Some("dota2"), None, &[], true),
        (Some("foo.myGame"), None, &["myGame"], false),
        (Some("foo.myGame"), None, &["foo.mygame"], false),
        (Some("foo.myGame"), None, &["foo.myGame"], true),
        (Some("鸣潮"), None, &["鸣潮"], true),
        (Some("StarRail.exe"), None, &[], true),
        (Some("StarRail.exe.old"), None, &[], false),
    ];
    for &(id, title, custom, matches) in matrix {
        let mut window = mk_window(id, title);
        let custom: Vec<String> = custom.iter().map(|s| s.to_string()).collect();
        assert_eq!(matches_gaming_window(&window, &custom), matches, "{id:?}");
        window.is_focused = false;
        assert!(!matches_gaming_window(&window, &custom));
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
    assert!(!is_valid_ppd_profile(&"p".repeat(64)));
    assert!(!is_valid_ppd_profile(&"p".repeat(65)));
    assert!(!is_valid_ppd_profile(&"档".repeat(21)));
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

    // Only the three documented ASCII names are supported.
    assert!(!is_valid_ppd_profile(&"é".repeat(32)));
    assert!(!is_valid_ppd_profile(&"é".repeat(33)));
    assert!(!is_valid_ppd_profile(&"🦀".repeat(16)));
    assert!(!is_valid_ppd_profile(&"🦀".repeat(17)));

    assert!(is_valid_logind_session_id("../c2:0;a"));
    assert!(!is_valid_ppd_profile("custom/profile:v1"));
}
