//! Unit tests for `packages_security::repo_upgrade::inventory_card` helpers and guards.
//!
//! - **Owns**: pure unit tests covering display sanitization (`\r`/`\n`/`\t` collapsing before
//!   `is_control()`, Bidi stripping, trailing-space trim before `'…'`), orphan/update preview
//!   formatting, and `RefreshGuardState` concurrency/generation invariants.
//! - **Does NOT own**: GTK widget creation or live `pacman`/`checkupdates` calls.

use super::helpers::{
    RefreshGuardState, format_orphan_preview, format_pending_updates_text,
    sanitize_aur_helper_display, sanitize_display_text,
};

#[test]
fn sanitize_display_text_collapses_whitespace_before_controls_and_trims_before_ellipsis() {
    // Line breaks and tabs must collapse into a single space rather than gluing tokens together.
    assert_eq!(
        sanitize_display_text("  foo\r\nbar\t\tbaz  ", 64),
        "foo bar baz"
    );
    // Bidi format overrides and remaining C0/ANSI control chars must be stripped cleanly.
    assert_eq!(
        sanitize_display_text("safe\u{202E}\u{2066}\u{200F}\u{061C}\x1b[31m\x00\x7f-pkg", 64),
        "safe[31m-pkg"
    );
    // Trailing space before truncation must be trimmed before appending '…', and output stays <= max_chars.
    assert_eq!(sanitize_display_text("alpha beta gamma", 6), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 8), "alpha b…");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    // Exact fit and trailing whitespace/control chars must not append a spurious ellipsis.
    assert_eq!(sanitize_display_text("alpha  \n\u{202E}", 5), "alpha");
    assert_eq!(sanitize_display_text("anything", 0), "");
    // Control-only AUR helper strings must degrade to None rather than an empty badge value.
    assert_eq!(sanitize_aur_helper_display(Some("\u{202E}\n\t\x07")), None);
    assert_eq!(
        sanitize_aur_helper_display(Some("  paru\n")),
        Some("paru".to_string())
    );
}

#[test]
fn refresh_guard_and_display_formatters_enforce_stale_drop_and_sanitized_previews() {
    let guard = RefreshGuardState::new();
    let gen1 = guard.try_begin_check();
    assert_eq!(gen1, Some(1));
    // Concurrent launch must be blocked while the first check is in flight.
    assert_eq!(guard.try_begin_check(), None);
    // External inventory refresh bumps the generation, superseding gen1.
    assert_eq!(guard.bump_gen(), 2);
    // Finishing gen1 releases busy lock so future checks proceed, yet marks result stale.
    assert!(!guard.finish_check(1));

    let gen3 = guard.try_begin_check();
    assert_eq!(gen3, Some(3));
    assert!(guard.finish_check(3));

    // Orphan and pending update formatters sanitize untrusted chars while preserving suffixes.
    let orphans = vec![
        "pkg-one\u{202E}".to_string(),
        "pkg\ntwo".to_string(),
        "pkg-three".to_string(),
    ];
    assert_eq!(
        format_orphan_preview(&orphans, 2, 32),
        "pkg-one, pkg two … (+1)"
    );
    let updates = vec![
        "mesa 1.0-1 ->\t1.1-1\r\n".to_string(),
        "gtk4\u{202E} 4.12-1 -> 4.12-2".to_string(),
        "curl 8.0-1 -> 8.1-1".to_string(),
    ];
    assert_eq!(
        format_pending_updates_text(&updates, 2, 64),
        "mesa 1.0-1 -> 1.1-1\ngtk4 4.12-1 -> 4.12-2\n... (+1)"
    );
}
