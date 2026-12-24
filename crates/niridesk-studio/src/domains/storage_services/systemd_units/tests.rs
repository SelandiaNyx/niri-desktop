//! Unit tests for `storage_services::systemd_units` single-language copy and boot blame filter.
//!
//! - **What this file owns**: Pure unit assertions on enablement badge copy, action toasts,
//!   confirmation dialogs, duration formatting, and `select_top_boot_blame_entries`.
//! - **Safety boundaries**: Headless; zero GTK initialization or `systemctl` calls.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{BootBlameEntry, SystemdUnitAction};

use crate::i18n_helpers::localize_systemd_unit_label;

use super::boot_profile::select_top_boot_blame_entries;
use super::inspector_and_badges::{
    enablement_badge_spec, format_boot_total_badge, format_duration_compact,
    format_unit_count_badge,
};
use super::unit_rows::{build_systemd_confirm_copy, format_unit_action_toast};

#[test]
fn systemd_units_and_boot_profiler_copy_pass_single_language_audit() {
    for loc in UiLocale::ALL {
        for state in [
            Some("enabled"),
            Some("enabled-runtime"),
            Some("disabled"),
            Some("masked"),
            Some("static"),
            Some("indirect"),
            Some("unknown"),
            None,
        ] {
            for loaded in [true, false] {
                let (_, label, _, tip_opt) = enablement_badge_spec(state, loaded, loc);
                assert_eq!(validate_single_language_copy(loc, label), Ok(()));
                if let Some(tip) = tip_opt {
                    assert_eq!(validate_single_language_copy(loc, tip), Ok(()));
                }
            }
        }

        for action in [
            SystemdUnitAction::Start,
            SystemdUnitAction::Restart,
            SystemdUnitAction::Stop,
            SystemdUnitAction::Enable,
            SystemdUnitAction::Disable,
        ] {
            let unit_lbl = localize_systemd_unit_label("NetworkManager.service", loc);
            assert_eq!(validate_single_language_copy(loc, &unit_lbl), Ok(()));

            let toast = format_unit_action_toast(action, &unit_lbl, loc);
            assert_eq!(validate_single_language_copy(loc, &toast), Ok(()));

            for user_scope in [true, false] {
                let (h, b, a) = build_systemd_confirm_copy(&unit_lbl, user_scope, action, loc);
                assert_eq!(validate_single_language_copy(loc, &h), Ok(()));
                assert_eq!(validate_single_language_copy(loc, b), Ok(()));
                assert_eq!(validate_single_language_copy(loc, a), Ok(()));
            }
        }

        for ms in [Some(518), Some(25_464), Some(643_108), None] {
            let badge = format_boot_total_badge(ms, loc);
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
        }
        for raw_ms in [518, 2_733, 643_108] {
            let dur = format_duration_compact(raw_ms, loc);
            assert_eq!(validate_single_language_copy(loc, &dur), Ok(()));
        }
        let cnt = format_unit_count_badge(42, loc);
        assert_eq!(validate_single_language_copy(loc, &cnt), Ok(()));
    }
}

#[test]
fn boot_blame_selector_prefers_services_over_device_noise() {
    let entries = vec![
        BootBlameEntry {
            duration_ms: 1825,
            duration_label: "1.825s".into(),
            unit: "dev-sda1.device".into(),
        },
        BootBlameEntry {
            duration_ms: 518,
            duration_label: "518ms".into(),
            unit: "docker.service".into(),
        },
        BootBlameEntry {
            duration_ms: 503,
            duration_label: "503ms".into(),
            unit: "NetworkManager.service".into(),
        },
    ];
    let picked = select_top_boot_blame_entries(&entries, 10);
    assert_eq!(picked.len(), 2);
    assert_eq!(picked[0].unit, "docker.service");
    assert_eq!(picked[1].unit, "NetworkManager.service");
}
