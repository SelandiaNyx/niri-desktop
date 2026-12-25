//! Pure unit tests for `daemon::ui_events::system_and_tray` helper logic (no GTK display).
//!
//! ## What This File Owns
//! - Verifying single-locale Wi-Fi auth prompts, saturating tray counts, Studio `app_id`
//!   matching, and Polkit cancel cookie fallback behavior.

use niridesk_ipc::UiLocale;

use super::power_and_polkit::{is_studio_app_id, resolve_polkit_cancel_cookie};
use super::radio_and_modes::wifi_needs_auth_label;
use super::tray_and_calendar::clamp_tray_item_count;

#[test]
fn wifi_needs_auth_label_formats_clean_single_locale() {
    assert_eq!(
        wifi_needs_auth_label(UiLocale::ZhCn, "Home-5G"),
        "连接 Home-5G 需要密码，请在 Studio 网络页输入"
    );
    assert_eq!(
        wifi_needs_auth_label(UiLocale::EnUs, "Home-5G"),
        "Home-5G requires a password — open Studio Network"
    );
}

#[test]
fn clamp_tray_item_count_saturates_safely() {
    assert_eq!(clamp_tray_item_count(0), 0);
    assert_eq!(clamp_tray_item_count(42), 42);
    assert_eq!(clamp_tray_item_count(usize::MAX), u32::MAX);
}

#[test]
fn is_studio_app_id_matches_case_insensitively() {
    assert!(is_studio_app_id(Some("org.niridesk.Studio")));
    assert!(is_studio_app_id(Some("org.niridesk.studio")));
    assert!(!is_studio_app_id(Some("org.niridesk.Shell")));
    assert!(!is_studio_app_id(None));
}

#[test]
fn resolve_polkit_cancel_cookie_prefers_explicit_then_active() {
    assert_eq!(
        resolve_polkit_cancel_cookie("req-1".to_string(), Some("act-2".to_string())),
        "req-1"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(String::new(), Some("act-2".to_string())),
        "act-2"
    );
    assert_eq!(resolve_polkit_cancel_cookie(String::new(), None), "");
}
