//! Unit tests for `output_policies` single-language copy purity and primary-first sorting.
//!
//! - **What this file owns**: Pure offline unit tests requiring no compositor or display server.
//! - **Explicitly does NOT own**: GTK widget realization or live `wallpaperd` IPC tests.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NiriOutput;

use super::helpers::{
    format_outputs_count_badge, format_topology_notice, multi_monitor_shuffle_tooltip,
    multi_monitor_sync_tooltip, sort_outputs_primary_first,
};

#[test]
fn topology_notices_and_count_badges_pass_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        for n in [0, 1, 2, 3] {
            let (_, badge_txt) = format_outputs_count_badge(n, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, &badge_txt),
                Ok(())
            );
            let (shown, notice_txt) = format_topology_notice(n, loc);
            if shown {
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, notice_txt),
                    Ok(())
                );
            }
        }
        for (mp, pf, am) in [(true, true, true), (false, true, false), (false, false, false)] {
            let lbl = if mp {
                tr(loc, "壁纸已手动暂停", "Paused Manually")
            } else if pf || am {
                tr(loc, "智能节能与静音已启用", "Smart Policies Active")
            } else {
                tr(loc, "智能策略未启用", "Policies Disabled")
            };
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, lbl),
                Ok(())
            );
        }
    }
}

#[test]
fn sort_outputs_places_primary_first_without_hardcoding_connectors() {
    let mk = |name: &str| NiriOutput {
        name: name.to_string(),
        make: "Vendor".to_string(),
        model: "Panel".to_string(),
        serial: None,
        physical_size: None,
        modes: Vec::new(),
        current_mode: None,
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: None,
    };
    let outs = vec![mk("HDMI-A-1"), mk("eDP-1"), mk("DP-2")];
    let sorted = sort_outputs_primary_first(&outs, Some("eDP-1"));
    assert_eq!(
        sorted.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
        vec!["eDP-1", "DP-2", "HDMI-A-1"]
    );
}

#[test]
fn multi_monitor_action_copy_and_tooltips_are_strictly_single_language() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        for count in [0, 1, 2] {
            assert_eq!(
                niridesk_design::validate_single_language_copy(
                    d_loc,
                    multi_monitor_sync_tooltip(count, loc),
                ),
                Ok(())
            );
            for lib_n in [0, 5] {
                assert_eq!(
                    niridesk_design::validate_single_language_copy(
                        d_loc,
                        multi_monitor_shuffle_tooltip(count, lib_n, loc),
                    ),
                    Ok(())
                );
            }
        }
    }
    for (zh, en) in [
        ("同步到全部屏幕", "Sync All Displays"),
        ("多屏独立随机", "Independent Shuffle"),
        (
            "已将当前全局壁纸同步到全部屏幕。",
            "Synced active global wallpaper to all displays.",
        ),
        (
            "已为每台显示器独立随机分配壁纸。",
            "Assigned distinct random wallpapers to each display.",
        ),
    ] {
        assert_eq!(
            niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::ZhCn, zh),
            Ok(())
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::EnUs, en),
            Ok(())
        );
    }
}
