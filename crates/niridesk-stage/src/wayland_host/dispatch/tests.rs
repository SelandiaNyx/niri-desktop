//! Unit tests for `wayland_host::dispatch` dimension/scale clamping and pointer queue guards.

use super::state::{
    MAX_FRACTIONAL_SCALE_120, MAX_LOGICAL_SURFACE_DIM, MAX_PENDING_POINTER_BUTTONS,
    MAX_PENDING_POINTER_SCROLLS, MAX_PHYSICAL_SURFACE_DIM, MIN_FRACTIONAL_SCALE_120,
    StageWaylandState, clamp_fractional_scale_120, clamp_logical_dim,
};

#[test]
fn clamps_fractional_scale_and_surface_dims_against_overflow() {
    assert_eq!(clamp_fractional_scale_120(0), MIN_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(120), 120);
    assert_eq!(clamp_fractional_scale_120(u32::MAX), MAX_FRACTIONAL_SCALE_120);

    assert_eq!(clamp_logical_dim(1920), 1920);
    assert_eq!(clamp_logical_dim(u32::MAX), MAX_LOGICAL_SURFACE_DIM);

    let mut state = StageWaylandState::new();
    state.fractional_scale_120 = u32::MAX;
    assert_eq!(
        state.phys_size(i32::MAX, -50),
        (MAX_PHYSICAL_SURFACE_DIM, 8)
    );
}

#[test]
fn rejects_non_finite_pointer_coords_and_bounds_event_queues() {
    let mut state = StageWaylandState::new();
    assert!(state.record_pointer_position(12.5, 34.0));
    assert!(!state.record_pointer_position(f64::NAN, 99.0));
    assert!(!state.record_pointer_position(1.0, f64::INFINITY));
    assert_eq!((state.cursor_x, state.cursor_y), (12.5, 34.0));

    state.push_pointer_button(0x110, f64::NAN, 10.0);
    assert!(state.pending_pointer_buttons.is_empty());
    for i in 0..(MAX_PENDING_POINTER_BUTTONS + 20) {
        state.push_pointer_button(0x110, i as f64, 5.0);
    }
    assert_eq!(state.pending_pointer_buttons.len(), MAX_PENDING_POINTER_BUTTONS);

    state.push_pointer_scroll(f64::INFINITY, 1.0, 2.0);
    state.push_pointer_scroll(0.005, 1.0, 2.0);
    assert!(state.pending_pointer_scrolls.is_empty());
    for _ in 0..MAX_PENDING_POINTER_SCROLLS {
        state.push_pointer_scroll(10.0, 1.0, 2.0);
    }
    state.push_pointer_scroll(5.5, 7.0, 8.0);
    assert_eq!(state.pending_pointer_scrolls.len(), MAX_PENDING_POINTER_SCROLLS);
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((15.5, 7.0, 8.0))
    );
}
