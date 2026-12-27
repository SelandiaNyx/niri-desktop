//! Deterministic pure-Rust unit tests for the Domain 1 miniature Desktop + Lock Screen
//! preview stage (`preview_stage`).

use niridesk_design::ColorMode;
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};

use crate::runtime::ActiveThemeConfig;

mod cairo_render;
mod layout_and_tokens;

const MAX_TEST_WALLPAPER_BYTES: u64 = 64 * 1024 * 1024;
const PREVIEW_DESKTOP_MAX_W: i32 = 440;
const PREVIEW_DESKTOP_MAX_H: i32 = 248;
const PREVIEW_LOCK_MAX_W: i32 = 220;
const PREVIEW_LOCK_MAX_H: i32 = 140;

// Compile-time invariants locking preview stage dimensions and enum exhaustiveness.
const _: () = {
    assert!(ColorMode::ALL.len() == 2);
    assert!(UiLocale::ALL.len() == 2);
    assert!(DockEdge::ALL.len() == 4);
    assert!(RailStyle::ALL.len() == 2);
    assert!(DockEdge::Top.is_horizontal());
    assert!(DockEdge::Bottom.is_horizontal());
    assert!(!DockEdge::Left.is_horizontal());
    assert!(!DockEdge::Right.is_horizontal());
    assert!(PREVIEW_LOCK_MAX_W < PREVIEW_DESKTOP_MAX_W);
    assert!(PREVIEW_LOCK_MAX_H < PREVIEW_DESKTOP_MAX_H);
    assert!(MAX_TEST_WALLPAPER_BYTES == 64 * 1024 * 1024);
};

fn base_cfg() -> ActiveThemeConfig {
    ActiveThemeConfig::from_files(
        &Default::default(),
        &Default::default(),
        &Default::default(),
        1.0,
    )
}
