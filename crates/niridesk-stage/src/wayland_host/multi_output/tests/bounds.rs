//! Output geometry across missing, reordered and extreme size hints.
//! These tests use only local state and synthetic descriptors.

use super::*;

#[test]
fn resolve_sizes_and_output_log_label_work_without_wayland_display() {
    let mut state = StageWaylandState::new();

    // Missing output falls back safely.
    assert_eq!(resolve_bg_logical_size(&state, 42), (1, 1));
    assert_eq!(
        resolve_rail_logical_size(&state, 42, StageEdge::Top),
        (MIN_RAIL_LOGICAL_W, MIN_RAIL_LOGICAL_H)
    );
    assert_eq!(format_output_log_label(&state, 42), "unknown");

    // Populate descriptor via OutputManager.
    state.output_manager.register_output(5);
    state.output_manager.update_mode(5, 2560, 1440, 144_000);
    state
        .output_manager
        .update_description(5, "Studio \u{202E}Panel\r\nPro".to_string());
    assert_eq!(resolve_bg_logical_size(&state, 5), (2560, 1440));
    assert_eq!(format_output_log_label(&state, 5), "Studio Panel Pro");

    // Connector name takes precedence over description and truncates cleanly at 96 chars.
    state
        .output_manager
        .update_name(5, "  OUT-A\t\u{200F}1  ".to_string());
    assert_eq!(format_output_log_label(&state, 5), "OUT-A 1");

    state.output_manager.update_description(5, "D".repeat(120));
    state
        .output_manager
        .update_name(5, "\u{202E}\t\n".to_string());
    let desc_label = format_output_log_label(&state, 5);
    assert_eq!(desc_label.chars().count(), OUTPUT_LABEL_MAX_CHARS);
    assert!(desc_label.ends_with('…'));

    // `secondary_bg_sizes` overrides OutputManager and clamps out-of-range values.
    state.secondary_bg_sizes.insert(5, (0, 99_999));
    assert_eq!(
        resolve_bg_logical_size(&state, 5),
        (MIN_LOGICAL_DIM, MAX_LOGICAL_DIM)
    );
    state.secondary_bg_sizes.insert(5, (3440, 1440));
    assert_eq!(resolve_bg_logical_size(&state, 5), (3440, 1440));

    // `resolve_rail_logical_size` picks `rh` for vertical edges, `rw` for horizontal edges,
    // and ignores non-positive configured extents.
    set_rail_size(&mut state, 5, (1280, 720));
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Left),
        (2560, 720)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Right),
        (2560, 720)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Top),
        (1280, 1440)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Bottom),
        (1280, 1440)
    );

    set_rail_size(&mut state, 5, (0, -10));
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Left),
        (2560, 1440)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Top),
        (2560, 1440)
    );

    set_rail_size(&mut state, 5, (50, 50));
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Right),
        (2560, MIN_RAIL_LOGICAL_H)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Bottom),
        (MIN_RAIL_LOGICAL_W, 1440)
    );

    // Output with Bidi-only / empty metadata falls back to "unknown".
    state.output_manager.register_output(9);
    state
        .output_manager
        .update_name(9, CANONICAL_17_BIDI.into_iter().collect());
    assert_eq!(format_output_log_label(&state, 9), "unknown");
}

#[test]
fn numeric_boundaries_overflow_guards_and_secondary_size_edge_cases() {
    // `cap_target_additions` saturates across usize boundaries.
    assert_eq!(cap_target_additions(0, usize::MAX), usize::MAX);
    assert_eq!(cap_target_additions(usize::MAX, usize::MAX), 0);
    assert_eq!(
        cap_target_additions(MAX_SECONDARY_OUTPUTS - 1, MAX_SECONDARY_OUTPUTS),
        1
    );
    assert_eq!(
        cap_target_additions(MAX_SECONDARY_OUTPUTS + 1, MAX_SECONDARY_OUTPUTS),
        0
    );

    // Exact +/-1 boundaries around every scale/dimension clamp.
    assert_eq!(clamp_scale_120(MIN_SCALE_120 - 1), MIN_SCALE_120);
    assert_eq!(clamp_scale_120(MIN_SCALE_120), MIN_SCALE_120);
    assert_eq!(clamp_scale_120(MAX_SCALE_120), MAX_SCALE_120);
    assert_eq!(clamp_scale_120(MAX_SCALE_120 + 1), MAX_SCALE_120);
    assert_eq!(clamp_scale_120(u32::MAX), MAX_SCALE_120);
    assert_eq!(clamp_int_scale(MIN_INT_SCALE - 1), MIN_INT_SCALE);
    assert_eq!(clamp_int_scale(MAX_INT_SCALE + 1), MAX_INT_SCALE);
    assert_eq!(clamp_int_scale(i32::MAX), MAX_INT_SCALE);
    assert_eq!(
        clamp_logical_size(MIN_LOGICAL_DIM - 1, MAX_LOGICAL_DIM + 1),
        (MIN_LOGICAL_DIM, MAX_LOGICAL_DIM)
    );
    assert_eq!(
        clamp_logical_size(i32::MIN, i32::MAX),
        (MIN_LOGICAL_DIM, MAX_LOGICAL_DIM)
    );
    assert_eq!(safe_u32_size(0), 0);
    assert_eq!(safe_u32_size(1), 1);
    assert_eq!(safe_u32_size(MAX_PHYS_DIM), MAX_PHYS_DIM as u32);
    assert_eq!(safe_u32_size(MAX_PHYS_DIM + 1), MAX_PHYS_DIM as u32);

    // Rail thickness & exclusive zone exact threshold and negative-overflow combinations.
    assert_eq!(
        clamp_rail_thickness(MIN_RAIL_THICKNESS - 1, 0, 0),
        MIN_RAIL_THICKNESS
    );
    assert_eq!(
        clamp_rail_thickness(MAX_RAIL_THICKNESS + 1, 0, 0),
        MAX_RAIL_THICKNESS
    );
    assert_eq!(
        clamp_rail_thickness(i32::MIN, i32::MIN, i32::MIN),
        MIN_RAIL_THICKNESS
    );
    assert_eq!(
        clamp_rail_thickness(MAX_RAIL_THICKNESS, 1, 1),
        MAX_RAIL_THICKNESS
    );
    assert_eq!(clamp_rail_exclusive_zone(i32::MIN, i32::MIN), 0);
    assert_eq!(clamp_rail_exclusive_zone(0, 0), 0);
    assert_eq!(
        clamp_rail_exclusive_zone(MAX_RAIL_THICKNESS, 1),
        MAX_RAIL_THICKNESS
    );
    assert_eq!(
        clamp_rail_exclusive_zone(MAX_RAIL_THICKNESS + 1, -50),
        MAX_RAIL_THICKNESS
    );

    // Subnormal, -0.0 sign, epsilon, and NaN payload checks for float sanitizers.
    let subnormal = f32::from_bits(1);
    let quiet_nan = f32::from_bits(0x7FC0_0001);
    assert_eq!(sanitize_fade_factor(quiet_nan), 0.0);
    assert_eq!(sanitize_fade_factor(subnormal), subnormal);
    assert_eq!(sanitize_fade_factor(-f32::MIN_POSITIVE), 0.0);
    assert_eq!(sanitize_fade_factor(-0.0), 0.0);
    assert!(sanitize_fade_factor(-0.0).is_sign_positive());
    assert_eq!(sanitize_fade_factor(1.0 - f32::EPSILON), 1.0 - f32::EPSILON);
    assert_eq!(sanitize_fade_factor(1.0 + f32::EPSILON), 1.0);
    let fft_bad = [quiet_nan; 32];
    assert!(
        sanitize_fft_bins(&fft_bad)
            .iter()
            .all(|&v| v == 0.0 && v.is_sign_positive())
    );
    let mut fft_edges = [0.0_f32; 32];
    fft_edges[0] = subnormal;
    fft_edges[15] = 1.0 + f32::EPSILON;
    fft_edges[31] = -subnormal;
    let fft_clean = sanitize_fft_bins(&fft_edges);
    assert_eq!(fft_clean[0], subnormal);
    assert_eq!(fft_clean[15], 1.0);
    assert_eq!(fft_clean[31], 0.0);

    // `should_render_secondary_surface` isolates multiple outputs including `u32::MAX`.
    let mut configured = HashMap::new();
    configured.insert(0, true);
    configured.insert(u32::MAX, false);
    assert!(should_render_secondary_surface(&configured, 0));
    assert!(!should_render_secondary_surface(&configured, u32::MAX));
    configured.remove(&0);
    assert!(!should_render_secondary_surface(&configured, 0));
    assert_eq!(
        initial_secondary_rail_phys_size(None, StageEdge::Right, i32::MAX),
        (MAX_RAIL_THICKNESS, MIN_RAIL_LOGICAL_H)
    );
    let mut extreme = OutputDescriptor::new(u32::MAX);
    extreme.logical_w = i32::MIN;
    extreme.logical_h = i32::MAX;
    extreme.fractional_scale_120 = u32::MAX;
    assert_eq!(
        initial_secondary_rail_phys_size(Some(&extreme), StageEdge::Left, 40),
        (160, MAX_PHYS_DIM)
    );
    assert_eq!(
        initial_secondary_rail_phys_size(Some(&extreme), StageEdge::Bottom, 40),
        (MIN_RAIL_LOGICAL_W * MAX_INT_SCALE, 160)
    );
}

#[test]
fn resolve_sizes_and_log_label_edge_cases_cover_partial_overrides_and_fallbacks() {
    let mut state = StageWaylandState::new();
    let hostile: String = all_65_controls()
        .chain(CANONICAL_17_BIDI)
        .chain(UNICODE_NON_CTRL_WS_18)
        .collect();

    // Only the configured axis replaces the minimum layout size.
    set_rail_size(&mut state, u32::MAX, (500, 600));
    assert_eq!(
        resolve_rail_logical_size(&state, u32::MAX, StageEdge::Left),
        (MIN_RAIL_LOGICAL_W, 600)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, u32::MAX, StageEdge::Top),
        (500, MIN_RAIL_LOGICAL_H)
    );

    // Partial non-positive pairs override only the axis matching the edge orientation.
    state.output_manager.register_output(11);
    state.output_manager.update_mode(11, 2560, 1440, 60_000);
    set_rail_size(&mut state, 11, (i32::MIN, 500));
    assert_eq!(
        resolve_rail_logical_size(&state, 11, StageEdge::Left),
        (2560, 500)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 11, StageEdge::Top),
        (2560, 1440)
    );
    set_rail_size(&mut state, 11, (500, i32::MIN));
    assert_eq!(
        resolve_rail_logical_size(&state, 11, StageEdge::Right),
        (2560, 1440)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 11, StageEdge::Bottom),
        (500, 1440)
    );
    set_rail_size(&mut state, 11, (i32::MAX, i32::MAX));
    assert_eq!(
        resolve_rail_logical_size(&state, 11, StageEdge::Left),
        (2560, MAX_LOGICAL_DIM)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 11, StageEdge::Top),
        (MAX_LOGICAL_DIM, 1440)
    );

    // `update_name` with all controls+Bidi+Unicode-WS sanitizes to None so description wins.
    state
        .output_manager
        .update_description(11, "Fallback Panel".to_string());
    state.output_manager.update_name(11, hostile);
    assert_eq!(format_output_log_label(&state, 11), "Fallback Panel");

    // Exact OUTPUT_LABEL_MAX_CHARS boundary: exact fits without ellipsis; +1 truncates with '…'.
    state.output_manager.update_name(11, "N".repeat(64));
    assert_eq!(format_output_log_label(&state, 11).chars().count(), 64);
    assert!(!format_output_log_label(&state, 11).ends_with('…'));
    state.output_manager.update_name(11, String::new());
    state
        .output_manager
        .update_description(11, "E".repeat(OUTPUT_LABEL_MAX_CHARS));
    let exact = format_output_log_label(&state, 11);
    assert_eq!(exact.chars().count(), OUTPUT_LABEL_MAX_CHARS);
    assert!(!exact.ends_with('…'));
    state
        .output_manager
        .update_description(11, "E".repeat(OUTPUT_LABEL_MAX_CHARS + 1));
    let over = format_output_log_label(&state, 11);
    assert_eq!(over.chars().count(), OUTPUT_LABEL_MAX_CHARS);
    assert!(over.ends_with('…'));

    // Both connector and description sanitized to empty -> falls back to "unknown".
    state
        .output_manager
        .update_name(11, "\u{202E}\u{3000}".to_string());
    state
        .output_manager
        .update_description(11, all_65_controls().chain(CANONICAL_17_BIDI).collect());
    assert_eq!(format_output_log_label(&state, 11), "unknown");
    assert_eq!(format_output_log_label(&state, 0), "unknown");
    assert_eq!(format_output_log_label(&state, u32::MAX), "unknown");
}

fn set_rail_size(state: &mut StageWaylandState, reg: u32, size: (i32, i32)) {
    state.bind_rail(reg, wayland_client::backend::ObjectId::null());
    state.rail_views.get_mut(&reg).unwrap().configured = Some(size);
}
