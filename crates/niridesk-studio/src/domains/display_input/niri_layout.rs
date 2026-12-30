//! Spatial Glass controls for the display-tiling card. Show values from
//! the captured layout leaf, never infer another include's live effects.
//! The shared form reviews only explicitly changed fields and owns undo.

use crate::{
    domains::{
        DomainCoordinator, build_list, build_section_card,
        niri_settings::{Editors, Form, Group, Key, ScaleSpec, Value},
    },
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Minimum and maximum window gap values exposed by the Studio slider (px).
const NIRI_GAPS_MIN_PX: u32 = 0;
const NIRI_GAPS_MAX_PX: u32 = 32;
/// Safe fallback gap width (px) when a slider emits a non-finite float (`NaN` / `±Inf`).
const NIRI_GAPS_FALLBACK_PX: u32 = 8;

/// Animation slowdown bounds, snap increment (`0.05x`), and non-finite fallback.
const ANIM_SLOWDOWN_MIN: f64 = 0.25;
const ANIM_SLOWDOWN_MAX: f64 = 3.0;
const ANIM_SLOWDOWN_STEPS_PER_UNIT: f64 = 20.0;
const ANIM_SLOWDOWN_FALLBACK: f64 = 1.0;

/// Round and clamp a raw Niri window-gap value into `0..=32` px, returning `8` for non-finite input.
pub(super) fn clamp_niri_gaps(raw: f64) -> u32 {
    if !raw.is_finite() {
        return NIRI_GAPS_FALLBACK_PX;
    }
    raw.round()
        .clamp(f64::from(NIRI_GAPS_MIN_PX), f64::from(NIRI_GAPS_MAX_PX)) as u32
}

/// Snap and clamp an animation slowdown multiplier into `0.25..=3.0` (`0.05` step), returning
/// `1.0` for non-finite input.
///
/// Clamping in `f64` *before* multiplying by `20.0` avoids overflowing `f64::MAX` to `inf`.
pub(super) fn clamp_anim_slowdown(raw: f64) -> f64 {
    if !raw.is_finite() {
        return ANIM_SLOWDOWN_FALLBACK;
    }
    let clamped = raw.clamp(ANIM_SLOWDOWN_MIN, ANIM_SLOWDOWN_MAX);
    ((clamped * ANIM_SLOWDOWN_STEPS_PER_UNIT).round() / ANIM_SLOWDOWN_STEPS_PER_UNIT)
        .clamp(ANIM_SLOWDOWN_MIN, ANIM_SLOWDOWN_MAX)
}

pub(super) fn build_niri_layout_card(
    runtime: &StudioRuntime,
    editors: &Editors,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, _, body) = build_section_card(
        tr(
            loc,
            "滚动平铺布局与过渡动效",
            "Scrolling Tiling & Animations",
        ),
        Some(tr(
            loc,
            "调整窗口排列和动画。未指定的选项会沿用其他配置。",
            "Adjust window layout and motion. Unset options follow other settings.",
        )),
    );
    body.append(&editors.build(runtime, coord, loc, Group::Layout, controls));
    card
}

pub(in crate::domains) fn controls(host: &gtk4::Box, form: &Form) {
    let list = build_list();
    form.segments(
        &list,
        Key::Column,
        &[
            (Value::Number(0.33333), "1/3"),
            (Value::Number(0.5), "1/2"),
            (Value::Number(0.66667), "2/3"),
            (Value::Number(1.), "100%"),
        ],
    );
    form.scale(
        &list,
        Key::Gaps,
        ScaleSpec {
            min: 0.,
            max: 32.,
            step: 1.,
            suggested: 16.,
            snap: |n| f64::from(clamp_niri_gaps(n)),
            clear: false,
        },
    );
    form.segments(
        &list,
        Key::Ring,
        &[
            (Value::Number(1.), tr(form.loc, "1 像素", "1 px")),
            (Value::Number(2.), tr(form.loc, "2 像素", "2 px")),
            (Value::Number(3.), tr(form.loc, "3 像素", "3 px")),
            (Value::Number(4.), tr(form.loc, "4 像素", "4 px")),
        ],
    );
    form.toggle(
        &list,
        Key::Focus,
        Some(tr(
            form.loc,
            "指针移入窗口时自动聚焦",
            "Focus a window when the pointer enters it",
        )),
    );
    form.toggle(&list, Key::Motion, None);
    form.scale(
        &list,
        Key::Slowdown,
        ScaleSpec {
            min: ANIM_SLOWDOWN_MIN,
            max: ANIM_SLOWDOWN_MAX,
            step: 0.05,
            suggested: 1.,
            snap: clamp_anim_slowdown,
            clear: false,
        },
    );
    host.append(&list);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_niri_gaps_handles_non_finite_values() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(clamp_niri_gaps(bad), 8);
        }
    }

    #[test]
    fn clamp_niri_gaps_clamps_and_rounds_within_bounds() {
        assert_eq!(clamp_niri_gaps(-f64::MAX), 0);
        assert_eq!(clamp_niri_gaps(-12.5), 0);
        assert_eq!(clamp_niri_gaps(-0.0), 0);
        assert_eq!(clamp_niri_gaps(0.4), 0);
        assert_eq!(clamp_niri_gaps(0.5), 1);
        assert_eq!(clamp_niri_gaps(15.6), 16);
        assert_eq!(clamp_niri_gaps(32.0), 32);
        assert_eq!(clamp_niri_gaps(99.9), 32);
        assert_eq!(clamp_niri_gaps(f64::MAX), 32);
    }

    #[test]
    fn clamp_anim_slowdown_handles_non_finite_values() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!((clamp_anim_slowdown(bad) - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn clamp_anim_slowdown_clamps_and_snaps_to_005_step() {
        assert!((clamp_anim_slowdown(-f64::MAX) - 0.25).abs() < 1e-12);
        assert!((clamp_anim_slowdown(0.1) - 0.25).abs() < 1e-12);
        assert!((clamp_anim_slowdown(0.25) - 0.25).abs() < 1e-12);
        assert!((clamp_anim_slowdown(1.02) - 1.0).abs() < 1e-12);
        assert!((clamp_anim_slowdown(1.03) - 1.05).abs() < 1e-12);
        assert!((clamp_anim_slowdown(2.5) - 2.5).abs() < 1e-12);
        assert!((clamp_anim_slowdown(3.0) - 3.0).abs() < 1e-12);
        assert!((clamp_anim_slowdown(10.0) - 3.0).abs() < 1e-12);
        assert!((clamp_anim_slowdown(f64::MAX) - 3.0).abs() < 1e-12);
    }

    #[test]
    fn clamp_anim_slowdown_is_idempotent_across_grid() {
        for step in 5..=60 {
            let v = f64::from(step) / 20.0;
            let once = clamp_anim_slowdown(v);
            let twice = clamp_anim_slowdown(once);
            assert!((once - v).abs() < 1e-12);
            assert!((twice - once).abs() < 1e-12);
        }
    }
}
