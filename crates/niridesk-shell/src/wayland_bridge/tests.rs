//! Unit tests for `wayland_bridge` pure predicates:
//!
//! - **What this module owns**: Display-free verification of GSK renderer type-name matching
//!   (`is_gl_renderer_type_name`).
//! - **Explicitly does NOT own**: Live Wayland compositor or EGL runtime tests (covered by
//!   `niridesk-ctl monkey` and headless `--self-test` gates).
//! - **Safety & degradation invariants**: Runs without a display server, D-Bus session, or
//!   privileged resources.

use super::is_gl_renderer_type_name;

#[test]
fn gl_renderer_predicate_matches_only_gl_backends() {
    assert!(is_gl_renderer_type_name("GskGLRenderer"));
    assert!(is_gl_renderer_type_name("GskNglRenderer"));
    assert!(is_gl_renderer_type_name("GskOldGLRenderer"));
    assert!(!is_gl_renderer_type_name("GskVulkanRenderer"));
    assert!(!is_gl_renderer_type_name("GskCairoRenderer"));
    assert!(!is_gl_renderer_type_name(""));
}
