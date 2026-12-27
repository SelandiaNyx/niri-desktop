//! Unit tests for the modular Notification & Calendar Drawer (`otp_extract`, `grouping`,
//! `dnd_schedule`, query filtering, keyboard action shortcuts, and GTK widget caching).
//!
//! - **Owns**: Shared `sample_row` fixture and submodule wiring for `drawer_and_filter` and
//!   `rules_and_dnd`.
//! - **Does NOT own**: Live compositor/layer-shell integration tests (covered by
//!   `niridesk-ctl monkey`).
//! - **Safety**: GTK widget test runs only through `crate::run_on_gtk_test_thread` with graceful
//!   skip when no display is available; all other tests are pure in-memory.

mod drawer_and_filter;
mod rules_and_dnd;

use niridesk_sys::NotificationRow;

fn sample_row(
    id: i64,
    app_name: &str,
    summary: &str,
    body: &str,
    read: bool,
    urgency: u8,
) -> NotificationRow {
    NotificationRow {
        id,
        external_id: Some(id as u32),
        app_name: app_name.to_string(),
        app_icon: String::new(),
        summary: summary.to_string(),
        body: body.to_string(),
        category: String::new(),
        urgency,
        actions: Vec::new(),
        timestamp_ms: id * 1000,
        read,
    }
}
