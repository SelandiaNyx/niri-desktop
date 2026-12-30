//! Synthetic display policy, logical geometry and out-of-order hotplug
//! events. No display server, DRM device or machine-specific names required.

use super::*;

fn seed_dual_heterogeneous(mgr: &mut OutputManager) {
    mgr.register_output(10);
    mgr.update_name(10, "OUT-A".to_string());
    mgr.update_mode(10, 3840, 2160, 160_000);
    mgr.update_fractional_scale(10, 150); // 1.25x
    mgr.mark_done(10);

    mgr.register_output(20);
    mgr.update_name(20, "OUT-B".to_string());
    mgr.update_mode(20, 2560, 1440, 60_000);
    mgr.update_fractional_scale(20, 120); // 1.0x
    mgr.mark_done(20);
}

#[test]
fn single_output_allocates_zero_secondary_surfaces() {
    let mut mgr = OutputManager::new();
    mgr.register_output(1);
    mgr.update_name(1, "OUT-SINGLE".to_string());
    mgr.set_policy(StageRailOutputPolicy::All, None, None);

    assert_eq!(mgr.resolve_rail_target_outputs(), vec![1]);
    let plan = mgr.reconcile_secondary_surfaces(Some(1), &[], &[]);
    assert!(plan.is_empty());
    assert_eq!(mgr.snapshot_infos().len(), 1);
}

#[test]
fn primary_focused_and_all_policies_reconcile_and_fail_over_cleanly() {
    let mut mgr = OutputManager::new();
    seed_dual_heterogeneous(&mut mgr);
    mgr.register_output(30);
    mgr.update_name(30, "OUT-C".to_string());
    mgr.update_mode(30, 1920, 1080, 240_000);
    mgr.update_fractional_scale(30, 240); // 2.0x

    mgr.set_policy(
        StageRailOutputPolicy::Primary,
        Some("OUT-A".to_string()),
        Some("OUT-B".to_string()),
    );
    assert_eq!(mgr.primary_registry_name(), Some(10));
    assert_eq!(mgr.resolve_rail_target_outputs(), vec![10]);
    let p_primary = mgr.reconcile_secondary_surfaces(Some(10), &[], &[]);
    assert_eq!(p_primary.bg_to_add, vec![20, 30]);
    assert!(p_primary.rail_to_add.is_empty());

    mgr.set_policy(
        StageRailOutputPolicy::Focused,
        Some("OUT-A".to_string()),
        Some("OUT-B".to_string()),
    );
    assert_eq!(mgr.resolve_rail_target_outputs(), vec![20]);
    let p_focused = mgr.reconcile_secondary_surfaces(Some(10), &[20, 30], &[]);
    assert!(p_focused.bg_to_add.is_empty());
    assert_eq!(p_focused.rail_to_add, vec![20]);

    mgr.set_policy(
        StageRailOutputPolicy::All,
        Some("OUT-A".to_string()),
        Some("OUT-B".to_string()),
    );
    assert_eq!(mgr.resolve_rail_target_outputs(), vec![10, 20, 30]);
    let p_all = mgr.reconcile_secondary_surfaces(Some(10), &[20, 30], &[20]);
    assert_eq!(p_all.rail_to_add, vec![30]);
    assert!(p_all.rail_to_remove.is_empty());

    // Hotplug removal of OUT-A fails primary over to OUT-B and cleans up stale secondaries.
    assert!(mgr.remove_output(10));
    assert_eq!(mgr.primary_registry_name(), Some(20));
    assert_eq!(mgr.get(30).unwrap().phys_size(100, 50), (200, 100));
    assert_eq!(mgr.get(20).unwrap().phys_size(100, 50), (100, 50));
    let p_after_unplug = mgr.reconcile_secondary_surfaces(Some(20), &[20, 30], &[20, 30]);
    assert_eq!(p_after_unplug.bg_to_remove, vec![20]);
    assert_eq!(p_after_unplug.rail_to_remove, vec![20]);
}

#[test]
fn sanitizes_bidi_bounds_strings_and_clamps_extreme_geometry() {
    let mut mgr = OutputManager::new();
    mgr.register_output(1);
    mgr.update_name(
        1,
        "  \u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}DP\u{0085}1\x07  ".to_string(),
    );
    mgr.update_description(1, "A".repeat(400));
    mgr.update_mode(1, i32::MAX, i32::MAX, i32::MAX);
    assert!(mgr.update_fractional_scale(1, u32::MAX));
    assert!(!mgr.update_fractional_scale(1, 0));
    let desc = mgr.get(1).unwrap();
    assert_eq!(desc.connector_name.as_deref(), Some("DP 1"));
    assert_eq!(
        desc.description.as_deref().map(|s| s.chars().count()),
        Some(MAX_DESCRIPTION_CHARS)
    );
    assert_eq!(desc.logical_w, MAX_LOGICAL_DIM);
    assert_eq!(desc.logical_h, MAX_LOGICAL_DIM);
    assert_eq!(desc.refresh_mhz, MAX_REFRESH_MHZ);
    assert_eq!(desc.fractional_scale_120, MAX_SCALE_120);
    assert_eq!(desc.phys_size(i32::MAX, -50), (MAX_PHYS_DIM, 4));
    mgr.set_policy(
        StageRailOutputPolicy::Focused,
        Some("\u{202E}\u{FEFF}\t\u{000B}\u{000C}\u{0085}".to_string()),
        Some("dp 1\u{2066}".to_string()),
    );
    assert_eq!(mgr.resolve_rail_target_outputs(), vec![1]);
    mgr.update_name(1, "A\x0BB".to_string());
    assert_eq!(mgr.get(1).unwrap().connector_name.as_deref(), Some("A B"));
    mgr.update_name(1, "A\x0CB".to_string());
    assert_eq!(mgr.get(1).unwrap().connector_name.as_deref(), Some("A B"));
    mgr.update_description(1, "Panel\x0B\x0CPro\u{0085}2".to_string());
    assert_eq!(
        mgr.get(1).unwrap().description.as_deref(),
        Some("Panel Pro 2")
    );
}

#[test]
fn every_focus_switch_selects_exactly_one_primary_and_no_copy() {
    let mut mgr = OutputManager::new();
    seed_dual_heterogeneous(&mut mgr);
    for (focus, expected, other) in [("OUT-B", 20, 10), ("OUT-A", 10, 20), ("missing", 10, 20)] {
        mgr.set_policy(
            StageRailOutputPolicy::Focused,
            Some("OUT-A".into()),
            Some(focus.into()),
        );
        assert_eq!(mgr.anchor(), Some(expected));
        let plan = mgr.reconcile_secondary_surfaces(mgr.anchor(), &[expected], &[expected]);
        assert_eq!(plan.bg_to_remove, [expected]);
        assert_eq!(plan.bg_to_add, [other]);
        assert_eq!(plan.rail_to_remove, [expected]);
        assert!(plan.rail_to_add.is_empty());
    }
}

#[test]
fn layer_closed_before_registry_removal_waits_for_reconnect() {
    let mut mgr = OutputManager::new();
    seed_dual_heterogeneous(&mut mgr);
    mgr.set_policy(StageRailOutputPolicy::All, Some("OUT-A".into()), None);
    mgr.layer_closed(10);
    assert_eq!(mgr.anchor(), Some(20));
    assert_eq!(mgr.resolve_rail_target_outputs(), [20]);
    let plan = mgr.reconcile_secondary_surfaces(mgr.anchor(), &[20], &[20]);
    assert_eq!(plan.bg_to_remove, [20]);
    assert_eq!(plan.rail_to_remove, [20]);
    assert!(plan.bg_to_add.is_empty() && plan.rail_to_add.is_empty());
    mgr.layer_closed(20);
    assert!(mgr.anchor().is_none());
    assert!(mgr.resolve_rail_target_outputs().is_empty());
    mgr.mark_done(20);
    assert_eq!(mgr.anchor(), Some(20));
    assert!(mgr.remove_output(10));
    mgr.layer_closed(10);
    mgr.configure_background(10, 1, 1);
    assert!(mgr.get(10).is_none());
    mgr.register_output(44);
    mgr.update_name(44, "OUT-A".into());
    mgr.mark_done(44);
    assert_eq!(mgr.anchor(), Some(44));
    assert_eq!(mgr.resolve_rail_target_outputs(), [20, 44]);
}

#[test]
fn physical_mode_cannot_overwrite_compositor_logical_geometry() {
    let mut mgr = OutputManager::new();
    seed_dual_heterogeneous(&mut mgr);
    mgr.configure_background(10, 3072, 1728);
    mgr.update_mode(10, 3840, 2160, 144_000);
    let first = mgr.get(10).unwrap();
    assert_eq!(
        (first.logical_w, first.logical_h, first.refresh_mhz),
        (3072, 1728, 144_000)
    );
    mgr.configure_background(10, 1728, 3072);
    mgr.configure_background(10, 0, 1500);
    let rotated = mgr.get(10).unwrap();
    assert_eq!((rotated.logical_w, rotated.logical_h), (1728, 3072));
    assert!(mgr.remove_output(10));
    mgr.register_output(10);
    mgr.update_mode(10, 100, 200, 0);
    let fresh = mgr.get(10).unwrap();
    assert_eq!((fresh.logical_w, fresh.logical_h), (100, 200));
}
