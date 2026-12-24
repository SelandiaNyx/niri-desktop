//! Unit tests for IPC input validators and error-snippet sanitization in `request_handlers`.

use super::{
    MAX_WALLPAPER_PATH_BYTES, sanitize_error_snippet, validate_cast_output_name,
    validate_wallpaper_ipc_path, validate_workspace_name,
};

#[test]
fn ipc_validators_reject_empty_bidi_control_and_oversized_inputs() {
    // Workspace names
    assert_eq!(validate_workspace_name("  工作区  "), Ok("工作区".to_string()));
    assert!(validate_workspace_name("   ").is_err());
    assert!(validate_workspace_name("dev\u{202E}evil").is_err());
    assert!(validate_workspace_name("dev\nline2").is_err());
    assert!(validate_workspace_name(&"x".repeat(65)).is_err());
    assert!(validate_workspace_name(&"x".repeat(64)).is_ok());

    // Cast output names
    assert_eq!(validate_cast_output_name(None), Ok(None));
    assert_eq!(
        validate_cast_output_name(Some("  DP-1 ".to_string())),
        Ok(Some("DP-1".to_string()))
    );
    assert!(validate_cast_output_name(Some("   ".to_string())).is_err());
    assert!(validate_cast_output_name(Some("HDMI\u{2066}-1".to_string())).is_err());
    assert!(validate_cast_output_name(Some("DP\0-1".to_string())).is_err());
    assert!(validate_cast_output_name(Some("o".repeat(65))).is_err());

    // Wallpaper IPC paths
    assert_eq!(
        validate_wallpaper_ipc_path(" /nonexistent/wp.png "),
        Ok("/nonexistent/wp.png".to_string())
    );
    assert!(validate_wallpaper_ipc_path("").is_err());
    assert!(validate_wallpaper_ipc_path("/tmp/a\0b.png").is_err());
    assert!(validate_wallpaper_ipc_path("/tmp/a\u{202E}b.png").is_err());
    assert!(validate_wallpaper_ipc_path("/tmp/a\rb.png").is_err());
    assert!(validate_wallpaper_ipc_path(&format!("/{}", "a".repeat(MAX_WALLPAPER_PATH_BYTES))).is_err());
}

#[test]
fn sanitize_error_snippet_strips_bidi_controls_and_caps_length() {
    let raw = "abc\u{202E}\u{0007}\ndef";
    assert_eq!(sanitize_error_snippet(raw, 64), "abcdef");

    let long = "甲乙丙丁戊己庚辛";
    assert_eq!(sanitize_error_snippet(long, 4), "甲乙丙丁…");
    assert_eq!(sanitize_error_snippet("ok", 4), "ok");
}
