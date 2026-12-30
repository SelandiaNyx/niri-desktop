//! Pure unit tests for `crate::state::events` hardening invariants.
//!
//! - **What this file owns**: Verification of `SecretBytes` full-capacity zeroization/redaction,
//!   empty-buffer safety, `QuickDeckSection` distinctness, `OmniMode` cyclic navigation invariants,
//!   `PowerActionKind` confirmation/badge/single-language copy guarantees, and `BackendCommand` /
//!   `UiEvent` trait/size/boundary invariants.
//! - **Explicitly does NOT touch**: GTK widgets, Tokio runtime, or host filesystem state.
//! - **Note**: The pre-existing `secret_bytes_redacts_debug_output_and_extracts_cleanly` test
//!   remains verbatim in the parent `crates/niridesk-shell/src/state/tests.rs`.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{PerfMode, ShellSurface, StudioTab, SurfaceAction, UiLocale};
use niridesk_sys::SniScrollOrientation;

use super::types::zeroize_vec_capacity;
use super::{BackendCommand, OmniMode, PowerActionKind, QuickDeckSection, SecretBytes, UiEvent};

type OmniCycleCase = (OmniMode, OmniMode, OmniMode, &'static str, &'static str);
type PowerActionSpec = (
    PowerActionKind,
    bool,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);
type SecretCase = (&'static str, Vec<u8>);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const fn const_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn assert_send_static<T: Send + 'static>() {}
const fn assert_clone_send_static<T: Clone + Send + 'static>() {}

fn contains_bidi_or_control(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() || ALL_17_BIDI.contains(&c))
}

#[test]
fn secret_bytes_zeroize_scrubs_buffer_and_redacts_debug_across_clone_and_empty() {
    let empty = SecretBytes::default();
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    assert_eq!(format!("{empty:?}"), "SecretBytes([REDACTED; 0 bytes])");

    // Empty `Vec::new()` has zero capacity and must not dereference its dangling pointer.
    let mut empty_buf = Vec::new();
    zeroize_vec_capacity(&mut empty_buf);
    assert!(empty_buf.is_empty());

    // Initialized bytes must be scrubbed to zero in place.
    let mut raw = b"ephemeral-polkit-passphrase".to_vec();
    let expected_len = raw.len();
    zeroize_vec_capacity(&mut raw);
    assert_eq!(raw.len(), expected_len);
    assert!(raw.iter().all(|&b| b == 0));

    // Cloned `SecretBytes` remain redacted and preserve exact payload length and contents.
    let original = SecretBytes::new(b"clone-safe-token".to_vec());
    let cloned = original.clone();
    for buf in [&original, &cloned] {
        let dbg_out = format!("{buf:?}");
        assert!(!dbg_out.contains("clone-safe-token"));
        assert!(dbg_out.contains("REDACTED"));
        assert!(dbg_out.contains("16 bytes"));
    }
    assert_eq!(cloned.into_vec(), b"clone-safe-token");
    assert_eq!(original.into_vec(), b"clone-safe-token");
}

#[test]
fn omni_mode_and_power_action_cycle_and_single_language_copy_invariants() {
    // Full forward/backward round-trips across all `OmniMode` entries.
    for mode in OmniMode::ALL {
        assert_eq!(mode.next().prev(), mode);
        assert_eq!(mode.prev().next(), mode);
        assert_eq!(mode.next().next().next().next(), mode);
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            let label = mode.label(locale);
            assert!(!label.is_empty());
            assert!(
                validate_single_language_copy(locale, label).is_ok(),
                "OmniMode label failed single-language check for {locale:?}: {label:?}"
            );
        }
    }

    // Power action confirmation gating, uniqueness, and single-language badges/titles.
    let mut key_badges = HashSet::new();
    let mut zh_badges = HashSet::new();
    let mut icons = HashSet::new();
    for action in PowerActionKind::ALL {
        let expected_confirm = matches!(
            action,
            PowerActionKind::Logout | PowerActionKind::Reboot | PowerActionKind::PowerOff
        );
        assert_eq!(action.requires_confirmation(), expected_confirm);
        assert!(key_badges.insert(action.key_badge()));
        assert!(zh_badges.insert(action.display_badge(UiLocale::ZhCn)));
        assert!(icons.insert(action.icon_name()));

        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            let badge = action.display_badge(locale);
            let title = action.title(locale);
            assert!(!badge.is_empty());
            assert!(!title.is_empty());
            assert!(
                validate_single_language_copy(locale, badge).is_ok(),
                "PowerActionKind badge failed single-language check for {locale:?}: {badge:?}"
            );
            assert!(
                validate_single_language_copy(locale, title).is_ok(),
                "PowerActionKind title failed single-language check for {locale:?}: {title:?}"
            );
        }
    }
    assert_eq!(key_badges.len(), PowerActionKind::ALL.len());
    assert_eq!(zh_badges.len(), PowerActionKind::ALL.len());
    assert_eq!(icons.len(), PowerActionKind::ALL.len());
}

#[test]
fn secret_bytes_zeroize_scrubs_spare_capacity_after_truncate() {
    let mut buf = vec![0xA5_u8; 64];
    let cap = buf.capacity();
    assert!(cap >= 64);
    buf.truncate(8);
    assert_eq!(buf.len(), 8);

    zeroize_vec_capacity(&mut buf);
    assert_eq!(buf.len(), 8);
    assert!(buf.iter().all(|&b| b == 0));

    // SAFETY: `zeroize_vec_capacity` wrote initialized `0u8` bytes across `0..buf.capacity()`,
    // `64 <= cap`, and `u8` has no drop glue or validity constraints beyond initialization.
    unsafe {
        buf.set_len(64);
    }
    assert!(buf.iter().all(|&b| b == 0));
}

#[test]
fn power_action_badge_scripts_match_locale_purity() {
    for action in PowerActionKind::ALL {
        let zh_badge = action.display_badge(UiLocale::ZhCn);
        assert!(
            zh_badge.chars().all(|c| c.is_ascii_digit()),
            "ZhCn badge must be pure digits, got {zh_badge:?}"
        );
        let en_badge = action.display_badge(UiLocale::EnUs);
        assert_eq!(en_badge.len(), 1);
        assert!(
            en_badge.chars().all(|c| c.is_ascii_uppercase()),
            "EnUs badge must be single uppercase ASCII keycap, got {en_badge:?}"
        );
    }
}

#[test]
fn events_types_compile_time_const_and_trait_bounds() {
    const {
        assert_clone_send_static::<SecretBytes>();
        assert_clone_send_static::<QuickDeckSection>();
        assert_clone_send_static::<OmniMode>();
        assert_clone_send_static::<PowerActionKind>();
        assert_send_static::<BackendCommand>();
        assert_clone_send_static::<UiEvent>();

        // Heavy variants in `BackendCommand` are boxed; `UiEvent` still carries several unboxed
        // snapshot variants (`state/events/ui_event.rs:201-222`), so cap it separately.
        assert!(std::mem::size_of::<BackendCommand>() <= 256);
        assert!(std::mem::size_of::<UiEvent>() <= 1024);

        assert!(OmniMode::ALL.len() == 4);
        assert!(matches!(OmniMode::ALL[0], OmniMode::Apps));
        assert!(matches!(OmniMode::ALL[1], OmniMode::Clipboard));
        assert!(matches!(OmniMode::ALL[2], OmniMode::Windows));
        assert!(matches!(OmniMode::ALL[3], OmniMode::Calc));
        assert!(matches!(OmniMode::Apps.next(), OmniMode::Clipboard));
        assert!(matches!(OmniMode::Apps.prev(), OmniMode::Calc));
        assert!(const_str_eq(OmniMode::Apps.label(UiLocale::EnUs), "Apps"));
        assert!(const_str_eq(OmniMode::Calc.label(UiLocale::ZhCn), "速算"));

        assert!(PowerActionKind::ALL.len() == 5);
        assert!(!PowerActionKind::Lock.requires_confirmation());
        assert!(!PowerActionKind::Suspend.requires_confirmation());
        assert!(PowerActionKind::Logout.requires_confirmation());
        assert!(PowerActionKind::Reboot.requires_confirmation());
        assert!(PowerActionKind::PowerOff.requires_confirmation());
        assert!(const_str_eq(PowerActionKind::Lock.key_badge(), "L"));
        assert!(const_str_eq(PowerActionKind::PowerOff.key_badge(), "P"));
        assert!(const_str_eq(PowerActionKind::Lock.display_badge(UiLocale::ZhCn), "01"));
        assert!(const_str_eq(PowerActionKind::PowerOff.display_badge(UiLocale::ZhCn), "05"));
        assert!(const_str_eq(PowerActionKind::Reboot.icon_name(), "system-reboot-symbolic"));
        assert!(const_str_eq(PowerActionKind::Suspend.title(UiLocale::EnUs), "Suspend"));
    }

    assert_eq!(OmniMode::default(), OmniMode::Apps);
}

#[test]
fn secret_bytes_edge_payloads_never_leak_and_preserve_bytes() {
    let mut bidi_payload = String::from("pw\t");
    bidi_payload.extend(ALL_17_BIDI);
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        bidi_payload.push(ch);
    }
    bidi_payload.push_str("\u{00A0}\u{2003}\u{3000}密码🦀");

    let cases: [SecretCase; 4] = [
        ("empty", Vec::new()),
        ("all_bytes", (0_u8..=u8::MAX).collect()),
        ("bidi_and_controls", bidi_payload.into_bytes()),
        ("large_8k", vec![0x5A_u8; 8192]),
    ];

    for (tag, payload) in cases {
        let expected_len = payload.len();
        let secret = SecretBytes::new(payload.clone());
        assert_eq!(secret.len(), expected_len, "{tag}");
        assert_eq!(secret.is_empty(), expected_len == 0, "{tag}");

        let dbg_out = format!("{secret:?}");
        assert_eq!(
            dbg_out,
            format!("SecretBytes([REDACTED; {expected_len} bytes])"),
            "{tag}"
        );
        assert!(!contains_bidi_or_control(&dbg_out), "{tag}");

        let cloned = secret.clone();
        let cloned_bytes = cloned.into_vec();
        assert_eq!(cloned_bytes, payload, "clone mismatch for {tag}");
        // Dropping/consuming the clone must leave the original untouched.
        assert_eq!(secret.into_vec(), payload, "orig mismatch for {tag}");
    }
}

#[test]
fn zeroize_vec_capacity_handles_capacity_boundaries() {
    let mut zero_cap: Vec<u8> = Vec::with_capacity(0);
    zeroize_vec_capacity(&mut zero_cap);
    assert_eq!(zero_cap.capacity(), 0);
    assert!(zero_cap.is_empty());

    for cap in [1_usize, 17, 63, 128] {
        let mut buf = Vec::with_capacity(cap);
        buf.resize(cap, 0xCC);
        buf.clear();
        assert_eq!(buf.len(), 0);
        assert!(buf.capacity() >= cap);
        zeroize_vec_capacity(&mut buf);
        assert_eq!(buf.len(), 0);

        let mut partial = vec![0xDE_u8; cap];
        partial.truncate(cap / 2);
        let kept = partial.len();
        zeroize_vec_capacity(&mut partial);
        assert_eq!(partial.len(), kept);
        assert!(partial.iter().all(|&b| b == 0));
    }
}

#[test]
fn quick_deck_section_variants_are_distinct_and_copyable() {
    let sections = [
        QuickDeckSection::None,
        QuickDeckSection::Audio,
        QuickDeckSection::Wifi,
        QuickDeckSection::Bluetooth,
    ];
    let mut debug_names = HashSet::new();
    for (i, &a) in sections.iter().enumerate() {
        let copy = a;
        assert_eq!(copy, a);
        assert!(debug_names.insert(format!("{a:?}")));
        for (j, &b) in sections.iter().enumerate() {
            assert_eq!(a == b, i == j);
        }
    }
    assert_eq!(debug_names.len(), 4);
}

#[test]
fn omni_mode_exhaustive_table_and_clean_copy() {
    let table: [OmniCycleCase; 4] = [
        (OmniMode::Apps, OmniMode::Clipboard, OmniMode::Calc, "应用", "Apps"),
        (OmniMode::Clipboard, OmniMode::Windows, OmniMode::Apps, "剪贴板", "Clipboard"),
        (OmniMode::Windows, OmniMode::Calc, OmniMode::Clipboard, "窗口", "Windows"),
        (OmniMode::Calc, OmniMode::Apps, OmniMode::Windows, "速算", "Calculator"),
    ];
    let mut zh_labels = HashSet::new();
    let mut en_labels = HashSet::new();

    for (mode, next_exp, prev_exp, zh_exp, en_exp) in table {
        assert_eq!(mode.next(), next_exp);
        assert_eq!(mode.prev(), prev_exp);
        assert_eq!(mode.prev().prev().prev().prev(), mode);
        assert_eq!(mode.next().next(), mode.prev().prev());

        let zh = mode.label(UiLocale::ZhCn);
        let en = mode.label(UiLocale::EnUs);
        assert_eq!(zh, zh_exp);
        assert_eq!(en, en_exp);
        for label in [zh, en] {
            assert_eq!(label.trim(), label);
            assert!(!contains_bidi_or_control(label));
        }
        assert!(zh_labels.insert(zh));
        assert!(en_labels.insert(en));
    }
    assert_eq!(zh_labels.len(), 4);
    assert_eq!(en_labels.len(), 4);
}

#[test]
fn power_action_exhaustive_table_icons_and_clean_copy() {
    let table: [PowerActionSpec; 5] = [
        (PowerActionKind::Lock, false, "L", "01", "锁定屏幕", "Lock Screen", "system-lock-screen-symbolic"),
        (PowerActionKind::Suspend, false, "S", "02", "待机睡眠", "Suspend", "weather-clear-night-symbolic"),
        (PowerActionKind::Logout, true, "E", "03", "注销会话", "Log Out", "system-log-out-symbolic"),
        (PowerActionKind::Reboot, true, "R", "04", "重新启动", "Reboot", "system-reboot-symbolic"),
        (PowerActionKind::PowerOff, true, "P", "05", "关闭电源", "Power Off", "system-shutdown-symbolic"),
    ];
    let mut zh_titles = HashSet::new();
    let mut en_titles = HashSet::new();

    for (idx, (action, confirm, key, zh_badge, zh_title, en_title, icon)) in
        table.into_iter().enumerate()
    {
        assert_eq!(PowerActionKind::ALL[idx], action);
        assert_eq!(action.requires_confirmation(), confirm);
        assert_eq!(action.key_badge(), key);
        assert_eq!(action.display_badge(UiLocale::EnUs), key);
        assert_eq!(action.display_badge(UiLocale::ZhCn), zh_badge);
        assert_eq!(action.title(UiLocale::ZhCn), zh_title);
        assert_eq!(action.title(UiLocale::EnUs), en_title);
        assert_eq!(action.icon_name(), icon);
        assert!(icon.ends_with("-symbolic"));
        assert!(!icon.contains("--"));
        assert!(icon.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
        for text in [key, zh_badge, zh_title, en_title] {
            assert_eq!(text.trim(), text);
            assert!(!contains_bidi_or_control(text));
        }
        assert!(zh_titles.insert(zh_title));
        assert!(en_titles.insert(en_title));
    }
    assert_eq!(zh_titles.len(), 5);
    assert_eq!(en_titles.len(), 5);
}

#[test]
fn backend_command_redaction_boundary_values_and_shutdown_channel() {
    let hostile_secret = "top-secret\u{202E}\u{200B}\x00\x07\x1b\u{0085}\n".to_string();
    let len = hostile_secret.len();
    let cmd = BackendCommand::AuthenticatePolkit {
        username: "operator".to_string(),
        cookie: "ck-99".to_string(),
        password: SecretBytes::new(hostile_secret.into_bytes()),
    };
    let dbg_str = format!("{cmd:?}");
    assert!(!dbg_str.contains("top-secret"));
    assert!(dbg_str.contains(&format!("SecretBytes([REDACTED; {len} bytes])")));

    let boundary_cmds = [
        BackendCommand::FocusWorkspaceId(u64::MAX),
        BackendCommand::FocusWorkspaceIndex(u8::MAX),
        BackendCommand::StepWorkspace(i8::MIN),
        BackendCommand::StepWorkspace(i8::MAX),
        BackendCommand::SetOveramp(true),
        BackendCommand::SetNightLight { enabled: true, kelvin: u32::MAX },
        BackendCommand::MprisSeek {
            bus_name: None,
            position_us: i64::MIN,
        },
        BackendCommand::MprisSeekRelative {
            bus_name: Some("org.mpris.MediaPlayer2.test".to_string()),
            offset_us: i64::MAX,
        },
        BackendCommand::TrayScroll {
            target: crate::state::TrayDestination {
                address: ":1.2/Tray".into(),
                bus_name: "org.example.Tray".into(),
            },
            delta: i32::MIN,
            orientation: SniScrollOrientation::Vertical,
        },
        BackendCommand::CancelPolkit { cookie: "ck-cancel".to_string() },
        BackendCommand::Performance(super::PerformanceRequest::new(
            super::PerformanceOp::Set(PerfMode::Performance, Some(false)), None, true,
        )),
    ];
    for c in &boundary_cmds {
        assert!(!format!("{c:?}").is_empty());
    }

    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let shutdown = BackendCommand::Shutdown(tx);
    if let BackendCommand::Shutdown(sender) = shutdown {
        assert!(sender.send(()).is_ok());
    }
    assert_eq!(rx.try_recv(), Ok(()));
}

#[test]
fn ui_event_clone_secret_isolation_and_boundary_payloads() {
    let polkit_ev = UiEvent::SubmitPolkitAuth {
        username: "user".to_string(),
        cookie: "ck-1".to_string(),
        password: SecretBytes::new(b"polkit-secret".to_vec()),
    };
    let polkit_clone = polkit_ev.clone();
    if let UiEvent::SubmitPolkitAuth { password, .. } = polkit_clone {
        assert_eq!(password.into_vec(), b"polkit-secret");
    } else {
        panic!("unexpected UiEvent variant");
    }
    if let UiEvent::SubmitPolkitAuth { password, .. } = polkit_ev {
        assert_eq!(password.into_vec(), b"polkit-secret");
    }

    let passkey_ev = UiEvent::SubmitPasskeyAuth {
        request_id: "req-1".to_string(),
        secret: SecretBytes::new(b"\x00\x01\xfe\xff".to_vec()),
    };
    let passkey_clone = passkey_ev.clone();
    if let (
        UiEvent::SubmitPasskeyAuth { secret: s1, .. },
        UiEvent::SubmitPasskeyAuth { secret: s2, .. },
    ) = (passkey_ev, passkey_clone)
    {
        assert_eq!(s1.into_vec(), [0x00, 0x01, 0xfe, 0xff]);
        assert_eq!(s2.into_vec(), [0x00, 0x01, 0xfe, 0xff]);
    }

    let mut hostile = String::from("  \u{00A0}\u{2003}\u{3000}label\t\r\n\x00\x1b\u{0085}");
    hostile.extend(ALL_17_BIDI);
    hostile.push_str("tail  ");

    let events = [
        UiEvent::Surface {
            surface: ShellSurface::QuickDeck,
            action: SurfaceAction::Toggle,
        },
        UiEvent::OpenStudioCard {
            tab: StudioTab::Home,
            card_id: hostile.clone(),
        },
        UiEvent::CopyPlainText {
            text: hostile.clone(),
            toast_label: Some(hostile.clone()),
        },
        UiEvent::WorkspaceRename {
            name: hostile.clone(),
            workspace: Some(hostile.clone()),
        },
        UiEvent::AddCalendarReminder {
            date_ymd: "2026-12-26".to_string(),
            time_hhmm: Some("23:59".to_string()),
            title: hostile.clone(),
        },
        UiEvent::StepBrightness(None, i16::MIN),
        UiEvent::StepBrightness(None, i16::MAX),
        UiEvent::SetVolumePercent(u16::MAX),
        UiEvent::StepVolume(i16::MIN),
        UiEvent::StepVolume(i16::MAX),
        UiEvent::PreviewAudio(niridesk_sys::audio::AudioAction::StreamVolume(u32::MAX, 0)),
        UiEvent::ApplyAudio(Err(niridesk_sys::audio::AudioIssue::Changed)),
        UiEvent::MprisSeek {
            bus_name: None,
            position_us: i64::MAX,
        },
        UiEvent::StageNeedTrayIcon {
            item_id: "tray".to_string(),
            icon_hash: u64::MAX,
            target_px: u16::MAX,
        },
        UiEvent::WallpaperColorFieldReady {
            generation: Some(u64::MAX),
            path: "relative/wallpaper.png".to_string(),
            seeds_hex: vec!["#000000".to_string(), "#FFFFFF".to_string()],
            edge_luma_p95_permille: Some([0, 250, 750, 1000]),
            mean_luma_permille: Some(1000),
            scene_cut: true,
        },
        UiEvent::ColorPickFinished(Ok(Some((0, 128, 255)))),
        UiEvent::OcrCaptureFinished(Err(hostile.clone())),
    ];

    for ev in &events {
        let _cloned = ev.clone();
    }
    if let UiEvent::CopyPlainText { text, toast_label } = &events[2] {
        assert_eq!(text, &hostile);
        assert_eq!(toast_label.as_deref(), Some(hostile.as_str()));
    } else {
        panic!("unexpected variant at index 2");
    }
}
