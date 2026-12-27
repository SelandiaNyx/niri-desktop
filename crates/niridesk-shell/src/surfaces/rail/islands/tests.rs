//! Pure-Rust unit tests verifying `compute_island_should_be_visible` across `FloatingIslands`,
//! `UnifiedSpine`, elastic content toggles, hidden rail state, and out-of-bounds indices, plus
//! `compute_max_visible_app_groups` pixel-budget solver invariants and edge cases.

use niridesk_ipc::RailStyle;

use super::compute_max_visible_app_groups;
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

#[test]
fn compute_island_should_be_visible_exhaustive_matrix_and_oob_indices() {
    let indices = [0, 1, 2, 3, 4, 5, 6, 99, usize::MAX];
    for rail_visible in [false, true] {
        for style in [RailStyle::FloatingIslands, RailStyle::UnifiedSpine] {
            for has_apps in [false, true] {
                for has_tele in [false, true] {
                    for idx in indices {
                        let expected = if !rail_visible {
                            false
                        } else {
                            match style {
                                RailStyle::UnifiedSpine => idx == 0,
                                RailStyle::FloatingIslands => match idx {
                                    0 | 2 | 4 => true,
                                    1 => has_apps,
                                    3 => has_tele,
                                    _ => false,
                                },
                            }
                        };
                        assert_eq!(
                            compute_island_should_be_visible(
                                rail_visible,
                                style,
                                has_apps,
                                has_tele,
                                idx
                            ),
                            expected,
                            "vis={rail_visible} style={style:?} apps={has_apps} tele={has_tele} idx={idx}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn compute_max_visible_app_groups_standard_resolutions() {
    // Representative spans covering 1280×720, 1920×1080, 2560×1440, and 3840×2160.
    let spans = [720, 1080, 1280, 1440, 1920, 2160, 2560, 3840];
    let mut prev = 0_usize;
    for span in spans {
        let max_groups = compute_max_visible_app_groups(span, 10, 180, 8, 96, 40);
        assert!(
            (1..=12).contains(&max_groups),
            "span={span} produced out-of-range count {max_groups}"
        );
        assert!(
            max_groups >= prev,
            "span={span} dropped from {prev} to {max_groups}"
        );
        prev = max_groups;
    }
    // 720p vertical rail has very tight half-span budget (available=84, (84-12)/40=1); 4K hits cap.
    assert_eq!(compute_max_visible_app_groups(720, 10, 180, 8, 96, 40), 1);
    assert_eq!(compute_max_visible_app_groups(3840, 10, 180, 8, 96, 40), 12);
}

#[test]
fn compute_max_visible_app_groups_clamps_small_spans_and_extreme_center() {
    // monitor_span_px below 600 must behave identically to 600.
    let baseline_span = compute_max_visible_app_groups(600, 0, 0, 0, 56, 30);
    for small in [-500, -1, 0, 320, 599] {
        assert_eq!(
            compute_max_visible_app_groups(small, 0, 0, 0, 56, 30),
            baseline_span,
            "small span={small}"
        );
    }

    // center_extent_px below 56 must behave identically to 56.
    let baseline_center = compute_max_visible_app_groups(1440, 8, 120, 8, 56, 36);
    for small_center in [-40, -1, 0, 20, 55] {
        assert_eq!(
            compute_max_visible_app_groups(1440, 8, 120, 8, small_center, 36),
            baseline_center,
            "small center={small_center}"
        );
    }

    // Exhausted / negative available budget always degrades cleanly to 1.
    assert_eq!(compute_max_visible_app_groups(1080, 10, 900, 8, 96, 40), 1);
    assert_eq!(compute_max_visible_app_groups(1080, 500, 100, 50, 200, 40), 1);
    assert_eq!(compute_max_visible_app_groups(1080, 10, 180, 8, 2000, 40), 1);
}

#[test]
fn compute_max_visible_app_groups_cell_step_threshold_and_floor() {
    // For span=1200 (half=600), inset=0, nav=0, gap=0, center=56 (center_half=42):
    // available = 600 - 0 - 0 - 0 - 42 - 16 = 542 -> (542 - 12) = 530.
    // cell_step_px <= 30 must all divide by the clamped floor step of 30.
    let expected_floor = (530 / 30).clamp(1, 12) as usize; // 12
    for step in [-10, 0, 1, 15, 29, 30] {
        assert_eq!(
            compute_max_visible_app_groups(1200, 0, 0, 0, 56, step),
            expected_floor,
            "step={step}"
        );
    }

    // Exact floor with smaller available: span=800 (half=400), nav=150, center=56 (half=42):
    // available = 400 - 0 - 150 - 0 - 42 - 16 = 192 -> (192 - 12) / 30 = 6.
    assert_eq!(compute_max_visible_app_groups(800, 0, 150, 0, 56, 30), 6);
    assert_eq!(compute_max_visible_app_groups(800, 0, 150, 0, 56, 1), 6);
    assert_eq!(compute_max_visible_app_groups(800, 0, 150, 0, 56, 0), 6);
    assert_eq!(compute_max_visible_app_groups(800, 0, 150, 0, 56, -5), 6);
    // Raising step above 30 reduces count accordingly: 180 / 45 = 4, 180 / 46 = 3.
    assert_eq!(compute_max_visible_app_groups(800, 0, 150, 0, 56, 45), 4);
    assert_eq!(compute_max_visible_app_groups(800, 0, 150, 0, 56, 46), 3);

    // When available <= cell_step_px, returns 1 even if step is large.
    // span=600 (half=300), nav=180, center=56 (half=42): available = 300 - 180 - 42 - 16 = 62.
    assert_eq!(compute_max_visible_app_groups(600, 0, 180, 0, 56, 62), 1);
    assert_eq!(compute_max_visible_app_groups(600, 0, 180, 0, 56, 63), 1);
    // Just above threshold: available=62, cell_step=61 -> (62-12)/61 = 0 -> clamped to 1.
    assert_eq!(compute_max_visible_app_groups(600, 0, 180, 0, 56, 61), 1);
}

#[test]
fn compute_max_visible_app_groups_exact_arithmetic_boundaries() {
    // span=1000 (half=500), inset=0, gap=0, center=56 (half=42), step=40:
    // available = 500 - nav - 58 = 442 - nav; (available - 12) = 430 - nav.
    // nav=270 -> 160 / 40 = 4; nav=271 -> 159 / 40 = 3; nav=269 -> 161 / 40 = 4.
    assert_eq!(compute_max_visible_app_groups(1000, 0, 269, 0, 56, 40), 4);
    assert_eq!(compute_max_visible_app_groups(1000, 0, 270, 0, 56, 40), 4);
    assert_eq!(compute_max_visible_app_groups(1000, 0, 271, 0, 56, 40), 3);

    // Upper clamp transition: 12 * 40 = 480; 13 * 40 = 520.
    // span=1600 (half=800), inset=0, gap=0, center=56 (half=42): available - 12 = 730 - nav.
    // nav=210 -> 520 / 40 = 13 -> clamped to 12.
    // nav=251 -> 479 / 40 = 11.
    assert_eq!(compute_max_visible_app_groups(1600, 0, 210, 0, 56, 40), 12);
    assert_eq!(compute_max_visible_app_groups(1600, 0, 250, 0, 56, 40), 12);
    assert_eq!(compute_max_visible_app_groups(1600, 0, 251, 0, 56, 40), 11);
}

#[test]
fn compute_max_visible_app_groups_monotonic_in_budget_inputs() {
    let base = compute_max_visible_app_groups(1920, 8, 160, 8, 100, 36);
    assert!(compute_max_visible_app_groups(1920, 32, 160, 8, 100, 36) <= base);
    assert!(compute_max_visible_app_groups(1920, 8, 280, 8, 100, 36) <= base);
    assert!(compute_max_visible_app_groups(1920, 8, 160, 32, 100, 36) <= base);
    assert!(compute_max_visible_app_groups(1920, 8, 160, 8, 240, 36) <= base);
    assert!(compute_max_visible_app_groups(1920, 8, 160, 8, 100, 48) <= base);
    assert!(compute_max_visible_app_groups(1920, 8, 160, 8, 100, 36) <= 12);
}

#[test]
fn compute_max_visible_app_groups_upper_clamp_at_twelve() {
    for span in [3840, 5120, 7680, 16_384] {
        assert_eq!(compute_max_visible_app_groups(span, 8, 140, 8, 80, 32), 12);
    }
}

#[test]
fn compute_max_visible_app_groups_saturates_i32_extremes() {
    // Huge positive subtractions must saturate low and return 1 instead of wrapping positive.
    assert_eq!(
        compute_max_visible_app_groups(1080, i32::MAX, i32::MAX, i32::MAX, i32::MAX, 40),
        1
    );
    assert_eq!(
        compute_max_visible_app_groups(i32::MIN, i32::MAX, 0, 0, 56, 30),
        1
    );
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, i32::MAX, i32::MAX, 0, 56, 30),
        1
    );
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, 0, 0, 0, i32::MAX, 30),
        1
    );

    // Huge negative subtractions must saturate high and clamp to 12 instead of panicking/wrapping.
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, i32::MIN, i32::MIN, i32::MIN, i32::MIN, 30),
        12
    );
    assert_eq!(
        compute_max_visible_app_groups(600, i32::MIN, 0, 0, 56, 30),
        12
    );
    assert_eq!(
        compute_max_visible_app_groups(600, 0, i32::MIN, 0, 56, 30),
        12
    );
    assert_eq!(
        compute_max_visible_app_groups(600, 0, 0, i32::MIN, 56, 30),
        12
    );

    // Extreme cell_step_px values must stay safe alongside extreme available budgets.
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, i32::MIN, 0, 0, 56, i32::MAX),
        1
    );
    assert_eq!(
        compute_max_visible_app_groups(i32::MIN, i32::MAX, 0, 0, 56, i32::MIN),
        1
    );
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, i32::MIN, 0, 0, 56, i32::MIN),
        12
    );
}

#[test]
fn compute_max_visible_app_groups_applies_step_floor_before_guard() {
    // span=600 (half=300), inset=0, gap=0, center=56 (center_half=42):
    // available = 300 - nav - 42 - 16 = 242 - nav.
    // For cell_step_px < 30, effective step is 30, so available <= 30 guards directly to 1.
    for step in [i32::MIN, -100, -1, 0, 1, 10, 29, 30] {
        // available = 25 (between step and 30 for small step values).
        assert_eq!(
            compute_max_visible_app_groups(600, 0, 217, 0, 56, step),
            1,
            "available=25 step={step}"
        );
        // available = 30 (exact floor boundary).
        assert_eq!(
            compute_max_visible_app_groups(600, 0, 212, 0, 56, step),
            1,
            "available=30 step={step}"
        );
        // available = 71 -> (71 - 12) / 30 = 1.
        assert_eq!(
            compute_max_visible_app_groups(600, 0, 171, 0, 56, step),
            1,
            "available=71 step={step}"
        );
        // available = 72 -> (72 - 12) / 30 = 2.
        assert_eq!(
            compute_max_visible_app_groups(600, 0, 170, 0, 56, step),
            2,
            "available=72 step={step}"
        );
    }
}

#[test]
fn compute_island_should_be_visible_count_and_invariance_laws() {
    for style in [RailStyle::FloatingIslands, RailStyle::UnifiedSpine] {
        for has_apps in [false, true] {
            for has_tele in [false, true] {
                let hidden_count = (0..=8)
                    .filter(|&i| {
                        !compute_island_should_be_visible(false, style, has_apps, has_tele, i)
                    })
                    .count();
                assert_eq!(hidden_count, 9, "hidden rail hides every index");

                let vis_count = (0..=8)
                    .filter(|&i| {
                        compute_island_should_be_visible(true, style, has_apps, has_tele, i)
                    })
                    .count();
                let expected = match style {
                    RailStyle::UnifiedSpine => 1,
                    RailStyle::FloatingIslands => {
                        3 + usize::from(has_apps) + usize::from(has_tele)
                    }
                };
                assert_eq!(vis_count, expected, "{style:?} apps={has_apps} tele={has_tele}");
            }
        }
    }
    for oob in [5, 6, 100, u32::MAX as usize, usize::MAX / 2, usize::MAX] {
        assert!(!compute_island_should_be_visible(
            true,
            RailStyle::FloatingIslands,
            true,
            true,
            oob
        ));
        assert!(!compute_island_should_be_visible(
            true,
            RailStyle::UnifiedSpine,
            true,
            true,
            oob
        ));
    }
}

#[test]
fn compute_max_visible_app_groups_odd_truncation_and_step_transition() {
    // Integer division truncates odd spans and odd center extents identically to even neighbors.
    for (even, odd) in [(600, 601), (1080, 1081), (1920, 1921)] {
        assert_eq!(
            compute_max_visible_app_groups(even, 8, 160, 8, 96, 36),
            compute_max_visible_app_groups(odd, 8, 160, 8, 96, 36),
            "even={even} odd={odd}"
        );
    }
    // center_extent=56 and 57 both give center_half=42; 58 gives center_half=43.
    // For span=1000 (half=500), inset=0, gap=0, step=40, available = 500 - nav - center_half - 16.
    // At nav=270: center=56/57 => available=172 => (172-12)/40 = 4; center=58 => 171 => 159/40 = 3.
    assert_eq!(compute_max_visible_app_groups(1000, 0, 270, 0, 56, 40), 4);
    assert_eq!(compute_max_visible_app_groups(1000, 0, 270, 0, 57, 40), 4);
    assert_eq!(compute_max_visible_app_groups(1000, 0, 270, 0, 58, 40), 3);

    // Exact 1 -> 2 transition at available = 2 * step + 11 vs 2 * step + 12.
    for step in [30, 36, 40, 48, 64, 120] {
        let span = 2 * (2 * step + 12 + 58 + 300);
        assert_eq!(
            compute_max_visible_app_groups(span, 0, 301, 0, 56, step),
            1,
            "just below 2x step={step}"
        );
        assert_eq!(
            compute_max_visible_app_groups(span, 0, 300, 0, 56, step),
            2,
            "exact 2x step={step}"
        );
    }
}

#[test]
fn compute_max_visible_app_groups_saturation_order_and_negative_offsets() {
    // Left-to-right saturating_sub is non-associative:
    // (300 - i32::MAX) = -2_147_483_347 (no saturation); (- i32::MIN) = 301;
    // (301 - 42 - 16 - 12) / 30 = 231 / 30 = 7.
    assert_eq!(
        compute_max_visible_app_groups(600, i32::MAX, i32::MIN, 0, 56, 30),
        7
    );
    // (300 - i32::MIN) saturates to i32::MAX, then (- i32::MAX) returns to 0 -> 1.
    assert_eq!(
        compute_max_visible_app_groups(600, i32::MIN, i32::MAX, 0, 56, 30),
        1
    );
    // available == i32::MAX with extreme step boundaries around i32::MAX.
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, i32::MIN, 0, 0, 56, i32::MAX),
        1
    );
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, i32::MIN, 0, 0, 56, i32::MAX - 1),
        1
    );
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, i32::MIN, 0, 0, 56, i32::MAX / 2),
        1
    );
    assert_eq!(
        compute_max_visible_app_groups(i32::MAX, i32::MIN, 0, 0, 56, i32::MAX / 12),
        11
    );

    // NOTE: Negative inset_px, nav_extent_px, and island_gap_px are NOT clamped to >= 0
    // (unlike monitor_span_px, center_extent_px, and cell_step_px), so negative offsets
    // inflate `available` budget beyond half_span.
    assert_eq!(compute_max_visible_app_groups(600, 0, 0, 0, 56, 30), 7);
    assert_eq!(compute_max_visible_app_groups(600, -90, 0, 0, 56, 30), 10);
    assert_eq!(compute_max_visible_app_groups(600, 0, -90, 0, 56, 30), 10);
    assert_eq!(compute_max_visible_app_groups(600, 0, 0, -90, 56, 30), 10);
}

#[test]
fn compute_max_visible_app_groups_grid_matches_reference_bounds() {
    let spans = [i32::MIN, -1, 0, 599, 600, 601, 720, 1080, 1440, 1920, 2560, 3840, 7680];
    let insets = [0, 4, 8, 16, 48];
    let navs = [0, 120, 180, 320];
    let gaps = [0, 8, 16];
    let centers = [0, 55, 56, 57, 96, 200];
    let steps = [0, 29, 30, 36, 48, 64];

    for &span in &spans {
        for &inset in &insets {
            for &nav in &navs {
                for &gap in &gaps {
                    for &center in &centers {
                        for &step in &steps {
                            let got = compute_max_visible_app_groups(
                                span, inset, nav, gap, center, step,
                            );
                            let avail = (span.max(600) / 2)
                                .saturating_sub(inset)
                                .saturating_sub(nav)
                                .saturating_sub(gap)
                                .saturating_sub((center.max(56) / 2) + 14)
                                .saturating_sub(16);
                            let eff_step = step.max(30);
                            let want = if avail <= eff_step {
                                1
                            } else {
                                (avail.saturating_sub(12) / eff_step).clamp(1, 12) as usize
                            };
                            assert_eq!(got, want);
                            assert!((1..=12).contains(&got));
                        }
                    }
                }
            }
        }
    }
}
