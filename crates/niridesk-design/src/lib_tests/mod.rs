//! Crate-level integration tests for `niridesk-design` presets, WCAG AAA contrast, GTK4 CSS,
//! and cross-application theme writers.

use std::sync::Mutex;

/// GTK4 CSS property tables initialize lazily and are not thread-safe across parallel test threads.
pub(super) static GTK_CSS_TEST_LOCK: Mutex<()> = Mutex::new(());

mod presets_and_css;
mod tests;
mod writers_and_glass;
