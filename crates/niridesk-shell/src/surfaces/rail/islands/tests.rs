//! Unit tests verifying `compute_island_should_be_visible` across `FloatingIslands`,
//! `UnifiedSpine`, elastic content toggles, and hidden rail state.

use niridesk_ipc::RailStyle;

use super::visibility_and_reclaim::compute_island_should_be_visible;

#[test]
fn compute_island_should_be_visible_guards_elastic_and_spine_modes() {
    for idx in 0..5 {
        assert!(!compute_island_should_be_visible(
            false,
            RailStyle::FloatingIslands,
            true,
            true,
            idx
        ));
        assert_eq!(
            compute_island_should_be_visible(true, RailStyle::UnifiedSpine, true, true, idx),
            idx == 0
        );
    }
    assert!(compute_island_should_be_visible(
        true,
        RailStyle::FloatingIslands,
        false,
        false,
        0
    ));
    assert!(!compute_island_should_be_visible(
        true,
        RailStyle::FloatingIslands,
        false,
        false,
        1
    ));
    assert!(compute_island_should_be_visible(
        true,
        RailStyle::FloatingIslands,
        true,
        false,
        1
    ));
    assert!(compute_island_should_be_visible(
        true,
        RailStyle::FloatingIslands,
        false,
        false,
        2
    ));
    assert!(!compute_island_should_be_visible(
        true,
        RailStyle::FloatingIslands,
        false,
        false,
        3
    ));
    assert!(compute_island_should_be_visible(
        true,
        RailStyle::FloatingIslands,
        false,
        true,
        3
    ));
    assert!(compute_island_should_be_visible(
        true,
        RailStyle::FloatingIslands,
        false,
        false,
        4
    ));
}
