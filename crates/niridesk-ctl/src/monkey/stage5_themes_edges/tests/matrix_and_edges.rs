//! Stage 5 island namespace matrix and Unicode/control spoof-rejection tests.
//!
//! Covers `FloatingIslands` core trio + elastic satellites, `UnifiedSpine`
//! primary-only enforcement, and Bidi/C0-C1/whitespace spoof rejection across
//! all four `DockEdge` orientations.

use niridesk_ipc::{DockEdge, RailStyle};

use super::super::island_matrix::{
    FLOATING_CORE_ISLANDS, SATELLITE_ISLANDS, verify_rail_island_namespaces,
};
use super::{ALL_17_BIDI, ALL_EDGES, UNICODE_WS_18, c0_c1_controls};

#[test]
fn floating_islands_requires_core_trio_and_allows_elastic_satellites() {
    let core_only: Vec<String> = FLOATING_CORE_ISLANDS
        .into_iter()
        .map(str::to_string)
        .collect();

    for edge in ALL_EDGES {
        let mut failures = Vec::new();
        verify_rail_island_namespaces(RailStyle::FloatingIslands, edge, &core_only, &mut failures);
        assert!(
            failures.is_empty(),
            "core trio alone must pass on {edge:?}: {failures:?}"
        );

        let mut with_satellites = core_only.clone();
        with_satellites.push("niridesk-rail-apps".to_string());
        with_satellites.push("niridesk-rail-telemetry".to_string());
        verify_rail_island_namespaces(
            RailStyle::FloatingIslands,
            edge,
            &with_satellites,
            &mut failures,
        );
        assert!(
            failures.is_empty(),
            "elastic satellites allowed on {edge:?}: {failures:?}"
        );
    }

    for missing in FLOATING_CORE_ISLANDS {
        let partial: Vec<String> = FLOATING_CORE_ISLANDS
            .into_iter()
            .filter(|&s| s != missing)
            .map(str::to_string)
            .collect();
        let mut f = Vec::new();
        verify_rail_island_namespaces(RailStyle::FloatingIslands, DockEdge::Top, &partial, &mut f);
        assert_eq!(f.len(), 1);
        assert!(f[0].contains(missing), "unexpected error: {f:?}");
    }

    let mut all_missing = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::FloatingIslands,
        DockEdge::Left,
        &[],
        &mut all_missing,
    );
    assert_eq!(all_missing.len(), FLOATING_CORE_ISLANDS.len());
}

#[test]
fn unified_spine_requires_primary_and_forbids_every_satellite() {
    for edge in ALL_EDGES {
        let mut failures = Vec::new();
        verify_rail_island_namespaces(
            RailStyle::UnifiedSpine,
            edge,
            &["niridesk-rail".to_string(), "niridesk-osd".to_string()],
            &mut failures,
        );
        assert!(
            failures.is_empty(),
            "primary + unrelated surface must pass on {edge:?}: {failures:?}"
        );
    }

    let mut missing_primary = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::UnifiedSpine,
        DockEdge::Left,
        &[],
        &mut missing_primary,
    );
    assert_eq!(missing_primary.len(), 1);
    assert!(missing_primary[0].contains("niridesk-rail"));

    for forbidden in SATELLITE_ISLANDS {
        let mapped = vec!["niridesk-rail".to_string(), forbidden.to_string()];
        let mut f = Vec::new();
        verify_rail_island_namespaces(RailStyle::UnifiedSpine, DockEdge::Left, &mapped, &mut f);
        assert_eq!(f.len(), 1);
        assert!(f[0].contains(forbidden), "unexpected error: {f:?}");
    }

    // Missing primary + all 4 satellites => 5 distinct failures.
    let all_satellites: Vec<String> = SATELLITE_ISLANDS.into_iter().map(str::to_string).collect();
    let mut combined = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::UnifiedSpine,
        DockEdge::Bottom,
        &all_satellites,
        &mut combined,
    );
    assert_eq!(combined.len(), 1 + SATELLITE_ISLANDS.len());
}

#[test]
fn island_namespace_matching_rejects_bidi_control_and_unicode_ws_spoofs() {
    let controls = c0_c1_controls();
    assert_eq!(controls.len(), 65);
    assert_eq!(ALL_17_BIDI.len(), 17);
    assert_eq!(UNICODE_WS_18.len(), 18);

    for ch in ALL_17_BIDI
        .into_iter()
        .chain(controls)
        .chain(UNICODE_WS_18)
    {
        let spoofed_primary = format!("niridesk-rail{ch}");
        let mut f_float = Vec::new();
        verify_rail_island_namespaces(
            RailStyle::FloatingIslands,
            DockEdge::Left,
            &[
                spoofed_primary.clone(),
                "niridesk-rail-center".to_string(),
                "niridesk-rail-end".to_string(),
            ],
            &mut f_float,
        );
        assert_eq!(
            f_float.len(),
            1,
            "spoofed core island {ch:?} must not satisfy FloatingIslands"
        );

        let mut f_spine = Vec::new();
        verify_rail_island_namespaces(
            RailStyle::UnifiedSpine,
            DockEdge::Left,
            &[spoofed_primary],
            &mut f_spine,
        );
        assert_eq!(
            f_spine.len(),
            1,
            "spoofed primary island {ch:?} must not satisfy UnifiedSpine"
        );
    }

    // In `UnifiedSpine`, spoofed/Bidi/control/whitespace-padded satellite names MUST be rejected
    // while unrelated surfaces (including `niridesk-rail-tooltip`) stay allowed.
    for sat in SATELLITE_ISLANDS {
        for ch in ALL_17_BIDI
            .into_iter()
            .chain(c0_c1_controls())
            .chain(UNICODE_WS_18)
        {
            for spoofed in [format!("{sat}{ch}"), format!("{ch}{sat}")] {
                let mut f_spoofed_sat = Vec::new();
                verify_rail_island_namespaces(
                    RailStyle::UnifiedSpine,
                    DockEdge::Right,
                    &["niridesk-rail".to_string(), spoofed],
                    &mut f_spoofed_sat,
                );
                assert_eq!(
                    f_spoofed_sat.len(),
                    1,
                    "spoofed satellite {sat:?} with {ch:?} must be rejected in UnifiedSpine"
                );
                assert!(f_spoofed_sat[0].contains(sat));
            }
        }
    }
    let mut f_tooltip = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::UnifiedSpine,
        DockEdge::Right,
        &[
            "niridesk-rail".to_string(),
            "niridesk-rail-tooltip".to_string(),
        ],
        &mut f_tooltip,
    );
    assert!(f_tooltip.is_empty(), "tooltip surface must stay allowed");
}
